use super::*;
use crate::{
    OemCandidateOutcome, OemCandidateTryResult, OemCandidateTrySpec, build_oem_candidate_command,
    decode_oem_candidate_payload, decode_oem_candidate_response,
};
use crate::adapter::oem_multi_did_result;

impl CanObdAdapter {
    pub(super) fn read_oem_candidate(
        &mut self,
        spec: &OemCandidateTrySpec,
    ) -> Result<OemCandidateTryResult, LogNookError> {
        build_oem_candidate_command(spec)?;
        if self.started.is_none() {
            return Err(LogNookError::new("Candlelight OBD is not connected"));
        }
        self.ensure_not_cancelled()?;
        let request_id = u32::from_str_radix(&spec.candidate.request_header, 16)
            .map_err(|error| LogNookError::new(error.to_string()))?;
        let response_id = u32::from_str_radix(&spec.candidate.response_header, 16)
            .map_err(|error| LogNookError::new(error.to_string()))?;
        let service = u8::from_str_radix(&spec.candidate.service, 16)
            .map_err(|error| LogNookError::new(error.to_string()))?;
        let identifier = spec
            .candidate
            .identifier
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect::<Vec<_>>();
        let payload = [vec![service], identifier.clone()].concat();
        let mut data = vec![0; 8];
        data[0] = payload.len() as u8;
        data[1..1 + payload.len()].copy_from_slice(&payload);
        let started_at_unix_ms = crate::vehicle_diagnostics::now_unix_ms();
        let started = Instant::now();
        let frame = CanFrame {
            elapsed_ns: 0,
            wall_time_unix_ns: 0,
            can_id: request_id,
            extended: false,
            direction: CanDirection::Tx,
            data,
            flags: 0,
        };
        self.transport
            .as_mut()
            .ok_or_else(|| LogNookError::new("Candlelight transport is closed"))?
            .transmit(&frame)
            .map_err(|error| LogNookError::new(error.to_string()))?;
        // This one-shot research request uses the source's exact route. It does
        // not change the Mode 01 ECU or enable continuous OEM acquisition.
        let responses =
            self.receive_routed_payloads(service, &identifier, 1000, request_id, response_id)?;
        let raw_response = responses
            .iter()
            .flat_map(|(frames, _, _)| frames.iter())
            .map(frame_hex)
            .collect::<Vec<_>>()
            .join("\n");
        let mut decoded = if let Some((_, payload, _)) = responses.last() {
            decode_oem_candidate_payload(spec, Some(&spec.candidate.response_header), payload)
        } else {
            decode_oem_candidate_response(spec, "")
        };
        if responses.last().is_some_and(|(_, _, truncated)| *truncated) {
            decoded.outcome = OemCandidateOutcome::MalformedResponse;
            decoded.decoded_value = None;
            decoded.error = Some("Incomplete or sequence-invalid ISO-TP OEM response".into());
        }
        let source = self
            .source_id
            .as_deref()
            .ok_or_else(|| LogNookError::new("Candlelight identity unavailable"))?;
        let channel = self
            .transport
            .as_ref()
            .and_then(|transport| transport.target_channel())
            .ok_or_else(|| LogNookError::new("Candlelight channel unavailable"))?;
        Ok(OemCandidateTryResult {
            candidate_id: spec.candidate.candidate_id.clone(),
            exact_adapter_command: format!(
                "CAN 11-bit TX {request_id:03X} {}",
                hex_bytes(&payload)
            ),
            adapter: DeviceDescriptor {
                stable_id: format!("{source}:channel:{channel}:obd"),
                hardware_family: "Candlelight GS-USB OBD-II".into(),
                firmware: None,
                path: Some(self.selection.id.clone()),
            },
            protocol: "Source-backed OEM over 11-bit CAN at 500 kbit/s".into(),
            started_at_unix_ms,
            latency_ms: started.elapsed().as_millis() as u64,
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

    pub(super) fn read_oem_multi_did_group(
        &mut self,
        specs: &[OemCandidateTrySpec],
    ) -> Result<Vec<OemCandidateTryResult>, LogNookError> {
        let expected = crate::oem_catalog::mode22_batch_expected(specs).map_err(LogNookError::new)?;
        for spec in specs {
            build_oem_candidate_command(spec)?;
        }
        if self.started.is_none() {
            return Err(LogNookError::new("Candlelight OBD is not connected"));
        }
        self.ensure_not_cancelled()?;
        let first = &specs[0];
        let request_id = u32::from_str_radix(&first.candidate.request_header, 16)
            .map_err(|error| LogNookError::new(error.to_string()))?;
        let response_id = u32::from_str_radix(&first.candidate.response_header, 16)
            .map_err(|error| LogNookError::new(error.to_string()))?;
        let mut payload = vec![0x22_u8];
        for (did, _) in &expected {
            payload.push((*did >> 8) as u8);
            payload.push(*did as u8);
        }
        let mut data = vec![0; 8];
        data[0] = payload.len() as u8;
        data[1..1 + payload.len()].copy_from_slice(&payload);
        let started_at_unix_ms = crate::vehicle_diagnostics::now_unix_ms();
        let started = Instant::now();
        let frame = CanFrame {
            elapsed_ns: 0,
            wall_time_unix_ns: 0,
            can_id: request_id,
            extended: false,
            direction: CanDirection::Tx,
            data,
            flags: 0,
        };
        self.transport
            .as_mut()
            .ok_or_else(|| LogNookError::new("Candlelight transport is closed"))?
            .transmit(&frame)
            .map_err(|error| LogNookError::new(error.to_string()))?;
        let first_did = expected[0].0.to_be_bytes();
        let responses =
            self.receive_routed_payloads(0x22, &first_did, 1000, request_id, response_id)?;
        let raw_response = responses
            .iter()
            .flat_map(|(frames, _, _)| frames.iter())
            .map(frame_hex)
            .collect::<Vec<_>>()
            .join("\n");
        if responses.last().is_some_and(|(_, _, truncated)| *truncated) {
            return Err(LogNookError::signal(
                "Mode 22 multi-DID unpack failed: incomplete or sequence-invalid ISO-TP OEM response",
            ));
        }
        let source = self
            .source_id
            .as_deref()
            .ok_or_else(|| LogNookError::new("Candlelight identity unavailable"))?;
        let channel = self
            .transport
            .as_ref()
            .and_then(|transport| transport.target_channel())
            .ok_or_else(|| LogNookError::new("Candlelight channel unavailable"))?;
        let template = OemCandidateTryResult {
            candidate_id: first.candidate.candidate_id.clone(),
            exact_adapter_command: format!(
                "CAN 11-bit TX {request_id:03X} {}",
                hex_bytes(&payload)
            ),
            adapter: DeviceDescriptor {
                stable_id: format!("{source}:channel:{channel}:obd"),
                hardware_family: "Candlelight GS-USB OBD-II".into(),
                firmware: None,
                path: Some(self.selection.id.clone()),
            },
            protocol: "Source-backed OEM over 11-bit CAN at 500 kbit/s".into(),
            started_at_unix_ms,
            latency_ms: started.elapsed().as_millis() as u64,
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
        let Some((_, payload, _)) = responses.last() else {
            return Err(LogNookError::new(
                "Candlelight did not receive an OEM multi-DID response",
            ));
        };
        let responder = first.candidate.response_header.as_str();
        if payload.len() == 3 && payload[0] == 0x7F && payload[1] == 0x22 {
            return Ok(specs
                .iter()
                .map(|spec| oem_multi_did_result(spec, &template, Some(responder), payload))
                .collect());
        }
        let unpacked = crate::oem_catalog::unpack_mode22_multi_did(payload, &expected)
            .map_err(|error| {
                LogNookError::signal(format!("Mode 22 multi-DID unpack failed: {error}"))
            })?;
        let canonical_by_did: HashMap<u16, Vec<u8>> = unpacked.into_iter().collect();
        let mut results = Vec::with_capacity(specs.len());
        for spec in specs {
            let did = u16::from_str_radix(&spec.candidate.identifier, 16)
                .map_err(|error| LogNookError::new(error.to_string()))?;
            let canonical = canonical_by_did.get(&did).ok_or_else(|| {
                LogNookError::signal(format!(
                    "Mode 22 multi-DID unpack failed: missing DID {did:04X}"
                ))
            })?;
            results.push(oem_multi_did_result(spec, &template, Some(responder), canonical));
        }
        Ok(results)
    }
}

#[cfg(test)]
mod multi_did_tests {
    use super::*;
    use std::{collections::VecDeque, sync::Mutex};

    struct MultiDidTransport {
        responses: VecDeque<VecDeque<Option<CanTransportEvent>>>,
        current_response: VecDeque<Option<CanTransportEvent>>,
        transmitted: Arc<Mutex<Vec<CanFrame>>>,
    }

    impl CanTransport for MultiDidTransport {
        fn source_id(&self) -> String {
            "can:fake-gs-usb:1234".into()
        }

        fn target_channel(&self) -> Option<u8> {
            Some(0)
        }

        fn start(
            &mut self,
            _bitrate: u32,
            _listen_only: bool,
            _session_origin: Instant,
        ) -> Result<(), crate::CanTransportError> {
            Ok(())
        }

        fn receive(
            &mut self,
            _timeout: Duration,
        ) -> Result<Option<CanTransportEvent>, crate::CanTransportError> {
            Ok(self.current_response.pop_front().flatten())
        }

        fn transmit(
            &mut self,
            frame: &CanFrame,
        ) -> Result<u32, crate::CanTransportError> {
            self.transmitted.lock().unwrap().push(frame.clone());
            self.current_response = self.responses.pop_front().unwrap_or_default();
            Ok(1)
        }

        fn stop(&mut self) -> Result<(), crate::CanTransportError> {
            Ok(())
        }
    }

    fn rx(can_id: u32, data: &[u8]) -> Option<CanTransportEvent> {
        Some(CanTransportEvent::Rx(CanFrame {
            elapsed_ns: 5_000_000,
            wall_time_unix_ns: 1_000_000_000,
            can_id,
            extended: false,
            direction: CanDirection::Rx,
            data: data.to_vec(),
            flags: 0,
        }))
    }

    fn spec(did: &str) -> OemCandidateTrySpec {
        let mut spec = crate::oem_test_fixture::candidate_spec();
        spec.candidate.candidate_id = format!("mode22-{did}");
        spec.candidate.service = "22".into();
        spec.candidate.identifier = did.into();
        spec.candidate.request_header = "7E0".into();
        spec.candidate.response_header = "7E8".into();
        spec.candidate.bit_offset = Some(0);
        spec.candidate.bit_length = Some(8);
        spec.candidate.decoder_json = r#"{"bix":0,"len":8,"unit":"rpm"}"#.into();
        spec.candidate.unit = "rpm".into();
        spec
    }

    #[test]
    fn candlelight_mode22_multi_did_reads_three_dids_in_one_frame() {
        let transmitted = Arc::new(Mutex::new(Vec::new()));
        let mut transport = MultiDidTransport {
            responses: VecDeque::from([
                VecDeque::from([rx(
                    0x7E8,
                    &[0x10, 0x0A, 0x62, 0xF4, 0x0C, 0x10, 0xF4, 0x0D],
                )]),
                VecDeque::from([rx(
                    0x7E8,
                    &[0x21, 0x20, 0xF4, 0x05, 0x30, 0, 0, 0],
                )]),
            ]),
            current_response: VecDeque::new(),
            transmitted: transmitted.clone(),
        };
        transport.current_response = VecDeque::new();
        let mut adapter = CanObdAdapter::with_transport(transport);
        adapter.started = Some(Instant::now());
        let specs = vec![spec("F40C"), spec("F40D"), spec("F405")];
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
            .all(|result| result.outcome == OemCandidateOutcome::Positive
                && result.responder_header.as_deref() == Some("7E8")));
        assert_eq!(results[0].response_payload, [0x62, 0xF4, 0x0C, 0x10]);
        assert_eq!(results[1].response_payload, [0x62, 0xF4, 0x0D, 0x20]);
        assert_eq!(results[2].response_payload, [0x62, 0xF4, 0x05, 0x30]);
        let transmitted = transmitted.lock().unwrap();
        assert_eq!(transmitted.len(), 2);
        assert_eq!(transmitted[0].can_id, 0x7E0);
        assert_eq!(
            transmitted[0].data,
            vec![0x07, 0x22, 0xF4, 0x0C, 0xF4, 0x0D, 0xF4, 0x05]
        );
        assert_eq!(transmitted[1].data[0], 0x30);
    }
}
