use crate::{DiagnosticSink, diagnostics::noop_diagnostic_sink};
mod oem_probe;
mod quick_test;
mod scion_probe;
mod serial;
pub use oem_probe::{
    OemCandidateDecodedValue, OemCandidateOutcome, OemCandidateResponse, OemCandidateTryResult,
    build_oem_candidate_command, decode_oem_candidate_payload, decode_oem_candidate_response,
    try_oem_candidate,
};
pub use scion_probe::{ScionMode21DecodedSignal, ScionMode21ProbeResult, probe_scion_xb_mode21};
#[cfg(test)]
use scion_probe::{build_scion_probe_command, decode_scion_mode21_response};
#[cfg(test)]
#[path = "obdlink_sx/tests.rs"]
mod tests;

use crate::{
    ConnectionCapabilities, DeviceDescriptor, HardwareAdapter, LogNookError, OemCandidateTrySpec,
    RawAdapterCommand, RawAdapterCommandResult, Sample, SampleOrigin, SampleQuality,
    SignalDefinition,
    adapter::collect_samples_independently,
    obdlink_sx_protocol::{
        Mode01ResponseError, decode_signal, mode01_pid_data_width, parse_mode01_responses,
        parse_supported_pids,
    },
    simulator::standard_obd_signals_ref,
    standard_obd_signals,
};
use serial::SerialTransport;
pub use serial::available_obdlink_sx_ports;
use std::{
    collections::HashSet,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SxGroupMode {
    Full6PidProbe,
    Full6Pid,
    Compact13Byte,
    SinglePid,
}

pub struct ObdLinkSxAdapter {
    transport: SerialTransport,
    serial_number: Option<String>,
    device: Option<DeviceDescriptor>,
    supported_pids: Vec<u8>,
    ecu_id: Option<String>,
    fast_tx_header: Option<String>,
    sx_group_mode: SxGroupMode,
    non_can_resp_count: Option<bool>,
    restore_adapter_settings: bool,
    oem_response_count_hint: bool,
    oem_no_r_hints: HashSet<(String, String, String)>,
    started: Option<Instant>,
    diagnostic_sink: DiagnosticSink,
}

fn mode01_read_error(error: Mode01ResponseError) -> LogNookError {
    let message = error.to_string();
    if error.is_transient() {
        LogNookError::transient_signal(message)
    } else {
        LogNookError::signal(message)
    }
}

impl ObdLinkSxAdapter {
    pub fn new(port_name: impl Into<String>) -> Self {
        Self {
            transport: SerialTransport::new(port_name.into()),
            serial_number: None,
            device: None,
            supported_pids: Vec::new(),
            ecu_id: None,
            fast_tx_header: None,
            sx_group_mode: SxGroupMode::Full6PidProbe,
            non_can_resp_count: None,
            restore_adapter_settings: false,
            oem_response_count_hint: true,
            oem_no_r_hints: HashSet::new(),
            started: None,
            diagnostic_sink: noop_diagnostic_sink(),
        }
    }

    #[cfg(test)]
    fn with_port(port_name: impl Into<String>, port: Box<dyn serial::PortIo>) -> Self {
        let port_name = port_name.into();
        let mut adapter = Self::new(port_name.clone());
        adapter.transport = SerialTransport::with_port(port_name, port);
        adapter.oem_response_count_hint = false;
        adapter
    }

    #[cfg(test)]
    fn with_port_and_baud_negotiation(
        port_name: impl Into<String>,
        port: Box<dyn serial::PortIo>,
    ) -> Self {
        let port_name = port_name.into();
        let mut adapter = Self::new(port_name.clone());
        adapter.transport = SerialTransport::with_port_baud_negotiation(port_name, port);
        adapter.oem_response_count_hint = false;
        adapter
    }

    fn read_vehicle_diagnostic(
        &mut self,
        query: crate::DiagnosticQueryRequest,
    ) -> Result<crate::DiagnosticReport, LogNookError> {
        if self.started.is_none() {
            return Err(LogNookError::new("OBDLink SX adapter is not connected"));
        }
        if !self.restore_adapter_settings {
            return Err(LogNookError::new(
                "OBDLink SX vehicle diagnostics require ISO 15765-4 (CAN 11/500)",
            ));
        }
        query.validate().map_err(LogNookError::new)?;
        let adapter = self
            .device
            .clone()
            .ok_or_else(|| LogNookError::new("OBDLink SX identity is unavailable"))?;
        let started_at_unix_ms = crate::vehicle_diagnostics::now_unix_ms();
        let adapter_started_at_unix_ms = started_at_unix_ms;
        let request_started = Instant::now();
        let data = query
            .payload
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>();
        let exact_adapter_command = format!("STPX H:7DF, D:{data}, T:250");
        let reads = match self.command(&exact_adapter_command) {
            Ok(raw_response) => crate::vehicle_diagnostics::parse_adapter_response(
                &query,
                exact_adapter_command.clone(),
                raw_response,
                adapter_started_at_unix_ms,
                request_started.elapsed().as_millis() as u64,
            ),
            Err(error) if error.is_transient() => vec![query.no_response(
                String::new(),
                exact_adapter_command.clone(),
                adapter_started_at_unix_ms,
                request_started.elapsed().as_millis() as u64,
                Some(error.to_string()),
            )],
            Err(error) => vec![query.transport_error(
                String::new(),
                exact_adapter_command,
                adapter_started_at_unix_ms,
                request_started.elapsed().as_millis() as u64,
                error.to_string(),
            )],
        };
        Ok(crate::DiagnosticReport {
            report_id: None,
            connection_generation: None,
            vehicle_context: None,
            adapter,
            protocol: "ISO 15765-4 (CAN 11/500) via OBDLink SX".into(),
            started_at_unix_ms,
            operation_kind: crate::DiagnosticReportKind::Snapshot,
            request: crate::DiagnosticRequest::default(),
            reads,
            route_restore_error: None,
            evidence_saved: false,
            evidence_save_error: None,
        })
    }

    fn open(&mut self) -> Result<(), LogNookError> {
        self.transport.open()
    }

    fn command(&mut self, command: &str) -> Result<String, LogNookError> {
        self.transport.command(command)
    }

    fn read_prompt(&mut self) -> Result<String, LogNookError> {
        self.transport.read_prompt()
    }

    fn stage<T>(
        &mut self,
        operation: &str,
        stage: &str,
        signals: Vec<String>,
        action: impl FnOnce(&mut Self) -> Result<T, LogNookError>,
    ) -> Result<T, LogNookError> {
        let sink = self.diagnostic_sink.clone();
        // Identity is learned during this stage, so use the newly known ID at completion.
        let started = Instant::now();
        let mut event = crate::DiagnosticProgress {
            adapter_id: self.serial_number.clone(),
            operation: operation.into(),
            stage: stage.into(),
            phase: crate::DiagnosticPhase::Started,
            duration_ms: None,
            signal_ids: signals,
            detail: None,
            consecutive_failures: None,
            transient: None,
        };
        sink(event.clone());
        let result = action(self);
        event.adapter_id = self.serial_number.clone();
        crate::diagnostics::diagnostic_stage_finished(&sink, event, started, &result);
        result
    }

    fn connect_inner(&mut self) -> Result<ConnectionCapabilities, LogNookError> {
        self.stage("connect", "transport_open", vec![], Self::open)?;
        let device = self.stage("connect", "adapter_identity", vec![], Self::read_identity)?;
        let (mut supported_pids, mut ecu_id) = self.stage(
            "connect",
            "supported_pid_discovery",
            vec![],
            Self::discover_supported_pids,
        )?;
        let protocol = self.stage("connect", "protocol_setup", vec![], |adapter| {
            adapter.command("STPRS")
        })?;
        let mut fast_tx_header = None;
        if protocol.contains("ISO 15765-4 (CAN 11/500)") {
            self.stage(
                "connect",
                "protocol_setup",
                vec![],
                Self::configure_can_headers,
            )?;
            (supported_pids, ecu_id) = self.stage(
                "connect",
                "supported_pid_discovery",
                vec![],
                Self::discover_supported_pids,
            )?;
            fast_tx_header = ecu_id.as_deref().and_then(physical_request_header);
        }
        let supported_signals: Vec<_> = standard_obd_signals()
            .into_iter()
            .filter(|signal| supported_pids.contains(&signal.pid))
            .collect();
        if supported_signals.is_empty() {
            return Err(LogNookError::new(
                "ECU reports no supported LogNook Mode 01 signals",
            ));
        }

        self.ecu_id = ecu_id;
        self.fast_tx_header = fast_tx_header;
        self.serial_number = Some(device.stable_id.clone());
        self.device = Some(device.clone());
        self.supported_pids = supported_pids;
        self.sx_group_mode = SxGroupMode::Full6PidProbe;
        self.non_can_resp_count = None;
        self.oem_no_r_hints.clear();
        self.started = Some(Instant::now());
        Ok(ConnectionCapabilities {
            device,
            protocol: "SAE J1979 Mode 01".into(),
            read_only: true,
            diagnostics: crate::DiagnosticCapabilities {
                dtc_snapshot: true,
                identity: true,
                mode06: true,
                clear_dtcs: true,
            },
            supported_signals,
        })
    }

    fn discover_supported_pids(&mut self) -> Result<(Vec<u8>, Option<String>), LogNookError> {
        let mut supported = Vec::new();
        let mut ecu_id = None;
        let mut range_start = 0;
        loop {
            let response = self.command(&format!("01{range_start:02X}"))?;
            let range = parse_supported_pids(&response, range_start).map_err(LogNookError::new)?;
            if let (Some(previous), Some(current)) = (&ecu_id, &range.ecu_id)
                && previous != current
            {
                return Err(LogNookError::new(
                    "ECU identity changed during supported-PID discovery",
                ));
            }
            if ecu_id.is_none() {
                ecu_id = range.ecu_id.clone();
            }
            supported.extend(range.pids);
            if !range.has_more || range_start == 0xE0 {
                return Ok((supported, ecu_id));
            }
            range_start += 0x20;
        }
    }

    fn read_identity(&mut self) -> Result<DeviceDescriptor, LogNookError> {
        // An already-powered SX may not re-emit its startup banner on port open.
        // STI is adapter-only; its reply prompt synchronizes subsequent commands.
        let mut firmware_response = self.command("STI")?;
        if is_startup_frame(&firmware_response) {
            firmware_response = self.read_prompt()?;
        }
        let firmware = response_value(&firmware_response, "STI")?;
        if !firmware.starts_with("STN1130 v") {
            return Err(LogNookError::new(format!(
                "Unexpected firmware identity for OBDLink SX: {firmware}"
            )));
        }
        let device_id = response_value(&self.command("STDI")?, "STDI")?;
        if !device_id.starts_with("OBDLink SX r") {
            return Err(LogNookError::new(format!(
                "Selected port is not an OBDLink SX ({device_id})"
            )));
        }
        let serial_number = response_value(&self.command("STSN")?, "STSN")?;
        if serial_number.len() != 12
            || !serial_number.starts_with("1130")
            || !serial_number.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(LogNookError::new(
                "OBDLink SX returned an invalid factory serial number",
            ));
        }
        self.serial_number = Some(serial_number.clone());
        let _ = self.transport.negotiate_temporary_baud();
        Ok(DeviceDescriptor {
            stable_id: serial_number,
            hardware_family: "OBDLink SX".into(),
            firmware: Some(firmware),
            path: Some(self.transport.port_name().to_owned()),
        })
    }

    fn identify_inner(&mut self) -> Result<DeviceDescriptor, LogNookError> {
        self.stage("identify", "transport_open", vec![], Self::open)?;
        self.stage("identify", "adapter_identity", vec![], Self::read_identity)
    }

    fn configure_can_headers(&mut self) -> Result<(), LogNookError> {
        self.restore_adapter_settings = true;
        for command in ["ATE0", "AT H1", "AT SH 7DF"] {
            let response = self.command(command)?;
            if !response.contains("OK") {
                return Err(LogNookError::new(format!(
                    "OBDLink SX did not acknowledge {command}"
                )));
            }
        }
        Ok(())
    }

    fn restore_adapter_settings(&mut self) {
        if !self.restore_adapter_settings {
            return;
        }
        for command in ["AT H0", "AT SH 7DF", "ATE1"] {
            let _ = self.command(command);
        }
        self.restore_adapter_settings = false;
        self.fast_tx_header = None;
    }
}

