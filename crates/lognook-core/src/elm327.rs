use crate::{
    BluetoothByteStream, ConnectionCapabilities, DeviceDescriptor, HardwareAdapter, LogNookError,
    OemCandidateOutcome, OemCandidateTryResult, OemCandidateTrySpec, RawAdapterCommand,
    RawAdapterCommandResult, Sample,
    SampleOrigin, SampleQuality, SignalDefinition,
    adapter::{collect_samples_independently, oem_multi_did_result},
    bluetooth_spp::connect_bluetooth_spp,
    build_oem_candidate_command,
    communication_trace::{
        CommunicationDirection, CommunicationSink, CommunicationTraceEvent, bytes_to_hex,
    },
    decode_oem_candidate_response,
    obdlink_sx_protocol::{
        Mode01Response, Mode01ResponseError, decode_signal, mode01_pid_data_width,
        parse_isotp_messages, parse_mode01_responses, parse_supported_pids,
    },
    simulator::standard_obd_signals_ref,
    standard_obd_signals,
};
use crate::{
    DiagnosticSink,
    diagnostics::{diagnostic_stage, noop_diagnostic_sink},
};
use std::{
    collections::HashSet,
    io::{ErrorKind, Read, Write},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const ELM_RESPONSE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_ELM_RESPONSE_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MultiPidSupport {
    Unknown,
    Supported,
    Unsupported,
}

pub struct Elm327Adapter {
    address: String,
    stream: Option<Box<dyn BluetoothByteStream>>,
    firmware: Option<String>,
    supported_pids: Vec<u8>,
    ecu_id: Option<String>,
    started: Option<Instant>,
    diagnostic_sink: DiagnosticSink,
    communication_sink: Option<CommunicationSink>,
    physical_route: Option<(String, String)>,
    active_tx_header: Option<String>,
    active_rx_filter: Option<String>,
    can_11_500: bool,
    supports_resp_count: bool,
    oem_no_resp_count_routes: HashSet<(String, String)>,
    multi_pid_support: MultiPidSupport,
}

impl Elm327Adapter {
    pub fn new(address: impl Into<String>) -> Self {
        Self {
            address: address.into(),
            stream: None,
            firmware: None,
            supported_pids: Vec::new(),
            ecu_id: None,
            started: None,
            diagnostic_sink: noop_diagnostic_sink(),
            communication_sink: None,
            physical_route: None,
            active_tx_header: None,
            active_rx_filter: None,
            can_11_500: false,
            supports_resp_count: false,
            oem_no_resp_count_routes: HashSet::new(),
            multi_pid_support: MultiPidSupport::Unknown,
        }
    }

    #[cfg(test)]
    fn with_stream(address: impl Into<String>, stream: Box<dyn BluetoothByteStream>) -> Self {
        let mut adapter = Self::new(address);
        adapter.stream = Some(stream);
        adapter
    }

    fn open(&mut self) -> Result<(), LogNookError> {
        if self.stream.is_none() {
            self.stream = Some(connect_bluetooth_spp(&self.address)?);
        }
        Ok(())
    }

    fn command(&mut self, command: &str) -> Result<String, LogNookError> {
        if !is_allowed_command(command) {
            return Err(LogNookError::new(
                "ELM command is outside the read-only allowlist",
            ));
        }
        self.exchange(command)
    }

    fn exchange(&mut self, command: &str) -> Result<String, LogNookError> {
        let started = Instant::now();
        let communication_sink = self.communication_sink.clone();
        let trace_adapter_id = format!("elm327:{}", self.address);
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| LogNookError::new("ELM327 Bluetooth connection is closed"))?;
        let mut request = command.as_bytes().to_vec();
        request.push(b'\r');
        let write_result = stream
            .write_all(&request)
            .and_then(|()| stream.flush())
            .map_err(|error| LogNookError::new(format!("Could not send ELM command: {error}")));
        record_elm_trace(
            communication_sink.as_ref(),
            &trace_adapter_id,
            CommunicationDirection::Tx,
            Some(&request),
            started,
            if write_result.is_ok() {
                "sent"
            } else {
                "write_error"
            },
            write_result
                .as_ref()
                .err()
                .map(ToString::to_string)
                .as_deref(),
        );
        write_result?;

        let deadline = Instant::now() + ELM_RESPONSE_TIMEOUT;
        let mut response = Vec::new();
        let mut chunk = [0_u8; 128];
        loop {
            let read = stream.read(&mut chunk);
            match read {
                Ok(0) => {
                    let detail = "Bluetooth stream closed before the ELM prompt";
                    record_elm_trace(
                        communication_sink.as_ref(),
                        &trace_adapter_id,
                        CommunicationDirection::Rx,
                        (!response.is_empty()).then_some(response.as_slice()),
                        started,
                        "disconnected",
                        response.is_empty().then_some(detail),
                    );
                    return Err(LogNookError::new(
                        "ELM327 Bluetooth link closed before the > prompt",
                    ));
                }
                Ok(count) => {
                    let end = chunk[..count].iter().position(|byte| *byte == b'>');
                    let accepted = end.map_or(count, |end| end + 1);
                    if response.len() + accepted > MAX_ELM_RESPONSE_BYTES {
                        record_elm_trace(
                            communication_sink.as_ref(),
                            &trace_adapter_id,
                            CommunicationDirection::Rx,
                            Some(&response),
                            started,
                            "oversized_response",
                            Some("Response exceeded the 4096-byte trace limit"),
                        );
                        return Err(LogNookError::new(
                            "ELM327 response exceeded the 4096-byte limit",
                        ));
                    }
                    response.extend_from_slice(&chunk[..accepted]);
                    if end.is_some() {
                        record_elm_trace(
                            communication_sink.as_ref(),
                            &trace_adapter_id,
                            CommunicationDirection::Rx,
                            Some(&response),
                            started,
                            "response",
                            None,
                        );
                        return Ok(String::from_utf8_lossy(&response).replace('\0', ""));
                    }
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
                {
                    if Instant::now() >= deadline {
                        let error = LogNookError::transient(format!(
                            "Timed out waiting for the ELM327 > prompt after {command}"
                        ));
                        let unavailable = format!("Bluetooth response bytes unavailable: {error}");
                        record_elm_trace(
                            communication_sink.as_ref(),
                            &trace_adapter_id,
                            CommunicationDirection::Rx,
                            (!response.is_empty()).then_some(response.as_slice()),
                            started,
                            "timeout",
                            response.is_empty().then_some(unavailable.as_str()),
                        );
                        return Err(error);
                    }
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    let detail = format!("Bluetooth response read failed: {error}");
                    record_elm_trace(
                        communication_sink.as_ref(),
                        &trace_adapter_id,
                        CommunicationDirection::Rx,
                        Some(&response),
                        started,
                        "read_error",
                        Some(&detail),
                    );
                    return Err(LogNookError::new(format!(
                        "ELM327 Bluetooth read failed: {error}"
                    )));
                }
            }
            if response.len() >= MAX_ELM_RESPONSE_BYTES {
                record_elm_trace(
                    communication_sink.as_ref(),
                    &trace_adapter_id,
                    CommunicationDirection::Rx,
                    Some(&response),
                    started,
                    "oversized_response",
                    Some("Response exceeded the 4096-byte trace limit"),
                );
                return Err(LogNookError::new(
                    "ELM327 response exceeded the 4096-byte limit",
                ));
            }
        }
    }

    fn write_tx_header(&mut self, header: &str) -> Result<(), LogNookError> {
        if header.len() != 3
            || !header.bytes().all(|byte| byte.is_ascii_hexdigit())
            || !u16::from_str_radix(header, 16).is_ok_and(|header| header <= 0x7FF)
        {
            return Err(LogNookError::new(
                "Invalid source-backed ELM CAN request header",
            ));
        }
        let header = header.to_ascii_uppercase();
        if self.active_tx_header.as_deref() == Some(header.as_str()) {
            return Ok(());
        }
        let command = format!("ATSH{header}");
        let response = self.command(&command)?;
        if !elm_response_value(&response, &command)?.eq_ignore_ascii_case("OK") {
            self.active_tx_header = None;
            return Err(LogNookError::new(
                "ELM327 rejected the source-backed CAN header",
            ));
        }
        self.active_tx_header = Some(header);
        Ok(())
    }

    fn write_rx_filter(&mut self, filter: &str) -> Result<(), LogNookError> {
        if filter.len() != 3
            || !filter.bytes().all(|byte| byte.is_ascii_hexdigit())
            || !u16::from_str_radix(filter, 16).is_ok_and(|filter| filter <= 0x7FF)
        {
            return Err(LogNookError::new("Invalid ELM CAN response filter"));
        }
        let filter = filter.to_ascii_uppercase();
        if self.active_rx_filter.as_deref() == Some(filter.as_str()) {
            return Ok(());
        }
        let command = format!("ATCRA{filter}");
        let response = self.exchange(&command)?;
        if !elm_response_value(&response, &command)?.eq_ignore_ascii_case("OK") {
            self.active_rx_filter = None;
            return Err(LogNookError::new("ELM327 rejected the CAN response filter"));
        }
        self.active_rx_filter = Some(filter);
        Ok(())
    }

    fn clear_rx_filter(&mut self) -> Result<(), LogNookError> {
        let response = self.command("ATCRA")?;
        if !elm_response_value(&response, "ATCRA")?.eq_ignore_ascii_case("OK") {
            self.active_rx_filter = None;
            return Err(LogNookError::new(
                "ELM327 rejected clearing the CAN response filter",
            ));
        }
        self.active_rx_filter = None;
        Ok(())
    }

    fn set_candidate_header(&mut self, header: &str) -> Result<(), LogNookError> {
        self.write_tx_header(header)
    }

    fn configure_fast_can_route(&mut self) {
        let Some(ecu) = self.ecu_id.clone() else {
            return;
        };
        let Ok(ecu_value) = u16::from_str_radix(&ecu, 16) else {
            return;
        };
        if !(0x7E8..=0x7EF).contains(&ecu_value) {
            return;
        }
        let protocol = match self.command("ATDPN") {
            Ok(response) => elm_response_value(&response, "ATDPN")
                .unwrap_or_default()
                .trim()
                .to_ascii_uppercase(),
            Err(_) => return,
        };
        if protocol != "6" && protocol != "A6" {
            return;
        }
        self.can_11_500 = true;
        let _ = self.command("ATAT2");
        let response_header = format!("{ecu_value:03X}");
        let request_header = format!("{:03X}", ecu_value - 8);
        let route_ok = self.write_tx_header(&request_header).is_ok()
            && self.write_rx_filter(&response_header).is_ok();
        if route_ok {
            self.physical_route = Some((request_header, response_header));
        } else {
            self.physical_route = None;
            let _ = self.clear_rx_filter();
            let _ = self.write_tx_header("7DF");
        }
        if let Ok(response) = self.command("01001")
            && parse_mode01_responses(&response, 0x01, 0x00).is_ok()
        {
            self.supports_resp_count = true;
        }
    }

    fn ensure_mode01_route(&mut self) {
        if let Some((request_header, response_header)) = self.physical_route.clone() {
            let mut ok = true;
            if self.active_tx_header.as_deref() != Some(request_header.as_str()) {
                ok = self.write_tx_header(&request_header).is_ok();
            }
            if ok && self.active_rx_filter.as_deref() != Some(response_header.as_str()) {
                ok = self.write_rx_filter(&response_header).is_ok();
            }
            if ok {
                return;
            }
            self.physical_route = None;
            self.multi_pid_support = MultiPidSupport::Unsupported;
        }
        if self.active_rx_filter.is_some() {
            let _ = self.clear_rx_filter();
        }
        if self.active_tx_header.as_deref() != Some("7DF") {
            let _ = self.write_tx_header("7DF");
        }
    }

    fn read_samples_multi_pid(
        &mut self,
        signals: &[SignalDefinition],
        groups: &[Vec<u8>],
        first_group_results: Option<Vec<(u8, Result<Mode01Response, (String, bool)>)>>,
        started: Instant,
    ) -> Result<Vec<Sample>, LogNookError> {
        let mut first_group_results = first_group_results;
        let mut outcomes: Vec<(u8, Result<Mode01Response, (String, bool)>)> = Vec::new();
        for (index, group) in groups.iter().enumerate() {
            let group_results = if index == 0 {
                match first_group_results.take() {
                    Some(results) => results,
                    None => {
                        let command = mode01_request(group, self.supports_resp_count);
                        let response_text = self.command(&command)?;
                        parse_mode01_group(&response_text, group)
                    }
                }
            } else {
                let command = mode01_request(group, self.supports_resp_count);
                let response_text = self.command(&command)?;
                parse_mode01_group(&response_text, group)
            };
            outcomes.extend(group_results);
        }
        let mut samples = Vec::new();
        for signal in signals {
            let outcome = outcomes
                .iter()
                .find(|(pid, _)| *pid == signal.pid)
                .map(|(_, outcome)| outcome.clone())
                .ok_or_else(|| {
                    LogNookError::new(format!(
                        "ELM327 did not return Mode 01 PID {:02X}",
                        signal.pid
                    ))
                })?;
            let result = self.stage(
                "acquisition",
                "pid_read",
                vec![signal.id.clone()],
                |adapter| match outcome {
                    Ok(response) => sample_from_response(
                        signal,
                        &response,
                        &adapter.address,
                        started,
                        adapter.ecu_id.as_deref(),
                    )
                    .map(|sample| vec![sample]),
                    Err((message, transient)) => Err(if transient {
                        LogNookError::transient_signal(message)
                    } else {
                        LogNookError::signal(message)
                    }),
                },
            );
            match result {
                Ok(mut group_samples) => samples.append(&mut group_samples),
                Err(error) if error.is_signal() => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(samples)
    }

    fn read_source_candidate(
        &mut self,
        spec: &OemCandidateTrySpec,
    ) -> Result<(String, String), LogNookError> {
        build_oem_candidate_command(spec)?;
        let base_command = format!(
            "{}{}",
            spec.candidate.service.to_ascii_uppercase(),
            spec.candidate.identifier.to_ascii_uppercase()
        );
        let route_key = (
            spec.candidate.request_header.to_ascii_uppercase(),
            spec.candidate.response_header.to_ascii_uppercase(),
        );
        let single_frame = expected_oem_response_bytes(spec).is_some_and(|bytes| bytes <= 7);
        let use_suffix = self.supports_resp_count
            && single_frame
            && !self.oem_no_resp_count_routes.contains(&route_key);
        if !use_suffix {
            let response = self.exchange(&base_command)?;
            return Ok((base_command, response));
        }
        let suffix_command = format!("{base_command}1");
        let response = self.exchange(&suffix_command)?;
        if !elm_oem_response_needs_plain_retry(spec, &response) {
            return Ok((suffix_command, response));
        }
        self.oem_no_resp_count_routes.insert(route_key);
        let response = self.exchange(&base_command)?;
        Ok((base_command, response))
    }

    fn identify(&mut self) -> Result<DeviceDescriptor, LogNookError> {
        let response = self.command("ATI")?;
        let firmware = elm_response_value(&response, "ATI")?;
        if !firmware.to_ascii_uppercase().contains("ELM327") {
            return Err(LogNookError::new(format!(
                "Bluetooth device did not identify as ELM327-compatible ({firmware})"
            )));
        }
        self.firmware = Some(firmware.clone());
        let address = crate::parse_bluetooth_address(&self.address)?;
        Ok(DeviceDescriptor {
            stable_id: format!("bt-elm327-{}", crate::format_bluetooth_address(address)),
            hardware_family: "ELM327 Bluetooth SPP".into(),
            firmware: Some(firmware),
            path: Some(crate::format_bluetooth_address(address)),
        })
    }

    fn configure(&mut self) -> Result<(), LogNookError> {
        for command in ["ATE0", "ATL0", "ATS1", "ATH1", "ATSP0"] {
            let response = self.command(command)?;
            if !elm_response_value(&response, command)?.eq_ignore_ascii_case("OK") {
                return Err(LogNookError::new(format!(
                    "ELM327 rejected adapter setup command {command}"
                )));
            }
        }
        Ok(())
    }

    fn discover_supported_pids(&mut self) -> Result<(), LogNookError> {
        let mut start = 0;
        loop {
            let response = self.command(&format!("01{start:02X}"))?;
            let range = parse_supported_pids(&response, start).map_err(LogNookError::new)?;
            if let (Some(previous), Some(current)) = (&self.ecu_id, &range.ecu_id)
                && previous != current
            {
                return Err(LogNookError::new(
                    "ECU identity changed during ELM supported-PID discovery",
                ));
            }
            if self.ecu_id.is_none() {
                self.ecu_id = range.ecu_id.clone();
            }
            self.supported_pids.extend(range.pids);
            if !range.has_more || start == 0xE0 {
                break;
            }
            start += 0x20;
        }
        self.supported_pids.sort_unstable();
        self.supported_pids.dedup();
        if !standard_obd_signals()
            .iter()
            .any(|signal| self.supported_pids.contains(&signal.pid))
        {
            return Err(LogNookError::new(
                "ECU reports no supported LogNook Mode 01 signals",
            ));
        }
        Ok(())
    }

    fn stage<T>(
        &mut self,
        operation: &str,
        stage: &str,
        signals: Vec<String>,
        action: impl FnOnce(&mut Self) -> Result<T, LogNookError>,
    ) -> Result<T, LogNookError> {
        let sink = self.diagnostic_sink.clone();
        let id = crate::parse_bluetooth_address(&self.address)
            .ok()
            .map(|address| format!("bt-elm327-{}", crate::format_bluetooth_address(address)));
        diagnostic_stage(&sink, id, operation, stage, signals, || action(self))
    }

    fn identify_inner(&mut self) -> Result<DeviceDescriptor, LogNookError> {
        self.stage("identify", "transport_open", vec![], Self::open)?;
        self.stage("identify", "adapter_identity", vec![], Self::identify)
    }

    fn connect_inner(&mut self) -> Result<ConnectionCapabilities, LogNookError> {
        self.stage("connect", "transport_open", vec![], Self::open)?;
        let device = self.stage("connect", "adapter_identity", vec![], Self::identify)?;
        self.stage("connect", "protocol_setup", vec![], Self::configure)?;
        self.stage(
            "connect",
            "supported_pid_discovery",
            vec![],
            Self::discover_supported_pids,
        )?;
        self.configure_fast_can_route();
        self.started = Some(Instant::now());
        let supported_signals = standard_obd_signals()
            .into_iter()
            .filter(|signal| self.supported_pids.contains(&signal.pid))
            .collect();
        Ok(ConnectionCapabilities {
            device,
            protocol: "SAE J1979 Mode 01 via ELM327".into(),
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
}

impl HardwareAdapter for Elm327Adapter {
    fn set_diagnostic_sink(&mut self, sink: DiagnosticSink) {
        self.diagnostic_sink = sink;
    }

    fn set_communication_sink(&mut self, sink: CommunicationSink) {
        self.communication_sink = Some(sink);
    }

    fn validate_oem_candidate_poll(&self, spec: &OemCandidateTrySpec) -> Result<(), LogNookError> {
        build_oem_candidate_command(spec).map(|_| ())
    }

    fn execute_oem_multi_did_group(
        &mut self,
        specs: &[OemCandidateTrySpec],
    ) -> Result<Vec<OemCandidateTryResult>, LogNookError> {
        if self.started.is_none() {
            return Err(LogNookError::new("ELM327 adapter is not connected"));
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
                    return Err(LogNookError::new("ELM327 adapter is not connected"));
                }
                build_oem_candidate_command(&spec)?;
                // Keep the OEM header active until a Mode 01 read or disconnect restores the route.
                self.read_connected_candidate(&spec)
                    .map(crate::ResearchTestResult::OemCandidate)
            }
            crate::ResearchTestRequest::A30ReadTest(_) => Err(LogNookError::new(
                "ELM327 does not support A30 captured read tests",
            )),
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
        let response = self.exchange(&command)?;
        Ok(RawAdapterCommandResult {
            command,
            response,
            duration_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        })
    }

    fn connect(&mut self) -> Result<ConnectionCapabilities, LogNookError> {
        if self.started.is_some() {
            return Err(LogNookError::new("ELM327 adapter is already connected"));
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
            .ok_or_else(|| LogNookError::new("ELM327 adapter is not connected"))?;
        let catalog = standard_obd_signals_ref();
        for signal in signals {
            if !catalog.contains(signal) || !self.supported_pids.contains(&signal.pid) {
                return Err(LogNookError::new(format!(
                    "Unsupported read-only Mode 01 signal: {}",
                    signal.id
                )));
            }
        }

        self.ensure_mode01_route();
        let mut unique_pids = Vec::new();
        for signal in signals {
            if !unique_pids.contains(&signal.pid) {
                unique_pids.push(signal.pid);
            }
        }
        if self.can_11_500 && unique_pids.len() >= 2 {
            let groups = mode01_groups(&unique_pids);
            if groups.first().is_some_and(|group| group.len() >= 2) {
                let mut first_group_results = None;
                if self.multi_pid_support == MultiPidSupport::Unknown {
                    let command = mode01_request(&groups[0], self.supports_resp_count);
                    let probe = match self.command(&command) {
                        Ok(response_text) => {
                            let parsed = parse_mode01_group(&response_text, &groups[0]);
                            if parsed.iter().all(|(_, outcome)| outcome.is_ok()) {
                                Some(parsed)
                            } else {
                                None
                            }
                        }
                        Err(_) => None,
                    };
                    if probe.is_some() {
                        self.multi_pid_support = MultiPidSupport::Supported;
                        first_group_results = probe;
                    } else {
                        self.multi_pid_support = MultiPidSupport::Unsupported;
                    }
                }
                if self.multi_pid_support == MultiPidSupport::Supported {
                    return self.read_samples_multi_pid(
                        signals,
                        &groups,
                        first_group_results,
                        started,
                    );
                }
            }
        }
        collect_samples_independently(signals, |signal| {
            self.stage(
                "acquisition",
                "pid_read",
                vec![signal.id.clone()],
                |adapter| {
                    let command = mode01_request(&[signal.pid], adapter.supports_resp_count);
                    let response_text = adapter.command(&command)?;
                    let mut responses = parse_mode01_responses(&response_text, 0x01, signal.pid)
                        .map_err(elm_response_error)?;
                    if responses.len() != 1 {
                        return Err(LogNookError::signal(
                            "Multiple ECU responders are not supported by this ELM adapter",
                        ));
                    }
                    let response = responses.pop().expect("one response was checked");
                    sample_from_response(
                        signal,
                        &response,
                        &adapter.address,
                        started,
                        adapter.ecu_id.as_deref(),
                    )
                    .map(|sample| vec![sample])
                },
            )
        })
    }

    fn disconnect(&mut self) {
        if self.stream.is_some() {
            if self.active_rx_filter.is_some() {
                let _ = self.command("ATCRA");
            }
            let restore_header = match self.active_tx_header.as_deref() {
                Some(header) => header != "7DF",
                None => self.physical_route.is_some(),
            };
            if restore_header {
                let _ = self.command("ATSH7DF");
            }
        }
        self.stream = None;
        self.firmware = None;
        self.supported_pids.clear();
        self.ecu_id = None;
        self.started = None;
        self.physical_route = None;
        self.active_tx_header = None;
        self.active_rx_filter = None;
        self.can_11_500 = false;
        self.supports_resp_count = false;
        self.oem_no_resp_count_routes.clear();
        self.multi_pid_support = MultiPidSupport::Unknown;
    }
}

pub fn identify_elm327(address: impl Into<String>) -> Result<DeviceDescriptor, LogNookError> {
    identify_elm327_with_diagnostics(address, noop_diagnostic_sink())
}

pub fn identify_elm327_with_diagnostics(
    address: impl Into<String>,
    sink: DiagnosticSink,
) -> Result<DeviceDescriptor, LogNookError> {
    identify_elm327_with_sinks(address, sink, None)
}

pub fn identify_elm327_with_sinks(
    address: impl Into<String>,
    sink: DiagnosticSink,
    communication_sink: Option<CommunicationSink>,
) -> Result<DeviceDescriptor, LogNookError> {
    let mut adapter = Elm327Adapter::new(address);
    adapter.set_diagnostic_sink(sink);
    if let Some(communication_sink) = communication_sink {
        adapter.set_communication_sink(communication_sink);
    }
    let result = adapter.identify_inner();
    adapter.disconnect();
    result
}

pub fn try_elm_oem_candidate(
    address: impl Into<String>,
    spec: &OemCandidateTrySpec,
) -> Result<OemCandidateTryResult, LogNookError> {
    build_oem_candidate_command(spec)?;
    let address = address.into();
    let stream = connect_bluetooth_spp(&address)?;
    run_elm_oem_candidate_with_stream(address, stream, spec)
}

fn run_elm_oem_candidate_with_stream(
    address: String,
    stream: Box<dyn BluetoothByteStream>,
    spec: &OemCandidateTrySpec,
) -> Result<OemCandidateTryResult, LogNookError> {
    let mut adapter = Elm327Adapter::new(address);
    adapter.stream = Some(stream);
    adapter.identify()?;
    adapter.configure()?;
    let result = adapter.read_connected_candidate(spec);
    adapter.disconnect();
    result
}

impl Elm327Adapter {
    fn read_vehicle_diagnostic(
        &mut self,
        query: crate::DiagnosticQueryRequest,
    ) -> Result<crate::DiagnosticReport, LogNookError> {
        if self.started.is_none() {
            return Err(LogNookError::new("ELM327 adapter is not connected"));
        }
        query.validate().map_err(LogNookError::new)?;
        self.set_candidate_header("7DF")?;
        let address =
            crate::format_bluetooth_address(crate::parse_bluetooth_address(&self.address)?);
        let adapter = DeviceDescriptor {
            stable_id: format!("bt-elm327-{address}"),
            hardware_family: "ELM327 Bluetooth SPP".into(),
            firmware: self.firmware.clone(),
            path: Some(address),
        };
        let started_at_unix_ms = crate::vehicle_diagnostics::now_unix_ms();
        let adapter_started_at_unix_ms = started_at_unix_ms;
        let request_started = Instant::now();
        let command = query
            .payload
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>();
        let exact_adapter_command = format!("ATSH7DF;{command}");
        let mut reads = match self.exchange(&command) {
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
        let route_restore_error = self
            .set_candidate_header("7DF")
            .err()
            .map(|error| error.to_string());
        if let Some(error) = route_restore_error.as_ref() {
            for read in &mut reads {
                read.detail.get_or_insert_with(|| {
                    format!("Could not restore functional CAN route: {error}")
                });
            }
        }
        Ok(crate::DiagnosticReport {
            report_id: None,
            connection_generation: None,
            vehicle_context: None,
            adapter,
            protocol: "ISO 15765-4 (CAN 11/500) via ELM327 SPP".into(),
            started_at_unix_ms,
            operation_kind: crate::DiagnosticReportKind::Snapshot,
            request: crate::DiagnosticRequest::default(),
            reads,
            route_restore_error,
            evidence_saved: false,
            evidence_save_error: None,
        })
    }

    fn read_connected_candidate(
        &mut self,
        spec: &OemCandidateTrySpec,
    ) -> Result<OemCandidateTryResult, LogNookError> {
        build_oem_candidate_command(spec)?;
        let device = DeviceDescriptor {
            stable_id: format!(
                "bt-elm327-{}",
                crate::format_bluetooth_address(crate::parse_bluetooth_address(&self.address)?)
            ),
            hardware_family: "ELM327 Bluetooth SPP".into(),
            firmware: self.firmware.clone(),
            path: Some(crate::format_bluetooth_address(
                crate::parse_bluetooth_address(&self.address)?,
            )),
        };
        self.set_candidate_header(&spec.candidate.request_header)?;
        if self.physical_route.is_some() {
            self.write_rx_filter(&spec.candidate.response_header)?;
        }

        let started_at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let request_started = Instant::now();
        let response = self.read_source_candidate(spec);
        let latency_ms = request_started.elapsed().as_millis() as u64;
        let fallback_command = format!(
            "{}{}",
            spec.candidate.service.to_ascii_uppercase(),
            spec.candidate.identifier.to_ascii_uppercase(),
        );
        let (raw_response, decoded, request_command) = match response {
            Ok((command, raw)) => {
                let decoded = decode_oem_candidate_response(spec, &raw);
                (raw, decoded, command)
            }
            Err(error) => {
                let mut decoded = decode_oem_candidate_response(spec, "");
                decoded.error = Some(error.to_string());
                (String::new(), decoded, fallback_command)
            }
        };
        let exact_adapter_command = format!(
            "ATSH{}\r{request_command}\r",
            spec.candidate.request_header.to_ascii_uppercase(),
        );
        Ok(OemCandidateTryResult {
            candidate_id: spec.candidate.candidate_id.clone(),
            exact_adapter_command,
            adapter: device,
            protocol: "ISO 15765-4 (CAN 11/500) via ELM327 SPP".into(),
            started_at_unix_ms,
            latency_ms,
            outcome: decoded.outcome,
            raw_response,
            responder_header: decoded.responder_header,
            response_payload: decoded.payload,
            negative_response_code: decoded.negative_response_code,
            decoded_value: decoded.decoded_value,
            decode_error: decoded.decode_error,
            error: decoded.error,
            evidence_saved: false,
            evidence_save_error: None,
        })
    }

    fn read_multi_did_group(
        &mut self,
        specs: &[OemCandidateTrySpec],
    ) -> Result<Vec<OemCandidateTryResult>, LogNookError> {
        let first = specs
            .first()
            .ok_or_else(|| LogNookError::new("Mode 22 multi-DID group is empty"))?;
        for spec in specs {
            build_oem_candidate_command(spec)?;
        }
        let expected = crate::oem_catalog::mode22_batch_expected(specs).map_err(LogNookError::new)?;
        let device = DeviceDescriptor {
            stable_id: format!(
                "bt-elm327-{}",
                crate::format_bluetooth_address(crate::parse_bluetooth_address(&self.address)?)
            ),
            hardware_family: "ELM327 Bluetooth SPP".into(),
            firmware: self.firmware.clone(),
            path: Some(crate::format_bluetooth_address(
                crate::parse_bluetooth_address(&self.address)?,
            )),
        };
        self.set_candidate_header(&first.candidate.request_header)?;
        if self.physical_route.is_some() {
            self.write_rx_filter(&first.candidate.response_header)?;
        }
        let data = expected
            .iter()
            .map(|(did, _)| format!("{did:04X}"))
            .collect::<String>();
        let command = format!("22{data}");
        let started_at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let request_started = Instant::now();
        let raw_response = self.exchange(&command)?;
        let latency_ms = request_started.elapsed().as_millis() as u64;
        let (responder, payload) = match parse_multi_did_payload(&raw_response, first) {
            Ok(Some(response)) => response,
            Ok(None) => {
                return Err(LogNookError::new(
                    "ELM327 returned no ISO-TP response for the Mode 22 multi-DID request",
                ));
            }
            Err(error) => {
                return Err(LogNookError::signal(format!(
                    "Mode 22 multi-DID unpack failed: {error}"
                )));
            }
        };
        let template = OemCandidateTryResult {
            candidate_id: first.candidate.candidate_id.clone(),
            exact_adapter_command: format!(
                "ATSH{}\r{command}\r",
                first.candidate.request_header.to_ascii_uppercase()
            ),
            adapter: device,
            protocol: "ISO 15765-4 (CAN 11/500) via ELM327 SPP".into(),
            started_at_unix_ms,
            latency_ms,
            outcome: OemCandidateOutcome::NoResponse,
            raw_response,
            responder_header: None,
            response_payload: Vec::new(),
            negative_response_code: None,
            decoded_value: None,
            decode_error: None,
            error: None,
            evidence_saved: false,
            evidence_save_error: None,
        };
        if payload.len() == 3 && payload[0] == 0x7F && payload[1] == 0x22 {
            return Ok(specs
                .iter()
                .map(|spec| {
                    oem_multi_did_result(spec, &template, Some(&responder), &payload)
                })
                .collect());
        }
        let unpacked = crate::oem_catalog::unpack_mode22_multi_did(&payload, &expected)
            .map_err(|error| {
                LogNookError::signal(format!("Mode 22 multi-DID unpack failed: {error}"))
            })?;
        let mut canonical_by_did = std::collections::HashMap::new();
        for (did, canonical) in unpacked {
            canonical_by_did.insert(did, canonical);
        }
        let mut results = Vec::with_capacity(specs.len());
        for spec in specs {
            let did = u16::from_str_radix(&spec.candidate.identifier, 16)
                .map_err(|error| LogNookError::new(error.to_string()))?;
            let canonical = canonical_by_did.get(&did).ok_or_else(|| {
                LogNookError::signal(format!(
                    "Mode 22 multi-DID unpack failed: missing DID {did:04X}"
                ))
            })?;
            results.push(oem_multi_did_result(
                spec,
                &template,
                Some(&responder),
                canonical,
            ));
        }
        Ok(results)
    }
}

fn parse_multi_did_payload(
    raw: &str,
    spec: &OemCandidateTrySpec,
) -> Result<Option<(String, Vec<u8>)>, String> {
    let Some(messages) = parse_isotp_messages(raw)? else {
        return Ok(None);
    };
    let mut matching = messages
        .into_iter()
        .filter(|(header, _)| header.eq_ignore_ascii_case(&spec.candidate.response_header));
    let Some((responder, payload)) = matching.next() else {
        return Err(format!(
            "Expected ECU {}, received a response from another header",
            spec.candidate.response_header
        ));
    };
    if matching.next().is_some() {
        return Err("Multiple responses arrived from the expected ECU".into());
    }
    Ok(Some((responder, payload)))
}

fn expected_oem_response_bytes(spec: &OemCandidateTrySpec) -> Option<usize> {
    let candidate = &spec.candidate;
    let id_bytes = match candidate.service.as_str() {
        "21" => 1,
        "22" => 2,
        _ => return None,
    };
    let parsed: serde_json::Value = serde_json::from_str(&candidate.decoder_json).ok()?;
    let bit_offset = candidate
        .bit_offset
        .or_else(|| parsed.get("bix").and_then(serde_json::Value::as_u64).and_then(|v| u32::try_from(v).ok()))?;
    let bit_length = candidate
        .bit_length
        .or_else(|| parsed.get("len").and_then(serde_json::Value::as_u64).and_then(|v| u32::try_from(v).ok()))?;
    if bit_length == 0 || bit_length > 40 || bit_offset.saturating_add(bit_length) > 320 {
        return None;
    }
    let data_bytes = ((bit_offset + bit_length) as usize).div_ceil(8);
    Some(1 + id_bytes + data_bytes)
}

fn elm_oem_response_needs_plain_retry(spec: &OemCandidateTrySpec, raw: &str) -> bool {
    let decoded = decode_oem_candidate_response(spec, raw);
    if decoded.negative_response_code == Some(0x78) {
        return true;
    }
    decoded.outcome == OemCandidateOutcome::MalformedResponse
        && decoded.error.as_deref().is_some_and(|error| {
            error.contains("ended before all declared bytes arrived") || error.contains("truncated")
        })
}

fn mode01_request(pids: &[u8], supports_resp_count: bool) -> String {
    let mut command = String::from("01");
    for pid in pids {
        command.push_str(&format!("{pid:02X}"));
    }
    if supports_resp_count {
        let mut payload_len = 1usize;
        let mut all_known = true;
        for &pid in pids {
            if let Some(width) = mode01_pid_data_width(pid) {
                payload_len += 1 + width;
            } else {
                all_known = false;
                break;
            }
        }
        if all_known {
            let frames = if payload_len <= 7 {
                1
            } else {
                1 + (payload_len - 6).div_ceil(7)
            };
            if (1..=6).contains(&frames) {
                command.push((b'0' + frames as u8) as char);
            }
        } else if pids.len() == 1 {
            command.push('1');
        }
    }
    command
}

fn mode01_groups(pids: &[u8]) -> Vec<Vec<u8>> {
    let mut groups = Vec::new();
    let mut current = Vec::new();
    for &pid in pids {
        if mode01_pid_data_width(pid).is_none() {
            if !current.is_empty() {
                groups.push(std::mem::take(&mut current));
            }
            groups.push(vec![pid]);
            continue;
        }
        if current.len() == 6 {
            groups.push(std::mem::take(&mut current));
        }
        current.push(pid);
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

fn parse_mode01_group(
    text: &str,
    pids: &[u8],
) -> Vec<(u8, Result<Mode01Response, (String, bool)>)> {
    pids.iter()
        .map(|&pid| {
            let outcome = match parse_mode01_responses(text, 0x01, pid) {
                Ok(mut responses) if responses.len() == 1 => Ok(responses.pop().expect("one checked")),
                Ok(_) => Err((
                    String::from(
                        "Multiple ECU responders are not supported by this ELM adapter",
                    ),
                    false,
                )),
                Err(error) => {
                    let transient = error.is_transient();
                    Err((error.to_string(), transient))
                }
            };
            (pid, outcome)
        })
        .collect()
}

fn is_allowed_pid(pid: u8) -> bool {
    matches!(pid, 0x00 | 0x20 | 0x40 | 0x60 | 0x80 | 0xA0 | 0xC0 | 0xE0)
        || standard_obd_signals_ref()
            .iter()
            .any(|signal| signal.pid == pid)
}

fn is_allowed_command(command: &str) -> bool {
    if matches!(
        command,
        "ATI" | "ATE0" | "ATL0" | "ATS1" | "ATH1" | "ATSP0" | "ATAT2" | "ATDPN" | "ATCRA"
    ) {
        return true;
    }
    if let Some(header) = command.strip_prefix("ATSH") {
        return header.len() == 3
            && header.bytes().all(|byte| byte.is_ascii_hexdigit())
            && u16::from_str_radix(header, 16).is_ok_and(|header| header <= 0x7FF);
    }
    if let Some(filter) = command.strip_prefix("ATCRA") {
        return filter.len() == 3
            && filter.bytes().all(|byte| byte.is_ascii_hexdigit())
            && u16::from_str_radix(filter, 16)
                .is_ok_and(|filter| (0x7E8..=0x7EF).contains(&filter));
    }
    let Some(body) = command.strip_prefix("01") else {
        return false;
    };
    if !body.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    let pid_hex = if body.len() % 2 == 0 {
        body
    } else {
        let Some(suffix) = body
            .as_bytes()
            .last()
            .copied()
            .filter(|byte| (b'1'..=b'6').contains(byte))
        else {
            return false;
        };
        let prefix = &body[..body.len() - 1];
        if prefix.len() == 2 && suffix != b'1' {
            return false;
        }
        prefix
    };
    if !(2..=12).contains(&pid_hex.len()) || pid_hex.len() % 2 != 0 {
        return false;
    }
    pid_hex
        .as_bytes()
        .chunks_exact(2)
        .all(|pair| std::str::from_utf8(pair).ok().and_then(|text| u8::from_str_radix(text, 16).ok()).is_some_and(is_allowed_pid))
}

fn record_elm_trace(
    sink: Option<&CommunicationSink>,
    adapter_id: &str,
    direction: CommunicationDirection,
    bytes: Option<&[u8]>,
    started: Instant,
    outcome: &str,
    unavailable: Option<&str>,
) {
    let Some(sink) = sink else { return };
    let mut event = CommunicationTraceEvent::new(adapter_id, "bluetooth_exchange", direction);
    event.elapsed_ns = Some(started.elapsed().as_nanos().min(u64::MAX as u128) as u64);
    event.bytes_hex = bytes.map(bytes_to_hex);
    event.outcome = outcome.into();
    event.raw_bytes_unavailable = unavailable.map(str::to_owned);
    let _ = sink.try_record(event);
}

fn elm_response_value(response: &str, command: &str) -> Result<String, LogNookError> {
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
        .ok_or_else(|| LogNookError::new(format!("ELM327 returned no value for {command}")))
}

fn elm_response_error(error: Mode01ResponseError) -> LogNookError {
    let message = error.to_string();
    if error.is_transient() {
        LogNookError::transient_signal(message)
    } else {
        LogNookError::signal(message)
    }
}

fn sample_from_response(
    signal: &SignalDefinition,
    response: &Mode01Response,
    address: &str,
    started: Instant,
    connected_ecu: Option<&str>,
) -> Result<Sample, LogNookError> {
    if let (Some(connected_ecu), Some(sample_ecu)) = (connected_ecu, response.ecu_id.as_deref())
        && connected_ecu != sample_ecu
    {
        return Err(LogNookError::new(
            "ECU identity changed during the ELM session",
        ));
    }
    let address = crate::format_bluetooth_address(crate::parse_bluetooth_address(address)?);
    Ok(Sample {
        elapsed_ns: started.elapsed().as_nanos().min(i64::MAX as u128) as i64,
        wall_time_unix_ns: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .min(i64::MAX as u128) as i64,
        source_id: format!("elm327:{address}"),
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

#[cfg(test)]
mod tests {
    use super::{Elm327Adapter, is_allowed_command, run_elm_oem_candidate_with_stream};
    use crate::communication_trace::CommunicationDirection;
    use crate::{
        HardwareAdapter, OemCandidate, OemCandidateOutcome, OemCandidateTrySpec, RawAdapterCommand,
        SampleQuality, standard_obd_signals,
    };
    use std::{
        collections::VecDeque,
        io::{self, Read, Write},
        sync::{Arc, Mutex},
        time::Duration,
    };

    struct ScriptedStream {
        incoming: VecDeque<Vec<u8>>,
        written: Arc<Mutex<Vec<u8>>>,
    }

    impl ScriptedStream {
        fn new(responses: impl IntoIterator<Item = Vec<u8>>) -> (Self, Arc<Mutex<Vec<u8>>>) {
            let written = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    incoming: responses.into_iter().collect(),
                    written: written.clone(),
                },
                written,
            )
        }
    }

    impl Read for ScriptedStream {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            let Some(mut chunk) = self.incoming.pop_front() else {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "script exhausted"));
            };
            let count = output.len().min(chunk.len());
            output[..count].copy_from_slice(&chunk[..count]);
            if count < chunk.len() {
                chunk.drain(..count);
                self.incoming.push_front(chunk);
            }
            Ok(count)
        }
    }

    impl Write for ScriptedStream {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            self.written.lock().unwrap().extend_from_slice(input);
            Ok(input.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct CountingStream {
        incoming: VecDeque<Vec<u8>>,
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    impl Read for CountingStream {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            let Some(mut chunk) = self.incoming.pop_front() else {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "script exhausted"));
            };
            let count = output.len().min(chunk.len());
            output[..count].copy_from_slice(&chunk[..count]);
            if count < chunk.len() {
                chunk.drain(..count);
                self.incoming.push_front(chunk);
            }
            Ok(count)
        }
    }

    impl Write for CountingStream {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            self.writes.lock().unwrap().push(input.to_vec());
            Ok(input.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn elm_command_writes_command_and_terminator_in_one_call() {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let stream = CountingStream {
            incoming: [b"7E8 03 41 0C 1A F8\r>".to_vec()].into(),
            writes: writes.clone(),
        };
        let mut adapter = Elm327Adapter::with_stream("AA:BB:CC:DD:EE:FF", Box::new(stream));
        adapter.exchange("010C").unwrap();
        let writes = writes.lock().unwrap();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0], b"010C\r");
    }

    #[test]
    fn elm_uses_self_paced_sample_interval() {
        assert_eq!(
            Elm327Adapter::new("AA:BB:CC:DD:EE:FF").sample_interval(),
            Duration::ZERO
        );
    }

    fn connected_adapter(
        extra: &[&str],
    ) -> (
        Elm327Adapter,
        crate::ConnectionCapabilities,
        Arc<Mutex<Vec<u8>>>,
    ) {
        connected_adapter_with_diagnostics(extra, crate::diagnostics::noop_diagnostic_sink())
    }

    fn connected_adapter_with_diagnostics(
        extra: &[&str],
        sink: crate::DiagnosticSink,
    ) -> (
        Elm327Adapter,
        crate::ConnectionCapabilities,
        Arc<Mutex<Vec<u8>>>,
    ) {
        let replies = [
            "ELM327 v2.2\r\0>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "SEARCHING...\r7E8 06 41 00 98 3A 80 13\r>",
            "7E8 06 41 20 80 00 00 01\r>",
            "7E8 06 41 40 00 00 00 00\r>",
            "A6\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "7E8 06 41 00 98 3A 80 13\r>",
        ];
        let mut replies = replies
            .into_iter()
            .chain(extra.iter().copied())
            .map(|reply| reply.as_bytes().to_vec())
            .collect::<Vec<_>>();
        let banner = replies.remove(0);
        let mut fragmented_banner = vec![banner[..5].to_vec(), banner[5..12].to_vec()];
        fragmented_banner.push(banner[12..].to_vec());
        fragmented_banner.extend(replies);
        let (stream, written) = ScriptedStream::new(fragmented_banner);
        let mut adapter = Elm327Adapter::with_stream("AA:BB:CC:DD:EE:FF", Box::new(stream));
        adapter.set_diagnostic_sink(sink);
        let capabilities = adapter.connect().unwrap();
        (adapter, capabilities, written)
    }

    fn source_candidate() -> OemCandidateTrySpec {
        OemCandidateTrySpec {
            source_policy: crate::OemCandidateSourcePolicy::IndexedPack,
            value_format: "uint".into(),
            candidate: OemCandidate {
                candidate_id: "elm-source-candidate".into(),
                source_id: "reviewed-source".into(),
                family: "Toyota".into(),
                brand: "Scion".into(),
                model_scope: "xB 2014".into(),
                service: "21".into(),
                identifier: "01".into(),
                request_header: "7E0".into(),
                response_header: "7E8".into(),
                frequency_hz: None,
                module_type: "Engine".into(),
                category: "Engine".into(),
                name: "Scion RPM".into(),
                signal_source_id: "test".into(),
                bit_offset: Some(0),
                bit_length: Some(8),
                formula: "x".into(),
                decoder_json: r#"{"bix":0,"len":8,"unit":"raw"}"#.into(),
                unit: "raw".into(),
                year_filter_json: "{}".into(),
                ecu_filter: "7E8".into(),
                source_blob_sha: "reviewed-sha".into(),
                research_state: "community_reference".into(),
                vehicle_validation: "not_tested".into(),
                auto_request: false,
                confidence: "research".into(),
                notes: String::new(),
                suggested_metric: String::new(),
                source_scope: "exact test vehicle".into(),
                applicability_specificity: 1,
                min_value: None,
                max_value: None,
                source_url: Some("https://source.test/capture".into()),
                license: Some("CC BY-SA 4.0".into()),
                license_url: Some("https://source.test/license".into()),
            },
        }
    }

    fn source_mode22_candidate() -> OemCandidateTrySpec {
        let mut spec = source_candidate();
        spec.candidate.candidate_id = "elm-source-did".into();
        spec.candidate.service = "22".into();
        spec.candidate.identifier = "1234".into();
        spec
    }

    #[test]
    fn identify_progress_does_not_send_vehicle_queries() {
        let (stream, written) = ScriptedStream::new([b"ELM327 v2.2\r>".to_vec()]);
        let mut adapter = Elm327Adapter::with_stream("AA:BB:CC:DD:EE:FF", Box::new(stream));
        let events = Arc::new(Mutex::new(Vec::<crate::DiagnosticProgress>::new()));
        let captured = events.clone();
        adapter.set_diagnostic_sink(Arc::new(move |event| captured.lock().unwrap().push(event)));
        adapter.identify_inner().unwrap();
        let events = events.lock().unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| event.phase == crate::DiagnosticPhase::Succeeded)
                .map(|event| event.stage.as_str())
                .collect::<Vec<_>>(),
            ["transport_open", "adapter_identity"]
        );
        assert!(events.iter().all(|event| event.operation == "identify"));
        assert_eq!(&*written.lock().unwrap(), b"ATI\r");
    }

    #[test]
    fn elm_trace_contains_prompt_exchange() {
        let store = crate::communication_trace::CommunicationTraceStore::with_limits(8, 8);
        let (stream, _) = ScriptedStream::new([b"7E8 03 41 0C 1A F8\r>".to_vec()]);
        let mut adapter = Elm327Adapter::with_stream("AA:BB:CC:DD:EE:FF", Box::new(stream));
        adapter.set_communication_sink(store.sink());
        adapter.exchange("010C").unwrap();
        let page = store.get_trace(0, 8).unwrap();
        assert_eq!(page.events[0].bytes_hex.as_deref(), Some("303130430D"));
        assert_eq!(
            page.events[1].bytes_hex.as_deref(),
            Some("3745382030332034312030432031412046380D3E")
        );
    }

    #[test]
    fn raw_terminal_and_diagnostic_commands_share_the_elm_exchange() {
        let (mut adapter, _, written) =
            connected_adapter(&["OK\r>", "SEARCHING...\r7E8 04 41 0C 1A F8\r>"]);
        let terminal = adapter
            .execute_raw_command(RawAdapterCommand::AdapterTerminal("ATZ".into()))
            .unwrap();
        let diagnostic = adapter
            .execute_raw_command(RawAdapterCommand::DiagnosticPayload(vec![0x01, 0x0c]))
            .unwrap();

        assert!(terminal.response.contains("OK"));
        assert_eq!(diagnostic.command, "010C");
        assert!(diagnostic.response.contains("41 0C"));
        assert!(String::from_utf8_lossy(&written.lock().unwrap()).ends_with("ATZ\r010C\r"));
    }

    #[test]
    fn elm_explicit_mode04_sends_once_and_research_reads_cannot_clear() {
        let (mut adapter, capabilities, written) =
            connected_adapter(&["OK\r>", "7E8 01 44\r>", "OK\r>"]);
        assert!(capabilities.diagnostics.clear_dtcs);
        written.lock().unwrap().clear();

        let reads = adapter.clear_vehicle_dtcs().unwrap();
        assert_eq!(reads.len(), 1);
        assert_eq!(reads[0].request_payload, [0x04]);
        assert_eq!(reads[0].response_payload, [0x44]);
        assert_eq!(reads[0].outcome, crate::DiagnosticOutcome::Positive);
        assert_eq!(&*written.lock().unwrap(), b"ATSH7DF\r04\r");

        written.lock().unwrap().clear();
        assert!(
            adapter
                .execute_research_test(crate::ResearchTestRequest::Diagnostic(
                    crate::DiagnosticQueryRequest::clear_dtcs()
                ))
                .is_err()
        );
        assert!(written.lock().unwrap().is_empty());
    }

    #[test]
    fn elm_timeout_trace_keeps_partial_response_bytes() {
        let store = crate::communication_trace::CommunicationTraceStore::with_limits(8, 8);
        let (stream, _) = ScriptedStream::new([b"7E8 03 41 0C".to_vec()]);
        let mut adapter = Elm327Adapter::with_stream("AA:BB:CC:DD:EE:FF", Box::new(stream));
        adapter.set_communication_sink(store.sink());
        assert!(adapter.exchange("010C").is_err());
        let page = store.get_trace(0, 8).unwrap();
        let response = page
            .events
            .iter()
            .find(|event| event.direction == CommunicationDirection::Rx)
            .unwrap();
        assert_eq!(response.outcome, "timeout");
        assert_eq!(
            response.bytes_hex.as_deref(),
            Some("374538203033203431203043")
        );
        assert_eq!(response.raw_bytes_unavailable, None);
    }

    #[test]
    fn diagnostics_follow_connect_and_selected_read_stages() {
        let events = Arc::new(Mutex::new(Vec::<crate::DiagnosticProgress>::new()));
        let captured = events.clone();
        let (mut adapter, caps, _) = connected_adapter_with_diagnostics(
            &["7E8 04 41 0C 1A F8\r>"],
            Arc::new(move |event| captured.lock().unwrap().push(event)),
        );
        let rpm = caps
            .supported_signals
            .iter()
            .find(|signal| signal.pid == 0x0C)
            .unwrap();
        adapter.read_samples(std::slice::from_ref(rpm)).unwrap();
        let events = events.lock().unwrap();
        let stages: Vec<_> = events
            .iter()
            .filter(|event| event.phase == crate::DiagnosticPhase::Succeeded)
            .map(|event| event.stage.as_str())
            .collect();
        assert_eq!(
            stages,
            [
                "transport_open",
                "adapter_identity",
                "protocol_setup",
                "supported_pid_discovery",
                "pid_read"
            ]
        );
        assert!(
            events
                .iter()
                .filter(|event| event.phase != crate::DiagnosticPhase::Started)
                .all(|event| event.duration_ms.is_some())
        );
        assert_eq!(events.last().unwrap().signal_ids, ["engine_rpm"]);
        assert!(events.iter().all(|event| event.detail.is_none()));
    }

    #[test]
    fn legacy_identify_wrapper_preserves_invalid_address_error() {
        assert_eq!(
            super::identify_elm327("invalid").unwrap_err().to_string(),
            super::identify_elm327_with_diagnostics(
                "invalid",
                crate::diagnostics::noop_diagnostic_sink()
            )
            .unwrap_err()
            .to_string()
        );
    }

    #[test]
    fn elm_candidate_reuses_paired_stream() {
        let (mut adapter, capabilities, written) = connected_adapter(&[
            "7E8 03 61 01 64\r>",
            "7E8 04 62 12 34 64\r>",
            "7E8 04 41 0C 1A F8\r>",
        ]);
        written.lock().unwrap().clear();
        let crate::ResearchTestResult::OemCandidate(result) = adapter
            .execute_research_test(crate::ResearchTestRequest::OemCandidate(source_candidate()))
            .unwrap()
        else {
            panic!("expected candidate result")
        };

        assert_eq!(result.adapter, capabilities.device);
        assert_eq!(result.outcome, OemCandidateOutcome::Positive);
        assert_eq!(&*written.lock().unwrap(), b"21011\r");
        assert!(adapter.started.is_some());
        let crate::ResearchTestResult::OemCandidate(result) = adapter
            .execute_research_test(crate::ResearchTestRequest::OemCandidate(
                source_mode22_candidate(),
            ))
            .unwrap()
        else {
            panic!("expected candidate result")
        };
        assert_eq!(result.response_payload, [0x62, 0x12, 0x34, 0x64]);
        let rpm = capabilities
            .supported_signals
            .iter()
            .find(|signal| signal.pid == 0x0C)
            .unwrap();
        assert_eq!(
            adapter.read_samples(std::slice::from_ref(rpm)).unwrap()[0].value,
            1726.0
        );
        assert_eq!(
            &*written.lock().unwrap(),
            b"21011\r2212341\r010C1\r"
        );

        written.lock().unwrap().clear();
        let mut invalid = source_candidate();
        invalid.candidate.identifier = "0101".into();
        assert!(
            adapter
                .execute_research_test(crate::ResearchTestRequest::OemCandidate(invalid))
                .is_err()
        );
        assert!(
            adapter
                .execute_research_test(crate::ResearchTestRequest::A30ReadTest(
                    crate::A30ReadTest::Mode03StoredDtcs
                ))
                .is_err()
        );
        assert!(written.lock().unwrap().is_empty());
    }

    #[test]
    fn elm_oem_sticky_headers_keep_710_route_across_polls_and_restore_mode01() {
        let (mut adapter, capabilities, written) = connected_adapter(&[
            "OK\r>",
            "OK\r>",
            "718 03 61 01 64\r>",
            "718 03 61 01 64\r>",
            "OK\r>",
            "OK\r>",
            "7E8 04 41 0C 1A F8\r>",
        ]);
        written.lock().unwrap().clear();
        let mut candidate = source_candidate();
        candidate.candidate.request_header = "710".into();
        candidate.candidate.response_header = "718".into();
        candidate.candidate.ecu_filter = "718".into();

        for _ in 0..2 {
            let crate::ResearchTestResult::OemCandidate(result) = adapter
                .execute_research_test(crate::ResearchTestRequest::OemCandidate(
                    candidate.clone(),
                ))
                .unwrap()
            else {
                panic!("expected candidate result");
            };
            assert_eq!(result.outcome, OemCandidateOutcome::Positive);
        }
        let rpm = capabilities
            .supported_signals
            .iter()
            .find(|signal| signal.pid == 0x0C)
            .unwrap();
        assert_eq!(
            adapter.read_samples(std::slice::from_ref(rpm)).unwrap()[0].value,
            1726.0
        );
        let commands = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert_eq!(commands.matches("ATSH710").count(), 1);
        assert_eq!(commands.matches("ATCRA718").count(), 1);
        assert_eq!(
            commands,
            "ATSH710\rATCRA718\r21011\r21011\rATSH7E0\rATCRA7E8\r010C1\r"
        );
    }

    #[test]
    fn elm_oem_suffix_falls_back_after_pending_response() {
        let (mut adapter, _capabilities, written) = connected_adapter(&[
            "7E8 03 7F 21 78\r>",
            "7E8 03 61 01 64\r>",
            "7E8 03 61 01 64\r>",
        ]);
        written.lock().unwrap().clear();

        for expected in [OemCandidateOutcome::Positive, OemCandidateOutcome::Positive] {
            let crate::ResearchTestResult::OemCandidate(result) = adapter
                .execute_research_test(crate::ResearchTestRequest::OemCandidate(
                    source_candidate(),
                ))
                .unwrap()
            else {
                panic!("expected candidate result");
            };
            assert_eq!(result.outcome, expected);
        }
        assert_eq!(&*written.lock().unwrap(), b"21011\r2101\r2101\r");
    }

    #[test]
    fn identifies_elm327_and_discovers_supported_pid_continuations() {
        let (_adapter, capabilities, written) = connected_adapter(&[]);
        assert_eq!(capabilities.device.hardware_family, "ELM327 Bluetooth SPP");
        assert_eq!(capabilities.device.firmware.as_deref(), Some("ELM327 v2.2"));
        assert!(capabilities.read_only);
        assert!(
            capabilities
                .supported_signals
                .contains(&standard_obd_signals()[0])
        );
        let commands = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert!(commands.contains("ATI\rATE0\rATL0\rATS1\rATH1\rATSP0\r0100\r0120\r0140\r"));
    }

    #[test]
    fn selected_mode01_pid_emits_timestamped_sample_through_the_adapter() {
        let (mut adapter, _capabilities, _written) = connected_adapter(&["7E8 04 41 0C 1A F8\r>"]);
        let rpm = standard_obd_signals()
            .into_iter()
            .find(|signal| signal.pid == 0x0C)
            .unwrap();

        let samples = adapter.read_samples(&[rpm]).unwrap();

        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].value, 1726.0);
        assert!(samples[0].elapsed_ns >= 0);
        assert!(samples[0].wall_time_unix_ns > 0);
        assert_eq!(samples[0].ecu_id.as_deref(), Some("7E8"));
        assert_eq!(samples[0].quality, SampleQuality::Valid);
    }

    #[test]
    fn negative_or_wrong_pid_reply_does_not_emit_a_sample() {
        let (mut adapter, _capabilities, _written) = connected_adapter(&["7E8 03 7F 01 12\r>"]);
        let rpm = standard_obd_signals()
            .into_iter()
            .find(|signal| signal.pid == 0x0C)
            .unwrap();

        let events = Arc::new(Mutex::new(Vec::<crate::DiagnosticProgress>::new()));
        let captured = events.clone();
        adapter.set_diagnostic_sink(Arc::new(move |event| captured.lock().unwrap().push(event)));
        let samples = adapter.read_samples(&[rpm]).unwrap();
        assert!(samples.is_empty());
        let events = events.lock().unwrap();
        assert_eq!(events.last().unwrap().signal_ids, ["engine_rpm"]);
        assert_eq!(events.last().unwrap().phase, crate::DiagnosticPhase::Failed);
        assert!(
            events
                .last()
                .unwrap()
                .detail
                .as_deref()
                .unwrap()
                .contains("NRC 0x12")
        );
        assert!(events.last().unwrap().duration_ms.is_some());
        assert!(adapter.started.is_some());
    }

    #[test]
    fn one_negative_response_keeps_other_pid_samples_in_the_poll() {
        let (mut adapter, _capabilities, _written) = connected_adapter(&[
            "7E8 03 7F 01 12\r>",
            "7E8 03 7F 01 12\r>",
            "7E8 03 41 05 5A\r>",
        ]);
        let signals: Vec<_> = standard_obd_signals()
            .into_iter()
            .filter(|signal| [0x0C, 0x05].contains(&signal.pid))
            .collect();
        let events = Arc::new(Mutex::new(Vec::<crate::DiagnosticProgress>::new()));
        let captured = events.clone();
        adapter.set_diagnostic_sink(Arc::new(move |event| captured.lock().unwrap().push(event)));

        let samples = adapter.read_samples(&signals).unwrap();

        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].signal_id, "coolant_temp");
        assert_eq!(samples[0].value, 50.0);
        assert!(events.lock().unwrap().iter().any(|event| {
            event.phase == crate::DiagnosticPhase::Failed && event.signal_ids == ["engine_rpm"]
        }));
    }

    #[test]
    fn a_wrong_positive_pid_echo_is_rejected() {
        let (mut adapter, _capabilities, _written) = connected_adapter(&["7E8 04 41 05 5A\r>"]);
        let rpm = standard_obd_signals()
            .into_iter()
            .find(|signal| signal.pid == 0x0C)
            .unwrap();

        assert!(adapter.read_samples(&[rpm]).unwrap().is_empty());
    }

    #[test]
    fn the_text_protocol_cannot_send_clear_write_or_arbitrary_requests() {
        let (stream, written) = ScriptedStream::new([]);
        let mut adapter = Elm327Adapter::with_stream("AA:BB:CC:DD:EE:FF", Box::new(stream));

        for command in ["04", "220101", "STPX", "01FF"] {
            assert!(adapter.command(command).is_err(), "{command}");
        }
        assert!(written.lock().unwrap().is_empty());
    }

    #[test]
    fn elm_can_fast_path_uses_physical_route_suffix_multi_pid_and_restores_on_disconnect() {
        let (mut adapter, _capabilities, written) = connected_adapter(&[
            "7E8 06 41 0C 1A F8 0D 64\r>",
            "OK\r>",
            "OK\r>",
        ]);
        let connect_commands = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert!(connect_commands.contains("ATAT2\rATSH7E0\rATCRA7E8\r01001\r"));
        let signals: Vec<_> = standard_obd_signals()
            .into_iter()
            .filter(|signal| [0x0C, 0x0D].contains(&signal.pid))
            .collect();
        written.lock().unwrap().clear();

        let samples = adapter.read_samples(&signals).unwrap();
        assert_eq!(samples.len(), 2);
        let rpm = samples.iter().find(|s| s.signal_id == "engine_rpm").unwrap();
        assert_eq!(rpm.value, 1726.0);
        let speed = samples
            .iter()
            .find(|s| s.signal_id == "vehicle_speed")
            .unwrap();
        assert_eq!(speed.value, 100.0);

        adapter.disconnect();
        assert_eq!(
            &*written.lock().unwrap(),
            b"010C0D1\rATCRA\rATSH7DF\r"
        );
    }

    #[test]
    fn elm_v21_clone_rejecting_atat2_atcra_and_multi_pid_falls_back_to_single_pid_on_7df() {
        let replies = [
            "ELM327 v2.1 clone\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "SEARCHING...\r7E8 06 41 00 98 3A 80 13\r>",
            "7E8 06 41 20 80 00 00 01\r>",
            "7E8 06 41 40 00 00 00 00\r>",
            "6\r>",
            "?\r>",
            "OK\r>",
            "?\r>",
            "?\r>",
            "OK\r>",
            "?\r>",
            "?\r>",
            "7E8 04 41 0C 1A F8\r>",
            "7E8 03 41 05 5A\r>",
        ];
        let (stream, written) = ScriptedStream::new(
            replies
                .iter()
                .map(|reply| reply.as_bytes().to_vec())
                .collect::<Vec<_>>(),
        );
        let mut adapter = Elm327Adapter::with_stream("AA:BB:CC:DD:EE:FF", Box::new(stream));
        let capabilities = adapter.connect().unwrap();
        let connect_commands = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert!(connect_commands.contains("ATSH7E0\rATCRA7E8\rATCRA\rATSH7DF\r01001\r"));
        let signals: Vec<_> = capabilities
            .supported_signals
            .into_iter()
            .filter(|signal| [0x0C, 0x05].contains(&signal.pid))
            .collect();
        assert_eq!(signals.len(), 2);
        written.lock().unwrap().clear();

        let samples = adapter.read_samples(&signals).unwrap();
        assert_eq!(samples.len(), 2);
        let rpm = samples.iter().find(|s| s.signal_id == "engine_rpm").unwrap();
        assert_eq!(rpm.value, 1726.0);
        let coolant = samples
            .iter()
            .find(|s| s.signal_id == "coolant_temp")
            .unwrap();
        assert_eq!(coolant.value, 50.0);
        assert_eq!(
            &*written.lock().unwrap(),
            b"010C05\r010C\r0105\r"
        );
        adapter.disconnect();
    }

    #[test]
    fn elm_allowlist_rejects_mode04_and_write_services_and_allows_fast_commands() {
        for command in [
            "04", "2E0102", "3D0102", "310102", "2F0102", "11", "ATWS", "ATZ",
            "ATCRA7E0", "ATSH800", "010C7", "01FF", "010C0D7",
        ] {
            assert!(!is_allowed_command(command), "{command} was allowed");
        }
        for command in [
            "ATAT2", "ATDPN", "ATCRA", "ATCRA7E8", "ATSH7E0", "01001", "010C1",
            "010C0D", "010C0D1", "010C0D0B050607",
        ] {
            assert!(is_allowed_command(command), "{command} was rejected");
        }
        assert_eq!(super::mode01_request(&[0x0C, 0x0D], true), "010C0D1");
        assert_eq!(
            super::mode01_request(&[0x0C, 0x0D, 0x0B, 0x05, 0x11, 0x04], true),
            "010C0D0B0511043"
        );
    }

    #[test]
    fn source_backed_service21_candidate_can_be_tried_over_elm_bluetooth() {
        let replies = [
            "ELM327 v2.2\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "7E8 03 61 01 64\r>",
            "OK\r>",
        ];
        let (stream, written) =
            ScriptedStream::new(replies.iter().map(|reply| reply.as_bytes().to_vec()));

        let result = run_elm_oem_candidate_with_stream(
            "AA:BB:CC:DD:EE:FF".into(),
            Box::new(stream),
            &source_candidate(),
        )
        .unwrap();

        assert_eq!(result.outcome, OemCandidateOutcome::Positive);
        assert_eq!(result.responder_header.as_deref(), Some("7E8"));
        assert_eq!(result.decoded_value.unwrap().value, Some(100.0));
        assert!(result.exact_adapter_command.contains("ATSH7E0"));
        assert!(result.exact_adapter_command.contains("2101"));
        let commands = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert!(commands.ends_with("ATSH7E0\r2101\rATSH7DF\r"));
    }

    #[test]
    fn source_backed_service22_did_can_be_tried_over_elm_bluetooth() {
        let replies = [
            "ELM327 v2.2\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "OK\r>",
            "7E8 04 62 12 34 64\r>",
            "OK\r>",
        ];
        let (stream, written) =
            ScriptedStream::new(replies.iter().map(|reply| reply.as_bytes().to_vec()));

        let result = run_elm_oem_candidate_with_stream(
            "AA:BB:CC:DD:EE:FF".into(),
            Box::new(stream),
            &source_mode22_candidate(),
        )
        .unwrap();

        assert_eq!(result.outcome, OemCandidateOutcome::Positive);
        assert_eq!(result.response_payload, [0x62, 0x12, 0x34, 0x64]);
        assert_eq!(result.decoded_value.unwrap().value, Some(100.0));
        assert!(
            String::from_utf8(written.lock().unwrap().clone())
                .unwrap()
                .ends_with("ATSH7E0\r221234\rATSH7DF\r")
        );
    }

    #[test]
    fn elm_mode22_multi_did_reads_three_dids_in_one_request() {
        let (mut adapter, _capabilities, written) = connected_adapter(&[
            "7E8 10 0A 62 F4 0C 10 F4 0D\r7E8 21 20 F4 05 30 00 00 00\r>",
        ]);
        written.lock().unwrap().clear();
        let mut specs = Vec::new();
        for did in ["F40C", "F40D", "F405"] {
            let mut spec = source_mode22_candidate();
            spec.candidate.candidate_id = format!("elm-multi-{did}");
            spec.candidate.identifier = did.into();
            specs.push(spec);
        }
        let results = adapter.execute_oem_multi_did_group(&specs).unwrap();

        assert_eq!(results.len(), 3);
        assert_eq!(
            results
                .iter()
                .map(|result| result.decoded_value.as_ref().unwrap().value.unwrap())
                .collect::<Vec<_>>(),
            [16.0, 32.0, 48.0]
        );
        assert!(results
            .iter()
            .all(|result| result.outcome == OemCandidateOutcome::Positive));
        assert_eq!(results[0].response_payload, [0x62, 0xF4, 0x0C, 0x10]);
        assert_eq!(results[1].response_payload, [0x62, 0xF4, 0x0D, 0x20]);
        assert_eq!(results[2].response_payload, [0x62, 0xF4, 0x05, 0x30]);
        assert_eq!(&*written.lock().unwrap(), b"22F40CF40DF405\r");
    }
}
