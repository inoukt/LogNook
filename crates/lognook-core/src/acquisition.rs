use crate::{
    DiagnosticPhase, DiagnosticProgress, DiagnosticQueryRequest, DiagnosticRead, DiagnosticRequest,
    DiagnosticSink, HardwareAdapter, RawAdapterCommand, RawAdapterCommandResult,
    ResearchTestRequest, ResearchTestResult, SignalDefinition,
    model::{LogNookError, OemPollingStatus, Sample, SampleOrigin, SampleQuality},
    oem_catalog::{
        CompiledOemDecoder, OemCandidateTrySpec, OemPollPlan, compile_oem_decoder,
        decode_compiled_value, is_multi_did_group, oem_group_route, split_multi_did_group,
    },
    pipeline::SampleSender,
};
use crate::derived::CompiledDerivedSignal;
#[cfg(test)]
use std::time::{SystemTime, UNIX_EPOCH};
use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_CONSECUTIVE_TRANSIENT_FAILURES: usize = 3;
const RETRY_BACKOFF: Duration = Duration::from_millis(250);
const OEM_POLL_MIN_INTERVAL: Duration = Duration::from_millis(5);
const OEM_POLL_MAX_BACKOFF: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug)]
struct OemGroupSchedule {
    next_due: Instant,
    backoff: Duration,
    consecutive_failures: u32,
}

impl OemGroupSchedule {
    fn new(now: Instant) -> Self {
        Self {
            next_due: now,
            backoff: OEM_POLL_MIN_INTERVAL,
            consecutive_failures: 0,
        }
    }

    fn record_result(&mut self, needs_backoff: bool, request_started: Instant) {
        if needs_backoff {
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
            self.backoff = self
                .backoff
                .max(OEM_POLL_MIN_INTERVAL)
                .saturating_mul(2)
                .min(OEM_POLL_MAX_BACKOFF);
        } else {
            self.consecutive_failures = 0;
            self.backoff = OEM_POLL_MIN_INTERVAL;
        }
        self.next_due = request_started + self.backoff;
    }
}

enum WorkerCommand {
    Stop,
    ResearchTest(
        ResearchTestRequest,
        mpsc::Sender<Result<ResearchTestResult, LogNookError>>,
    ),
    RawCommand(
        RawAdapterCommand,
        mpsc::Sender<Result<RawAdapterCommandResult, LogNookError>>,
    ),
    SetOemPollPlan(Option<OemPollPlan>, mpsc::Sender<Result<(), LogNookError>>),
    ReplaceSignals(
        Vec<SignalDefinition>,
        Option<OemPollPlan>,
        Vec<CompiledDerivedSignal>,
        mpsc::Sender<Result<(), LogNookError>>,
    ),
    ProfileIdentityReads(
        Arc<AtomicBool>,
        mpsc::Sender<Result<Vec<DiagnosticRead>, LogNookError>>,
    ),
    ProfileIdentityQuery(
        DiagnosticQueryRequest,
        Arc<AtomicBool>,
        mpsc::Sender<Result<Vec<DiagnosticRead>, LogNookError>>,
    ),
    ClearVehicleDtcs(mpsc::Sender<Result<Vec<DiagnosticRead>, LogNookError>>),
}

pub(crate) struct AcquisitionHandle {
    commands: SyncSender<WorkerCommand>,
    worker: Option<JoinHandle<()>>,
    running: Arc<AtomicBool>,
    oem_status: Arc<Mutex<OemPollingStatus>>,
}

