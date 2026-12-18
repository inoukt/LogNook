use crate::OemCandidateDecodedValue;
use rusqlite::{Connection, OpenFlags, Row, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

pub const SCION_XB_SOURCE_ID: &str = "OBDB_SCION_XB_DEFAULT";
pub const SCION_XB_BLOB_SHA: &str = "be4c7ba0624359b6e7bf217af6509bdb12ee37fc";
const MAX_PAGE_SIZE: usize = 100;
const MAX_OFFSET: usize = 1_000_000;
const MAX_OEM_POLL_SIGNALS: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OemCatalogPage {
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
    pub candidates: Vec<OemCandidate>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OemCandidate {
    pub candidate_id: String,
    pub source_id: String,
    pub family: String,
    pub brand: String,
    pub model_scope: String,
    pub service: String,
    pub identifier: String,
    pub request_header: String,
    pub response_header: String,
    pub frequency_hz: Option<f64>,
    pub module_type: String,
    pub category: String,
    pub name: String,
    pub signal_source_id: String,
    pub bit_offset: Option<u32>,
    pub bit_length: Option<u32>,
    pub formula: String,
    pub decoder_json: String,
    pub unit: String,
    pub year_filter_json: String,
    pub ecu_filter: String,
    pub source_blob_sha: String,
    pub research_state: String,
    pub vehicle_validation: String,
    pub auto_request: bool,
    pub confidence: String,
    pub notes: String,
    pub suggested_metric: String,
    pub source_scope: String,
    pub applicability_specificity: u32,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    pub source_url: Option<String>,
    pub license: Option<String>,
    pub license_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ScionMode21ProbeSpec {
    pub source_id: String,
    pub source_blob_sha: String,
    pub source_url: String,
    pub license: String,
    pub license_url: String,
    pub service: u8,
    pub identifier: u8,
    pub request_header: String,
    pub response_header: String,
    pub channels: Vec<ScionProbeChannel>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OemCandidateTrySpec {
    pub candidate: OemCandidate,
    pub value_format: String,
    #[serde(default)]
    pub source_policy: OemCandidateSourcePolicy,
}

impl OemCandidateTrySpec {
    /// Accepts provenance retained by the local Subaru import without presenting it as a
    /// third-party license or an upstream source blob.
    pub fn local_subaru_catalog_sha256(&self) -> Option<&str> {
        let OemCandidateSourcePolicy::LocalSubaruCatalog { catalog_sha256 } = &self.source_policy
        else {
            return None;
        };
        let candidate = &self.candidate;
        let valid_sha = catalog_sha256.len() == 64
            && catalog_sha256.bytes().all(|byte| byte.is_ascii_hexdigit());
        (valid_sha
            && candidate.family == "Subaru OEM catalog"
            && candidate.source_id.starts_with("SUBARU_OEM_")
            && candidate.source_blob_sha.is_empty()
            && candidate.source_url.is_none()
            && candidate.license.is_none()
            && candidate.license_url.is_none()
            && candidate.auto_request == false
            && candidate.vehicle_validation == "not_tested"
            && candidate.research_state == "review_required"
            && candidate.source_scope == format!("owner_supplied_subaru_catalog:{catalog_sha256}"))
        .then_some(catalog_sha256)
    }
}

/// User supplied Subaru research data is kept separate from licensed indexed packs.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum OemCandidateSourcePolicy {
    #[default]
    IndexedPack,
    LocalSubaruCatalog {
        catalog_sha256: String,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct OemVehicleProfile {
    pub vehicle_id: String,
    pub brand: String,
    pub model: String,
    pub model_year: Option<i32>,
    pub engine: String,
}

#[derive(Clone, Debug)]
pub struct OemPollPlan {
    pub(crate) vehicle_id: String,
    pub(crate) groups: Vec<Vec<OemCandidateTrySpec>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompiledOemValueFormat {
    Unsigned,
    Signed,
    Enum,
}

#[derive(Deserialize)]
struct CompiledDecoderJson {
    #[serde(rename = "bix")]
    bit_offset: Option<u32>,
    #[serde(rename = "len")]
    bit_length: Option<u32>,
    #[serde(rename = "mul", default = "one")]
    multiplier: f64,
    #[serde(rename = "div", default = "one")]
    divisor: f64,
    #[serde(rename = "add", default)]
    addend: f64,
    #[serde(rename = "map")]
    mapping: Option<HashMap<String, serde_json::Value>>,
    #[serde(rename = "unit")]
    unit: Option<String>,
    #[serde(rename = "read_length", default)]
    expected_data_len: Option<u32>,
}

/// Pre-parsed OEM decoder metadata so the acquisition hot loop never parses JSON per sample.
#[derive(Clone, Debug)]
pub(crate) struct CompiledOemDecoder {
    error: Option<String>,
    value_format: CompiledOemValueFormat,
    service_is_ssm: bool,
    unit: String,
    formula: String,
    min_value: Option<f64>,
    max_value: Option<f64>,
    bit_offset: Option<u32>,
    bit_length: Option<u32>,
    decoder_bit_offset: Option<u32>,
    decoder_bit_length: Option<u32>,
    json_unit: Option<String>,
    multiplier: f64,
    divisor: f64,
    addend: f64,
    mapping: Option<HashMap<String, String>>,
    expected_prefix: Option<Vec<u8>>,
    pub(crate) expected_data_len: Option<usize>,
    service_label: String,
    identifier_label: String,
}

pub(crate) fn compile_oem_decoder(spec: &OemCandidateTrySpec) -> CompiledOemDecoder {
    compile_oem_candidate_decoder(&spec.candidate, &spec.value_format)
}

pub(crate) fn compile_oem_candidate_decoder(
    candidate: &OemCandidate,
    value_format: &str,
) -> CompiledOemDecoder {
    let mut decoder = CompiledOemDecoder {
        error: None,
        value_format: CompiledOemValueFormat::Unsigned,
        service_is_ssm: candidate.service == "SSM-KWP",
        unit: candidate.unit.clone(),
        formula: candidate.formula.clone(),
        min_value: candidate.min_value,
        max_value: candidate.max_value,
        bit_offset: candidate.bit_offset,
        bit_length: candidate.bit_length,
        decoder_bit_offset: None,
        decoder_bit_length: None,
        json_unit: None,
        multiplier: 1.0,
        divisor: 1.0,
        addend: 0.0,
        mapping: None,
        expected_prefix: None,
        expected_data_len: None,
        service_label: candidate.service.clone(),
        identifier_label: candidate.identifier.clone(),
    };
    decoder.value_format = match value_format {
        "uint" => CompiledOemValueFormat::Unsigned,
        "signed" => CompiledOemValueFormat::Signed,
        "enum" => CompiledOemValueFormat::Enum,
        other => {
            decoder.error = Some(format!("Unsupported candidate value format: {other}"));
            return decoder;
        }
    };
    let parsed: CompiledDecoderJson = match serde_json::from_str(&candidate.decoder_json) {
        Ok(parsed) => parsed,
        Err(error) => {
            decoder.error = Some(format!("Candidate decoder JSON is invalid: {error}"));
            return decoder;
        }
    };
    decoder.bit_offset = candidate.bit_offset.or(parsed.bit_offset);
    decoder.bit_length = candidate.bit_length.or(parsed.bit_length);
    decoder.decoder_bit_offset = parsed.bit_offset;
    decoder.decoder_bit_length = parsed.bit_length;
    decoder.json_unit = parsed.unit.clone();
    decoder.expected_data_len = parsed
        .expected_data_len
        .and_then(|value| usize::try_from(value).ok())
        .filter(|value| (1..=512).contains(value))
        .or_else(|| {
            let offset = decoder.bit_offset?;
            let length = decoder.bit_length?;
            let bits = offset.checked_add(length)?;
            ((1..=40).contains(&length) && bits <= 320).then_some((bits as usize).div_ceil(8))
        });
    decoder.multiplier = parsed.multiplier;
    decoder.divisor = parsed.divisor;
    decoder.addend = parsed.addend;
    decoder.mapping = parsed.mapping.map(|mapping| {
        mapping
            .into_iter()
            .filter_map(|(key, value)| {
                compiled_enum_display_value(&value).map(|value| (key, value))
            })
            .collect()
    });
    if !decoder.service_is_ssm {
        let Ok(service) = u8::from_str_radix(&candidate.service, 16) else {
            decoder.error = Some("Candidate service is not hexadecimal".into());
            return decoder;
        };
        if candidate.identifier.len() % 2 != 0 {
            decoder.error = Some("Candidate identifier is not ASCII hexadecimal".into());
            return decoder;
        }
        let mut prefix = vec![service.wrapping_add(0x40)];
        for pair in candidate.identifier.as_bytes().chunks_exact(2) {
            let Some(byte) = std::str::from_utf8(pair)
                .ok()
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
            else {
                decoder.error = Some("Candidate identifier is not hexadecimal".into());
                return decoder;
            };
            prefix.push(byte);
        }
        decoder.expected_prefix = Some(prefix);
    }
    decoder
}

fn compiled_enum_display_value(value: &serde_json::Value) -> Option<String> {
    let mapped = value.get("value").or_else(|| value.get("description"))?;
    Some(
        mapped
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| mapped.to_string()),
    )
}

/// Decodes a full OEM response payload (including service/identifier echo) without JSON parsing.
pub(crate) fn decode_compiled_value(
    decoder: &CompiledOemDecoder,
    payload: &[u8],
) -> Result<Option<OemCandidateDecodedValue>, String> {
    if let Some(error) = &decoder.error {
        return Err(error.clone());
    }
    let data = match &decoder.expected_prefix {
        Some(prefix) => {
            if payload.len() < prefix.len() || payload[..prefix.len()] != prefix[..] {
                return Err(format!(
                    "Positive response did not echo service {} identifier {}",
                    decoder.service_label, decoder.identifier_label
                ));
            }
            &payload[prefix.len()..]
        }
        None => payload,
    };
    decode_compiled_data(decoder, data)
}

/// Decodes already-unframed data bytes using the pre-parsed decoder.
pub(crate) fn decode_compiled_data(
    decoder: &CompiledOemDecoder,
    data: &[u8],
) -> Result<Option<OemCandidateDecodedValue>, String> {
    if let Some(error) = &decoder.error {
        return Err(error.clone());
    }
    let Some(bit_offset) = decoder.bit_offset else {
        return Ok(None);
    };
    let Some(bit_length) = decoder.bit_length else {
        return Ok(None);
    };
    if (!decoder.service_is_ssm
        && decoder
            .decoder_bit_offset
            .is_some_and(|offset| offset != bit_offset))
        || decoder
            .decoder_bit_length
            .is_some_and(|length| length != bit_length)
        || !(1..=40).contains(&bit_length)
        || bit_offset.saturating_add(bit_length) as usize > data.len().saturating_mul(8)
        || decoder.divisor == 0.0
        || !decoder.multiplier.is_finite()
        || !decoder.divisor.is_finite()
        || !decoder.addend.is_finite()
        || decoder
            .json_unit
            .as_ref()
            .is_some_and(|unit| unit != &decoder.unit)
    {
        return Err("Candidate decoder does not match the returned data range".into());
    }
    let mut raw = 0_u64;
    for bit in bit_offset..bit_offset + bit_length {
        let byte = data[(bit / 8) as usize];
        let shift = 7 - bit % 8;
        raw = (raw << 1) | u64::from((byte >> shift) & 1);
    }
    let raw_signed = if decoder.value_format == CompiledOemValueFormat::Signed
        && raw & (1 << (bit_length - 1)) != 0
    {
        raw as i128 - (1_i128 << bit_length)
    } else {
        raw as i128
    };
    let raw_value = raw_signed.to_string();
    if decoder.value_format == CompiledOemValueFormat::Enum {
        let enum_value = decoder
            .mapping
            .as_ref()
            .and_then(|mapping| mapping.get(&raw_value))
            .cloned();
        return Ok(Some(OemCandidateDecodedValue {
            raw_value,
            value: None,
            enum_value,
            unit: decoder.unit.clone(),
            formula: decoder.formula.clone(),
            within_catalog_range: None,
        }));
    }
    let value = raw_signed as f64 * decoder.multiplier / decoder.divisor + decoder.addend;
    if !value.is_finite() {
        return Err("Candidate decoder produced a non-finite value".into());
    }
    let within_catalog_range = Some(
        decoder.min_value.is_none_or(|min| value >= min)
            && decoder.max_value.is_none_or(|max| value <= max),
    );
    Ok(Some(OemCandidateDecodedValue {
        raw_value,
        value: Some(value),
        enum_value: None,
        unit: decoder.unit.clone(),
        formula: decoder.formula.clone(),
        within_catalog_range,
    }))
}

fn can_attach_mode22_batch_group(
    existing: &[OemCandidateTrySpec],
    incoming: &[OemCandidateTrySpec],
) -> bool {
    let (Some(first_existing), Some(first_incoming)) = (existing.first(), incoming.first()) else {
        return false;
    };
    let fixed_mode22_spec = |spec: &OemCandidateTrySpec, route: &OemCandidateTrySpec| {
        spec.candidate.service == "22"
            && spec
                .candidate
                .request_header
                .eq_ignore_ascii_case(&route.candidate.request_header)
            && spec
                .candidate
                .response_header
                .eq_ignore_ascii_case(&route.candidate.response_header)
            && compile_oem_candidate_decoder(&spec.candidate, &spec.value_format)
                .expected_data_len
                .is_some()
    };
    if first_incoming.candidate.service != "22"
        || !incoming.iter().all(|spec| {
            fixed_mode22_spec(spec, first_incoming)
                && spec
                    .candidate
                    .identifier
                    .eq_ignore_ascii_case(&first_incoming.candidate.identifier)
        })
    {
        return false;
    }
    if first_existing.candidate.service != "22"
        || !existing
            .iter()
            .all(|spec| fixed_mode22_spec(spec, first_incoming))
    {
        return false;
    }
    let mut dids = std::collections::HashSet::new();
    for spec in existing {
        dids.insert(spec.candidate.identifier.to_ascii_uppercase());
    }
    dids.len() < 3 && !dids.contains(&first_incoming.candidate.identifier.to_ascii_uppercase())
}

/// Validates and unpacks one Mode 0x22 multi-DID positive response.
///
/// The response must be `62 <DID1> <data1> <DID2> <data2> ...` in the exact requested order,
/// with the exact data length for each DID and no trailing bytes. Each returned inner slice keeps
/// the canonical `[0x62, DID high, DID low, data...]` form expected by the candidate decoder.
pub(crate) fn unpack_mode22_multi_did(
    payload: &[u8],
    expected: &[(u16, usize)],
) -> Result<Vec<(u16, Vec<u8>)>, String> {
    if payload.len() >= 2 && payload[0] == 0x7F && payload[1] == 0x22 {
        let nrc = payload.get(2).copied().unwrap_or(0);
        return Err(format!(
            "Mode 22 multi-DID request returned negative response 7F 22 {nrc:02X}"
        ));
    }
    if payload.first() != Some(&0x62) {
        return Err("Mode 22 multi-DID response is missing positive service 0x62".into());
    }
    let mut cursor = 1_usize;
    let mut unpacked = Vec::with_capacity(expected.len());
    for (did, data_len) in expected {
        let needed = cursor
            .checked_add(2)
            .and_then(|value| value.checked_add(*data_len))
            .ok_or_else(|| "Mode 22 multi-DID response length overflow".to_string())?;
        if payload.len() < needed {
            return Err(format!(
                "Mode 22 multi-DID response is truncated before DID {did:04X} (need {needed} bytes, got {})",
                payload.len()
            ));
        }
        let returned = u16::from_be_bytes([payload[cursor], payload[cursor + 1]]);
        if returned != *did {
            return Err(format!(
                "Mode 22 multi-DID response DID order mismatch: expected {did:04X}, got {returned:04X}"
            ));
        }
        let mut canonical = Vec::with_capacity(3 + *data_len);
        canonical.push(0x62);
        canonical.extend_from_slice(&payload[cursor..needed]);
        unpacked.push((*did, canonical));
        cursor = needed;
    }
    if cursor != payload.len() {
        return Err(format!(
            "Mode 22 multi-DID response has {} trailing byte(s)",
            payload.len() - cursor
        ));
    }
    Ok(unpacked)
}

pub(crate) fn mode22_batch_expected(
    specs: &[OemCandidateTrySpec],
) -> Result<Vec<(u16, usize)>, String> {
    let Some(first) = specs.first() else {
        return Err("Mode 22 multi-DID group is empty".into());
    };
    let mut expected: Vec<(u16, usize)> = Vec::new();
    for spec in specs {
        if spec.candidate.service != "22" {
            return Err("Mode 22 multi-DID group contains a non-Mode 22 candidate".into());
        }
        if !spec
            .candidate
            .request_header
            .eq_ignore_ascii_case(&first.candidate.request_header)
            || !spec
                .candidate
                .response_header
                .eq_ignore_ascii_case(&first.candidate.response_header)
        {
            return Err("Mode 22 multi-DID group spans more than one CAN route".into());
        }
        let did = u16::from_str_radix(&spec.candidate.identifier, 16).map_err(|_| {
            format!(
                "Mode 22 multi-DID candidate '{}' has an invalid identifier",
                spec.candidate.candidate_id
            )
        })?;
        let data_len = compile_oem_candidate_decoder(&spec.candidate, &spec.value_format)
            .expected_data_len
            .ok_or_else(|| {
                format!(
                    "Mode 22 candidate '{}' has no fixed response length",
                    spec.candidate.name
                )
            })?;
        if let Some((_, existing_len)) = expected.iter().find(|(existing, _)| *existing == did) {
            if *existing_len != data_len {
                return Err(format!(
                    "Mode 22 multi-DID candidates sharing DID {did:04X} declare different data lengths"
                ));
            }
        } else {
            if expected.len() >= 3 {
                return Err("Mode 22 multi-DID group cannot contain more than 3 distinct DIDs".into());
            }
            expected.push((did, data_len));
        }
    }
    if expected.len() < 2 {
        return Err("Mode 22 multi-DID group needs at least 2 distinct DIDs".into());
    }
    Ok(expected)
}

pub(crate) fn oem_group_route(group: &[OemCandidateTrySpec]) -> Option<(String, String)> {
    let first = group.first()?;
    Some((
        first.candidate.request_header.to_ascii_uppercase(),
        first.candidate.response_header.to_ascii_uppercase(),
    ))
}

pub(crate) fn is_multi_did_group(group: &[OemCandidateTrySpec]) -> bool {
    let Some(first) = group.first() else {
        return false;
    };
    if first.candidate.service != "22" {
        return false;
    }
    let mut dids = Vec::new();
    for spec in group {
        if spec.candidate.service != "22"
            || !spec
                .candidate
                .request_header
                .eq_ignore_ascii_case(&first.candidate.request_header)
            || !spec
                .candidate
                .response_header
                .eq_ignore_ascii_case(&first.candidate.response_header)
        {
            return false;
        }
        let Ok(did) = u16::from_str_radix(&spec.candidate.identifier, 16) else {
            return false;
        };
        if !dids.contains(&did) {
            dids.push(did);
        }
    }
    dids.len() >= 2
}

pub(crate) fn split_multi_did_group(
    group: &[OemCandidateTrySpec],
) -> Vec<Vec<OemCandidateTrySpec>> {
    let mut subgroups: Vec<Vec<OemCandidateTrySpec>> = Vec::new();
    for spec in group {
        let key = spec.candidate.identifier.to_ascii_uppercase();
        if let Some(existing) = subgroups.iter_mut().find(|subgroup| {
            subgroup
                .first()
                .is_some_and(|first| first.candidate.identifier.eq_ignore_ascii_case(&key))
        }) {
            existing.push(spec.clone());
        } else {
            subgroups.push(vec![spec.clone()]);
        }
    }
    subgroups
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ScionProbeChannel {
    pub candidate_id: String,
    pub name: String,
    pub unit: String,
    pub bit_offset: u32,
    pub bit_length: u32,
    pub multiplier: f64,
    pub divisor: f64,
    pub addend: f64,
    pub formula: String,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
}

pub struct OemCatalog {
    path: std::path::PathBuf,
}

impl OemCatalog {
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            path: path.as_ref().to_owned(),
        }
    }

    pub fn search(
        &self,
        query: &str,
        brand: &str,
        model: &str,
        service: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<OemCatalogPage, String> {
        self.search_prioritized(query, brand, model, service, offset, limit, &[])
    }

    pub fn search_prioritized(
        &self,
        query: &str,
        brand: &str,
        model: &str,
        service: Option<&str>,
        offset: usize,
        limit: usize,
        priority_candidate_ids: &[String],
    ) -> Result<OemCatalogPage, String> {
        let limit = limit.clamp(1, MAX_PAGE_SIZE);
        if offset > MAX_OFFSET {
            return Err(format!("Catalog offset exceeds {MAX_OFFSET}"));
        }
        if service.is_some_and(|value| !matches!(value, "21" | "22")) {
            return Err("OEM catalog filters support read-only services 21 and 22".into());
        }
        let connection = open_read_only(&self.path)?;
        let query = like_filter(query);
        let brand = like_filter(brand);
        let model = like_filter(model);
        let service = service.map(str::to_owned);
        let priority_candidate_ids =
            serde_json::to_string(priority_candidate_ids).map_err(|error| error.to_string())?;
        let total = connection
            .query_row(
                "SELECT COUNT(*) FROM oem_candidates c
             WHERE (?1 = '%%' OR c.name LIKE ?1 OR c.category LIKE ?1 OR c.unit LIKE ?1
                OR c.identifier LIKE ?1 OR c.service || c.identifier LIKE ?1
                OR c.service || ' ' || c.identifier LIKE ?1
                OR c.request_header LIKE ?1 OR c.response_header LIKE ?1 OR c.source_id LIKE ?1
                OR c.family LIKE ?1 OR c.signal_source_id LIKE ?1 OR c.suggested_metric LIKE ?1
                OR c.source_scope LIKE ?1 OR c.ecu_filter LIKE ?1 OR c.source_blob_sha LIKE ?1
                OR c.module_type LIKE ?1 OR c.brand LIKE ?1 OR c.model_scope LIKE ?1)
               AND (?2 = '%%' OR c.brand LIKE ?2)
               AND (?3 = '%%' OR c.model_scope LIKE ?3)
               AND (?4 IS NULL OR c.service = ?4)",
                params![query, brand, model, service],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| error.to_string())?;
        let total = usize::try_from(total).map_err(|error| error.to_string())?;
        let mut statement = connection.prepare(
            "WITH priorities AS (
               SELECT DISTINCT CAST(value AS TEXT) AS candidate_id
               FROM json_each(?5)
             )
             SELECT c.candidate_id,c.source_id,c.family,c.brand,c.model_scope,c.service,c.identifier,
                    c.request_header,c.response_header,c.frequency_hz,c.module_type,c.category,c.name,
                    c.signal_source_id,c.bit_offset,c.bit_length,c.formula,c.unit,c.year_filter_json,c.ecu_filter,
                    c.source_blob_sha,c.research_state,c.vehicle_validation,c.auto_request,c.confidence,c.notes,
                    s.source_url,s.license,s.license_url,c.decoder_json,c.suggested_metric,c.source_scope,
                    c.applicability_specificity,c.min_value,c.max_value
             FROM oem_candidates c LEFT JOIN source_corpora s ON s.source_id=c.source_id
             LEFT JOIN priorities p ON p.candidate_id=c.candidate_id
             WHERE (?1 = '%%' OR c.name LIKE ?1 OR c.category LIKE ?1 OR c.unit LIKE ?1
                OR c.identifier LIKE ?1 OR c.service || c.identifier LIKE ?1
                OR c.service || ' ' || c.identifier LIKE ?1
                OR c.request_header LIKE ?1 OR c.response_header LIKE ?1 OR c.source_id LIKE ?1
                OR c.family LIKE ?1 OR c.signal_source_id LIKE ?1 OR c.suggested_metric LIKE ?1
                OR c.source_scope LIKE ?1 OR c.ecu_filter LIKE ?1 OR c.source_blob_sha LIKE ?1
                OR c.module_type LIKE ?1 OR c.brand LIKE ?1 OR c.model_scope LIKE ?1)
               AND (?2 = '%%' OR c.brand LIKE ?2)
               AND (?3 = '%%' OR c.model_scope LIKE ?3)
               AND (?4 IS NULL OR c.service = ?4)
             ORDER BY CASE WHEN p.candidate_id IS NULL THEN 1 ELSE 0 END,
                      c.applicability_specificity DESC,c.brand,c.model_scope,c.service,c.identifier,
                      c.request_header,c.name,c.candidate_id
             LIMIT ?6 OFFSET ?7",
        ).map_err(|error| error.to_string())?;
        let candidates = statement
            .query_map(
                params![
                    query,
                    brand,
                    model,
                    service,
                    priority_candidate_ids,
                    limit as i64,
                    offset as i64
                ],
                read_candidate,
            )
            .map_err(|error| error.to_string())?;
        let candidates = candidates
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        Ok(OemCatalogPage {
            total,
            offset,
            limit,
            candidates,
        })
    }

    pub fn candidate_for_try(&self, candidate_id: &str) -> Result<OemCandidateTrySpec, String> {
        let candidate_id = candidate_id.trim();
        if candidate_id.is_empty() || candidate_id.len() > 128 {
            return Err("Choose a valid OEM candidate".into());
        }
        let connection = open_read_only(&self.path)?;
        let mut statement = connection.prepare(
            "SELECT c.candidate_id,c.source_id,c.family,c.brand,c.model_scope,c.service,c.identifier,
                    c.request_header,c.response_header,c.frequency_hz,c.module_type,c.category,c.name,
                    c.signal_source_id,c.bit_offset,c.bit_length,c.formula,c.unit,c.year_filter_json,c.ecu_filter,
                    c.source_blob_sha,c.research_state,c.vehicle_validation,c.auto_request,c.confidence,c.notes,
                    s.source_url,s.license,s.license_url,c.decoder_json,c.suggested_metric,c.source_scope,
                    c.applicability_specificity,c.min_value,c.max_value,c.value_format,s.blob_sha
             FROM oem_candidates c JOIN source_corpora s ON s.source_id=c.source_id
             WHERE c.candidate_id=?1",
        ).map_err(|error| error.to_string())?;
        let mut rows = statement
            .query([candidate_id])
            .map_err(|error| error.to_string())?;
        let row = rows
            .next()
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "OEM candidate or its source record is unavailable".to_owned())?;
        let candidate = read_candidate(row).map_err(|error| error.to_string())?;
        let value_format: String = row.get(35).map_err(|error| error.to_string())?;
        let corpus_blob_sha: String = row.get(36).map_err(|error| error.to_string())?;
        if rows.next().map_err(|error| error.to_string())?.is_some() {
            return Err("OEM candidate ID is ambiguous in the source catalog".into());
        }
        if candidate.source_blob_sha.is_empty()
            || candidate.source_blob_sha != corpus_blob_sha
            || candidate.source_url.as_deref().is_none_or(str::is_empty)
            || candidate.license.as_deref().is_none_or(str::is_empty)
            || candidate.license_url.as_deref().is_none_or(str::is_empty)
        {
            return Err("OEM candidate source revision or license metadata is incomplete".into());
        }
        let identifier_width = match candidate.service.as_str() {
            "21" => 2,
            "22" => 4,
            _ => return Err("Only source-backed read services 21 and 22 can be tried".into()),
        };
        if !is_hex_width(&candidate.identifier, identifier_width)
            || !is_standard_can_header(&candidate.request_header)
            || !is_standard_can_header(&candidate.response_header)
        {
            return Err("OEM candidate needs a one-byte service 21 PID or two-byte service 22 DID and exact 11-bit CAN headers".into());
        }
        Ok(OemCandidateTrySpec {
            candidate,
            value_format,
            source_policy: OemCandidateSourcePolicy::IndexedPack,
        })
    }

    pub fn candidate_for_discovery(&self, candidate_id: &str) -> Result<OemCandidate, String> {
        let candidate_id = candidate_id.trim();
        if candidate_id.is_empty() || candidate_id.len() > 128 {
            return Err("Choose a valid OEM candidate".into());
        }
        let connection = open_read_only(&self.path)?;
        let mut statement = connection.prepare(
            "SELECT c.candidate_id,c.source_id,c.family,c.brand,c.model_scope,c.service,c.identifier,
                    c.request_header,c.response_header,c.frequency_hz,c.module_type,c.category,c.name,
                    c.signal_source_id,c.bit_offset,c.bit_length,c.formula,c.unit,c.year_filter_json,c.ecu_filter,
                    c.source_blob_sha,c.research_state,c.vehicle_validation,c.auto_request,c.confidence,c.notes,
                    s.source_url,s.license,s.license_url,c.decoder_json,c.suggested_metric,c.source_scope,
                    c.applicability_specificity,c.min_value,c.max_value
             FROM oem_candidates c LEFT JOIN source_corpora s ON s.source_id=c.source_id
             WHERE c.candidate_id=?1",
        ).map_err(|error| error.to_string())?;
        let mut rows = statement
            .query([candidate_id])
            .map_err(|error| error.to_string())?;
        let row = rows
            .next()
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "OEM candidate is unavailable".to_owned())?;
        let candidate = read_candidate(row).map_err(|error| error.to_string())?;
        if rows.next().map_err(|error| error.to_string())?.is_some() {
            return Err("OEM candidate ID is ambiguous in the source catalog".into());
        }
        Ok(candidate)
    }

    pub fn vehicle_profiles(&self) -> Result<Vec<OemVehicleProfile>, String> {
        let connection = open_read_only(&self.path)?;
        let mut statement = connection
            .prepare(
                "SELECT vehicle_id,brand,model,model_year,engine FROM vehicle_profiles
                 ORDER BY brand,model,model_year,vehicle_id",
            )
            .map_err(|error| error.to_string())?;
        let profiles = statement
            .query_map([], |row| {
                Ok(OemVehicleProfile {
                    vehicle_id: row.get(0)?,
                    brand: row.get(1)?,
                    model: row.get(2)?,
                    model_year: row.get(3)?,
                    engine: row.get(4)?,
                })
            })
            .map_err(|error| error.to_string())?;
        profiles
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    pub fn search_oem_poll_candidates(
        &self,
        vehicle_id: &str,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<OemCatalogPage, String> {
        let vehicle_id = valid_vehicle_id(vehicle_id)?;
        let limit = limit.clamp(1, MAX_PAGE_SIZE);
        if offset > MAX_OFFSET {
            return Err(format!("Catalog offset exceeds {MAX_OFFSET}"));
        }
        let connection = open_read_only(&self.path)?;
        let query = like_filter(query);
        let total = connection
            .query_row(
                "SELECT COUNT(*) FROM oem_candidates c
                 JOIN vehicle_profiles v ON v.vehicle_id=?1
                 WHERE c.auto_request=1
                   AND c.value_format IN ('uint','signed')
                   AND c.vehicle_validation IN ('vehicle_verified','ecu_variant_verified')
                   AND c.ecu_filter <> 'REQUIRES_INDIVIDUAL_ECU_VERIFICATION'
                   AND lower(c.brand)=lower(v.brand)
                   AND (trim(c.model_scope)='' OR lower(c.model_scope)=lower(v.model))
                   AND EXISTS (SELECT 1 FROM validation_results r
                     JOIN validation_sessions s ON s.session_id=r.session_id
                     WHERE r.candidate_id=c.candidate_id AND s.vehicle_id=v.vehicle_id
                       AND r.result='PHYSICALLY_VERIFIED')
                   AND (?2='%%' OR c.name LIKE ?2 OR c.identifier LIKE ?2
                     OR c.service || c.identifier LIKE ?2 OR c.unit LIKE ?2)",
                params![vehicle_id, query],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| error.to_string())?;
        let mut statement = connection
            .prepare(
                "SELECT c.candidate_id,c.source_id,c.family,c.brand,c.model_scope,c.service,c.identifier,
                        c.request_header,c.response_header,c.frequency_hz,c.module_type,c.category,c.name,
                        c.signal_source_id,c.bit_offset,c.bit_length,c.formula,c.unit,c.year_filter_json,c.ecu_filter,
                        c.source_blob_sha,c.research_state,c.vehicle_validation,c.auto_request,c.confidence,c.notes,
                        s.source_url,s.license,s.license_url,c.decoder_json,c.suggested_metric,c.source_scope,
                        c.applicability_specificity,c.min_value,c.max_value
                 FROM oem_candidates c
                 JOIN source_corpora s ON s.source_id=c.source_id
                 JOIN vehicle_profiles v ON v.vehicle_id=?1
                 WHERE c.auto_request=1
                   AND c.value_format IN ('uint','signed')
                   AND c.vehicle_validation IN ('vehicle_verified','ecu_variant_verified')
                   AND c.ecu_filter <> 'REQUIRES_INDIVIDUAL_ECU_VERIFICATION'
                   AND lower(c.brand)=lower(v.brand)
                   AND (trim(c.model_scope)='' OR lower(c.model_scope)=lower(v.model))
                   AND EXISTS (SELECT 1 FROM validation_results r
                     JOIN validation_sessions vs ON vs.session_id=r.session_id
                     WHERE r.candidate_id=c.candidate_id AND vs.vehicle_id=v.vehicle_id
                       AND r.result='PHYSICALLY_VERIFIED')
                   AND (?2='%%' OR c.name LIKE ?2 OR c.identifier LIKE ?2
                     OR c.service || c.identifier LIKE ?2 OR c.unit LIKE ?2)
                 ORDER BY c.request_header,c.response_header,c.service,c.identifier,c.name,c.candidate_id
                 LIMIT ?3 OFFSET ?4",
            )
            .map_err(|error| error.to_string())?;
        let candidates = statement
            .query_map(
                params![vehicle_id, query, limit as i64, offset as i64],
                read_candidate,
            )
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        Ok(OemCatalogPage {
            total: usize::try_from(total).map_err(|error| error.to_string())?,
            offset,
            limit,
            candidates,
        })
    }

    pub fn oem_poll_plan(
        &self,
        vehicle_id: &str,
        candidate_ids: &[String],
    ) -> Result<OemPollPlan, String> {
        let vehicle_id = valid_vehicle_id(vehicle_id)?;
        if candidate_ids.is_empty() || candidate_ids.len() > MAX_OEM_POLL_SIGNALS {
            return Err(format!(
                "Choose between 1 and {MAX_OEM_POLL_SIGNALS} verified OEM signals"
            ));
        }
        let mut unique = std::collections::HashSet::new();
        let mut exact_groups: Vec<Vec<OemCandidateTrySpec>> = Vec::new();
        let mut group_keys: Vec<(String, String, String, String)> = Vec::new();
        for candidate_id in candidate_ids {
            if !unique.insert(candidate_id.as_str()) {
                return Err("A verified OEM signal was selected more than once".into());
            }
            let spec = self.candidate_for_try(candidate_id)?;
            if !matches!(spec.value_format.as_str(), "uint" | "signed")
                || !self.is_oem_candidate_eligible(&vehicle_id, &spec.candidate)?
            {
                return Err(format!(
                    "OEM candidate '{}' is not auto-requestable and physically verified for the selected vehicle",
                    spec.candidate.name
                ));
            }
            let candidate = &spec.candidate;
            let key = (
                candidate.request_header.to_ascii_uppercase(),
                candidate.response_header.to_ascii_uppercase(),
                candidate.service.to_ascii_uppercase(),
                candidate.identifier.to_ascii_uppercase(),
            );
            if let Some(index) = group_keys.iter().position(|existing| existing == &key) {
                exact_groups[index].push(spec);
            } else {
                group_keys.push(key);
                exact_groups.push(vec![spec]);
            }
        }
        let mut groups: Vec<Vec<OemCandidateTrySpec>> = Vec::new();
        for group in exact_groups {
            if let Some(existing) = groups
                .iter_mut()
                .find(|existing| can_attach_mode22_batch_group(existing, &group))
            {
                existing.extend(group);
                continue;
            }
            groups.push(group);
        }
        Ok(OemPollPlan { vehicle_id, groups })
    }

    fn is_oem_candidate_eligible(
        &self,
        vehicle_id: &str,
        candidate: &OemCandidate,
    ) -> Result<bool, String> {
        if !candidate.auto_request
            || !matches!(
                candidate.vehicle_validation.as_str(),
                "vehicle_verified" | "ecu_variant_verified"
            )
            || candidate.ecu_filter == "REQUIRES_INDIVIDUAL_ECU_VERIFICATION"
        {
            return Ok(false);
        }
        let connection = open_read_only(&self.path)?;
        let matching_validation = connection
            .query_row(
                "SELECT EXISTS(
                   SELECT 1 FROM validation_results r
                   JOIN validation_sessions s ON s.session_id=r.session_id
                   JOIN vehicle_profiles v ON v.vehicle_id=s.vehicle_id
                   WHERE r.candidate_id=?1 AND s.vehicle_id=?2 AND r.result='PHYSICALLY_VERIFIED'
                     AND lower(v.brand)=lower(?3)
                     AND (trim(?4)='' OR lower(v.model)=lower(?4)))",
                params![
                    candidate.candidate_id,
                    vehicle_id,
                    candidate.brand,
                    candidate.model_scope
                ],
                |row| row.get::<_, bool>(0),
            )
            .map_err(|error| error.to_string())?;
        Ok(matching_validation)
    }

    pub fn scion_xb_mode21_probe(&self) -> Result<ScionMode21ProbeSpec, String> {
        let connection = open_read_only(&self.path)?;
        let (repository, blob_sha, source_url, license, license_url): (String, String, String, String, String) = connection
            .query_row(
                "SELECT repository,blob_sha,source_url,license,license_url FROM source_corpora WHERE source_id=?1",
                [SCION_XB_SOURCE_ID],
                |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)),
            ).map_err(|error| error.to_string())?;
        if repository != "OBDb/Scion-xB" || blob_sha != SCION_XB_BLOB_SHA {
            return Err(
                "The Scion xB source revision does not match the reviewed Mode 21 definition"
                    .into(),
            );
        }
        let mut statement = connection
            .prepare(
                "SELECT candidate_id,name,unit,bit_offset,bit_length,source_blob_sha,auto_request,
                    vehicle_validation,research_state,confidence,decoder_json,formula
             FROM oem_candidates WHERE source_id=?1 AND service='21' AND identifier='01'
                AND request_header='7E0' AND response_header='7E8' AND name=?2",
            )
            .map_err(|error| error.to_string())?;
        let expected = [
            ("Intake air temperature", 48, 8),
            ("Coolant temperature", 64, 8),
            ("Engine speed", 72, 16),
            ("Vehicle speed", 88, 8),
            ("Throttle sensor position", 112, 8),
        ];
        let mut channels = Vec::with_capacity(expected.len());
        for (name, offset, length) in expected {
            let mut rows = statement
                .query(params![SCION_XB_SOURCE_ID, name])
                .map_err(|error| error.to_string())?;
            let row = rows
                .next()
                .map_err(|error| error.to_string())?
                .ok_or_else(|| {
                    format!("Scion 21 01 channel is missing from the catalog: {name}")
                })?;
            let candidate_id: String = row.get(0).map_err(|error| error.to_string())?;
            let actual_name: String = row.get(1).map_err(|error| error.to_string())?;
            let unit: String = row.get(2).map_err(|error| error.to_string())?;
            let bit_offset: u32 = row.get(3).map_err(|error| error.to_string())?;
            let bit_length: u32 = row.get(4).map_err(|error| error.to_string())?;
            let candidate_sha: String = row.get(5).map_err(|error| error.to_string())?;
            let auto_request: i64 = row.get(6).map_err(|error| error.to_string())?;
            let vehicle_validation: String = row.get(7).map_err(|error| error.to_string())?;
            let research_state: String = row.get(8).map_err(|error| error.to_string())?;
            let confidence: String = row.get(9).map_err(|error| error.to_string())?;
            let decoder_json: String = row.get(10).map_err(|error| error.to_string())?;
            let formula: String = row.get(11).map_err(|error| error.to_string())?;
            if rows.next().map_err(|error| error.to_string())?.is_some()
                || actual_name != name
                || bit_offset != offset
                || bit_length != length
                || candidate_sha != blob_sha
                || auto_request != 0
                || vehicle_validation != "not_tested"
                || !matches!(research_state.as_str(), "research" | "community_reference")
                || confidence != "research"
            {
                return Err(format!(
                    "Scion 21 01 channel failed source/safety checks: {name}"
                ));
            }
            let decoder: DecoderScale =
                serde_json::from_str(&decoder_json).map_err(|error| error.to_string())?;
            if decoder.bit_offset != Some(offset)
                || decoder.bit_length != Some(length)
                || decoder.divisor == 0.0
                || decoder.unit.as_deref() != Some(unit.as_str())
            {
                return Err(format!(
                    "Scion 21 01 decoder metadata is inconsistent: {name}"
                ));
            }
            channels.push(ScionProbeChannel {
                candidate_id,
                name: name.into(),
                unit,
                bit_offset,
                bit_length,
                multiplier: decoder.multiplier,
                divisor: decoder.divisor,
                addend: decoder.addend,
                formula,
                minimum: decoder.minimum,
                maximum: decoder.maximum,
            });
        }
        Ok(ScionMode21ProbeSpec {
            source_id: SCION_XB_SOURCE_ID.into(),
            source_blob_sha: blob_sha,
            source_url,
            license,
            license_url,
            service: 0x21,
            identifier: 0x01,
            request_header: "7E0".into(),
            response_header: "7E8".into(),
            channels,
        })
    }
}

fn valid_vehicle_id(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 128 {
        return Err("Choose a valid vehicle profile".into());
    }
    Ok(value.to_owned())
}

fn read_candidate(row: &Row<'_>) -> rusqlite::Result<OemCandidate> {
    Ok(OemCandidate {
        candidate_id: row.get(0)?,
        source_id: row.get(1)?,
        family: row.get(2)?,
        brand: row.get(3)?,
        model_scope: row.get(4)?,
        service: row.get(5)?,
        identifier: row.get(6)?,
        request_header: row.get(7)?,
        response_header: row.get(8)?,
        frequency_hz: row.get(9)?,
        module_type: row.get(10)?,
        category: row.get(11)?,
        name: row.get(12)?,
        signal_source_id: row.get(13)?,
        bit_offset: row.get(14)?,
        bit_length: row.get(15)?,
        formula: row.get(16)?,
        unit: row.get(17)?,
        year_filter_json: row.get(18)?,
        ecu_filter: row.get(19)?,
        source_blob_sha: row.get(20)?,
        research_state: row.get(21)?,
        vehicle_validation: row.get(22)?,
        auto_request: row.get::<_, i64>(23)? != 0,
        confidence: row.get(24)?,
        notes: row.get(25)?,
        source_url: row.get(26)?,
        license: row.get(27)?,
        license_url: row.get(28)?,
        decoder_json: row.get(29)?,
        suggested_metric: row.get(30)?,
        source_scope: row.get(31)?,
        applicability_specificity: row.get(32)?,
        min_value: row.get(33)?,
        max_value: row.get(34)?,
    })
}

fn is_hex_width(value: &str, width: usize) -> bool {
    value.len() == width && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_standard_can_header(value: &str) -> bool {
    is_hex_width(value, 3) && u16::from_str_radix(value, 16).is_ok_and(|header| header <= 0x7ff)
}

fn like_filter(value: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        "%%".into()
    } else {
        format!("%{value}%")
    }
}

fn open_read_only(path: &Path) -> Result<Connection, String> {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("Could not open the OEM PID catalog read-only: {error}"))
}