pub fn identify_obdlink_sx(port_name: impl Into<String>) -> Result<DeviceDescriptor, LogNookError> {
    identify_obdlink_sx_with_diagnostics(port_name, noop_diagnostic_sink())
}

pub fn identify_obdlink_sx_with_diagnostics(
    port_name: impl Into<String>,
    sink: DiagnosticSink,
) -> Result<DeviceDescriptor, LogNookError> {
    identify_obdlink_sx_with_sinks(port_name, sink, None)
}

pub fn identify_obdlink_sx_with_sinks(
    port_name: impl Into<String>,
    sink: DiagnosticSink,
    communication_sink: Option<crate::communication_trace::CommunicationSink>,
) -> Result<DeviceDescriptor, LogNookError> {
    let mut adapter = ObdLinkSxAdapter::new(port_name);
    adapter.set_diagnostic_sink(sink);
    if let Some(communication_sink) = communication_sink {
        adapter.set_communication_sink(communication_sink);
    }
    let result = adapter.identify_inner();
    adapter.disconnect();
    result
}

impl HardwareAdapter for ObdLinkSxAdapter {
    fn set_diagnostic_sink(&mut self, sink: DiagnosticSink) {
        self.diagnostic_sink = sink;
    }

    fn set_communication_sink(&mut self, sink: crate::communication_trace::CommunicationSink) {
        self.transport.set_communication_sink(sink);
    }

