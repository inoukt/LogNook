use super::ObdLinkSxAdapter;
use crate::{
    DeviceDescriptor, HardwareAdapter, LogNookError, OemCandidate, OemCandidateTrySpec,
    adapter::oem_multi_did_result,
    obdlink_sx_protocol::parse_isotp_messages,
};
use serde::{Deserialize, Serialize};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum OemCandidateOutcome {
    Positive,
    NegativeResponse,
    ResponsePending,
    TemporarilyUnavailable,
    SessionRequired,
    SecurityRequired,
    NoResponse,
    MalformedResponse,
    WrongResponder,
    InvalidCandidate,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OemCandidateDecodedValue {
    pub raw_value: String,
    pub value: Option<f64>,
    pub enum_value: Option<String>,
    pub unit: String,
    pub formula: String,
    pub within_catalog_range: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OemCandidateResponse {
    pub outcome: OemCandidateOutcome,
    pub responder_header: Option<String>,
    pub payload: Vec<u8>,
    pub negative_response_code: Option<u8>,
    pub decoded_value: Option<OemCandidateDecodedValue>,
    pub decode_error: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OemCandidateTryResult {
    pub candidate_id: String,
    pub exact_adapter_command: String,
    pub adapter: DeviceDescriptor,
    pub protocol: String,
    pub started_at_unix_ms: u64,
    pub latency_ms: u64,
    pub outcome: OemCandidateOutcome,
    pub raw_response: String,
    pub responder_header: Option<String>,
    pub response_payload: Vec<u8>,
    pub negative_response_code: Option<u8>,
    pub decoded_value: Option<OemCandidateDecodedValue>,
    pub decode_error: Option<String>,
    pub error: Option<String>,
    pub evidence_saved: bool,
    pub evidence_save_error: Option<String>,
}

pub fn build_oem_candidate_command(spec: &OemCandidateTrySpec) -> Result<String, LogNookError> {
    validate_candidate(spec)?;
    if spec.candidate.service == "SSM-KWP" {
        return Err(LogNookError::new(
            "Subaru SSM-KWP reads use OpenPort's dedicated K-Line connection mode",
        ));
    }
    Ok(format!(
        "STPX H:{}, D:{}{}, T:250",
        spec.candidate.request_header.to_ascii_uppercase(),
        spec.candidate.service,
        spec.candidate.identifier.to_ascii_uppercase(),
    ))
}

fn validate_candidate(spec: &OemCandidateTrySpec) -> Result<(), LogNookError> {
    let candidate = &spec.candidate;
    if candidate.service == "SSM-KWP" {
        if spec.local_subaru_catalog_sha256().is_none()
            || candidate.candidate_id.is_empty()
            || crate::subaru_catalog::parse_ssm_address(&candidate.identifier).is_none()
        {
            return Err(LogNookError::new(
                "SSM-KWP requires a source-addressed local Subaru catalog definition",
            ));
        }
        crate::subaru_catalog::ssm_route(&candidate.request_header, &candidate.response_header)
            .map_err(LogNookError::new)?;
        return Ok(());
    }
    let id_width = match candidate.service.as_str() {
        "21" => 2,
        "22" => 4,
        _ => {
            return Err(LogNookError::new(
                "Only source-backed service 21 and 22 reads are allowed",
            ));
        }
    };
    let valid_hex = |value: &str, width| {
        value.len() == width && value.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    let valid_standard_can_header = |value: &str| {
        valid_hex(value, 3) && u16::from_str_radix(value, 16).is_ok_and(|header| header <= 0x7ff)
    };
    if candidate.candidate_id.is_empty()
        || !valid_hex(&candidate.identifier, id_width)
        || !valid_standard_can_header(&candidate.request_header)
        || !valid_standard_can_header(&candidate.response_header)
    {
        return Err(LogNookError::new(
            "OEM candidate lacks a valid source, service identifier, license, or exact 11-bit CAN route",
        ));
    }
    let local_subaru_source = spec.local_subaru_catalog_sha256().is_some();
    if local_subaru_source {
        if !candidate.source_blob_sha.is_empty()
            || candidate.source_url.is_some()
            || candidate.license.is_some()
            || candidate.license_url.is_some()
        {
            return Err(LogNookError::new(
                "Local Subaru evidence cannot supply placeholder source-license metadata",
            ));
        }
    } else if candidate.source_blob_sha.is_empty()
        || candidate.source_url.as_deref().is_none_or(str::is_empty)
        || candidate.license.as_deref().is_none_or(str::is_empty)
        || candidate.license_url.as_deref().is_none_or(str::is_empty)
    {
        return Err(LogNookError::new(
            "OEM candidate source, license, and source revision metadata are required",
        ));
    }
    Ok(())
}

pub fn decode_oem_candidate_response(
    spec: &OemCandidateTrySpec,
    raw: &str,
) -> OemCandidateResponse {
    if let Err(error) = validate_candidate(spec) {
        return response(
            OemCandidateOutcome::InvalidCandidate,
            None,
            Vec::new(),
            None,
            None,
            Some(error.to_string()),
        );
    }
    let messages = match parse_isotp_messages(raw) {
        Ok(Some(messages)) => messages,
        Ok(None) => {
            return response(
                OemCandidateOutcome::NoResponse,
                None,
                Vec::new(),
                None,
                None,
                Some("No ISO-TP response frames were returned".into()),
            );
        }
        Err(error) => {
            return response(
                OemCandidateOutcome::MalformedResponse,
                None,
                Vec::new(),
                None,
                Some(error.clone()),
                Some(error),
            );
        }
    };
    let matching: Vec<_> = messages
        .into_iter()
        .filter(|(header, _)| header.eq_ignore_ascii_case(&spec.candidate.response_header))
        .collect();
    if matching.is_empty() {
        return response(
            OemCandidateOutcome::WrongResponder,
            None,
            Vec::new(),
            None,
            None,
            Some(format!(
                "Expected ECU {}, received a response from another header",
                spec.candidate.response_header
            )),
        );
    }
    if matching.len() != 1 {
        return response(
            OemCandidateOutcome::MalformedResponse,
            Some(spec.candidate.response_header.clone()),
            Vec::new(),
            None,
            None,
            Some("Multiple responses arrived from the expected ECU".into()),
        );
    }
    let (responder, payload) = matching
        .into_iter()
        .next()
        .expect("one response was checked");
    decode_oem_candidate_payload(spec, Some(&responder), &payload)
}

pub fn decode_oem_candidate_payload(
    spec: &OemCandidateTrySpec,
    responder_header: Option<&str>,
    payload: &[u8],
) -> OemCandidateResponse {
    if let Err(error) = validate_candidate(spec) {
        return response(
            OemCandidateOutcome::InvalidCandidate,
            responder_header.map(str::to_owned),
            payload.to_vec(),
            None,
            None,
            Some(error.to_string()),
        );
    }
    if spec.candidate.service == "SSM-KWP" {
        let expected_tool = crate::subaru_catalog::ssm_route(
            &spec.candidate.request_header,
            &spec.candidate.response_header,
        )
        .map(|(_, tool)| format!("{tool:02X}"));
        let Some(responder) = responder_header.filter(|header| {
            expected_tool
                .as_ref()
                .ok()
                .map(String::as_str)
                .is_some_and(|expected| header.eq_ignore_ascii_case(expected))
        }) else {
            return response(
                OemCandidateOutcome::WrongResponder,
                responder_header.map(str::to_owned),
                payload.to_vec(),
                None,
                None,
                Some("Subaru SSM response does not match the catalogued tool address".into()),
            );
        };
        let (decoded_value, decode_error) =
            match decode_candidate_value(&spec.candidate, spec.value_format.as_str(), payload) {
                Ok(value) => (value, None),
                Err(error) => (None, Some(error)),
            };
        return response(
            OemCandidateOutcome::Positive,
            Some(responder.to_owned()),
            payload.to_vec(),
            decoded_value,
            decode_error,
            None,
        );
    }
    let Some(responder) = responder_header
        .filter(|header| header.eq_ignore_ascii_case(&spec.candidate.response_header))
    else {
        return response(
            OemCandidateOutcome::WrongResponder,
            responder_header.map(str::to_owned),
            payload.to_vec(),
            None,
            None,
            Some(format!(
                "Expected ECU {}, received a response from another header",
                spec.candidate.response_header
            )),
        );
    };
    let payload = payload.to_vec();
    let Ok(service) = u8::from_str_radix(&spec.candidate.service, 16) else {
        return response(
            OemCandidateOutcome::InvalidCandidate,
            Some(responder.to_owned()),
            payload,
            None,
            None,
            Some("Candidate service is not hexadecimal".into()),
        );
    };
    if payload.first() == Some(&0x7F) && payload.get(1) == Some(&service) && payload.len() == 3 {
        let nrc = payload[2];
        let outcome = match nrc {
            0x78 => OemCandidateOutcome::ResponsePending,
            0x21 | 0x22 => OemCandidateOutcome::TemporarilyUnavailable,
            0x7E | 0x7F => OemCandidateOutcome::SessionRequired,
            0x33 => OemCandidateOutcome::SecurityRequired,
            _ => OemCandidateOutcome::NegativeResponse,
        };
        let mut result = response(
            outcome,
            Some(responder.to_owned()),
            payload,
            None,
            None,
            Some(format!("ECU returned NRC 0x{nrc:02X}")),
        );
        result.negative_response_code = Some(nrc);
        return result;
    }
    let mut expected = vec![service + 0x40];
    for pair in spec.candidate.identifier.as_bytes().chunks_exact(2) {
        let Ok(pair) = std::str::from_utf8(pair) else {
            return response(
                OemCandidateOutcome::InvalidCandidate,
                Some(responder.to_owned()),
                payload,
                None,
                None,
                Some("Candidate identifier is not ASCII hexadecimal".into()),
            );
        };
        let Ok(byte) = u8::from_str_radix(pair, 16) else {
            return response(
                OemCandidateOutcome::InvalidCandidate,
                Some(responder.to_owned()),
                payload,
                None,
                None,
                Some("Candidate identifier is not hexadecimal".into()),
            );
        };
        expected.push(byte);
    }
    if payload.len() < expected.len() || payload[..expected.len()] != expected {
        return response(
            OemCandidateOutcome::MalformedResponse,
            Some(responder.to_owned()),
            payload,
            None,
            None,
            Some(format!(
                "Positive response did not echo service {} identifier {}",
                spec.candidate.service, spec.candidate.identifier
            )),
        );
    }
    let (decoded_value, decode_error) = match decode_candidate_value(
        &spec.candidate,
        spec.value_format.as_str(),
        &payload[expected.len()..],
    ) {
        Ok(value) => (value, None),
        Err(error) => (None, Some(error)),
    };
    response(
        OemCandidateOutcome::Positive,
        Some(responder.to_owned()),
        payload,
        decoded_value,
        decode_error,
        None,
    )
}

fn response(
    outcome: OemCandidateOutcome,
    responder_header: Option<String>,
    payload: Vec<u8>,
    decoded_value: Option<OemCandidateDecodedValue>,
    decode_error: Option<String>,
    error: Option<String>,
) -> OemCandidateResponse {
    OemCandidateResponse {
        outcome,
        responder_header,
        payload,
        negative_response_code: None,
        decoded_value,
        decode_error,
        error,
    }
}

fn decode_candidate_value(
    candidate: &OemCandidate,
    value_format: &str,
    data: &[u8],
) -> Result<Option<OemCandidateDecodedValue>, String> {
    let decoder = crate::oem_catalog::compile_oem_candidate_decoder(candidate, value_format);
    crate::oem_catalog::decode_compiled_data(&decoder, data)
}

pub fn try_oem_candidate(
    port_name: impl Into<String>,
    spec: &OemCandidateTrySpec,
) -> Result<OemCandidateTryResult, LogNookError> {
    build_oem_candidate_command(spec)?;
    let mut adapter = ObdLinkSxAdapter::new(port_name);
    let result = adapter.try_oem_candidate_inner(spec);
    adapter.disconnect();
    result
}

impl ObdLinkSxAdapter {
    fn try_oem_candidate_inner(
        &mut self,
        spec: &OemCandidateTrySpec,
    ) -> Result<OemCandidateTryResult, LogNookError> {
        self.open()?;
        let device = self.read_identity()?;
        let protocol = self.command("STPRS")?;
        if !protocol.contains("ISO 15765-4 (CAN 11/500)") {
            return Err(LogNookError::new(
                "OEM one-shot requires OBDLink SX ISO 15765-4 CAN 11/500",
            ));
        }
        self.configure_can_headers()?;
        self.device = Some(device);
        self.read_connected_candidate(spec)
    }

    pub(super) fn read_connected_candidate(
        &mut self,
        spec: &OemCandidateTrySpec,
    ) -> Result<OemCandidateTryResult, LogNookError> {
        let base_command = build_oem_candidate_command(spec)?;
        if !self.restore_adapter_settings {
            return Err(LogNookError::new(
                "OEM read requires OBDLink SX ISO 15765-4 CAN 11/500",
            ));
        }
        let device = self
            .device
            .clone()
            .ok_or_else(|| LogNookError::new("OBDLink SX identity is unavailable"))?;
        let route_key = (
            spec.candidate.request_header.to_ascii_uppercase(),
            spec.candidate.service.to_ascii_uppercase(),
            spec.candidate.identifier.to_ascii_uppercase(),
        );
        let hinted_command = (self.oem_response_count_hint
            && !self.oem_no_r_hints.contains(&route_key))
        .then(|| oem_candidate_command_with_r_hint(spec))
        .transpose()?
        .flatten();
        let mut exact_adapter_command = hinted_command
            .clone()
            .unwrap_or_else(|| base_command.clone());
        let started_at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut request_started = Instant::now();
        let mut raw_response = self.command(&exact_adapter_command)?;
        let mut decoded = decode_oem_candidate_response(spec, &raw_response);
        if hinted_command.is_some() && oem_response_needs_plain_retry(&decoded) {
            self.oem_no_r_hints.insert(route_key);
            exact_adapter_command = base_command;
            request_started = Instant::now();
            raw_response = self.command(&exact_adapter_command)?;
            decoded = decode_oem_candidate_response(spec, &raw_response);
        }
        let latency_ms = request_started.elapsed().as_millis() as u64;
        Ok(OemCandidateTryResult {
            candidate_id: spec.candidate.candidate_id.clone(),
            exact_adapter_command,
            adapter: device,
            protocol: "ISO 15765-4 (CAN 11/500)".into(),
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

    pub(super) fn read_multi_did_group(
        &mut self,
        specs: &[OemCandidateTrySpec],
    ) -> Result<Vec<OemCandidateTryResult>, LogNookError> {
        let first = specs
            .first()
            .ok_or_else(|| LogNookError::new("Mode 22 multi-DID group is empty"))?;
        for spec in specs {
            build_oem_candidate_command(spec)?;
        }
        if !self.restore_adapter_settings {
            return Err(LogNookError::new(
                "OEM read requires OBDLink SX ISO 15765-4 CAN 11/500",
            ));
        }
        let expected = crate::oem_catalog::mode22_batch_expected(specs).map_err(LogNookError::new)?;
        let device = self
            .device
            .clone()
            .ok_or_else(|| LogNookError::new("OBDLink SX identity is unavailable"))?;
        let header = first.candidate.request_header.to_ascii_uppercase();
        let data = expected
            .iter()
            .map(|(did, _)| format!("{did:04X}"))
            .collect::<String>();
        let base_command = format!("STPX H:{header}, D:22{data}, T:250");
        let route_key = (header.clone(), "22".into(), data.clone());
        let total_response_len = 1 + expected
            .iter()
            .map(|(_, data_len)| 2 + data_len)
            .sum::<usize>();
        let hinted_command = (self.oem_response_count_hint
            && !self.oem_no_r_hints.contains(&route_key))
            .then(|| {
                format!(
                    "STPX H:{header}, D:22{data}, R:{}, T:250",
                    super::isotp_frame_count(total_response_len)
                )
            });
        let mut exact_adapter_command = hinted_command
            .clone()
            .unwrap_or_else(|| base_command.clone());
        let started_at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut request_started = Instant::now();
        let mut raw_response = self.command(&exact_adapter_command)?;
        let mut parsed = parse_multi_did_payload(&raw_response, first);
        if hinted_command.is_some() {
            let retry = match &parsed {
                Ok(Some((_, payload))) => payload == &[0x7F, 0x22, 0x78],
                Ok(None) => false,
                Err(error) => {
                    error.contains("ended before all declared bytes arrived")
                        || error.contains("truncated")
                }
            };
            if retry {
                self.oem_no_r_hints.insert(route_key);
                exact_adapter_command = base_command;
                request_started = Instant::now();
                raw_response = self.command(&exact_adapter_command)?;
                parsed = parse_multi_did_payload(&raw_response, first);
            }
        }
        let latency_ms = request_started.elapsed().as_millis() as u64;
        let (responder, payload) = match parsed {
            Ok(Some((responder, payload))) => (responder, payload),
            Ok(None) => {
                return Err(LogNookError::new(
                    "No ISO-TP response frames were returned for the Mode 22 multi-DID request",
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
            exact_adapter_command,
            adapter: device,
            protocol: "ISO 15765-4 (CAN 11/500)".into(),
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

fn expected_oem_response_payload_len(spec: &OemCandidateTrySpec) -> Option<usize> {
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

fn oem_candidate_command_with_r_hint(spec: &OemCandidateTrySpec) -> Result<Option<String>, LogNookError> {
    let Some(payload_len) = expected_oem_response_payload_len(spec) else {
        return Ok(None);
    };
    let frames = super::isotp_frame_count(payload_len);
    Ok(Some(format!(
        "STPX H:{}, D:{}{}, R:{frames}, T:250",
        spec.candidate.request_header.to_ascii_uppercase(),
        spec.candidate.service.to_ascii_uppercase(),
        spec.candidate.identifier.to_ascii_uppercase(),
    )))
}

fn oem_response_needs_plain_retry(decoded: &OemCandidateResponse) -> bool {
    if decoded.negative_response_code == Some(0x78) {
        return true;
    }
    decoded.outcome == OemCandidateOutcome::MalformedResponse
        && decoded.error.as_deref().is_some_and(|error| {
            error.contains("ended before all declared bytes arrived") || error.contains("truncated")
        })
}

#[cfg(test)]
#[path = "oem_probe_tests.rs"]
mod tests;

#[cfg(test)]
mod fast_oem_probe_tests {
    use super::super::ObdLinkSxAdapter;
    use crate::{
        DeviceDescriptor, HardwareAdapter, OemCandidate, OemCandidateOutcome,
        OemCandidateTrySpec,
    };
    use std::{
        io::{Cursor, Read, Write},
        sync::{Arc, Mutex},
        time::Instant,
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

    fn spec() -> OemCandidateTrySpec {
        OemCandidateTrySpec {
            source_policy: crate::OemCandidateSourcePolicy::IndexedPack,
            candidate: OemCandidate {
                candidate_id: "sx-fast-candidate".into(),
                source_id: "SCION_SOURCE".into(),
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
                name: "Test signal".into(),
                signal_source_id: "SCION_SOURCE_01".into(),
                bit_offset: Some(0),
                bit_length: Some(8),
                formula: "(raw*(1)/(1))+(0)".into(),
                decoder_json: "{\"bix\":0,\"len\":8,\"unit\":\"celsius\"}".into(),
                unit: "celsius".into(),
                year_filter_json: "{}".into(),
                ecu_filter: String::new(),
                source_blob_sha: "reviewed-sha".into(),
                research_state: "community_reference".into(),
                vehicle_validation: "not_tested".into(),
                auto_request: false,
                confidence: "research".into(),
                notes: String::new(),
                suggested_metric: String::new(),
                source_scope: "vehicle".into(),
                applicability_specificity: 60,
                min_value: None,
                max_value: None,
                source_url: Some("https://source.test/vehicle".into()),
                license: Some("CC BY-SA 4.0".into()),
                license_url: Some("https://source.test/license".into()),
            },
            value_format: "uint".into(),
        }
    }

    fn adapter_with_transcript(transcript: String) -> (ObdLinkSxAdapter, Arc<Mutex<Vec<u8>>>) {
        let written = Arc::new(Mutex::new(Vec::new()));
        let port = FixturePort {
            input: Cursor::new(transcript.into_bytes()),
            written: written.clone(),
        };
        let mut adapter = ObdLinkSxAdapter::with_port("COM4", Box::new(port));
        adapter.oem_response_count_hint = true;
        (adapter, written)
    }

    #[test]
    fn sx_oem_poll_rejects_non_can_protocols_before_starting() {
        let (adapter, _) = adapter_with_transcript(String::new());
        let error = adapter.validate_oem_candidate_poll(&spec()).unwrap_err();
        assert!(error.to_string().contains("ISO 15765-4 CAN 11/500"));
    }

    #[test]
    fn sx_oem_uses_r_hint_for_fixed_short_did_and_falls_back_on_pending() {
        let transcript = format!(
            "{}STPRS\rISO 15765-4 (CAN 11/500) [AT]\r\r>OK\r\r>OK\r\r>OK\r\r>7E8 03 7F 21 78\r\r>7E8 03 61 01 64\r\r>OK\r\r>OK\r\r>OK\r\r>",
            include_str!("../../tests/fixtures/obdlink_sx/physical_ford_identity.txt"),
        );
        let (mut adapter, written) = adapter_with_transcript(transcript);

        let result = adapter.try_oem_candidate_inner(&spec()).unwrap();
        adapter.disconnect();

        assert_eq!(result.outcome, OemCandidateOutcome::Positive);
        assert_eq!(result.exact_adapter_command, "STPX H:7E0, D:2101, T:250");
        let commands = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert!(commands.contains("STPX H:7E0, D:2101, R:1, T:250\rSTPX H:7E0, D:2101, T:250\r"));
    }

    #[test]
    fn sx_oem_remembers_no_r_hint_for_the_route() {
        let transcript = format!(
            "{}4100 00 10 00 00\r>ISO 15765-4 (CAN 11/500)\r>OK\r>OK\r>OK\r>7E8 06 41 00 00 10 00 00\r>7E8 03 7F 21 78\r>7E8 03 61 01 64\r>7E8 03 61 01 64\r>",
            include_str!("../../tests/fixtures/obdlink_sx/physical_ford_identity.txt"),
        );
        let (mut adapter, written) = adapter_with_transcript(transcript);
        adapter.connect().unwrap();
        written.lock().unwrap().clear();

        let first = adapter
            .execute_research_test(crate::ResearchTestRequest::OemCandidate(spec()))
            .unwrap();
        let second = adapter
            .execute_research_test(crate::ResearchTestRequest::OemCandidate(spec()))
            .unwrap();

        assert!(matches!(
            first,
            crate::ResearchTestResult::OemCandidate(result)
                if result.outcome == OemCandidateOutcome::Positive
        ));
        assert!(matches!(
            second,
            crate::ResearchTestResult::OemCandidate(result)
                if result.outcome == OemCandidateOutcome::Positive
        ));
        assert_eq!(
            &*written.lock().unwrap(),
            b"STPX H:7E0, D:2101, R:1, T:250\rSTPX H:7E0, D:2101, T:250\rSTPX H:7E0, D:2101, T:250\r"
        );
    }

    #[test]
    fn sx_oem_multi_did_unpacks_three_dids_from_one_stpx_command() {
        let transcript =
            "7E8 10 0A 62 F4 0C 10 F4 0D\r7E8 21 20 F4 05 30 00 00 00\r\r>"
                .to_string();
        let (mut adapter, written) = adapter_with_transcript(transcript);
        adapter.oem_response_count_hint = false;
        adapter.started = Some(Instant::now());
        adapter.device = Some(DeviceDescriptor {
            stable_id: "sx-test".into(),
            hardware_family: "OBDLink SX".into(),
            firmware: None,
            path: Some("COM4".into()),
        });
        adapter.restore_adapter_settings = true;
        let mut specs = Vec::new();
        for did in ["F40C", "F40D", "F405"] {
            let mut candidate = spec();
            candidate.candidate.candidate_id = format!("sx-multi-{did}");
            candidate.candidate.service = "22".into();
            candidate.candidate.identifier = did.into();
            specs.push(candidate);
        }
        let results = adapter.read_multi_did_group(&specs).unwrap();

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
        assert_eq!(
            &*written.lock().unwrap(),
            b"STPX H:7E0, D:22F40CF40DF405, T:250\r"
        );
    }
}