#[derive(Deserialize)]
struct DecoderScale {
    #[serde(rename = "bix")]
    bit_offset: Option<u32>,
    #[serde(rename = "len")]
    bit_length: Option<u32>,
    #[serde(rename = "mul", default = "one")]
    multiplier: f64,
    #[serde(rename = "div", default = "one")]
    divisor: f64,
    #[serde(rename = "add", default)]
    addend: f64,
    #[serde(rename = "min")]
    minimum: Option<f64>,
    #[serde(rename = "max")]
    maximum: Option<f64>,
    unit: Option<String>,
}

fn one() -> f64 {
    1.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    struct TestDatabase(PathBuf);

    impl TestDatabase {
        fn new() -> Self {
            let id = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "lognook-oem-catalog-{}-{id}.sqlite",
                std::process::id()
            ));
            let connection = Connection::open(&path).unwrap();
            connection.execute_batch(
                "CREATE TABLE source_corpora(source_id TEXT, repository TEXT, blob_sha TEXT, source_url TEXT, license TEXT, license_url TEXT);
                 CREATE TABLE vehicle_profiles(vehicle_id TEXT, brand TEXT, model TEXT, model_year INTEGER, engine TEXT);
                 CREATE TABLE validation_sessions(session_id TEXT, vehicle_id TEXT);
                 CREATE TABLE validation_results(session_id TEXT, candidate_id TEXT, result TEXT);
                 CREATE TABLE oem_candidates(
                    candidate_id TEXT, source_id TEXT, family TEXT, brand TEXT, model_scope TEXT,
                    service TEXT, identifier TEXT, request_header TEXT, response_header TEXT,
                    frequency_hz REAL, module_type TEXT, category TEXT, name TEXT, signal_source_id TEXT,
                    bit_offset INTEGER, bit_length INTEGER, value_format TEXT, formula TEXT, unit TEXT, year_filter_json TEXT,
                    ecu_filter TEXT, source_blob_sha TEXT, research_state TEXT, vehicle_validation TEXT,
                    auto_request INTEGER, confidence TEXT, notes TEXT, applicability_specificity INTEGER,
                    decoder_json TEXT, min_value REAL, max_value REAL, suggested_metric TEXT, source_scope TEXT);")
            .unwrap();
            connection.execute(
                "INSERT INTO source_corpora VALUES('OBDB_SCION_XB_DEFAULT','OBDb/Scion-xB',?1,'https://source.test/scion','CC BY-SA 4.0','https://source.test/license')",
                [SCION_XB_BLOB_SHA],
            ).unwrap();
            let channels = [
                (
                    "Intake air temperature",
                    48,
                    8,
                    "uint",
                    "celsius",
                    "{\"bix\":48,\"len\":8,\"add\":-40,\"unit\":\"celsius\"}",
                    "(raw*(1)/(1))+(-40)",
                ),
                (
                    "Coolant temperature",
                    64,
                    8,
                    "uint",
                    "celsius",
                    "{\"bix\":64,\"len\":8,\"add\":-40,\"unit\":\"celsius\"}",
                    "(raw*(1)/(1))+(-40)",
                ),
                (
                    "Engine speed",
                    72,
                    16,
                    "uint",
                    "rpm",
                    "{\"bix\":72,\"len\":16,\"div\":4,\"unit\":\"rpm\"}",
                    "(raw*(1)/(4))+(0)",
                ),
                (
                    "Vehicle speed",
                    88,
                    8,
                    "uint",
                    "kilometersPerHour",
                    "{\"bix\":88,\"len\":8,\"unit\":\"kilometersPerHour\"}",
                    "(raw*(1)/(1))+(0)",
                ),
                (
                    "Throttle sensor position",
                    112,
                    8,
                    "uint",
                    "percent",
                    "{\"bix\":112,\"len\":8,\"mul\":100,\"div\":255,\"unit\":\"percent\"}",
                    "(raw*(100)/(255))+(0)",
                ),
            ];
            for (index, (name, offset, length, value_format, unit, decoder, formula)) in
                channels.into_iter().enumerate()
            {
                connection.execute(
                    "INSERT INTO oem_candidates VALUES(?1,'OBDB_SCION_XB_DEFAULT','Toyota','Scion','xB','21','01','7E0','7E8',1.0,'Engine','Engine',?2,'XB_2101',?3,?4,?5,?6,?7,'{}','',?8,'research','not_tested',0,'research','',60,?9,NULL,NULL,'','')",
                    rusqlite::params![format!("scion-{index}"), name, offset, length, value_format, formula, unit, SCION_XB_BLOB_SHA, decoder],
                ).unwrap();
            }
            for index in 0..3 {
                connection.execute(
                    "INSERT INTO oem_candidates VALUES(?1,'OTHER','Toyota','Toyota','Camry','22','1234','7E0','7E8',1.0,'Engine','Engine',?2,'OTHER',0,8,'uint','','rpm','{}','',?3,'research','not_tested',0,'research','',10,'{}',NULL,NULL,'','')",
                    rusqlite::params![format!("other-{index}"), format!("Camry signal {index}"), SCION_XB_BLOB_SHA],
                ).unwrap();
            }
            drop(connection);
            Self(path)
        }
    }

    impl Drop for TestDatabase {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn catalog_search_is_read_only_filtered_and_paged() {
        let db = TestDatabase::new();
        let catalog = OemCatalog::new(&db.0);
        let first = catalog.search("", "", "", None, 0, 2).unwrap();
        assert_eq!(first.total, 8);
        assert_eq!(first.candidates.len(), 2);
        let page_two = catalog.search("", "", "", None, 2, 2).unwrap();
        assert_ne!(
            first.candidates[0].candidate_id,
            page_two.candidates[0].candidate_id
        );

        let filtered = catalog
            .search("coolant", "Scion", "xB", Some("21"), 0, 50)
            .unwrap();
        assert_eq!(filtered.total, 1);
        assert_eq!(filtered.candidates[0].name, "Coolant temperature");
        assert_eq!(filtered.candidates[0].auto_request, false);

        let connection = open_read_only(&db.0).unwrap();
        assert!(
            connection
                .execute("UPDATE oem_candidates SET auto_request=1", [])
                .is_err()
        );
    }

    #[test]
    fn prioritized_catalog_search_applies_value_order_across_pages() {
        let db = TestDatabase::new();
        let catalog = OemCatalog::new(&db.0);
        let first = catalog
            .search_prioritized(
                "",
                "",
                "",
                None,
                0,
                2,
                &["other-2".into(), "scion-1".into()],
            )
            .unwrap();
        let second = catalog
            .search_prioritized(
                "",
                "",
                "",
                None,
                2,
                2,
                &["other-2".into(), "scion-1".into()],
            )
            .unwrap();

        assert_eq!(first.candidates[0].candidate_id, "scion-1");
        assert_eq!(first.candidates[1].candidate_id, "other-2");
        assert!(
            !second
                .candidates
                .iter()
                .any(|candidate| candidate.candidate_id == "other-2"
                    || candidate.candidate_id == "scion-1")
        );
        assert_eq!(first.total, second.total);
    }

    #[test]
    fn scion_probe_definition_requires_exact_source_route_and_channels() {
        let db = TestDatabase::new();
        let spec = OemCatalog::new(&db.0).scion_xb_mode21_probe().unwrap();
        assert_eq!(spec.request_header, "7E0");
        assert_eq!(spec.response_header, "7E8");
        assert_eq!(spec.service, 0x21);
        assert_eq!(spec.identifier, 0x01);
        assert_eq!(spec.channels.len(), 5);
        assert!(
            spec.channels
                .iter()
                .any(|channel| channel.name == "Engine speed" && channel.bit_offset == 72)
        );
    }

    #[test]
    fn try_candidate_loads_the_exact_row_and_checks_its_source_revision() {
        let db = TestDatabase::new();
        let spec = OemCatalog::new(&db.0).candidate_for_try("scion-0").unwrap();

        assert_eq!(spec.candidate.candidate_id, "scion-0");
        assert_eq!(spec.candidate.service, "21");
        assert_eq!(spec.candidate.identifier, "01");
        assert_eq!(spec.candidate.request_header, "7E0");
        assert_eq!(spec.candidate.response_header, "7E8");
        assert_eq!(spec.candidate.source_blob_sha, SCION_XB_BLOB_SHA);
        assert_eq!(spec.value_format, "uint");
        assert!(!spec.candidate.auto_request);
    }

    #[test]
    fn discovery_lookup_keeps_candidate_provenance_visible_when_try_validation_fails() {
        let db = TestDatabase::new();
        let connection = Connection::open(&db.0).unwrap();
        connection
            .execute(
                "UPDATE oem_candidates SET source_blob_sha='stale-revision' WHERE candidate_id='scion-0'",
                [],
            )
            .unwrap();
        drop(connection);

        let catalog = OemCatalog::new(&db.0);
        let candidate = catalog.candidate_for_discovery("scion-0").unwrap();
        assert_eq!(candidate.candidate_id, "scion-0");
        assert_eq!(candidate.source_blob_sha, "stale-revision");
        assert!(catalog.candidate_for_try("scion-0").is_err());
    }

    #[test]
    fn try_candidate_accepts_source_backed_two_byte_service_22_did() {
        let db = TestDatabase::new();
        let connection = Connection::open(&db.0).unwrap();
        connection.execute(
            "UPDATE oem_candidates SET service='22',identifier='1234' WHERE candidate_id='scion-0'",
            [],
        ).unwrap();
        drop(connection);

        let spec = OemCatalog::new(&db.0).candidate_for_try("scion-0").unwrap();
        assert_eq!(spec.candidate.service, "22");
        assert_eq!(spec.candidate.identifier, "1234");
    }

    #[test]
    fn try_candidate_rejects_invalid_service_identifier_route_and_provenance() {
        for (column, value) in [
            ("service", "10"),
            ("identifier", "123"),
            ("request_header", "7EX"),
            ("request_header", "800"),
            ("response_header", "7E8X"),
            ("response_header", "800"),
            ("source_blob_sha", "changed"),
        ] {
            let db = TestDatabase::new();
            let connection = Connection::open(&db.0).unwrap();
            connection
                .execute(
                    &format!("UPDATE oem_candidates SET {column}=?1 WHERE candidate_id='scion-0'"),
                    [value],
                )
                .unwrap();
            drop(connection);
            assert!(
                OemCatalog::new(&db.0).candidate_for_try("scion-0").is_err(),
                "candidate should reject {column}={value}"
            );
        }
    }

    #[test]
    fn continuous_oem_plan_requires_enabled_candidate_and_physical_validation_for_vehicle() {
        let db = TestDatabase::new();
        let catalog = OemCatalog::new(&db.0);
        let connection = Connection::open(&db.0).unwrap();
        connection
            .execute(
                "INSERT INTO vehicle_profiles VALUES('scion-2014','Scion','xB',2014,'2AZ-FE')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO vehicle_profiles VALUES('other-vehicle','Toyota','Camry',2014,'2AZ-FE')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO validation_sessions VALUES('validated-scion','scion-2014')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO validation_results VALUES('validated-scion','scion-0','PHYSICALLY_VERIFIED')",
                [],
            )
            .unwrap();
        assert_eq!(catalog.vehicle_profiles().unwrap().len(), 2);
        assert_eq!(
            catalog
                .search_oem_poll_candidates("scion-2014", "", 0, 50)
                .unwrap()
                .total,
            0
        );
        assert!(
            catalog
                .oem_poll_plan("scion-2014", &["scion-0".into()])
                .is_err()
        );

        connection
            .execute(
                "UPDATE oem_candidates SET auto_request=1,vehicle_validation='vehicle_verified',
                 ecu_filter='7E0 → 7E8' WHERE candidate_id='scion-0'",
                [],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE oem_candidates SET auto_request=1,vehicle_validation='vehicle_verified',
                 ecu_filter='7E0 → 7E8' WHERE candidate_id='scion-1'",
                [],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE oem_candidates SET auto_request=1,value_format='enum',
                 vehicle_validation='vehicle_verified',ecu_filter='7E0 → 7E8'
                 WHERE candidate_id='scion-2'",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO validation_results VALUES('validated-scion','scion-1','PHYSICALLY_VERIFIED')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO validation_results VALUES('validated-scion','scion-2','PHYSICALLY_VERIFIED')",
                [],
            )
            .unwrap();
        drop(connection);

        let page = catalog
            .search_oem_poll_candidates("scion-2014", "", 0, 50)
            .unwrap();
        assert_eq!(page.total, 2);
        let plan = catalog
            .oem_poll_plan("scion-2014", &["scion-0".into(), "scion-1".into()])
            .unwrap();
        assert_eq!(plan.vehicle_id, "scion-2014");
        assert_eq!(plan.groups.len(), 1, "both signals share one 21 01 request");
        assert_eq!(plan.groups[0].len(), 2);
        assert!(
            catalog
                .oem_poll_plan("other-vehicle", &["scion-0".into()])
                .is_err()
        );

        let connection = open_read_only(&db.0).unwrap();
        assert!(
            connection
                .execute("UPDATE oem_candidates SET auto_request=0", [])
                .is_err()
        );
    }

    #[test]
    fn packaged_catalog_contains_the_scoped_scion_xb_mode21_candidates() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../PIDs/LogNook_PID_Master_v0_3/data/lognook_pids.sqlite");
        let catalog = OemCatalog::new(path);
        let page = catalog.search("", "Scion", "xB", Some("21"), 0, 5).unwrap();
        assert_eq!(page.total, 352);
        assert!(
            page.candidates
                .iter()
                .all(|candidate| !candidate.auto_request)
        );
        let group = catalog
            .search("21 01", "Scion", "xB", Some("21"), 0, 50)
            .unwrap();
        assert_eq!(group.total, 18);
        let spec = catalog.scion_xb_mode21_probe().unwrap();
        assert_eq!(spec.source_blob_sha, SCION_XB_BLOB_SHA);
        assert_eq!(spec.channels.len(), 5);
    }
}