    fn validate_oem_candidate_poll(&self, spec: &OemCandidateTrySpec) -> Result<(), LogNookError> {
        build_oem_candidate_command(spec)?;
        if !self.restore_adapter_settings {
            return Err(LogNookError::new(
                "OEM read requires OBDLink SX ISO 15765-4 CAN 11/500",
            ));
        }
        Ok(())
    }

    fn execute_oem_multi_did_group(
        &mut self,
        specs: &[OemCandidateTrySpec],
    ) -> Result<Vec<crate::OemCandidateTryResult>, LogNookError> {
        if self.started.is_none() {
            return Err(LogNookError::new("OBDLink SX adapter is not connected"));
        }
        self.read_multi_did_group(specs)
    }

    fn execute_research_test(
        &mut self,
        request: crate::ResearchTestRequest,
    ) -> Result<crate::ResearchTestResult, LogNookError> {
        match request {
            crate::ResearchTestRequest::OemCandidate(spec) => {
                if self.started.is_none() {
                    return Err(LogNookError::new("OBDLink SX adapter is not connected"));
                }
                self.read_connected_candidate(&spec)
                    .map(crate::ResearchTestResult::OemCandidate)
            }
            crate::ResearchTestRequest::A30ReadTest(test) => self
                .read_connected_quick_test(test)
                .map(crate::ResearchTestResult::A30ReadTest),
            crate::ResearchTestRequest::Diagnostic(query) => {
                if query.kind == crate::DiagnosticReadKind::ClearDtcs {
                    return Err(LogNookError::new(
                        "Mode 04 is available only through the explicit DTC clear operation",
                    ));
                }
                self.read_vehicle_diagnostic(query)
                    .map(crate::ResearchTestResult::Diagnostic)
            }
        }
    }

