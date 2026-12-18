#[cfg(any(test, all(target_os = "windows", target_arch = "x86")))]
mod j2534;
#[cfg(any(test, all(target_os = "windows", target_arch = "x86")))]
mod registry;
#[cfg(any(test, all(target_os = "windows", target_arch = "x86")))]
mod session;

#[cfg(all(target_os = "windows", target_arch = "x86"))]
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86")))]
fn main() {
    eprintln!("The LogNook J2534 worker must run as 32-bit Windows.");
    std::process::exit(2);
}

#[cfg(all(target_os = "windows", target_arch = "x86"))]
fn run() -> Result<(), String> {
    use lognook_j2534_protocol::{
        MAX_MESSAGE_BYTES, WorkerErrorKind, WorkerResponse, decode_request_line,
        encode_response_line,
    };
    use std::io::{self, BufReader, BufWriter, Write};

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut input = BufReader::new(stdin.lock());
    let mut output = BufWriter::new(stdout.lock());
    let mut session: Option<session::J2534Session> = None;

    while let Some(line) =
        read_bounded_line(&mut input, MAX_MESSAGE_BYTES).map_err(|error| error.to_string())?
    {
        let started = std::time::Instant::now();
        let mut progress_error = None;
        let mut progress = |stage: &str| {
            if progress_error.is_none() {
                progress_error = write_progress(&mut output, stage, started).err();
            }
        };
        let response = match decode_request_line(&line) {
            Ok(request) => handle_request(request, &mut session, &mut progress),
            Err(error) => WorkerResponse::Error {
                kind: WorkerErrorKind::IpcFailure,
                message: error.to_string(),
            },
        };
        if let Some(error) = progress_error {
            return Err(error.to_string());
        }
        let encoded = encode_response_line(&response).unwrap_or_else(|_| {
            encode_response_line(&WorkerResponse::Error {
                kind: WorkerErrorKind::IpcFailure,
                message: "Worker response exceeds the IPC message limit".into(),
            })
            .expect("short worker error fits the IPC message limit")
        });
        output
            .write_all(&encoded)
            .map_err(|error| error.to_string())?;
        output.flush().map_err(|error| error.to_string())?;
    }
    drop(session);
    Ok(())
}

#[cfg(all(target_os = "windows", target_arch = "x86"))]
fn mode01_failure_drops_session(kind: &lognook_j2534_protocol::WorkerErrorKind) -> bool {
    use lognook_j2534_protocol::WorkerErrorKind;
    matches!(
        kind,
        WorkerErrorKind::ProviderOpenFailed
            | WorkerErrorKind::UnsupportedApi
            | WorkerErrorKind::ChannelFailed
            | WorkerErrorKind::PassThruFailed
            | WorkerErrorKind::IpcFailure
    )
}