#[cfg(test)]
mod mode22_batch_tests {
    use super::unpack_mode22_multi_did;

    #[test]
    fn unpack_mode22_multi_did_returns_canonical_slices_for_three_dids() {
        let expected = [(0xF40C, 1), (0xF40D, 1), (0xF405, 1)];
        let payload = [
            0x62, 0xF4, 0x0C, 0x10, 0xF4, 0x0D, 0x20, 0xF4, 0x05, 0x30,
        ];
        let unpacked = unpack_mode22_multi_did(&payload, &expected).unwrap();
        assert_eq!(
            unpacked,
            vec![
                (0xF40C, vec![0x62, 0xF4, 0x0C, 0x10]),
                (0xF40D, vec![0x62, 0xF4, 0x0D, 0x20]),
                (0xF405, vec![0x62, 0xF4, 0x05, 0x30]),
            ]
        );
    }

    #[test]
    fn unpack_mode22_multi_did_rejects_truncated_wrong_order_trailing_and_negative() {
        let expected = [(0xF40C, 1), (0xF40D, 1), (0xF405, 1)];
        let truncated = [0x62, 0xF4, 0x0C, 0x10, 0xF4, 0x0D, 0x20, 0xF4, 0x05];
        assert!(unpack_mode22_multi_did(&truncated, &expected)
            .unwrap_err()
            .contains("truncated"));
        let wrong_order = [
            0x62, 0xF4, 0x0D, 0x20, 0xF4, 0x0C, 0x10, 0xF4, 0x05, 0x30,
        ];
        assert!(unpack_mode22_multi_did(&wrong_order, &expected)
            .unwrap_err()
            .contains("DID order mismatch"));
        let trailing = [
            0x62, 0xF4, 0x0C, 0x10, 0xF4, 0x0D, 0x20, 0xF4, 0x05, 0x30, 0x00,
        ];
        assert!(unpack_mode22_multi_did(&trailing, &expected)
            .unwrap_err()
            .contains("trailing"));
        assert!(unpack_mode22_multi_did(&[0x7F, 0x22, 0x13], &expected)
            .unwrap_err()
            .contains("7F 22 13"));
    }
}