    fn clear_vehicle_dtcs(&mut self) -> Result<Vec<crate::DiagnosticRead>, LogNookError> {
        self.read_vehicle_diagnostic(crate::DiagnosticQueryRequest::clear_dtcs())
            .map(|report| report.reads)
    }

    fn execute_raw_command(
        &mut self,
        command: RawAdapterCommand,
    ) -> Result<RawAdapterCommandResult, LogNookError> {
        let command = command.command_text()?;
        let started = Instant::now();
        let response = self.transport.command(&command)?;
        Ok(RawAdapterCommandResult {
            command,
            response,
            duration_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        })
    }

    fn connect(&mut self) -> Result<ConnectionCapabilities, LogNookError> {
        if self.started.is_some() {
            return Err(LogNookError::new("OBDLink SX adapter is already connected"));
        }
        let result = self.connect_inner();
        if result.is_err() {
            self.disconnect();
        }
        result
    }

    fn sample_interval(&self) -> Duration {
        Duration::ZERO
    }

    fn read_samples(&mut self, signals: &[SignalDefinition]) -> Result<Vec<Sample>, LogNookError> {
        let started = self
            .started
            .ok_or_else(|| LogNookError::new("OBDLink SX adapter is not connected"))?;
        let serial_number = self
            .serial_number
            .clone()
            .ok_or_else(|| LogNookError::new("OBDLink SX identity is unavailable"))?;
        let catalog = standard_obd_signals_ref();

        for signal in signals {
            if !catalog.contains(signal) || !self.supported_pids.contains(&signal.pid) {
                return Err(LogNookError::new(format!(
                    "Unsupported read-only Mode 01 signal: {}",
                    signal.id
                )));
            }
        }

        if let Some(header) = self.fast_tx_header.clone() {
            let groups = match self.sx_group_mode {
                SxGroupMode::Full6PidProbe | SxGroupMode::Full6Pid => {
                    group_signal_indices_with_limit(signals, 6, usize::MAX)
                }
                SxGroupMode::Compact13Byte => group_signal_indices(signals),
                SxGroupMode::SinglePid => group_signal_indices_with_limit(signals, 1, 13),
            }
            .map_err(LogNookError::new)?;
            let mut samples: Vec<Option<Sample>> = vec![None; signals.len()];
            for group in groups {
                let group_signals: Vec<_> = group.iter().map(|index| &signals[*index]).collect();
                let signal_ids = group_signals
                    .iter()
                    .map(|signal| signal.id.clone())
                    .collect();
                let mut failures = Vec::new();
                self.stage("acquisition", "pid_read", signal_ids, |adapter| {
                    let data = format!(
                        "01{}",
                        group_signals
                            .iter()
                            .map(|signal| format!("{:02X}", signal.pid))
                            .collect::<String>()
                    );
                    let mut payload_length = 1;
                    for signal in &group_signals {
                        let width = mode01_pid_data_width(signal.pid).ok_or_else(|| {
                            LogNookError::new(format!(
                                "No data width is defined for PID {:02X}",
                                signal.pid
                            ))
                        })?;
                        payload_length += 1 + width;
                    }
                    let frames = isotp_frame_count(payload_length);
                    let mut response_text = adapter.command(&format!(
                        "STPX H:{header}, D:{data}, R:{frames}, T:250"
                    ))?;
                    if contains_response_pending(&response_text) {
                        response_text =
                            adapter.command(&format!("STPX H:{header}, D:{data}, T:250"))?;
                    }
                    for index in group.iter().copied() {
                        let signal = &signals[index];
                        let matching = signals
                            .iter()
                            .enumerate()
                            .filter(|(_, candidate)| candidate.pid == signal.pid)
                            .map(|(signal_index, _)| signal_index)
                            .collect::<Vec<_>>();
                        let mut responses =
                            match parse_mode01_responses(&response_text, signal.service, signal.pid)
                            {
                                Ok(responses) => responses,
                                Err(error) => {
                                    for signal_index in matching {
                                        failures.push((
                                            signals[signal_index].id.clone(),
                                            mode01_read_error(error.clone()),
                                        ));
                                    }
                                    continue;
                                }
                            };
                        if responses.len() != 1 {
                            for signal_index in matching {
                                failures.push((
                                    signals[signal_index].id.clone(),
                                    LogNookError::signal(
                                        "Multiple ECU responders are not supported by this SX adapter",
                                    ),
                                ));
                            }
                            continue;
                        }
                        let response = responses.pop().expect("one response was checked");
                        for signal_index in matching {
                            let signal = &signals[signal_index];
                            match sample_from_response(
                                signal,
                                &response,
                                &serial_number,
                                started,
                                adapter.ecu_id.as_deref(),
                            ) {
                                Ok(sample) => samples[signal_index] = Some(sample),
                                Err(error) if error.is_signal() => {
                                    failures.push((signal.id.clone(), error));
                                }
                                Err(error) => return Err(error),
                            }
                        }
                    }
                    Ok(())
                })?;
                let group_failed = !failures.is_empty();
                for (signal_id, error) in failures {
                    let _ = self.stage("acquisition", "pid_read", vec![signal_id], |_| {
                        Err::<(), _>(error)
                    });
                }
                if group.len() >= 2 {
                    if group_failed {
                        self.sx_group_mode = match self.sx_group_mode {
                            SxGroupMode::Full6PidProbe | SxGroupMode::Full6Pid => {
                                SxGroupMode::Compact13Byte
                            }
                            SxGroupMode::Compact13Byte | SxGroupMode::SinglePid => {
                                SxGroupMode::SinglePid
                            }
                        };
                    } else if self.sx_group_mode == SxGroupMode::Full6PidProbe {
                        self.sx_group_mode = SxGroupMode::Full6Pid;
                    }
                }
            }
            return Ok(samples.into_iter().flatten().collect());
        }

        collect_samples_independently(signals, |signal| {
            self.stage(
                "acquisition",
                "pid_read",
                vec![signal.id.clone()],
                |adapter| {
                    let suffix_probe =
                        adapter.fast_tx_header.is_none() && adapter.ecu_id.is_some();
                    let response_text = if suffix_probe {
                        match adapter.non_can_resp_count {
                            None => {
                                let probe = adapter.command(&format!("01{:02X}1", signal.pid));
                                match probe {
                                    Ok(text)
                                        if parse_mode01_responses(&text, 0x01, signal.pid)
                                            .is_ok_and(|responses| responses.len() == 1) =>
                                    {
                                        adapter.non_can_resp_count = Some(true);
                                        text
                                    }
                                    _ => {
                                        adapter.non_can_resp_count = Some(false);
                                        adapter.command(&format!("01{:02X}", signal.pid))?
                                    }
                                }
                            }
                            Some(true) => adapter.command(&format!("01{:02X}1", signal.pid))?,
                            Some(false) => adapter.command(&format!("01{:02X}", signal.pid))?,
                        }
                    } else {
                        adapter.command(&format!("01{:02X}", signal.pid))?
                    };
                    let responses = parse_mode01_responses(&response_text, 0x01, signal.pid)
                        .map_err(mode01_read_error)?;
                    if responses.len() != 1 {
                        return Err(LogNookError::signal(
                            "Multiple ECU responders are not supported by this SX adapter",
                        ));
                    }
                    let response = &responses[0];
                    sample_from_response(
                        signal,
                        response,
                        &serial_number,
                        started,
                        adapter.ecu_id.as_deref(),
                    )
                    .map(|sample| vec![sample])
                },
            )
        })
    }