impl AcquisitionHandle {
    #[cfg(test)]
    pub(crate) fn start(
        adapter: Box<dyn HardwareAdapter>,
        signals: Vec<SignalDefinition>,
        output: SampleSender,
        running: Arc<AtomicBool>,
        diagnostic_sink: DiagnosticSink,
        adapter_id: Option<String>,
    ) -> Self {
        Self::start_at(
            adapter,
            signals,
            output,
            running,
            diagnostic_sink,
            adapter_id,
            Instant::now(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
                .min(i64::MAX as u128) as i64,
            0,
            false,
        )
    }

    pub(crate) fn start_at(
        mut adapter: Box<dyn HardwareAdapter>,
        signals: Vec<SignalDefinition>,
        output: SampleSender,
        running: Arc<AtomicBool>,
        diagnostic_sink: DiagnosticSink,
        adapter_id: Option<String>,
        session_origin: Instant,
        session_origin_wall_unix_ns: i64,
        adapter_offset_ns: i64,
        profile_standby: bool,
    ) -> Self {
        let (commands, command_rx) = mpsc::sync_channel(1);
        let oem_status = Arc::new(Mutex::new(OemPollingStatus::default()));
        running.store(true, Ordering::Release);
        output.source_connected();
        let worker_running = running.clone();
        let worker_oem_status = oem_status.clone();
        let worker = thread::spawn(move || {
            run(
                adapter.as_mut(),
                signals,
                output,
                command_rx,
                worker_running,
                diagnostic_sink,
                adapter_id,
                worker_oem_status,
                session_origin,
                session_origin_wall_unix_ns,
                adapter_offset_ns,
                profile_standby,
            )
        });
        Self {
            commands,
            worker: Some(worker),
            running,
            oem_status,
        }
    }

    pub(crate) fn stop(&mut self) -> Result<(), LogNookError> {
        if let Some(worker) = self.worker.take() {
            let _ = self.commands.send(WorkerCommand::Stop);
            worker
                .join()
                .map_err(|_| LogNookError::new("Acquisition worker stopped unexpectedly"))?;
        }
        Ok(())
    }

    pub(crate) fn execute_research_test(
        &self,
        request: ResearchTestRequest,
    ) -> Result<ResearchTestResult, LogNookError> {
        self.queue_research_test(request)?.recv().map_err(|_| {
            LogNookError::new("Acquisition worker did not complete the research test")
        })?
    }

    pub(crate) fn queue_research_test(
        &self,
        request: ResearchTestRequest,
    ) -> Result<mpsc::Receiver<Result<ResearchTestResult, LogNookError>>, LogNookError> {
        let (reply, response) = mpsc::channel();
        self.commands
            .try_send(WorkerCommand::ResearchTest(request, reply))
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => LogNookError::new("Acquisition worker is busy"),
                mpsc::TrySendError::Disconnected(_) => {
                    LogNookError::new("Acquisition worker has stopped")
                }
            })?;
        Ok(response)
    }

    pub(crate) fn execute_raw_command(
        &self,
        request: RawAdapterCommand,
    ) -> Result<RawAdapterCommandResult, LogNookError> {
        let (reply, response) = mpsc::channel();
        self.commands
            .send(WorkerCommand::RawCommand(request, reply))
            .map_err(|_| LogNookError::new("Acquisition worker has stopped"))?;
        response
            .recv()
            .map_err(|_| LogNookError::new("Acquisition worker did not complete the raw command"))?
    }

    pub(crate) fn replace_signals(
        &self,
        signals: Vec<SignalDefinition>,
        oem_plan: Option<OemPollPlan>,
        derived_signals: Vec<CompiledDerivedSignal>,
    ) -> Result<(), LogNookError> {
        let (reply, response) = mpsc::channel();
        self.commands
            .send(WorkerCommand::ReplaceSignals(signals, oem_plan, derived_signals, reply))
            .map_err(|_| LogNookError::new("Acquisition worker has stopped"))?;
        response
            .recv()
            .map_err(|_| LogNookError::new("Acquisition worker did not replace its selection"))?
    }

    pub(crate) fn queue_profile_identity_reads(
        &self,
        cancelled: Arc<AtomicBool>,
    ) -> Result<mpsc::Receiver<Result<Vec<DiagnosticRead>, LogNookError>>, LogNookError> {
        let (reply, response) = mpsc::channel();
        self.commands
            .try_send(WorkerCommand::ProfileIdentityReads(cancelled, reply))
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => LogNookError::new("Acquisition worker is busy"),
                mpsc::TrySendError::Disconnected(_) => {
                    LogNookError::new("Acquisition worker has stopped")
                }
            })?;
        Ok(response)
    }

    pub(crate) fn queue_profile_identity_query(
        &self,
        query: DiagnosticQueryRequest,
        cancelled: Arc<AtomicBool>,
    ) -> Result<mpsc::Receiver<Result<Vec<DiagnosticRead>, LogNookError>>, LogNookError> {
        query.validate().map_err(LogNookError::new)?;
        if !matches!(
            query.kind,
            crate::DiagnosticReadKind::Vin
                | crate::DiagnosticReadKind::CalibrationId
                | crate::DiagnosticReadKind::EcuName
        ) {
            return Err(LogNookError::new(
                "Only VIN, calibration ID, and ECU-name reads are allowed during profile recognition",
            ));
        }
        let (reply, response) = mpsc::channel();
        self.commands
            .try_send(WorkerCommand::ProfileIdentityQuery(query, cancelled, reply))
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => LogNookError::new("Acquisition worker is busy"),
                mpsc::TrySendError::Disconnected(_) => {
                    LogNookError::new("Acquisition worker has stopped")
                }
            })?;
        Ok(response)
    }

    pub(crate) fn queue_clear_vehicle_dtcs(
        &self,
    ) -> Result<mpsc::Receiver<Result<Vec<DiagnosticRead>, LogNookError>>, LogNookError> {
        let (reply, response) = mpsc::channel();
        self.commands
            .try_send(WorkerCommand::ClearVehicleDtcs(reply))
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => LogNookError::new("Acquisition worker is busy"),
                mpsc::TrySendError::Disconnected(_) => {
                    LogNookError::new("Acquisition worker has stopped")
                }
            })?;
        Ok(response)
    }

    pub(crate) fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub(crate) fn set_oem_poll_plan(&self, plan: Option<OemPollPlan>) -> Result<(), LogNookError> {
        let (reply, response) = mpsc::channel();
        self.commands
            .send(WorkerCommand::SetOemPollPlan(plan, reply))
            .map_err(|_| LogNookError::new("Acquisition worker has stopped"))?;
        response
            .recv()
            .map_err(|_| LogNookError::new("Acquisition worker did not update OEM logging"))?
    }

    pub(crate) fn oem_polling_status(&self) -> OemPollingStatus {
        self.oem_status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl Drop for AcquisitionHandle {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn run(
    adapter: &mut dyn HardwareAdapter,
    mut signals: Vec<SignalDefinition>,
    output: SampleSender,
    commands: Receiver<WorkerCommand>,
    running: Arc<AtomicBool>,
    diagnostic_sink: DiagnosticSink,
    adapter_id: Option<String>,
    oem_status: Arc<Mutex<OemPollingStatus>>,
    session_origin: Instant,
    session_origin_wall_unix_ns: i64,
    adapter_offset_ns: i64,
    mut profile_standby: bool,
) {
    let mut signal_ids = signals
        .iter()
        .map(|signal| signal.id.clone())
        .collect::<Vec<_>>();
    let emit_poll =
        |phase, duration_ms, detail, transient, consecutive_failures, signal_ids: &[String]| {
            diagnostic_sink(DiagnosticProgress {
                adapter_id: adapter_id.clone(),
                operation: "acquisition".into(),
                stage: "poll".into(),
                phase,
                duration_ms,
                signal_ids: signal_ids.to_vec(),
                detail,
                transient,
                consecutive_failures,
            });
        };
    let interval = adapter.sample_interval();
    let acquisition_started = session_origin;
    let mut adapter_offset_ns = adapter_offset_ns;
    let mut adapter_offset_from_wall = false;
    let mut failed = false;
    let mut consecutive_transient_failures = 0;
    let mut next_poll = if profile_standby {
        Instant::now() + Duration::from_secs(60)
    } else {
        Instant::now()
    };
    let mut oem_plan: Option<OemPollPlan> = None;
    let mut multi_did_disabled_routes: HashSet<(String, String)> = HashSet::new();
    let mut oem_decoders: Vec<Vec<CompiledOemDecoder>> = Vec::new();
    let mut oem_schedules: Vec<OemGroupSchedule> = Vec::new();
    let mut next_oem_group = 0usize;
    let mut prefer_oem_poll = false;
    let mut last_oem_success = None;
    let mut pending = None;
    loop {
        if pending.is_none() {
            match commands.try_recv() {
                Ok(command) => pending = Some(command),
                Err(mpsc::TryRecvError::Disconnected) => break,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if matches!(pending, Some(WorkerCommand::Stop)) {
            break;
        }
        if pending
            .as_ref()
            .is_some_and(|command| matches!(command, WorkerCommand::ReplaceSignals(_, _, _, _)))
        {
            let Some(WorkerCommand::ReplaceSignals(replacement, mut replacement_oem_plan, derived_signals, reply)) =
                pending.take()
            else {
                unreachable!("selection replacement command was checked above")
            };
            if let Some(plan) = &replacement_oem_plan {
                if let Err(error) = plan
                    .groups
                    .iter()
                    .flatten()
                    .try_for_each(|spec| adapter.validate_oem_candidate_poll(spec))
                {
                    let _ = reply.send(Err(error));
                    continue;
                }
            }
            if let Err(error) = output.set_derived_signals(derived_signals) {
                let _ = reply.send(Err(error));
                continue;
            }
            if let Some(plan) = replacement_oem_plan.as_mut() {
                split_disabled_multi_did_groups(plan, &multi_did_disabled_routes);
            }
            signals = replacement;
            signal_ids = signals.iter().map(|signal| signal.id.clone()).collect();
            profile_standby = false;
            *oem_status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = replacement_oem_plan
                .as_ref()
                .map(|plan| OemPollingStatus {
                    active: true,
                    vehicle_id: Some(plan.vehicle_id.clone()),
                    signal_count: plan.groups.iter().map(Vec::len).sum(),
                    ..OemPollingStatus::default()
                })
                .unwrap_or_default();
            oem_plan = replacement_oem_plan;
            (oem_decoders, oem_schedules) =
                compile_oem_plan_state(oem_plan.as_ref(), Instant::now());
            next_oem_group = 0;
            prefer_oem_poll = false;
            last_oem_success = None;
            next_poll = Instant::now();
            let _ = reply.send(Ok(()));
            continue;
        }
        if pending
            .as_ref()
            .is_some_and(|command| matches!(command, WorkerCommand::ProfileIdentityReads(_, _)))
        {
            let Some(WorkerCommand::ProfileIdentityReads(cancelled, reply)) = pending.take() else {
                unreachable!("profile identity command was checked above")
            };
            let _ = reply.send(read_profile_identity(adapter, &cancelled));
            continue;
        }
        if pending
            .as_ref()
            .is_some_and(|command| matches!(command, WorkerCommand::SetOemPollPlan(_, _)))
        {
            let Some(WorkerCommand::SetOemPollPlan(mut plan, reply)) = pending.take() else {
                unreachable!("the pending command was checked above")
            };
            if let Some(plan) = &plan {
                if let Err(error) = plan
                    .groups
                    .iter()
                    .flatten()
                    .try_for_each(|spec| adapter.validate_oem_candidate_poll(spec))
                {
                    let _ = reply.send(Err(error));
                    continue;
                }
            }
            if let Some(plan) = plan.as_mut() {
                split_disabled_multi_did_groups(plan, &multi_did_disabled_routes);
            }
            let mut status = oem_status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *status = plan
                .as_ref()
                .map(|plan| OemPollingStatus {
                    active: true,
                    vehicle_id: Some(plan.vehicle_id.clone()),
                    signal_count: plan.groups.iter().map(Vec::len).sum(),
                    ..OemPollingStatus::default()
                })
                .unwrap_or_default();
            drop(status);
            oem_plan = plan;
            (oem_decoders, oem_schedules) =
                compile_oem_plan_state(oem_plan.as_ref(), Instant::now());
            next_oem_group = 0;
            prefer_oem_poll = false;
            last_oem_success = None;
            let _ = reply.send(Ok(()));
            continue;
        }
        // Serve at most one due poll before any pending command. When Mode 0x01 and an
        // OEM group are both due, alternate so either path gets steady progress.
        let now = Instant::now();
        let mode01_due = !profile_standby && now >= next_poll;
        let due_oem_group = if oem_plan.is_some() && !oem_schedules.is_empty() {
            (0..oem_schedules.len())
                .map(|offset| (next_oem_group + offset) % oem_schedules.len())
                .find(|&index| oem_schedules[index].next_due <= now)
        } else {
            None
        };
        let oem_due = due_oem_group.is_some();
        let serve_oem = match (mode01_due, oem_due) {
            (true, true) => prefer_oem_poll,
            (false, true) => true,
            _ => false,
        };
        if serve_oem {
            let group_index = due_oem_group.expect("OEM poll was due");
            let multi_did = is_multi_did_group(
                &oem_plan
                    .as_ref()
                    .expect("OEM poll requires a plan")
                    .groups[group_index],
            );
            if multi_did {
                let request_started = Instant::now();
                let outcome = {
                    let plan = oem_plan.as_ref().expect("OEM poll requires a plan");
                    poll_oem_multi_did_group(
                        adapter,
                        &plan.groups[group_index],
                        &oem_decoders[group_index],
                        &output,
                        &diagnostic_sink,
                        adapter_id.as_deref(),
                        &plan.vehicle_id,
                        acquisition_started,
                        &oem_status,
                        &mut last_oem_success,
                    )
                };
                match outcome {
                    OemMultiPollOutcome::Closed => break,
                    OemMultiPollOutcome::Done { needs_backoff } => {
                        oem_schedules[group_index].record_result(needs_backoff, request_started);
                        let group_count = oem_plan
                            .as_ref()
                            .expect("OEM poll requires a plan")
                            .groups
                            .len();
                        next_oem_group = (group_index + 1) % group_count;
                        prefer_oem_poll = false;
                    }
                    OemMultiPollOutcome::Rejected { route } => {
                        if let Some(route) = route {
                            multi_did_disabled_routes.insert(route);
                        }
                        if let Some(plan) = oem_plan.as_mut() {
                            split_disabled_multi_did_groups(plan, &multi_did_disabled_routes);
                        }
                        (oem_decoders, oem_schedules) =
                            compile_oem_plan_state(oem_plan.as_ref(), Instant::now());
                        next_oem_group = 0;
                        prefer_oem_poll = true;
                    }
                }
            } else {
                let plan = oem_plan.as_ref().expect("OEM poll requires a plan");
                let group = &plan.groups[group_index];
                let decoders = &oem_decoders[group_index];
                let request_started = Instant::now();
                let Some(needs_backoff) = poll_oem_group(
                    adapter,
                    group,
                    decoders,
                    &output,
                    &diagnostic_sink,
                    adapter_id.as_deref(),
                    &plan.vehicle_id,
                    acquisition_started,
                    &oem_status,
                    &mut last_oem_success,
                ) else {
                    break;
                };
                oem_schedules[group_index].record_result(needs_backoff, request_started);
                next_oem_group = (group_index + 1) % plan.groups.len();
                prefer_oem_poll = false;
            }
        } else if mode01_due {
            let cycle = Instant::now();
            emit_poll(
                DiagnosticPhase::Started,
                None,
                None,
                None,
                None,
                &signal_ids,
            );
            let result = adapter.read_samples(&signals);
            let duration_ms = Some(cycle.elapsed().as_millis().min(u64::MAX as u128) as u64);
            match &result {
                Ok(_) => emit_poll(
                    DiagnosticPhase::Succeeded,
                    duration_ms,
                    None,
                    Some(false),
                    None,
                    &signal_ids,
                ),
                Err(error) => emit_poll(
                    DiagnosticPhase::Failed,
                    duration_ms,
                    Some(crate::diagnostics::diagnostic_error_detail(
                        &error.to_string(),
                    )),
                    Some(error.is_transient()),
                    Some(consecutive_transient_failures as u64 + 1),
                    &signal_ids,
                ),
            }
            match result {
                Ok(samples) => {
                    consecutive_transient_failures = 0;
                    if samples.into_iter().any(|mut sample| {
                        if !adapter_offset_from_wall
                            && sample.wall_time_unix_ns >= session_origin_wall_unix_ns
                            && sample.elapsed_ns >= 0
                        {
                            adapter_offset_ns = sample
                                .wall_time_unix_ns
                                .saturating_sub(session_origin_wall_unix_ns)
                                .saturating_sub(sample.elapsed_ns);
                            adapter_offset_from_wall = true;
                        }
                        sample.elapsed_ns = sample.elapsed_ns.saturating_add(adapter_offset_ns);
                        output.send_sample(sample).is_err()
                    }) {
                        break;
                    }
                }
                Err(error) if error.is_transient() => {
                    consecutive_transient_failures += 1;
                    if consecutive_transient_failures < MAX_CONSECUTIVE_TRANSIENT_FAILURES {
                        next_poll = Instant::now() + RETRY_BACKOFF;
                        continue;
                    }
                    let _ = output.send_error(format!(
                        "Read failed after {consecutive_transient_failures} consecutive transient failures: {error}"
                    ));
                    failed = true;
                    break;
                }
                Err(error) => {
                    let _ = output.send_error(error.to_string());
                    failed = true;
                    break;
                }
            }
            next_poll = Instant::now() + interval;
            prefer_oem_poll = true;
        }
        if let Some(command) = pending.take() {
            match command {
                WorkerCommand::ResearchTest(request, reply) => {
                    // Request errors belong to the caller. A subsequent poll detects link loss.
                    let _ = reply.send(adapter.execute_research_test(request));
                }
                WorkerCommand::ClearVehicleDtcs(reply) => {
                    let _ = reply.send(adapter.clear_vehicle_dtcs());
                }
                WorkerCommand::RawCommand(request, reply) => {
                    let _ = reply.send(adapter.execute_raw_command(request));
                }
                WorkerCommand::Stop => break,
                WorkerCommand::SetOemPollPlan(_, _) => {
                    unreachable!("OEM poll plan commands are handled before adapter I/O")
                }
                WorkerCommand::ProfileIdentityQuery(query, cancelled, reply) => {
                    let _ = reply.send(read_profile_identity_query(adapter, &query, &cancelled));
                }
                WorkerCommand::ReplaceSignals(_, _, _, _)
                | WorkerCommand::ProfileIdentityReads(_, _) => {
                    unreachable!("profile worker commands are handled before adapter I/O")
                }
            }
        } else {
            let oem_wake = oem_schedules
                .iter()
                .map(|schedule| schedule.next_due)
                .min();
            let deadline = match (profile_standby, oem_wake) {
                (true, Some(oem_wake)) => oem_wake,
                (true, None) => Instant::now() + Duration::from_secs(60),
                (false, Some(oem_wake)) => next_poll.min(oem_wake),
                (false, None) => next_poll,
            };
            match commands.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(command) => pending = Some(command),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
    oem_status
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .active = false;
    adapter.disconnect();
    running.store(false, Ordering::Release);
    let _ = output.source_disconnected(true, failed);
}

fn read_profile_identity(
    adapter: &mut dyn HardwareAdapter,
    cancelled: &AtomicBool,
) -> Result<Vec<DiagnosticRead>, LogNookError> {
    let mut reads = Vec::new();
    for query in DiagnosticRequest::identity_queries() {
        reads.extend(read_profile_identity_query(adapter, &query, cancelled)?);
    }
    Ok(reads)
}

fn read_profile_identity_query(
    adapter: &mut dyn HardwareAdapter,
    query: &DiagnosticQueryRequest,
    cancelled: &AtomicBool,
) -> Result<Vec<DiagnosticRead>, LogNookError> {
    if cancelled.load(Ordering::Acquire) {
        return Err(LogNookError::new("Vehicle identity read was cancelled"));
    }
    match adapter.execute_research_test(ResearchTestRequest::Diagnostic(query.clone())) {
        Ok(ResearchTestResult::Diagnostic(report)) => Ok(report.reads),
        Ok(_) => Err(LogNookError::new(
            "Adapter returned the wrong identity read result type",
        )),
        Err(error) => Ok(vec![query.transport_error(
            String::new(),
            "Identity read failed".into(),
            crate::vehicle_diagnostics::now_unix_ms(),
            0,
            error.to_string(),
        )]),
    }
}

fn poll_oem_group(
    adapter: &mut dyn HardwareAdapter,
    group: &[OemCandidateTrySpec],
    decoders: &[CompiledOemDecoder],
    output: &SampleSender,
    diagnostic_sink: &DiagnosticSink,
    adapter_id: Option<&str>,
    vehicle_id: &str,
    acquisition_started: Instant,
    status: &Mutex<OemPollingStatus>,
    last_success: &mut Option<Instant>,
) -> Option<bool> {
    if group.is_empty() {
        return Some(false);
    }
    let signal_ids = group
        .iter()
        .map(oem_candidate_signal_id)
        .collect::<Vec<_>>();
    diagnostic_sink(DiagnosticProgress {
        adapter_id: adapter_id.map(str::to_owned),
        operation: "acquisition".into(),
        stage: "oem_poll".into(),
        phase: DiagnosticPhase::Started,
        duration_ms: None,
        signal_ids: signal_ids.clone(),
        detail: None,
        transient: None,
        consecutive_failures: None,
    });
    let started = Instant::now();
    let result = adapter.execute_oem_poll_group(group);
    let mut request_succeeded = false;
    let mut samples_published = 0;
    let mut failed_signals = 0;
    let mut last_error = None;
    let mut latency_ms = None;
    let transient;
    match result {
        Ok(base) => {
            latency_ms = Some(base.latency_ms);
            for (index, spec) in group.iter().enumerate() {
                let mut candidate_result = base.clone();
                candidate_result.candidate_id = spec.candidate.candidate_id.clone();
                if index > 0 && base.outcome == crate::OemCandidateOutcome::Positive {
                    match decoders
                        .get(index)
                        .ok_or_else(|| "OEM decoder for signal is missing".to_owned())
                        .and_then(|decoder| {
                            decode_compiled_value(decoder, &base.response_payload)
                        }) {
                        Ok(decoded_value) => {
                            candidate_result.decoded_value = decoded_value;
                            candidate_result.decode_error = None;
                            candidate_result.error = None;
                        }
                        Err(error) => {
                            candidate_result.decoded_value = None;
                            candidate_result.decode_error = Some(error);
                            candidate_result.error = None;
                        }
                    }
                }
                let Some(decoded) = candidate_result.decoded_value.as_ref() else {
                    last_error = Some(candidate_error(&candidate_result));
                    failed_signals += 1;
                    continue;
                };
                let Some(value) = decoded.value.filter(|value| value.is_finite()) else {
                    last_error = Some(candidate_error(&candidate_result));
                    failed_signals += 1;
                    continue;
                };
                let wall_time_unix_ns = base
                    .started_at_unix_ms
                    .saturating_mul(1_000_000)
                    .min(i64::MAX as u64) as i64;
                let sample = Sample {
                    elapsed_ns: acquisition_started
                        .elapsed()
                        .as_nanos()
                        .min(i64::MAX as u128) as i64,
                    wall_time_unix_ns,
                    source_id: oem_candidate_sample_source_id(
                        vehicle_id,
                        &base.adapter.stable_id,
                        spec,
                    ),
                    ecu_id: candidate_result.responder_header.clone(),
                    signal_id: oem_candidate_signal_id(spec),
                    value,
                    unit: spec.candidate.unit.clone(),
                    quality: if spec.local_subaru_catalog_sha256().is_some()
                        || decoded.within_catalog_range == Some(false)
                    {
                        SampleQuality::Suspect
                    } else {
                        SampleQuality::Valid
                    },
                    origin: SampleOrigin::Live,
                    raw_bytes: Some(candidate_result.response_payload.clone()),
                };
                if output.send_sample(sample).is_err() {
                    return None;
                }
                samples_published += 1;
                request_succeeded = true;
            }
            transient = Some(matches!(
                base.outcome,
                crate::OemCandidateOutcome::NoResponse
                    | crate::OemCandidateOutcome::TemporarilyUnavailable
                    | crate::OemCandidateOutcome::ResponsePending
            ));
            if !request_succeeded && last_error.is_none() {
                last_error = Some(candidate_error(&base));
            }
        }
        Err(error) => {
            transient = Some(error.is_transient());
            last_error = Some(crate::diagnostics::diagnostic_error_detail(
                &error.to_string(),
            ));
            failed_signals = group.len() as u64;
        }
    }
    let needs_backoff = finish_oem_poll(
        status,
        started,
        OemPollCompletion {
            request_succeeded,
            samples_published,
            failed_signals,
            last_error,
            latency_ms,
            transient,
        },
        signal_ids,
        diagnostic_sink,
        adapter_id,
        last_success,
    );
    Some(needs_backoff)
}

struct OemPollCompletion {
    request_succeeded: bool,
    samples_published: u64,
    failed_signals: u64,
    last_error: Option<String>,
    latency_ms: Option<u64>,
    transient: Option<bool>,
}

fn finish_oem_poll(
    status: &Mutex<OemPollingStatus>,
    started: Instant,
    completion: OemPollCompletion,
    signal_ids: Vec<String>,
    diagnostic_sink: &DiagnosticSink,
    adapter_id: Option<&str>,
    last_success: &mut Option<Instant>,
) -> bool {
    let OemPollCompletion {
        request_succeeded,
        samples_published,
        failed_signals,
        last_error,
        latency_ms,
        transient,
    } = completion;
    let completed_at = Instant::now();
    let needs_backoff = !(request_succeeded && failed_signals == 0);
    {
        let mut snapshot = status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        snapshot.request_count += 1;
        snapshot.last_latency_ms =
            latency_ms.or_else(|| Some(started.elapsed().as_millis().min(u64::MAX as u128) as u64));
        snapshot.samples_published += samples_published;
        snapshot.failed_signals += failed_signals;
        if request_succeeded {
            snapshot.successful_requests += 1;
            snapshot.observed_request_rate_hz = last_success.map(|previous: Instant| {
                1.0 / completed_at
                    .duration_since(previous)
                    .as_secs_f64()
                    .max(f64::EPSILON)
            });
            *last_success = Some(completed_at);
        } else {
            snapshot.failed_requests += 1;
        }
        snapshot.last_error = last_error.clone();
    }
    diagnostic_sink(DiagnosticProgress {
        adapter_id: adapter_id.map(str::to_owned),
        operation: "acquisition".into(),
        stage: "oem_poll".into(),
        phase: if request_succeeded {
            DiagnosticPhase::Succeeded
        } else {
            DiagnosticPhase::Failed
        },
        duration_ms: Some(started.elapsed().as_millis().min(u64::MAX as u128) as u64),
        signal_ids,
        detail: last_error,
        transient,
        consecutive_failures: None,
    });
    needs_backoff
}

enum OemMultiPollOutcome {
    Closed,
    Done { needs_backoff: bool },
    Rejected { route: Option<(String, String)> },
}

fn oem_multi_did_requires_fallback(
    result: &Result<Vec<crate::OemCandidateTryResult>, LogNookError>,
) -> bool {
    match result {
        Err(error) => {
            error.is_signal() || error.to_string().to_ascii_lowercase().contains("multi-did")
        }
        Ok(results) => results.iter().any(|result| {
            result.outcome == crate::OemCandidateOutcome::MalformedResponse
                || matches!(result.negative_response_code, Some(0x12 | 0x13 | 0x31))
                || result.error.as_deref().is_some_and(|error| {
                    let error = error.to_ascii_lowercase();
                    error.contains("multi-did")
                        || error.contains("did order")
                        || error.contains("trailing")
                })
        }),
    }
}

#[allow(clippy::too_many_arguments)]
fn poll_oem_multi_did_group(
    adapter: &mut dyn HardwareAdapter,
    group: &[OemCandidateTrySpec],
    _decoders: &[CompiledOemDecoder],
    output: &SampleSender,
    diagnostic_sink: &DiagnosticSink,
    adapter_id: Option<&str>,
    vehicle_id: &str,
    acquisition_started: Instant,
    status: &Mutex<OemPollingStatus>,
    last_success: &mut Option<Instant>,
) -> OemMultiPollOutcome {
    if group.is_empty() {
        return OemMultiPollOutcome::Done {
            needs_backoff: false,
        };
    }
    let signal_ids = group
        .iter()
        .map(oem_candidate_signal_id)
        .collect::<Vec<_>>();
    diagnostic_sink(DiagnosticProgress {
        adapter_id: adapter_id.map(str::to_owned),
        operation: "acquisition".into(),
        stage: "oem_poll".into(),
        phase: DiagnosticPhase::Started,
        duration_ms: None,
        signal_ids: signal_ids.clone(),
        detail: None,
        transient: None,
        consecutive_failures: None,
    });
    let started = Instant::now();
    let result = adapter.execute_oem_multi_did_group(group);
    if oem_multi_did_requires_fallback(&result) {
        let detail = match &result {
            Err(error) => format!(
                "Mode 22 multi-DID request failed, retrying single DID reads: {error}"
            ),
            Ok(results) => results
                .iter()
                .map(candidate_error)
                .collect::<Vec<_>>()
                .join("; "),
        };
        let _ = finish_oem_poll(
            status,
            started,
            OemPollCompletion {
                request_succeeded: false,
                samples_published: 0,
                failed_signals: group.len() as u64,
                last_error: Some(crate::diagnostics::diagnostic_error_detail(&detail)),
                latency_ms: None,
                transient: Some(true),
            },
            signal_ids,
            diagnostic_sink,
            adapter_id,
            last_success,
        );
        return OemMultiPollOutcome::Rejected {
            route: oem_group_route(group),
        };
    }
    let mut request_succeeded = false;
    let mut samples_published = 0;
    let mut failed_signals = 0;
    let mut last_error = None;
    let mut latency_ms = None;
    let transient;
    match result {
        Ok(results) if results.len() == group.len() => {
            latency_ms = results.first().map(|result| result.latency_ms);
            let base_outcome = results
                .first()
                .map(|result| result.outcome.clone())
                .unwrap_or(crate::OemCandidateOutcome::NoResponse);
            for (spec, candidate_result) in group.iter().zip(results.iter()) {
                let Some(decoded) = candidate_result.decoded_value.as_ref() else {
                    last_error = Some(candidate_error(candidate_result));
                    failed_signals += 1;
                    continue;
                };
                let Some(value) = decoded.value.filter(|value| value.is_finite()) else {
                    last_error = Some(candidate_error(candidate_result));
                    failed_signals += 1;
                    continue;
                };
                let wall_time_unix_ns = candidate_result
                    .started_at_unix_ms
                    .saturating_mul(1_000_000)
                    .min(i64::MAX as u64) as i64;
                let sample = Sample {
                    elapsed_ns: acquisition_started
                        .elapsed()
                        .as_nanos()
                        .min(i64::MAX as u128) as i64,
                    wall_time_unix_ns,
                    source_id: oem_candidate_sample_source_id(
                        vehicle_id,
                        &candidate_result.adapter.stable_id,
                        spec,
                    ),
                    ecu_id: candidate_result.responder_header.clone(),
                    signal_id: oem_candidate_signal_id(spec),
                    value,
                    unit: spec.candidate.unit.clone(),
                    quality: if spec.local_subaru_catalog_sha256().is_some()
                        || decoded.within_catalog_range == Some(false)
                    {
                        SampleQuality::Suspect
                    } else {
                        SampleQuality::Valid
                    },
                    origin: SampleOrigin::Live,
                    raw_bytes: Some(candidate_result.response_payload.clone()),
                };
                if output.send_sample(sample).is_err() {
                    return OemMultiPollOutcome::Closed;
                }
                samples_published += 1;
                request_succeeded = true;
            }
            transient = Some(matches!(
                base_outcome,
                crate::OemCandidateOutcome::NoResponse
                    | crate::OemCandidateOutcome::TemporarilyUnavailable
                    | crate::OemCandidateOutcome::ResponsePending
            ));
            if !request_succeeded && last_error.is_none() {
                last_error = results.first().map(candidate_error);
            }
        }
        Ok(_) => {
            transient = Some(false);
            last_error = Some(
                "Adapter returned the wrong number of Mode 22 multi-DID results".into(),
            );
            failed_signals = group.len() as u64;
        }
        Err(error) => {
            transient = Some(error.is_transient());
            last_error = Some(crate::diagnostics::diagnostic_error_detail(
                &error.to_string(),
            ));
            failed_signals = group.len() as u64;
        }
    }
    let needs_backoff = finish_oem_poll(
        status,
        started,
        OemPollCompletion {
            request_succeeded,
            samples_published,
            failed_signals,
            last_error,
            latency_ms,
            transient,
        },
        signal_ids,
        diagnostic_sink,
        adapter_id,
        last_success,
    );
    OemMultiPollOutcome::Done { needs_backoff }
}

fn split_disabled_multi_did_groups(
    plan: &mut OemPollPlan,
    disabled: &HashSet<(String, String)>,
) {
    let mut groups = Vec::with_capacity(plan.groups.len());
    for group in std::mem::take(&mut plan.groups) {
        let route = oem_group_route(&group);
        if is_multi_did_group(&group)
            && route.as_ref().is_some_and(|route| disabled.contains(route))
        {
            groups.extend(split_multi_did_group(&group));
        } else {
            groups.push(group);
        }
    }
    plan.groups = groups;
}

fn oem_candidate_signal_id(spec: &OemCandidateTrySpec) -> String {
    if spec.local_subaru_catalog_sha256().is_some() {
        format!("subaru:{}", spec.candidate.candidate_id)
    } else {
        format!("oem:{}", spec.candidate.candidate_id)
    }
}

fn oem_candidate_sample_source_id(
    vehicle_id: &str,
    adapter_id: &str,
    spec: &OemCandidateTrySpec,
) -> String {
    if let Some(catalog_sha256) = spec.local_subaru_catalog_sha256() {
        format!(
            "subaru:{}:{}:{}@{}:{}{}:{}>{}",
            vehicle_id,
            adapter_id,
            spec.candidate.source_id,
            catalog_sha256,
            spec.candidate.service,
            spec.candidate.identifier,
            spec.candidate.request_header,
            spec.candidate.response_header,
        )
    } else {
        format!(
            "oem:{}:{}:{}@{}:{}{}:{}>{}",
            vehicle_id,
            adapter_id,
            spec.candidate.source_id,
            spec.candidate.source_blob_sha,
            spec.candidate.service,
            spec.candidate.identifier,
            spec.candidate.request_header,
            spec.candidate.response_header,
        )
    }
}

fn compile_oem_plan_state(
    plan: Option<&OemPollPlan>,
    now: Instant,
) -> (Vec<Vec<CompiledOemDecoder>>, Vec<OemGroupSchedule>) {
    let Some(plan) = plan else {
        return (Vec::new(), Vec::new());
    };
    let decoders = plan
        .groups
        .iter()
        .map(|group| group.iter().map(compile_oem_decoder).collect())
        .collect();
    let schedules = plan
        .groups
        .iter()
        .map(|_| OemGroupSchedule::new(now))
        .collect();
    (decoders, schedules)
}

fn candidate_error(result: &crate::OemCandidateTryResult) -> String {
    result
        .error
        .as_deref()
        .or(result.decode_error.as_deref())
        .map(crate::diagnostics::diagnostic_error_detail)
        .unwrap_or_else(|| format!("OEM read outcome: {:?}", result.outcome))
}

#[cfg(test)]
mod tests {
    use super::{AcquisitionHandle, OEM_POLL_MIN_INTERVAL, OemGroupSchedule, WorkerCommand};
    use crate::{
        A30ReadOutcome, A30ReadTest, A30ReadTestResult, HardwareAdapter, OemCandidate,
        OemCandidateDecodedValue, OemCandidateOutcome, OemCandidateTryResult, OemCandidateTrySpec,
        OemPollPlan, RawAdapterCommand, RawAdapterCommandResult, ResearchTestRequest,
        ResearchTestResult, SampleOrigin, SampleQuality,
        model::{
            ConnectionCapabilities, DeviceDescriptor, EngineEvent, LogNookError, Sample,
            SignalDefinition,
        },
        pipeline::SamplePipeline,
    };
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc,
        },
        thread::{self, ThreadId},
        time::{Duration, Instant},
    };

    #[derive(Default)]
    struct AdapterOperations {
        calls: Mutex<Vec<(&'static str, ThreadId)>>,
        active: AtomicUsize,
        max_active: AtomicUsize,
    }

    impl AdapterOperations {
        fn start(&self, operation: &'static str) {
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(active, Ordering::SeqCst);
            self.calls
                .lock()
                .unwrap()
                .push((operation, thread::current().id()));
        }

        fn finish(&self) {
            self.active.fetch_sub(1, Ordering::SeqCst);
        }
    }

    struct ResearchAdapter {
        operations: Arc<AdapterOperations>,
        research_started: mpsc::Sender<()>,
        release_research: mpsc::Receiver<()>,
        fail_next_research: bool,
        poll_delay: Duration,
        polls: i64,
    }

    impl HardwareAdapter for ResearchAdapter {
        fn connect(&mut self) -> Result<ConnectionCapabilities, LogNookError> {
            panic!("research must reuse the adapter already owned by acquisition")
        }

        fn read_samples(&mut self, _: &[SignalDefinition]) -> Result<Vec<Sample>, LogNookError> {
            self.operations.start("poll");
            thread::sleep(self.poll_delay);
            self.polls += 1;
            let sample = Sample {
                elapsed_ns: self.polls * 100_000_000,
                wall_time_unix_ns: self.polls,
                source_id: "active-adapter".into(),
                ecu_id: Some("7E8".into()),
                signal_id: "engine_rpm".into(),
                value: self.polls as f64,
                unit: "rpm".into(),
                quality: SampleQuality::Valid,
                origin: SampleOrigin::Live,
                raw_bytes: None,
            };
            self.operations.finish();
            Ok(vec![sample])
        }

        fn execute_research_test(
            &mut self,
            request: ResearchTestRequest,
        ) -> Result<ResearchTestResult, LogNookError> {
            let ResearchTestRequest::A30ReadTest(test) = request else {
                panic!("unexpected research request")
            };
            assert_eq!(test, A30ReadTest::Mode01EngineRpm);
            self.operations.start("research");
            self.research_started.send(()).unwrap();
            self.release_research
                .recv_timeout(Duration::from_secs(2))
                .unwrap();
            self.operations.finish();
            if std::mem::take(&mut self.fail_next_research) {
                return Err(LogNookError::new("research transport error"));
            }
            Ok(ResearchTestResult::A30ReadTest(A30ReadTestResult {
                test,
                request_description: "Mode 01 RPM".into(),
                exact_adapter_command: "010C".into(),
                adapter: DeviceDescriptor {
                    stable_id: "active-adapter".into(),
                    hardware_family: "fixture".into(),
                    firmware: None,
                    path: None,
                },
                protocol: "fixture".into(),
                started_at_unix_ms: 1,
                latency_ms: 1,
                outcome: A30ReadOutcome::NoResponse,
                responder_header: None,
                response_payloads: Vec::new(),
                negative_response_code: None,
                graph_values: Vec::new(),
                detail: None,
                raw_response: String::new(),
                evidence_saved: false,
                evidence_save_error: None,
            }))
        }

        fn execute_raw_command(
            &mut self,
            command: RawAdapterCommand,
        ) -> Result<RawAdapterCommandResult, LogNookError> {
            let command = command.command_text()?;
            self.operations.start("raw");
            self.operations.finish();
            Ok(RawAdapterCommandResult {
                command,
                response: "fixture response".into(),
                duration_ms: 1,
            })
        }
    }

    fn receive_sample(events: &mpsc::Receiver<EngineEvent>) -> Sample {
        let event = events.recv_timeout(Duration::from_secs(2)).unwrap();
        let EngineEvent::Sample(sample) = event else {
            panic!("unexpected event: {event:?}")
        };
        sample
    }

    #[test]
    fn oem_group_schedule_backs_off_to_one_second_and_recovers() {
        assert_eq!(OEM_POLL_MIN_INTERVAL, Duration::from_millis(5));
        let start = Instant::now();
        let mut schedule = OemGroupSchedule::new(start);
        assert_eq!(schedule.next_due, start);
        assert_eq!(schedule.backoff, OEM_POLL_MIN_INTERVAL);
        let mut request_started = start;
        let mut expected_backoff = 10_u64;
        for _ in 0..8 {
            schedule.record_result(true, request_started);
            let expected = Duration::from_millis(expected_backoff.min(1_000));
            assert_eq!(schedule.backoff, expected);
            assert_eq!(schedule.next_due, request_started + expected);
            request_started = schedule.next_due;
            expected_backoff = (expected_backoff * 2).min(1_000);
        }
        assert_eq!(schedule.backoff, Duration::from_secs(1));
        assert_eq!(schedule.consecutive_failures, 8);
        schedule.record_result(false, request_started);
        assert_eq!(schedule.backoff, OEM_POLL_MIN_INTERVAL);
        assert_eq!(schedule.consecutive_failures, 0);
        assert_eq!(schedule.next_due, request_started + OEM_POLL_MIN_INTERVAL);
    }

    #[test]
    fn compiled_oem_decoder_matches_candidate_payload_decoder() {
        use crate::oem_catalog::{compile_oem_decoder, decode_compiled_value};

        fn decoder_candidate(
            decoder_json: &str,
            value_format: &str,
            bit_offset: Option<u32>,
            bit_length: Option<u32>,
        ) -> OemCandidateTrySpec {
            let mut spec = polling_candidate("decoder", 0);
            spec.value_format = value_format.into();
            spec.candidate.bit_offset = bit_offset;
            spec.candidate.bit_length = bit_length;
            spec.candidate.decoder_json = decoder_json.into();
            spec
        }

        let cases = [
            (
                decoder_candidate(
                    r#"{"bix":0,"len":16,"unit":"rpm"}"#,
                    "uint",
                    Some(0),
                    Some(16),
                ),
                vec![0x61, 0x01, 0x1A, 0xF8],
                Some(6_904.0),
                None,
            ),
            (
                decoder_candidate(
                    r#"{"bix":0,"len":8,"unit":"rpm"}"#,
                    "signed",
                    Some(0),
                    Some(8),
                ),
                vec![0x61, 0x01, 0xFF],
                Some(-1.0),
                None,
            ),
            (
                decoder_candidate(
                    r#"{"bix":4,"len":12,"unit":"rpm"}"#,
                    "uint",
                    Some(4),
                    Some(12),
                ),
                vec![0x61, 0x01, 0x12, 0x34],
                Some(564.0),
                None,
            ),
            (
                decoder_candidate(
                    r#"{"bix":0,"len":16,"mul":25,"div":4,"add":-10,"unit":"rpm"}"#,
                    "uint",
                    Some(0),
                    Some(16),
                ),
                vec![0x61, 0x01, 0x01, 0x00],
                Some(1_590.0),
                None,
            ),
            (
                decoder_candidate(
                    r#"{"bix":0,"len":8,"map":{"1":{"value":"ready"}},"unit":"rpm"}"#,
                    "enum",
                    Some(0),
                    Some(8),
                ),
                vec![0x61, 0x01, 0x01],
                None,
                Some("ready"),
            ),
        ];

        for (spec, payload, expected_value, expected_enum) in cases {
            let compiled = compile_oem_decoder(&spec);
            let compiled_value = decode_compiled_value(&compiled, &payload).unwrap();
            let baseline = crate::decode_oem_candidate_payload(&spec, Some("7E8"), &payload);
            assert_eq!(baseline.outcome, OemCandidateOutcome::Positive);
            assert_eq!(compiled_value, baseline.decoded_value);
            let value = compiled_value.expect("decoder produced a value");
            assert_eq!(value.value, expected_value);
            assert_eq!(value.enum_value.as_deref(), expected_enum);
        }
    }

    #[test]
    fn raw_command_runs_on_the_existing_serialized_acquisition_owner() {
        let (events, _event_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let operations = Arc::new(AdapterOperations::default());
        let (research_started, _started_rx) = mpsc::channel();
        let (_release, release_research) = mpsc::channel();
        let mut acquisition = AcquisitionHandle::start(
            Box::new(ResearchAdapter {
                operations: operations.clone(),
                research_started,
                release_research,
                fail_next_research: false,
                poll_delay: Duration::ZERO,
                polls: 0,
            }),
            Vec::new(),
            pipeline.sender(),
            Arc::new(AtomicBool::new(false)),
            crate::diagnostics::noop_diagnostic_sink(),
            Some("fixture-adapter".into()),
        );

        let result = acquisition
            .execute_raw_command(RawAdapterCommand::AdapterTerminal("ATZ".into()))
            .unwrap();
        assert_eq!(result.command, "ATZ");
        assert!(
            operations
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|(operation, _)| *operation == "raw")
        );
        assert_eq!(operations.max_active.load(Ordering::SeqCst), 1);
        acquisition.stop().unwrap();
    }

    struct OemPollingAdapter {
        requests: Arc<AtomicUsize>,
        polls: Arc<AtomicUsize>,
        fail_oem: bool,
        poll_delay: Duration,
    }

    impl HardwareAdapter for OemPollingAdapter {
        fn validate_oem_candidate_poll(
            &self,
            spec: &OemCandidateTrySpec,
        ) -> Result<(), LogNookError> {
            crate::build_oem_candidate_command(spec).map(|_| ())
        }

        fn connect(&mut self) -> Result<ConnectionCapabilities, LogNookError> {
            unreachable!("the acquisition worker receives an already-connected adapter")
        }

        fn read_samples(&mut self, _: &[SignalDefinition]) -> Result<Vec<Sample>, LogNookError> {
            thread::sleep(self.poll_delay);
            self.polls.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        }

        fn execute_research_test(
            &mut self,
            request: ResearchTestRequest,
        ) -> Result<ResearchTestResult, LogNookError> {
            let ResearchTestRequest::OemCandidate(spec) = request else {
                unreachable!("only OEM polling is scheduled in this test")
            };
            self.requests.fetch_add(1, Ordering::SeqCst);
            if self.fail_oem {
                return Err(LogNookError::transient("OEM fixture timeout"));
            }
            Ok(ResearchTestResult::OemCandidate(OemCandidateTryResult {
                candidate_id: spec.candidate.candidate_id,
                exact_adapter_command: "fixture read".into(),
                adapter: DeviceDescriptor {
                    stable_id: "fixture-adapter".into(),
                    hardware_family: "fixture".into(),
                    firmware: None,
                    path: None,
                },
                protocol: "fixture CAN".into(),
                started_at_unix_ms: 1_000,
                latency_ms: 12,
                outcome: OemCandidateOutcome::Positive,
                raw_response: "fixture response".into(),
                responder_header: Some("7E8".into()),
                response_payload: vec![0x61, 0x01, 0x10, 0x20],
                negative_response_code: None,
                decoded_value: Some(OemCandidateDecodedValue {
                    raw_value: "16".into(),
                    value: Some(16.0),
                    enum_value: None,
                    unit: "rpm".into(),
                    formula: "raw".into(),
                    within_catalog_range: Some(true),
                }),
                decode_error: None,
                error: None,
                evidence_saved: false,
                evidence_save_error: None,
            }))
        }
    }

    fn polling_candidate(candidate_id: &str, bit_offset: u32) -> OemCandidateTrySpec {
        OemCandidateTrySpec {
            source_policy: crate::OemCandidateSourcePolicy::IndexedPack,
            candidate: OemCandidate {
                candidate_id: candidate_id.into(),
                source_id: "fixture-source".into(),
                family: "Toyota".into(),
                brand: "Scion".into(),
                model_scope: "xB".into(),
                service: "21".into(),
                identifier: "01".into(),
                request_header: "7E0".into(),
                response_header: "7E8".into(),
                frequency_hz: Some(1.0),
                module_type: "Engine".into(),
                category: "Engine".into(),
                name: candidate_id.into(),
                signal_source_id: "fixture-2101".into(),
                bit_offset: Some(bit_offset),
                bit_length: Some(8),
                formula: "raw".into(),
                decoder_json: format!("{{\"bix\":{bit_offset},\"len\":8,\"unit\":\"rpm\"}}"),
                unit: "rpm".into(),
                year_filter_json: "{}".into(),
                ecu_filter: "7E0 → 7E8".into(),
                source_blob_sha: "fixture-sha".into(),
                research_state: "research".into(),
                vehicle_validation: "ecu_variant_verified".into(),
                auto_request: true,
                confidence: "verified".into(),
                notes: String::new(),
                suggested_metric: "rpm".into(),
                source_scope: "fixture".into(),
                applicability_specificity: 100,
                min_value: Some(0.0),
                max_value: Some(255.0),
                source_url: Some("https://fixture.test/source".into()),
                license: Some("fixture".into()),
                license_url: Some("https://fixture.test/license".into()),
            },
            value_format: "uint".into(),
        }
    }

    #[test]
    fn continuous_oem_poll_shares_one_request_and_publishes_each_channel() {
        let (events, event_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let recording_path =
            std::env::temp_dir().join(format!("lognook-oem-poll-{}.lognook", std::process::id()));
        let _ = std::fs::remove_file(&recording_path);
        pipeline.start_recording(recording_path.clone()).unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let mut acquisition = AcquisitionHandle::start(
            Box::new(OemPollingAdapter {
                requests: requests.clone(),
                polls: Arc::new(AtomicUsize::new(0)),
                fail_oem: false,
                poll_delay: Duration::ZERO,
            }),
            Vec::new(),
            pipeline.sender(),
            Arc::new(AtomicBool::new(false)),
            crate::diagnostics::noop_diagnostic_sink(),
            Some("fixture-adapter".into()),
        );
        acquisition
            .set_oem_poll_plan(Some(OemPollPlan {
                vehicle_id: "scion-2014".into(),
                groups: vec![vec![
                    polling_candidate("scion-rpm", 0),
                    polling_candidate("scion-temp", 8),
                ]],
            }))
            .unwrap();

        let first = receive_sample(&event_rx);
        let second = receive_sample(&event_rx);
        assert_eq!(first.value, 16.0);
        assert_eq!(second.value, 32.0);
        assert!(first.source_id.contains("scion-2014"));
        assert_eq!(first.source_id, second.source_id);
        assert_eq!(first.raw_bytes, second.raw_bytes);
        assert_ne!(first.signal_id, second.signal_id);
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        let status = acquisition.oem_polling_status();
        assert!(status.active);
        assert_eq!(status.signal_count, 2);
        assert_eq!(status.request_count, 1);
        assert_eq!(status.successful_requests, 1);
        assert_eq!(status.samples_published, 2);
        acquisition.stop().unwrap();
        assert!(!acquisition.oem_polling_status().active);
        let summary = pipeline.stop_recording().unwrap();
        let recording = crate::read_recording(&summary.path).unwrap();
        assert_eq!(recording.samples.len(), 2);
        assert_eq!(
            recording.samples[0].raw_bytes,
            Some(vec![0x61, 0x01, 0x10, 0x20])
        );
        let _ = std::fs::remove_file(recording_path);
    }

    #[test]
    fn oem_polling_uses_the_capture_speed_instead_of_a_fixed_one_second_delay() {
        let (events, _event_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let requests = Arc::new(AtomicUsize::new(0));
        let mut acquisition = AcquisitionHandle::start(
            Box::new(OemPollingAdapter {
                requests: requests.clone(),
                polls: Arc::new(AtomicUsize::new(0)),
                fail_oem: false,
                poll_delay: Duration::ZERO,
            }),
            Vec::new(),
            pipeline.sender(),
            Arc::new(AtomicBool::new(false)),
            crate::diagnostics::noop_diagnostic_sink(),
            Some("fixture-adapter".into()),
        );
        acquisition
            .set_oem_poll_plan(Some(OemPollPlan {
                vehicle_id: "scion-2014".into(),
                groups: vec![vec![polling_candidate("scion-rpm", 0)]],
            }))
            .unwrap();

        let deadline = std::time::Instant::now() + Duration::from_millis(700);
        while requests.load(Ordering::SeqCst) < 4 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }

        assert!(requests.load(Ordering::SeqCst) >= 4);
        assert!(
            acquisition
                .oem_polling_status()
                .observed_request_rate_hz
                .is_some_and(|rate| rate >= 5.0)
        );
        acquisition.stop().unwrap();
    }

    #[test]
    fn fast_oem_poll_runs_between_slow_live_sample_cycles() {
        let (events, _event_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let requests = Arc::new(AtomicUsize::new(0));
        let mut acquisition = AcquisitionHandle::start(
            Box::new(OemPollingAdapter {
                requests: requests.clone(),
                polls: Arc::new(AtomicUsize::new(0)),
                fail_oem: false,
                poll_delay: Duration::from_millis(120),
            }),
            Vec::new(),
            pipeline.sender(),
            Arc::new(AtomicBool::new(false)),
            crate::diagnostics::noop_diagnostic_sink(),
            Some("fixture-adapter".into()),
        );
        acquisition
            .set_oem_poll_plan(Some(OemPollPlan {
                vehicle_id: "scion-2014".into(),
                groups: vec![vec![polling_candidate("scion-rpm", 0)]],
            }))
            .unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while requests.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }

        assert!(requests.load(Ordering::SeqCst) > 0);
        acquisition.stop().unwrap();
    }

    #[test]
    fn continuous_oem_request_errors_do_not_stop_standard_polling() {
        let (events, event_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let requests = Arc::new(AtomicUsize::new(0));
        let polls = Arc::new(AtomicUsize::new(0));
        let mut acquisition = AcquisitionHandle::start(
            Box::new(OemPollingAdapter {
                requests: requests.clone(),
                polls: polls.clone(),
                fail_oem: true,
                poll_delay: Duration::ZERO,
            }),
            Vec::new(),
            pipeline.sender(),
            Arc::new(AtomicBool::new(false)),
            crate::diagnostics::noop_diagnostic_sink(),
            Some("fixture-adapter".into()),
        );
        acquisition
            .set_oem_poll_plan(Some(OemPollPlan {
                vehicle_id: "scion-2014".into(),
                groups: vec![vec![polling_candidate("scion-rpm", 0)]],
            }))
            .unwrap();

        let until = std::time::Instant::now() + Duration::from_secs(2);
        while acquisition.oem_polling_status().failed_requests == 0
            && std::time::Instant::now() < until
        {
            thread::sleep(Duration::from_millis(5));
        }
        let polls_after_error = polls.load(Ordering::SeqCst);
        thread::sleep(Duration::from_millis(180));
        assert!(requests.load(Ordering::SeqCst) >= 1);
        assert!(polls.load(Ordering::SeqCst) > polls_after_error);
        assert!(acquisition.is_running());
        assert!(acquisition.oem_polling_status().failed_requests >= 1);
        assert!(
            event_rx
                .try_iter()
                .all(|event| matches!(event, EngineEvent::Sample(_)))
        );
        acquisition.stop().unwrap();
    }

    #[test]
    fn unsupported_adapter_rejects_oem_plan_before_transmitting() {
        let (events, _event_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let (research_started, _started_rx) = mpsc::channel();
        let (_release, release_research) = mpsc::channel();
        let mut acquisition = AcquisitionHandle::start(
            Box::new(ResearchAdapter {
                operations: Arc::new(AdapterOperations::default()),
                research_started,
                release_research,
                fail_next_research: false,
                poll_delay: Duration::ZERO,
                polls: 0,
            }),
            Vec::new(),
            pipeline.sender(),
            Arc::new(AtomicBool::new(false)),
            crate::diagnostics::noop_diagnostic_sink(),
            Some("fixture-adapter".into()),
        );
        let error = acquisition
            .set_oem_poll_plan(Some(OemPollPlan {
                vehicle_id: "scion-2014".into(),
                groups: vec![vec![polling_candidate("scion-rpm", 0)]],
            }))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("does not support continuous OEM")
        );
        assert_eq!(acquisition.oem_polling_status().request_count, 0);
        acquisition.stop().unwrap();
    }

    struct SlowPollingAdapter(ResearchAdapter);

    impl HardwareAdapter for SlowPollingAdapter {
        fn connect(&mut self) -> Result<ConnectionCapabilities, LogNookError> {
            self.0.connect()
        }

        fn read_samples(
            &mut self,
            signals: &[SignalDefinition],
        ) -> Result<Vec<Sample>, LogNookError> {
            // Bound the test even if continuously overdue polls starve the pending request.
            if self.0.polls >= 3 {
                return Err(LogNookError::new("slow adapter fixture exhausted"));
            }
            self.0.read_samples(signals)
        }

        fn execute_research_test(
            &mut self,
            request: ResearchTestRequest,
        ) -> Result<ResearchTestResult, LogNookError> {
            self.0.execute_research_test(request)
        }
    }

    #[test]
    fn research_request_progresses_when_live_poll_exceeds_interval() {
        let (events, event_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let operations = Arc::new(AdapterOperations::default());
        let (started, _started_rx) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let mut acquisition = AcquisitionHandle::start(
            Box::new(SlowPollingAdapter(ResearchAdapter {
                operations: operations.clone(),
                research_started: started,
                release_research: release_rx,
                fail_next_research: false,
                poll_delay: Duration::from_millis(120),
                polls: 0,
            })),
            Vec::new(),
            pipeline.sender(),
            Arc::new(AtomicBool::new(false)),
            crate::diagnostics::noop_diagnostic_sink(),
            None,
        );
        assert_eq!(receive_sample(&event_rx).value, 1.0);
        release.send(()).unwrap();
        acquisition
            .execute_research_test(ResearchTestRequest::A30ReadTest(
                A30ReadTest::Mode01EngineRpm,
            ))
            .unwrap();
        assert_eq!(receive_sample(&event_rx).value, 2.0);
        acquisition.stop().unwrap();
        let calls = operations.calls.lock().unwrap();
        let research_index = calls
            .iter()
            .position(|(operation, _)| *operation == "research")
            .unwrap();
        assert_eq!(calls[research_index - 1].0, "poll");
        assert_eq!(operations.max_active.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn research_request_runs_on_acquisition_owner() {
        let (events, event_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let operations = Arc::new(AdapterOperations::default());
        let (started, started_rx) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let mut acquisition = AcquisitionHandle::start(
            Box::new(ResearchAdapter {
                operations: operations.clone(),
                research_started: started,
                release_research: release_rx,
                fail_next_research: false,
                poll_delay: Duration::ZERO,
                polls: 0,
            }),
            Vec::new(),
            pipeline.sender(),
            Arc::new(AtomicBool::new(false)),
            crate::diagnostics::noop_diagnostic_sink(),
            None,
        );
        assert_eq!(receive_sample(&event_rx).value, 1.0);
        thread::scope(|scope| {
            let request = scope.spawn(|| {
                acquisition.execute_research_test(ResearchTestRequest::A30ReadTest(
                    A30ReadTest::Mode01EngineRpm,
                ))
            });
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            release.send(()).unwrap();
            let ResearchTestResult::A30ReadTest(result) = request.join().unwrap().unwrap() else {
                panic!("wrong result variant")
            };
            assert_eq!(result.adapter.stable_id, "active-adapter");
            assert_eq!(result.outcome, A30ReadOutcome::NoResponse);
        });
        assert_eq!(receive_sample(&event_rx).value, 2.0);
        acquisition.stop().unwrap();
        let calls = operations.calls.lock().unwrap();
        let owner = calls[0].1;
        assert_ne!(owner, thread::current().id());
        assert!(calls.iter().all(|(_, thread)| *thread == owner));
        assert_eq!(operations.max_active.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn research_request_waits_for_live_poll() {
        let (events, event_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let operations = Arc::new(AdapterOperations::default());
        let (started, started_rx) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let mut acquisition = AcquisitionHandle::start(
            Box::new(ResearchAdapter {
                operations: operations.clone(),
                research_started: started,
                release_research: release_rx,
                fail_next_research: false,
                poll_delay: Duration::ZERO,
                polls: 0,
            }),
            Vec::new(),
            pipeline.sender(),
            Arc::new(AtomicBool::new(false)),
            crate::diagnostics::noop_diagnostic_sink(),
            None,
        );
        assert_eq!(receive_sample(&event_rx).value, 1.0);
        thread::scope(|scope| {
            let first = scope.spawn(|| {
                acquisition.execute_research_test(ResearchTestRequest::A30ReadTest(
                    A30ReadTest::Mode01EngineRpm,
                ))
            });
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            // Queue the second request before making the in-flight request exceed the poll interval.
            let (reply, response) = mpsc::channel();
            acquisition
                .commands
                .send(WorkerCommand::ResearchTest(
                    ResearchTestRequest::A30ReadTest(A30ReadTest::Mode01EngineRpm),
                    reply,
                ))
                .unwrap();
            thread::sleep(Duration::from_millis(120));
            release.send(()).unwrap();
            first.join().unwrap().unwrap();
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let calls = operations.calls.lock().unwrap();
            let research_indices = calls
                .iter()
                .enumerate()
                .filter_map(|(index, (operation, _))| (*operation == "research").then_some(index))
                .collect::<Vec<_>>();
            assert_eq!(research_indices.len(), 2);
            assert!(
                calls[research_indices[0] + 1..research_indices[1]]
                    .iter()
                    .any(|(operation, _)| *operation == "poll")
            );
            drop(calls);
            release.send(()).unwrap();
            response
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap();
        });
        assert_eq!(receive_sample(&event_rx).value, 2.0);
        acquisition.stop().unwrap();
        assert_eq!(operations.max_active.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn research_request_error_returns_without_overlapping_poll() {
        let (events, event_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let operations = Arc::new(AdapterOperations::default());
        let (started, started_rx) = mpsc::channel();
        let (release, release_rx) = mpsc::channel();
        let mut acquisition = AcquisitionHandle::start(
            Box::new(ResearchAdapter {
                operations: operations.clone(),
                research_started: started,
                release_research: release_rx,
                fail_next_research: true,
                poll_delay: Duration::ZERO,
                polls: 0,
            }),
            Vec::new(),
            pipeline.sender(),
            Arc::new(AtomicBool::new(false)),
            crate::diagnostics::noop_diagnostic_sink(),
            None,
        );
        assert_eq!(receive_sample(&event_rx).value, 1.0);
        thread::scope(|scope| {
            let request = scope.spawn(|| {
                acquisition.execute_research_test(ResearchTestRequest::A30ReadTest(
                    A30ReadTest::Mode01EngineRpm,
                ))
            });
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            thread::sleep(Duration::from_millis(120));
            release.send(()).unwrap();
            assert_eq!(
                request.join().unwrap().unwrap_err().to_string(),
                "research transport error"
            );
        });
        assert_eq!(receive_sample(&event_rx).value, 2.0);
        assert!(acquisition.is_running());
        thread::scope(|scope| {
            let next = scope.spawn(|| {
                acquisition.execute_research_test(ResearchTestRequest::A30ReadTest(
                    A30ReadTest::Mode01EngineRpm,
                ))
            });
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            release.send(()).unwrap();
            next.join().unwrap().unwrap();
        });
        assert_eq!(receive_sample(&event_rx).value, 3.0);
        acquisition.stop().unwrap();
        assert_eq!(operations.max_active.load(Ordering::SeqCst), 1);
        assert!(
            event_rx
                .try_iter()
                .all(|event| matches!(event, EngineEvent::Sample(_)))
        );
    }

    struct TimedOutAdapter;

    impl HardwareAdapter for TimedOutAdapter {
        fn connect(&mut self) -> Result<ConnectionCapabilities, LogNookError> {
            Ok(ConnectionCapabilities {
                device: DeviceDescriptor {
                    stable_id: "test-timeout".into(),
                    hardware_family: "test".into(),
                    firmware: None,
                    path: None,
                },
                protocol: "test".into(),
                read_only: true,
                diagnostics: Default::default(),
                supported_signals: Vec::new(),
            })
        }

        fn read_samples(&mut self, _: &[SignalDefinition]) -> Result<Vec<Sample>, LogNookError> {
            Err(LogNookError::new("response timed out"))
        }
    }

    struct TransientAdapter {
        calls: mpsc::Sender<usize>,
        call_count: usize,
        failures_before_success: usize,
        disconnected: Arc<AtomicBool>,
    }

    impl HardwareAdapter for TransientAdapter {
        fn connect(&mut self) -> Result<ConnectionCapabilities, LogNookError> {
            TimedOutAdapter.connect()
        }

        fn read_samples(&mut self, _: &[SignalDefinition]) -> Result<Vec<Sample>, LogNookError> {
            self.call_count += 1;
            let _ = self.calls.send(self.call_count);
            if self.call_count <= self.failures_before_success {
                return Err(LogNookError::transient("adapter response timed out"));
            }
            Ok(Vec::new())
        }

        fn disconnect(&mut self) {
            self.disconnected
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }

    #[test]
    fn adapter_read_failure_reports_disconnected_and_clears_running_state() {
        let (tx, rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = tx.send(event);
        }));
        let running = Arc::new(AtomicBool::new(true));
        let mut acquisition = AcquisitionHandle::start(
            Box::new(TimedOutAdapter),
            Vec::new(),
            pipeline.sender(),
            running.clone(),
            crate::diagnostics::noop_diagnostic_sink(),
            None,
        );
        let error = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let disconnected = rx.recv_timeout(Duration::from_secs(1)).unwrap();

        assert!(matches!(error, EngineEvent::Error(_)));
        assert_eq!(disconnected, EngineEvent::Disconnected);
        assert!(!running.load(std::sync::atomic::Ordering::Relaxed));
        acquisition.stop().unwrap();
    }

    #[test]
    fn transient_read_timeout_retries_and_keeps_the_session_connected() {
        let (calls, call_rx) = mpsc::channel();
        let (events, event_rx) = mpsc::channel();
        let (diagnostics, diagnostic_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let running = Arc::new(AtomicBool::new(false));
        let disconnected = Arc::new(AtomicBool::new(false));
        let mut acquisition = AcquisitionHandle::start(
            Box::new(TransientAdapter {
                calls,
                call_count: 0,
                failures_before_success: 1,
                disconnected: disconnected.clone(),
            }),
            Vec::new(),
            pipeline.sender(),
            running.clone(),
            Arc::new(move |event| {
                let _ = diagnostics.send(event);
            }),
            None,
        );

        assert_eq!(call_rx.recv_timeout(Duration::from_secs(1)).unwrap(), 1);
        assert_eq!(call_rx.recv_timeout(Duration::from_secs(1)).unwrap(), 2);
        for phase in [
            crate::DiagnosticPhase::Started,
            crate::DiagnosticPhase::Failed,
            crate::DiagnosticPhase::Started,
            crate::DiagnosticPhase::Succeeded,
        ] {
            let event = diagnostic_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(event.phase, phase);
            if phase == crate::DiagnosticPhase::Failed {
                assert_eq!(event.transient, Some(true));
                assert_eq!(event.detail.as_deref(), Some("adapter response timed out"));
                assert!(event.duration_ms.is_some());
            }
        }
        assert!(acquisition.is_running());
        assert!(!disconnected.load(std::sync::atomic::Ordering::Acquire));
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));

        acquisition.stop().unwrap();
        assert!(!acquisition.is_running());
        assert!(disconnected.load(std::sync::atomic::Ordering::Acquire));
        assert!(matches!(
            event_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    }

    #[test]
    fn three_consecutive_transient_read_timeouts_end_the_session() {
        let (calls, call_rx) = mpsc::channel();
        let (events, event_rx) = mpsc::channel();
        let (diagnostic_tx, diagnostic_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let running = Arc::new(AtomicBool::new(false));
        let disconnected = Arc::new(AtomicBool::new(false));
        let mut acquisition = AcquisitionHandle::start(
            Box::new(TransientAdapter {
                calls,
                call_count: 0,
                failures_before_success: usize::MAX,
                disconnected: disconnected.clone(),
            }),
            Vec::new(),
            pipeline.sender(),
            running.clone(),
            Arc::new(move |event| {
                let _ = diagnostic_tx.send(event);
            }),
            None,
        );

        for expected_call in 1..=3 {
            assert_eq!(
                call_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
                expected_call
            );
        }
        for expected in 1..=3 {
            let start = diagnostic_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(start.phase, crate::DiagnosticPhase::Started);
            let failure = diagnostic_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(failure.phase, crate::DiagnosticPhase::Failed);
            assert_eq!(
                serde_json::to_value(failure).unwrap()["consecutive_failures"],
                expected
            );
        }
        let error = event_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(
            matches!(error, EngineEvent::Error(message) if message.contains("3 consecutive transient failures"))
        );
        assert_eq!(
            event_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            EngineEvent::Disconnected
        );
        assert!(!acquisition.is_running());
        assert!(disconnected.load(std::sync::atomic::Ordering::Acquire));

        acquisition.stop().unwrap();
    }

    struct ScheduledOemAdapter {
        events: Arc<Mutex<Vec<&'static str>>>,
        sample_delay: Duration,
        failing_group: Option<&'static str>,
        out_of_range_value: bool,
    }

    impl HardwareAdapter for ScheduledOemAdapter {
        fn validate_oem_candidate_poll(
            &self,
            spec: &OemCandidateTrySpec,
        ) -> Result<(), LogNookError> {
            crate::build_oem_candidate_command(spec).map(|_| ())
        }

        fn sample_interval(&self) -> Duration {
            Duration::ZERO
        }

        fn connect(&mut self) -> Result<ConnectionCapabilities, LogNookError> {
            unreachable!("the acquisition worker receives an already-connected adapter")
        }

        fn read_samples(&mut self, _: &[SignalDefinition]) -> Result<Vec<Sample>, LogNookError> {
            if !self.sample_delay.is_zero() {
                thread::sleep(self.sample_delay);
            }
            self.events.lock().unwrap().push("mode01");
            Ok(Vec::new())
        }

        fn execute_oem_poll_group(
            &mut self,
            group: &[OemCandidateTrySpec],
        ) -> Result<OemCandidateTryResult, LogNookError> {
            let spec = group.first().expect("group is non-empty");
            let id = spec.candidate.candidate_id.as_str();
            let event = if id.contains("group-a") {
                "oem-a"
            } else if id.contains("group-b") {
                "oem-b"
            } else {
                "oem"
            };
            self.events.lock().unwrap().push(event);
            if self.failing_group.is_some_and(|group| id.contains(group)) {
                return Err(LogNookError::transient("OEM fixture timeout"));
            }
            Ok(OemCandidateTryResult {
                candidate_id: spec.candidate.candidate_id.clone(),
                exact_adapter_command: "fixture read".into(),
                adapter: DeviceDescriptor {
                    stable_id: "fixture-adapter".into(),
                    hardware_family: "fixture".into(),
                    firmware: None,
                    path: None,
                },
                protocol: "fixture CAN".into(),
                started_at_unix_ms: 1_000,
                latency_ms: 12,
                outcome: OemCandidateOutcome::Positive,
                raw_response: "fixture response".into(),
                responder_header: Some("7E8".into()),
                response_payload: vec![0x61, 0x01, 0x10, 0x20],
                negative_response_code: None,
                decoded_value: Some(OemCandidateDecodedValue {
                    raw_value: "16".into(),
                    value: Some(if self.out_of_range_value { 999.0 } else { 16.0 }),
                    enum_value: None,
                    unit: "rpm".into(),
                    formula: "raw".into(),
                    within_catalog_range: Some(!self.out_of_range_value),
                }),
                decode_error: None,
                error: None,
                evidence_saved: false,
                evidence_save_error: None,
            })
        }
    }

    fn start_scheduled_oem(
        events: Arc<Mutex<Vec<&'static str>>>,
        sample_delay: Duration,
        failing_group: Option<&'static str>,
        out_of_range_value: bool,
        groups: Vec<Vec<OemCandidateTrySpec>>,
    ) -> (AcquisitionHandle, SamplePipeline, mpsc::Receiver<EngineEvent>) {
        let (tx, rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = tx.send(event);
        }));
        let acquisition = AcquisitionHandle::start(
            Box::new(ScheduledOemAdapter {
                events,
                sample_delay,
                failing_group,
                out_of_range_value,
            }),
            Vec::new(),
            pipeline.sender(),
            Arc::new(AtomicBool::new(false)),
            crate::diagnostics::noop_diagnostic_sink(),
            Some("fixture-adapter".into()),
        );
        acquisition
            .set_oem_poll_plan(Some(OemPollPlan {
                vehicle_id: "scion-2014".into(),
                groups,
            }))
            .unwrap();
        (acquisition, pipeline, rx)
    }

    #[test]
    fn failing_oem_group_backs_off_while_healthy_group_polls_fast() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut acquisition, _pipeline, _events) = start_scheduled_oem(
            events.clone(),
            Duration::ZERO,
            Some("group-a"),
            false,
            vec![
                vec![polling_candidate("group-a", 0)],
                vec![polling_candidate("group-b", 8)],
            ],
        );
        thread::sleep(Duration::from_millis(250));
        acquisition.stop().unwrap();
        let events = events.lock().unwrap();
        let failed_polls = events.iter().filter(|event| **event == "oem-a").count();
        let healthy_polls = events.iter().filter(|event| **event == "oem-b").count();
        assert!(failed_polls >= 2, "failed group polls: {failed_polls}");
        assert!(healthy_polls >= 10, "healthy group polls: {healthy_polls}");
        assert!(
            healthy_polls > failed_polls * 2,
            "failed={failed_polls} healthy={healthy_polls}"
        );
    }

    #[test]
    fn out_of_range_readings_do_not_back_off_oem_polling() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut acquisition, _pipeline, _events) = start_scheduled_oem(
            events.clone(),
            Duration::ZERO,
            None,
            true,
            vec![vec![polling_candidate("group-a", 0)]],
        );
        thread::sleep(Duration::from_millis(180));
        let status = acquisition.oem_polling_status();
        acquisition.stop().unwrap();
        let polls = events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| **event == "oem-a")
            .count();
        assert!(polls >= 10, "out-of-range group backed off: {polls} polls");
        assert!(status.successful_requests >= 10);
        assert!(status.failed_signals == 0);
    }

    #[test]
    fn mode01_and_two_oem_groups_interleave_fairly_on_self_paced_adapter() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (mut acquisition, _pipeline, _events) = start_scheduled_oem(
            events.clone(),
            Duration::from_millis(2),
            None,
            false,
            vec![
                vec![polling_candidate("group-a", 0)],
                vec![polling_candidate("group-b", 8)],
            ],
        );
        thread::sleep(Duration::from_millis(220));
        acquisition.stop().unwrap();
        let events = events.lock().unwrap();
        let mode01 = events.iter().filter(|event| **event == "mode01").count();
        let group_a = events.iter().filter(|event| **event == "oem-a").count();
        let group_b = events.iter().filter(|event| **event == "oem-b").count();
        assert!(mode01 >= 5, "mode01={mode01}");
        assert!(group_a >= 3, "group_a={group_a}");
        assert!(group_b >= 3, "group_b={group_b}");
    }

    fn mode22_polling_candidate(candidate_id: &str, did: &str) -> OemCandidateTrySpec {
        let mut spec = polling_candidate(candidate_id, 0);
        spec.candidate.service = "22".into();
        spec.candidate.identifier = did.into();
        spec.candidate.signal_source_id = format!("fixture-22-{did}");
        spec.candidate.decoder_json = r#"{"bix":0,"len":8,"unit":"rpm"}"#.into();
        spec
    }

    struct MultiDidFallbackAdapter {
        batch_calls: Arc<AtomicUsize>,
        single_groups: Arc<Mutex<Vec<Vec<String>>>>,
        disconnected: Arc<AtomicBool>,
    }

    impl HardwareAdapter for MultiDidFallbackAdapter {
        fn validate_oem_candidate_poll(
            &self,
            spec: &OemCandidateTrySpec,
        ) -> Result<(), LogNookError> {
            crate::build_oem_candidate_command(spec).map(|_| ())
        }

        fn sample_interval(&self) -> Duration {
            Duration::ZERO
        }

        fn connect(&mut self) -> Result<ConnectionCapabilities, LogNookError> {
            unreachable!("the acquisition worker receives an already-connected adapter")
        }

        fn read_samples(&mut self, _: &[SignalDefinition]) -> Result<Vec<Sample>, LogNookError> {
            Ok(Vec::new())
        }

        fn execute_oem_multi_did_group(
            &mut self,
            group: &[OemCandidateTrySpec],
        ) -> Result<Vec<OemCandidateTryResult>, LogNookError> {
            self.batch_calls.fetch_add(1, Ordering::SeqCst);
            Ok(group
                .iter()
                .map(|spec| OemCandidateTryResult {
                    candidate_id: spec.candidate.candidate_id.clone(),
                    exact_adapter_command: "fixture batch".into(),
                    adapter: DeviceDescriptor {
                        stable_id: "fixture-adapter".into(),
                        hardware_family: "fixture".into(),
                        firmware: None,
                        path: None,
                    },
                    protocol: "fixture CAN".into(),
                    started_at_unix_ms: 1_000,
                    latency_ms: 5,
                    outcome: OemCandidateOutcome::NegativeResponse,
                    raw_response: "fixture 7F 22 13".into(),
                    responder_header: Some("7E8".into()),
                    response_payload: vec![0x7F, 0x22, 0x13],
                    negative_response_code: Some(0x13),
                    decoded_value: None,
                    decode_error: None,
                    error: Some("ECU returned NRC 0x13".into()),
                    evidence_saved: false,
                    evidence_save_error: None,
                })
                .collect())
        }

        fn execute_oem_poll_group(
            &mut self,
            group: &[OemCandidateTrySpec],
        ) -> Result<OemCandidateTryResult, LogNookError> {
            self.single_groups.lock().unwrap().push(
                group
                    .iter()
                    .map(|spec| spec.candidate.identifier.clone())
                    .collect(),
            );
            let spec = group.first().expect("group is non-empty");
            let did = u16::from_str_radix(&spec.candidate.identifier, 16).unwrap();
            let (value, raw) = match did {
                0xF40C => (16.0, 0x10),
                0xF40D => (32.0, 0x20),
                0xF405 => (48.0, 0x30),
                _ => (0.0, 0),
            };
            Ok(OemCandidateTryResult {
                candidate_id: spec.candidate.candidate_id.clone(),
                exact_adapter_command: "fixture read".into(),
                adapter: DeviceDescriptor {
                    stable_id: "fixture-adapter".into(),
                    hardware_family: "fixture".into(),
                    firmware: None,
                    path: None,
                },
                protocol: "fixture CAN".into(),
                started_at_unix_ms: 1_000,
                latency_ms: 12,
                outcome: OemCandidateOutcome::Positive,
                raw_response: "fixture response".into(),
                responder_header: Some("7E8".into()),
                response_payload: vec![0x62, (did >> 8) as u8, did as u8, raw],
                negative_response_code: None,
                decoded_value: Some(OemCandidateDecodedValue {
                    raw_value: raw.to_string(),
                    value: Some(value),
                    enum_value: None,
                    unit: "rpm".into(),
                    formula: "raw".into(),
                    within_catalog_range: Some(true),
                }),
                decode_error: None,
                error: None,
                evidence_saved: false,
                evidence_save_error: None,
            })
        }

        fn disconnect(&mut self) {
            self.disconnected.store(true, Ordering::Release);
        }
    }

    #[test]
    fn mode22_multi_did_batch_rejection_splits_groups_without_disconnect() {
        let batch_calls = Arc::new(AtomicUsize::new(0));
        let single_groups = Arc::new(Mutex::new(Vec::new()));
        let disconnected = Arc::new(AtomicBool::new(false));
        let (events, event_rx) = mpsc::channel();
        let pipeline = SamplePipeline::new(Arc::new(move |event| {
            let _ = events.send(event);
        }));
        let mut acquisition = AcquisitionHandle::start(
            Box::new(MultiDidFallbackAdapter {
                batch_calls: batch_calls.clone(),
                single_groups: single_groups.clone(),
                disconnected: disconnected.clone(),
            }),
            Vec::new(),
            pipeline.sender(),
            Arc::new(AtomicBool::new(false)),
            crate::diagnostics::noop_diagnostic_sink(),
            Some("fixture-adapter".into()),
        );
        acquisition
            .set_oem_poll_plan(Some(OemPollPlan {
                vehicle_id: "scion-2014".into(),
                groups: vec![vec![
                    mode22_polling_candidate("multi-a", "F40C"),
                    mode22_polling_candidate("multi-b", "F40D"),
                    mode22_polling_candidate("multi-c", "F405"),
                ]],
            }))
            .unwrap();
        let mut samples = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while samples.len() < 3 && Instant::now() < deadline {
            if let Ok(EngineEvent::Sample(sample)) =
                event_rx.recv_timeout(Duration::from_millis(100))
            {
                samples.push(sample);
            }
        }
        assert_eq!(samples.len(), 3, "samples: {samples:?}");
        assert_eq!(batch_calls.load(Ordering::SeqCst), 1);
        let groups = single_groups.lock().unwrap().clone();
        assert!(groups.len() >= 3);
        assert!(groups.iter().all(|group| group.len() == 1));
        for did in ["F40C", "F40D", "F405"] {
            assert!(groups.iter().any(|group| group == &vec![did.to_string()]));
        }
        let mut values = samples
            .iter()
            .map(|sample| sample.value)
            .collect::<Vec<_>>();
        values.sort_by(f64::total_cmp);
        assert_eq!(values, [16.0, 32.0, 48.0]);
        assert!(!disconnected.load(Ordering::Acquire));
        acquisition.stop().unwrap();
        assert!(disconnected.load(Ordering::Acquire));
    }
}