#[cfg(all(target_os = "windows", target_arch = "x86"))]
fn handle_request(
    request: lognook_j2534_protocol::WorkerRequest,
    session: &mut Option<session::J2534Session>,
    progress: &mut dyn FnMut(&str),
) -> lognook_j2534_protocol::WorkerResponse {
    use j2534::{DynamicJ2534, J2534Failure};
    use lognook_j2534_protocol::{WorkerErrorKind, WorkerRequest, WorkerResponse};

    let failed = |error: J2534Failure| WorkerResponse::Error {
        kind: error.kind,
        message: error.message,
    };
    if session.as_ref().is_some_and(session::J2534Session::is_medg981)
        && !matches!(
            &request,
            WorkerRequest::ReadMedg981 { .. }
                | WorkerRequest::DrainMedg981 { .. }
                | WorkerRequest::Disconnect
        )
    {
        return WorkerResponse::Error {
            kind: WorkerErrorKind::ChannelFailed,
            message: "MEDG9.8.1 mode accepts its dedicated telemetry reads and disconnect".into(),
        };
    }
    match request {
        WorkerRequest::ListProviders => {
            progress("provider_resolution");
            match registry::list_openport2_providers() {
                Ok(discovery) => WorkerResponse::Providers {
                    providers: discovery.providers,
                    diagnostics: discovery.diagnostics,
                },
                Err(error) => failed(error),
            }
        }
        WorkerRequest::Identify { provider_id } => {
            if session.is_some() {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "Disconnect the current provider before identifying another".into(),
                };
            }
            let result = (|| {
                progress("provider_resolution");
                let provider = registry::resolve_openport2_provider(&provider_id)?;
                progress("dll_loading");
                let api = DynamicJ2534::load(&provider.dll_path)?;
                progress("passthru_open");
                let mut opened = session::J2534Session::open(Box::new(api))?;
                progress("version_read");
                opened.identity()
            })();
            match result {
                Ok(identity) => WorkerResponse::Identity { identity },
                Err(error) => failed(error),
            }
        }
        WorkerRequest::Connect { provider_id } => {
            if session.is_some() {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "A J2534 provider is already connected".into(),
                };
            }
            let result = (|| {
                progress("provider_resolution");
                let provider = registry::resolve_openport2_provider(&provider_id)?;
                progress("dll_loading");
                let api = DynamicJ2534::load(&provider.dll_path)?;
                progress("passthru_open");
                let mut opened = session::J2534Session::open(Box::new(api))?;
                let identity = opened.connect_with_progress(progress)?;
                Ok::<_, J2534Failure>((opened, identity))
            })();
            match result {
                Ok((opened, identity)) => {
                    *session = Some(opened);
                    WorkerResponse::Connected { identity }
                }
                Err(error) => failed(error),
            }
        }
        WorkerRequest::ConnectSubaruSsm { provider_id } => {
            if session.is_some() {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "A J2534 provider is already connected".into(),
                };
            }
            let result = (|| {
                progress("provider_resolution");
                let provider = registry::resolve_openport2_provider(&provider_id)?;
                progress("dll_loading");
                let api = DynamicJ2534::load(&provider.dll_path)?;
                progress("passthru_open");
                let mut opened = session::J2534Session::open(Box::new(api))?;
                let identity = opened.connect_subaru_ssm_with_progress(progress)?;
                Ok::<_, J2534Failure>((opened, identity))
            })();
            match result {
                Ok((opened, identity)) => {
                    *session = Some(opened);
                    WorkerResponse::Connected { identity }
                }
                Err(error) => failed(error),
            }
        }
        WorkerRequest::ConnectMedg981 { provider_id, can5 } => {
            if session.is_some() {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "A J2534 provider is already connected".into(),
                };
            }
            let result = (|| {
                progress("provider_resolution");
                let provider = registry::resolve_openport2_provider(&provider_id)?;
                progress("dll_loading");
                let api = DynamicJ2534::load(&provider.dll_path)?;
                progress("passthru_open");
                let mut opened = session::J2534Session::open(Box::new(api))?;
                let (identity, transport) = opened.connect_medg981_with_progress(can5, progress)?;
                Ok::<_, J2534Failure>((opened, identity, transport))
            })();
            match result {
                Ok((opened, identity, transport)) => {
                    *session = Some(opened);
                    WorkerResponse::Medg981Connected {
                        identity,
                        transport,
                    }
                }
                Err(error) => failed(error),
            }
        }
        WorkerRequest::ReadMedg981 { item } => {
            let Some(connected) = session.as_mut() else {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "Connect in MEDG9.8.1 mode first".into(),
                };
            };
            match connected.read_medg981(item) {
                Ok(data) => WorkerResponse::Medg981Data { item, data },
                Err(error) => failed(error),
            }
        }
        WorkerRequest::DrainMedg981 { timeout_ms } => {
            let Some(connected) = session.as_mut() else {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "Connect in MEDG9.8.1 mode first".into(),
                };
            };
            match connected.drain_medg981(timeout_ms) {
                Ok((transport, frames)) => WorkerResponse::Medg981Batch { transport, frames },
                Err(error) => failed(error),
            }
        }
        WorkerRequest::DiscoverMode01 => {
            let Some(connected) = session.as_mut() else {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "Connect a J2534 provider before PID discovery".into(),
                };
            };
            progress("mode01_discovery");
            match connected.discover_mode01() {
                Ok(responses) => WorkerResponse::Mode01Responses { responses },
                Err(error) => {
                    drop(session.take());
                    failed(error)
                }
            }
        }
        WorkerRequest::ReadMode01 { pid } => {
            let Some(connected) = session.as_mut() else {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "Connect a J2534 provider before reading a PID".into(),
                };
            };
            progress("pid_read");
            match connected.read_mode01(pid) {
                Ok(responses) => WorkerResponse::Mode01Responses { responses },
                Err(error) => {
                    if mode01_failure_drops_session(&error.kind) {
                        drop(session.take());
                    }
                    failed(error)
                }
            }
        }
        WorkerRequest::ReadMode01Batch { groups } => {
            let Some(connected) = session.as_mut() else {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "Connect a J2534 provider before reading PIDs".into(),
                };
            };
            match connected.read_mode01_batch(&groups) {
                Ok(groups) => {
                    if groups.iter().any(|group| {
                        matches!(
                            group,
                            lognook_j2534_protocol::Mode01BatchGroupResponse::Error {
                                kind,
                                ..
                            } if mode01_failure_drops_session(kind)
                        )
                    }) {
                        drop(session.take());
                    }
                    WorkerResponse::Mode01BatchResponses { groups }
                }
                Err(error) => {
                    if mode01_failure_drops_session(&error.kind) {
                        drop(session.take());
                    }
                    failed(error)
                }
            }
        }
        WorkerRequest::ReadMode09 { pid } => {
            let Some(connected) = session.as_mut() else {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "Connect a J2534 provider before reading an identity PID".into(),
                };
            };
            progress("mode09_identity_read");
            match connected.read_mode09(pid) {
                Ok(responses) => WorkerResponse::Mode09Responses { responses },
                // Keep the serialized channel open so one unavailable identity PID cannot hide later reads.
                Err(error) => failed(error),
            }
        }
        WorkerRequest::ReadMode06 { test_id } => {
            let Some(connected) = session.as_mut() else {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "Connect a J2534 provider before reading Mode 06".into(),
                };
            };
            progress("mode06_read");
            match connected.read_mode06(test_id) {
                Ok(responses) => WorkerResponse::Mode06Responses { responses },
                Err(error) => failed(error),
            }
        }
        WorkerRequest::ReadStandardDtc { service } => {
            let Some(connected) = session.as_mut() else {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "Connect a J2534 provider before a standard DTC operation".into(),
                };
            };
            progress(
                if service == lognook_j2534_protocol::StandardDtcService::Clear {
                    "dtc_clear"
                } else {
                    "dtc_read"
                },
            );
            match connected.read_standard_dtc(service) {
                Ok(responses) => WorkerResponse::StandardDtcResponses { responses },
                // Keep the channel alive for the next explicit read. Clear is sent only
                // once by the J2534 session and is never retried here.
                Err(error) => failed(error),
            }
        }
        WorkerRequest::ReadOemCandidate {
            candidate_id,
            source_id,
            source_blob_sha,
            source_url,
            license,
            license_url,
            request_id,
            response_id,
            request,
        } => {
            if let Err(error) = lognook_j2534_protocol::validate_oem_candidate_request_fields(
                &candidate_id,
                &source_id,
                &source_blob_sha,
                &source_url,
                &license,
                &license_url,
                request_id,
                response_id,
            ) {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::MalformedResponse,
                    message: error.to_string(),
                };
            }
            let Some(connected) = session.as_mut() else {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "Connect a J2534 provider before an OEM candidate read".into(),
                };
            };
            match connected.read_oem_candidate(request_id, response_id, request) {
                Ok(responses) => WorkerResponse::OemCandidateResponses { responses },
                // One candidate is one request. Preserve the serialized channel for later
                // explicit attempts, with no automatic retry after a failed exchange.
                Err(error) => failed(error),
            }
        }
        WorkerRequest::ReadSubaruCandidate {
            candidate_id,
            source_id,
            catalog_sha256,
            request_id,
            response_id,
            request,
        } => {
            if let Err(error) = lognook_j2534_protocol::validate_subaru_catalog_request_fields(
                &candidate_id,
                &source_id,
                &catalog_sha256,
                request_id,
                response_id,
            ) {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::MalformedResponse,
                    message: error.to_string(),
                };
            }
            let Some(connected) = session.as_mut() else {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "Connect a J2534 provider before a Subaru catalog read".into(),
                };
            };
            match connected.read_oem_candidate(request_id, response_id, request) {
                Ok(responses) => WorkerResponse::OemCandidateResponses { responses },
                Err(error) => failed(error),
            }
        }
        WorkerRequest::ReadSubaruSsmAddresses {
            candidate_ids,
            source_id,
            catalog_sha256,
            ecu_address,
            tool_address,
            addresses,
        } => {
            let Some(connected) = session.as_mut() else {
                return WorkerResponse::Error {
                    kind: WorkerErrorKind::ChannelFailed,
                    message: "Connect an OpenPort provider in Subaru SSM mode before an SSM read".into(),
                };
            };
            progress("subaru_ssm_read");
            match connected.read_subaru_ssm_addresses(
                &candidate_ids,
                &source_id,
                &catalog_sha256,
                ecu_address,
                tool_address,
                &addresses,
            ) {
                Ok(payload) => WorkerResponse::SubaruSsmRead { payload },
                Err(error) => failed(error),
            }
        }
        WorkerRequest::Disconnect => {
            drop(session.take());
            WorkerResponse::Disconnected
        }
    }
}