    fn disconnect(&mut self) {
        self.restore_adapter_settings();
        self.transport.restore_default_baud();
        self.transport.close();
        self.serial_number = None;
        self.device = None;
        self.supported_pids.clear();
        self.ecu_id = None;
        self.fast_tx_header = None;
        self.sx_group_mode = SxGroupMode::Full6PidProbe;
        self.non_can_resp_count = None;
        self.oem_no_r_hints.clear();
        self.started = None;
    }
}

fn physical_request_header(response_header: &str) -> Option<String> {
    if response_header.len() != 3 || !response_header.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let response_id = u16::from_str_radix(response_header, 16).ok()?;
    (0x7E8..=0x7EF)
        .contains(&response_id)
        .then(|| format!("{:03X}", response_id - 8))
}

fn group_signal_indices(signals: &[SignalDefinition]) -> Result<Vec<Vec<usize>>, String> {
    group_signal_indices_with_limit(signals, usize::MAX, 13)
}

fn group_signal_indices_with_limit(
    signals: &[SignalDefinition],
    max_pids: usize,
    max_response_bytes: usize,
) -> Result<Vec<Vec<usize>>, String> {
    if max_pids == 0 {
        return Err("STPX group requires at least one PID".into());
    }
    let mut order: Vec<_> = (0..signals.len()).collect();
    order.sort_by_key(|index| (mode01_pid_data_width(signals[*index].pid), *index));
    let mut seen_pids = HashSet::new();
    order.retain(|index| seen_pids.insert(signals[*index].pid));

    let mut groups = Vec::new();
    let mut group = Vec::new();
    let mut response_length = 1usize;
    for index in order {
        let width = mode01_pid_data_width(signals[index].pid).ok_or_else(|| {
            format!(
                "No data width is defined for PID {:02X}",
                signals[index].pid
            )
        })?;
        let addition = 1 + width;
        if !group.is_empty()
            && (group.len() >= max_pids || response_length + addition > max_response_bytes)
        {
            groups.push(std::mem::take(&mut group));
            response_length = 1;
        }
        if response_length + addition > max_response_bytes {
            return Err(format!(
                "PID {:02X} cannot fit in the read-only STPX response group",
                signals[index].pid
            ));
        }
        group.push(index);
        response_length += addition;
    }
    if !group.is_empty() {
        groups.push(group);
    }
    Ok(groups)
}

fn contains_response_pending(response: &str) -> bool {
    let compact = response
        .chars()
        .filter(|character| character.is_ascii_hexdigit())
        .map(|character| character.to_ascii_uppercase())
        .collect::<String>();
    compact.contains("7F0178")
}

fn isotp_frame_count(payload_length: usize) -> usize {
    if payload_length <= 7 {
        1
    } else {
        1 + (payload_length - 6).div_ceil(7)
    }
}

fn sample_from_response(
    signal: &SignalDefinition,
    response: &crate::obdlink_sx_protocol::Mode01Response,
    serial_number: &str,
    started: Instant,
    connected_ecu: Option<&str>,
) -> Result<Sample, LogNookError> {
    if let (Some(connected_ecu), Some(sample_ecu)) = (connected_ecu, response.ecu_id.as_deref())
        && connected_ecu != sample_ecu
    {
        return Err(LogNookError::new(
            "ECU identity changed during the SX session",
        ));
    }
    let elapsed_ns = started.elapsed().as_nanos().min(i64::MAX as u128) as i64;
    Ok(Sample {
        elapsed_ns,
        wall_time_unix_ns: now_unix_ns(),
        source_id: format!("obdlink-sx:{serial_number}"),
        ecu_id: response
            .ecu_id
            .clone()
            .or_else(|| connected_ecu.map(str::to_owned)),
        signal_id: signal.id.clone(),
        value: decode_signal(signal, response).map_err(LogNookError::signal)?,
        unit: signal.unit.clone(),
        quality: SampleQuality::Valid,
        origin: SampleOrigin::Live,
        raw_bytes: Some(response.raw_bytes.clone()),
    })
}

fn is_startup_frame(response: &str) -> bool {
    let mut lines = response
        .split(['\r', '\n'])
        .map(|line| line.trim().trim_matches('>').trim())
        .filter(|line| !line.is_empty());
    match lines.next() {
        None => true,
        Some(line) => line.starts_with("ELM327 v") && lines.next().is_none(),
    }
}

fn response_value(response: &str, command: &str) -> Result<String, LogNookError> {
    response
        .split(['\r', '\n'])
        .map(str::trim)
        .map(|line| line.trim_matches('>').trim())
        .find(|line| {
            !line.is_empty()
                && !line.eq_ignore_ascii_case(command)
                && !line.to_ascii_uppercase().starts_with("SEARCHING")
        })
        .map(str::to_owned)
        .ok_or_else(|| LogNookError::new(format!("OBDLink SX returned no value for {command}")))
}

fn now_unix_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .min(i64::MAX as u128) as i64
}

#[cfg(test)]
mod fast_logging_tests {
    use super::{ObdLinkSxAdapter, SxGroupMode};
    use crate::{HardwareAdapter, standard_obd_signals};
    use std::{
        io::{Cursor, Read, Write},
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    struct FixturePort {
        input: Cursor<Vec<u8>>,
        written: Arc<Mutex<Vec<u8>>>,
    }

    impl Read for FixturePort {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            self.input.read(buffer)
        }
    }