#[cfg(any(test, all(target_os = "windows", target_arch = "x86")))]
fn write_progress(
    output: &mut impl std::io::Write,
    stage: &str,
    started: std::time::Instant,
) -> std::io::Result<()> {
    let response = lognook_j2534_protocol::WorkerResponse::Progress {
        stage: stage.into(),
        detail: None,
        elapsed_ms: Some(started.elapsed().as_millis().min(u64::MAX as u128) as u64),
    };
    let line =
        lognook_j2534_protocol::encode_response_line(&response).map_err(std::io::Error::other)?;
    output.write_all(&line)?;
    output.flush()
}

fn read_bounded_line<R: std::io::BufRead>(
    reader: &mut R,
    limit: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::with_capacity(256);
    loop {
        let (count, has_newline, too_large) = {
            let available = reader.fill_buf()?;
            if available.is_empty() {
                return Ok((!line.is_empty()).then_some(line));
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let count = newline.map_or(available.len(), |position| position + 1);
            let too_large = line.len().saturating_add(count) > limit;
            if !too_large {
                line.extend_from_slice(&available[..count]);
            }
            (count, newline.is_some(), too_large)
        };
        reader.consume(count);
        if too_large {
            if !has_newline {
                discard_to_newline(reader)?;
            }
            return Ok(Some(vec![0; limit.saturating_add(1)]));
        }
        if has_newline {
            return Ok(Some(line));
        }
    }
}

fn discard_to_newline<R: std::io::BufRead>(reader: &mut R) -> std::io::Result<()> {
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(());
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let count = newline.map_or(available.len(), |position| position + 1);
        reader.consume(count);
        if newline.is_some() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::read_bounded_line;
    use lognook_j2534_protocol::{
        MAX_MESSAGE_BYTES, ProtocolError, WorkerRequest, decode_request_line,
    };
    use std::io::Cursor;

    #[test]
    fn reads_one_json_line_without_consuming_the_next() {
        let mut input = Cursor::new(b"{\"type\":\"list_providers\"}\nnext\n".to_vec());
        let first = read_bounded_line(&mut input, MAX_MESSAGE_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(
            decode_request_line(&first).unwrap(),
            WorkerRequest::ListProviders
        );
        assert_eq!(
            read_bounded_line(&mut input, MAX_MESSAGE_BYTES)
                .unwrap()
                .unwrap(),
            b"next\n"
        );
    }

    #[test]
    fn oversized_line_is_discarded_before_the_next_message() {
        let mut input_bytes = vec![b'x'; MAX_MESSAGE_BYTES + 8];
        input_bytes.extend_from_slice(b"\n{\"type\":\"list_providers\"}\n");
        let mut input = Cursor::new(input_bytes);

        let oversized = read_bounded_line(&mut input, MAX_MESSAGE_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(
            decode_request_line(&oversized),
            Err(ProtocolError::TooLarge)
        );
        let next = read_bounded_line(&mut input, MAX_MESSAGE_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(
            decode_request_line(&next).unwrap(),
            WorkerRequest::ListProviders
        );
    }
    #[test]
    fn emitted_progress_has_stage_and_elapsed_time_without_traffic() {
        let mut output = Vec::new();
        super::write_progress(&mut output, "pid_read", std::time::Instant::now()).unwrap();
        assert!(
            matches!(lognook_j2534_protocol::decode_response_line(&output).unwrap(),
            lognook_j2534_protocol::WorkerResponse::Progress { stage, detail: None, elapsed_ms: Some(_) } if stage == "pid_read")
        );
        assert!(!String::from_utf8(output).unwrap().contains("bytes"));
    }

    #[cfg(all(target_os = "windows", target_arch = "x86"))]
    #[test]
    fn provider_resolution_progress_precedes_typed_terminal_failure() {
        for request in [
            lognook_j2534_protocol::WorkerRequest::Identify {
                provider_id: "lognook-nonexistent-test-provider".into(),
            },
            lognook_j2534_protocol::WorkerRequest::Connect {
                provider_id: "lognook-nonexistent-test-provider".into(),
            },
        ] {
            let mut session = None;
            let mut stages = Vec::new();
            let terminal = super::handle_request(request, &mut session, &mut |stage| {
                stages.push(stage.to_owned())
            });
            assert_eq!(stages, ["provider_resolution"]);
            assert!(matches!(
                terminal,
                lognook_j2534_protocol::WorkerResponse::Error {
                    kind: lognook_j2534_protocol::WorkerErrorKind::ProviderNotFound,
                    ..
                }
            ));
            assert!(session.is_none());
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86"))]
    #[test]
    fn mode01_transient_errors_keep_the_session_open_and_fatal_errors_drop_it() {
        use crate::j2534::{J2534Failure, PassThruApi};
        use crate::session::J2534Session;
        use lognook_j2534_protocol::{
            J2534Identity, Mode01Payload, Mode09Response, OemCandidateRequestKind,
            OemCandidateResponse, StandardDtcResponse, StandardDtcService, WorkerErrorKind,
            WorkerRequest, WorkerResponse,
        };

        struct FakeApi {
            mode01_error: Option<J2534Failure>,
        }

        impl PassThruApi for FakeApi {
            fn open_device(&mut self) -> Result<u32, J2534Failure> {
                Ok(1)
            }
            fn read_version(&mut self, _device: u32) -> Result<J2534Identity, J2534Failure> {
                Ok(J2534Identity {
                    firmware: "fixture".into(),
                    dll_version: "1.0".into(),
                    api_version: "04.04".into(),
                })
            }
            fn connect_iso15765(&mut self, _device: u32) -> Result<u32, J2534Failure> {
                Ok(2)
            }
            fn start_obd_filter(&mut self, _channel: u32) -> Result<(), J2534Failure> {
                Ok(())
            }
            fn read_mode01(
                &mut self,
                _channel: u32,
                _pid: u8,
                _timeout_ms: u32,
                _expected_ecu: Option<u16>,
            ) -> Result<Vec<Mode01Payload>, J2534Failure> {
                match &self.mode01_error {
                    Some(error) => Err(error.clone()),
                    None => Ok(Vec::new()),
                }
            }
            fn read_mode06(
                &mut self,
                _channel: u32,
                _test_id: u8,
                _timeout_ms: u32,
            ) -> Result<Vec<Mode09Response>, J2534Failure> {
                unreachable!()
            }
            fn read_mode09(
                &mut self,
                _channel: u32,
                _pid: u8,
                _timeout_ms: u32,
            ) -> Result<Vec<Mode09Response>, J2534Failure> {
                unreachable!()
            }
            fn read_standard_dtc(
                &mut self,
                _channel: u32,
                _service: StandardDtcService,
                _timeout_ms: u32,
            ) -> Result<Vec<StandardDtcResponse>, J2534Failure> {
                unreachable!()
            }
            fn read_oem_candidate(
                &mut self,
                _channel: u32,
                _request_id: u16,
                _response_id: u16,
                _request: OemCandidateRequestKind,
                _timeout_ms: u32,
            ) -> Result<Vec<OemCandidateResponse>, J2534Failure> {
                unreachable!()
            }
            fn disconnect(&mut self, _channel: u32) -> Result<(), J2534Failure> {
                Ok(())
            }
            fn close_device(&mut self, _device: u32) -> Result<(), J2534Failure> {
                Ok(())
            }
        }

        for (kind, keeps_session) in [
            (WorkerErrorKind::NoResponse, true),
            (WorkerErrorKind::Timeout, true),
            (WorkerErrorKind::MalformedResponse, true),
            (WorkerErrorKind::MultipleResponders, true),
            (WorkerErrorKind::PassThruFailed, false),
            (WorkerErrorKind::ChannelFailed, false),
            (WorkerErrorKind::IpcFailure, false),
        ] {
            let api = FakeApi {
                mode01_error: Some(J2534Failure::new(kind.clone(), "fixture failure")),
            };
            let mut connected = J2534Session::open(Box::new(api)).unwrap();
            connected.connect().unwrap();
            let mut session = Some(connected);
            let response = super::handle_request(
                WorkerRequest::ReadMode01 { pid: 0x0C },
                &mut session,
                &mut |_| {},
            );
            assert!(matches!(
                response,
                WorkerResponse::Error { kind: actual, .. } if actual == kind
            ));
            assert_eq!(session.is_some(), keeps_session, "kind {kind:?}");
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86"))]
    #[test]
    fn mode01_batch_emits_no_pid_read_progress_flush() {
        use crate::j2534::{J2534Failure, PassThruApi};
        use crate::session::J2534Session;
        use lognook_j2534_protocol::{
            J2534Identity, Mode01BatchGroupResponse, Mode01Payload, Mode09Response,
            OemCandidateRequestKind, OemCandidateResponse, StandardDtcResponse,
            StandardDtcService, WorkerRequest, WorkerResponse,
        };

        struct FakeApi;

        impl PassThruApi for FakeApi {
            fn open_device(&mut self) -> Result<u32, J2534Failure> {
                Ok(1)
            }
            fn read_version(&mut self, _device: u32) -> Result<J2534Identity, J2534Failure> {
                Ok(J2534Identity {
                    firmware: "fixture".into(),
                    dll_version: "1.0".into(),
                    api_version: "04.04".into(),
                })
            }
            fn connect_iso15765(&mut self, _device: u32) -> Result<u32, J2534Failure> {
                Ok(2)
            }
            fn start_obd_filter(&mut self, _channel: u32) -> Result<(), J2534Failure> {
                Ok(())
            }
            fn read_mode01(
                &mut self,
                _channel: u32,
                pid: u8,
                _timeout_ms: u32,
                _expected_ecu: Option<u16>,
            ) -> Result<Vec<Mode01Payload>, J2534Failure> {
                Ok(vec![Mode01Payload {
                    ecu_id: "7E8".into(),
                    bytes: vec![0x41, pid, 0x1A, 0xF8],
                    latency_us: 1,
                }])
            }
            fn read_mode06(
                &mut self,
                _channel: u32,
                _test_id: u8,
                _timeout_ms: u32,
            ) -> Result<Vec<Mode09Response>, J2534Failure> {
                unreachable!()
            }
            fn read_mode09(
                &mut self,
                _channel: u32,
                _pid: u8,
                _timeout_ms: u32,
            ) -> Result<Vec<Mode09Response>, J2534Failure> {
                unreachable!()
            }
            fn read_standard_dtc(
                &mut self,
                _channel: u32,
                _service: StandardDtcService,
                _timeout_ms: u32,
            ) -> Result<Vec<StandardDtcResponse>, J2534Failure> {
                unreachable!()
            }
            fn read_oem_candidate(
                &mut self,
                _channel: u32,
                _request_id: u16,
                _response_id: u16,
                _request: OemCandidateRequestKind,
                _timeout_ms: u32,
            ) -> Result<Vec<OemCandidateResponse>, J2534Failure> {
                unreachable!()
            }
            fn disconnect(&mut self, _channel: u32) -> Result<(), J2534Failure> {
                Ok(())
            }
            fn close_device(&mut self, _device: u32) -> Result<(), J2534Failure> {
                Ok(())
            }
        }

        let mut connected = J2534Session::open(Box::new(FakeApi)).unwrap();
        connected.connect().unwrap();
        let mut session = Some(connected);
        let mut stages = Vec::new();
        let response = super::handle_request(
            WorkerRequest::ReadMode01Batch {
                groups: vec![vec![0x0C], vec![0x0D]],
            },
            &mut session,
            &mut |stage| stages.push(stage.to_owned()),
        );
        assert!(stages.is_empty(), "batch hot path emitted: {stages:?}");
        assert!(session.is_some());
        assert!(matches!(
            response,
            WorkerResponse::Mode01BatchResponses { groups }
                if groups.len() == 2
                    && groups.iter().all(|group| matches!(
                        group,
                        Mode01BatchGroupResponse::Payloads { responses }
                            if responses.len() == 1
                    ))
        ));
    }
}