    impl Write for FixturePort {
        fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
            self.written.lock().unwrap().extend_from_slice(buffer);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn adapter_with_transcript(
        transcript: String,
        baud_negotiation: bool,
    ) -> (ObdLinkSxAdapter, Arc<Mutex<Vec<u8>>>) {
        let written = Arc::new(Mutex::new(Vec::new()));
        let port = FixturePort {
            input: Cursor::new(transcript.into_bytes()),
            written: written.clone(),
        };
        let adapter = if baud_negotiation {
            ObdLinkSxAdapter::with_port_and_baud_negotiation("COM4", Box::new(port))
        } else {
            ObdLinkSxAdapter::with_port("COM4", Box::new(port))
        };
        (adapter, written)
    }

    fn signals_with_pids(pids: &[u8]) -> Vec<crate::SignalDefinition> {
        standard_obd_signals()
            .into_iter()
            .filter(|signal| pids.contains(&signal.pid))
            .collect()
    }

    fn manual_can_adapter(
        transcript: String,
        signals: &[crate::SignalDefinition],
    ) -> (ObdLinkSxAdapter, Arc<Mutex<Vec<u8>>>) {
        let (mut adapter, written) = adapter_with_transcript(transcript, false);
        adapter.serial_number = Some("113011166292".into());
        adapter.supported_pids = signals.iter().map(|signal| signal.pid).collect();
        adapter.ecu_id = Some("7E8".into());
        adapter.fast_tx_header = Some("7E0".into());
        adapter.started = Some(Instant::now());
        adapter.open().unwrap();
        (adapter, written)
    }

    #[test]
    fn sx_uses_self_paced_sample_interval() {
        assert_eq!(
            ObdLinkSxAdapter::new("COM4").sample_interval(),
            Duration::ZERO
        );
    }

    #[test]
    fn sx_group_limit_packs_six_pids_and_computes_frame_counts() {
        let signals = signals_with_pids(&[0x0C, 0x05, 0x0F, 0x11, 0x0D, 0x0B]);
        let groups = super::group_signal_indices_with_limit(&signals, 6, usize::MAX).unwrap();

        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 6);
        assert_eq!(super::isotp_frame_count(14), 3);
        assert_eq!(super::isotp_frame_count(20), 3);
        assert_eq!(super::isotp_frame_count(21), 4);
    }

    #[test]
    fn sx_probe_steps_down_from_full6_to_compact_to_single_without_disconnect() {
        let signals = signals_with_pids(&[0x0C, 0x05, 0x0F, 0x11, 0x0D, 0x0B]);
        let transcript = concat!(
            "STPX H:7E0, D:01050F110D0B0C, R:3, T:250\r7E8 03 7F 01 12\r>",
            "STPX H:7E0, D:01050F110D0B, R:2, T:250\r7E8 03 7F 01 12\r>",
            "STPX H:7E0, D:010C, R:1, T:250\r7E8 04 41 0C 1A F8\r>",
            "STPX H:7E0, D:0105, R:1, T:250\r7E8 03 41 05 50\r>",
            "STPX H:7E0, D:010F, R:1, T:250\r7E8 03 41 0F 3C\r>",
            "STPX H:7E0, D:0111, R:1, T:250\r7E8 03 41 11 66\r>",
            "STPX H:7E0, D:010D, R:1, T:250\r7E8 03 41 0D 40\r>",
            "STPX H:7E0, D:010B, R:1, T:250\r7E8 03 41 0B 64\r>",
            "STPX H:7E0, D:010C, R:1, T:250\r7E8 04 41 0C 1A F8\r>",
        )
        .to_string();
        let (mut adapter, written) = manual_can_adapter(transcript, &signals);

        assert!(adapter.read_samples(&signals).unwrap().is_empty());
        assert_eq!(adapter.sx_group_mode, SxGroupMode::Compact13Byte);
        assert!(adapter.started.is_some());

        let samples = adapter.read_samples(&signals).unwrap();
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].signal_id, "engine_rpm");
        assert_eq!(samples[0].value, 1726.0);
        assert_eq!(adapter.sx_group_mode, SxGroupMode::SinglePid);

        let samples = adapter.read_samples(&signals).unwrap();
        assert_eq!(samples.len(), 6);
        assert_eq!(adapter.sx_group_mode, SxGroupMode::SinglePid);
        assert!(adapter.started.is_some());
        assert_eq!(
            String::from_utf8(written.lock().unwrap().clone()).unwrap(),
            concat!(
                "STPX H:7E0, D:01050F110D0B0C, R:3, T:250\r",
                "STPX H:7E0, D:01050F110D0B, R:2, T:250\r",
                "STPX H:7E0, D:010C, R:1, T:250\r",
                "STPX H:7E0, D:0105, R:1, T:250\r",
                "STPX H:7E0, D:010F, R:1, T:250\r",
                "STPX H:7E0, D:0111, R:1, T:250\r",
                "STPX H:7E0, D:010D, R:1, T:250\r",
                "STPX H:7E0, D:010B, R:1, T:250\r",
                "STPX H:7E0, D:010C, R:1, T:250\r",
            )
        );
    }

    #[test]
    fn sx_response_pending_retries_once_without_frame_count_limit() {
        let signals = signals_with_pids(&[0x0C, 0x05]);
        let transcript = concat!(
            "STPX H:7E0, D:01050C, R:1, T:250\r7E8 03 7F 01 78\r>",
            "STPX H:7E0, D:01050C, T:250\r7E8 06 41 0C 1A F8 05 50\r>",
        )
        .to_string();
        let (mut adapter, written) = manual_can_adapter(transcript, &signals);

        let samples = adapter.read_samples(&signals).unwrap();

        assert_eq!(samples.len(), 2);
        assert!(samples.iter().any(|sample| sample.signal_id == "engine_rpm" && sample.value == 1726.0));
        assert!(samples.iter().any(|sample| sample.signal_id == "coolant_temp" && sample.value == 40.0));
        assert_eq!(
            &*written.lock().unwrap(),
            b"STPX H:7E0, D:01050C, R:1, T:250\rSTPX H:7E0, D:01050C, T:250\r"
        );
    }

    #[test]
    fn sx_non_can_suffix_probe_is_cached_for_subsequent_reads() {
        let signals = signals_with_pids(&[0x0C]);
        let transcript = concat!(
            "010C1\r7E8 04 41 0C 1A F8\r>",
            "010C1\r7E8 04 41 0C 1A F8\r>",
        )
        .to_string();
        let (mut adapter, written) = adapter_with_transcript(transcript, false);
        adapter.serial_number = Some("113011166292".into());
        adapter.supported_pids = vec![0x0C];
        adapter.ecu_id = Some("7E8".into());
        adapter.started = Some(Instant::now());
        adapter.open().unwrap();

        assert_eq!(adapter.read_samples(&signals).unwrap().len(), 1);
        assert_eq!(adapter.read_samples(&signals).unwrap().len(), 1);

        assert_eq!(adapter.non_can_resp_count, Some(true));
        assert_eq!(&*written.lock().unwrap(), b"010C1\r010C1\r");
    }

    #[test]
    fn sx_non_can_suffix_rejection_falls_back_to_unsuffixed_reads() {
        let signals = signals_with_pids(&[0x0C]);
        let transcript = concat!(
            "010C1\r7E8 03 7F 01 12\r>",
            "010C\r7E8 04 41 0C 1A F8\r>",
            "010C\r7E8 04 41 0C 1A F8\r>",
        )
        .to_string();
        let (mut adapter, written) = adapter_with_transcript(transcript, false);
        adapter.serial_number = Some("113011166292".into());
        adapter.supported_pids = vec![0x0C];
        adapter.ecu_id = Some("7E8".into());
        adapter.started = Some(Instant::now());
        adapter.open().unwrap();

        assert_eq!(adapter.read_samples(&signals).unwrap().len(), 1);
        assert_eq!(adapter.read_samples(&signals).unwrap().len(), 1);

        assert_eq!(adapter.non_can_resp_count, Some(false));
        assert_eq!(&*written.lock().unwrap(), b"010C1\r010C\r010C\r");
    }

    #[test]
    fn sx_stsbr_negotiation_switches_baud_and_disconnect_restores_default() {
        let transcript = format!(
            "{}STSBR 1000000\rOK\r\r>STI\rSTN1130 v5.10.1\r\r>{}{}STPRS\rISO 9141-2 [AT]\r\r>STSBR 115200\rOK\r\r>",
            include_str!("../tests/fixtures/obdlink_sx/physical_ford_identity.txt"),
            include_str!("../tests/fixtures/obdlink_sx/physical_ford_supported.txt"),
            include_str!("../tests/fixtures/obdlink_sx/mode01_supported_20.txt"),
        );
        let (mut adapter, written) = adapter_with_transcript(transcript, true);

        let capabilities = adapter.connect().unwrap();
        assert_eq!(capabilities.device.stable_id, "113011166292");
        adapter.disconnect();

        assert_eq!(
            &*written.lock().unwrap(),
            b"STI\rSTDI\rSTSN\rSTSBR 1000000\rSTI\r0100\r0120\rSTPRS\rSTSBR 115200\r"
        );
    }
}
