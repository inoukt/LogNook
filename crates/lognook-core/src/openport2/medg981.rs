use super::{OpenPort2Adapter, WorkerSession, now_unix_ns, unexpected_worker_response};
use crate::{
    LogNookError, MEDG_TUNING_SIGNAL_IDS, Sample, SampleOrigin, SampleQuality, SignalDefinition,
};
use lognook_j2534_protocol::{
    Medg981CanFrame, Medg981Read, Medg981Transport, WorkerErrorKind, WorkerRequest, WorkerResponse,
};
use std::collections::HashMap;
use std::time::{Duration, Instant};

const STREAM_DRAIN_TIMEOUT_MS: u32 = 40;
const STREAM_MAP_POLL_INTERVAL: Duration = Duration::from_millis(50);
const CAN5_BURST_EXPIRY: Duration = Duration::from_millis(150);

#[derive(Default)]
pub(super) struct TuningMeasurements {
    transport: Medg981Transport,
    baro_kpa: Option<u8>,
    next_baro_read: Option<Instant>,
    next_map_read: Option<Instant>,
    can5: Can5Assembler,
}

impl TuningMeasurements {
    pub(super) fn new(transport: Medg981Transport) -> Self {
        Self {
            transport,
            baro_kpa: None,
            next_baro_read: None,
            next_map_read: None,
            can5: Can5Assembler::default(),
        }
    }

    fn ensure_baro(&mut self, session: &mut dyn WorkerSession) -> Result<Option<u8>, LogNookError> {
        if self
            .next_baro_read
            .is_none_or(|next| Instant::now() >= next)
        {
            self.baro_kpa = read_byte(session, Medg981Read::Baro)?.filter(|value| *value > 0);
            let retry = if self.baro_kpa.is_some() {
                Duration::from_secs(30)
            } else {
                Duration::from_secs(1)
            };
            self.next_baro_read = Some(Instant::now() + retry);
        }
        Ok(self.baro_kpa)
    }

    fn read_boost(
        &mut self,
        session: &mut dyn WorkerSession,
    ) -> Result<Option<(f64, Vec<u8>)>, LogNookError> {
        let Some(baro) = self.ensure_baro(session)? else {
            return Ok(None);
        };
        Ok(read_byte(session, Medg981Read::Map)?.map(|map| {
            (
                (f64::from(map) - f64::from(baro)) * 0.145038,
                vec![map, baro],
            )
        }))
    }
}

#[derive(Default)]
pub(super) struct Can5Assembler {
    active_seq: Option<u8>,
    started_at: Option<Instant>,
    frames: [Option<[u8; 8]>; 5],
    last_emitted_seq: Option<u8>,
}

impl Can5Assembler {
    pub(super) fn push(
        &mut self,
        arb_id: u32,
        data: &[u8],
        now: Instant,
    ) -> Option<Vec<(&'static str, f64, Vec<u8>)>> {
        if !(0x6A0..=0x6A4).contains(&arb_id) || data.len() < 8 {
            return None;
        }
        if self
            .started_at
            .is_some_and(|started| now.saturating_duration_since(started) > CAN5_BURST_EXPIRY)
        {
            self.active_seq = None;
            self.started_at = None;
            self.frames = [None; 5];
        }
        let Ok(bytes) = <[u8; 8]>::try_from(&data[..8]) else {
            return None;
        };
        let seq = bytes[0];
        let idx = (arb_id - 0x6A0) as usize;
        if arb_id == 0x6A0 {
            self.active_seq = Some(seq);
            self.started_at = Some(now);
            self.frames = [None; 5];
            self.frames[0] = Some(bytes);
        } else if self.active_seq == Some(seq) {
            self.frames[idx] = Some(bytes);
        } else {
            return None;
        }
        let [Some(f0), Some(f1), Some(f2), Some(f3), Some(f4)] = self.frames else {
            return None;
        };
        self.active_seq = None;
        self.started_at = None;
        self.frames = [None; 5];
        if self.last_emitted_seq == Some(seq) {
            return None;
        }
        self.last_emitted_seq = Some(seq);

        let status = f0[1];
        let rpm = f64::from(u16::from_be_bytes([f0[2], f0[3]]));
        let tip_des_inhg = f64::from(u16::from_be_bytes([f0[4], f0[5]])) / 10.0;

        let flags2 = f1[1];
        let spark_cyl1 = f64::from(i16::from_be_bytes([f1[2], f1[3]])) / 10.0;
        let knock_adj = f64::from(i16::from_be_bytes([f1[4], f1[5]])) / 100.0;
        let lambda_act = f64::from(u16::from_be_bytes([f1[6], f1[7]])) / 1000.0;

        let tr_reason = f64::from(f2[1]);
        let rail_act = f64::from(u16::from_be_bytes([f2[2], f2[3]]));
        let wgdc = f64::from(i16::from_be_bytes([f2[4], f2[5]])) / 10_000.0;
        let lambda_wot = f64::from(u16::from_be_bytes([f2[6], f2[7]])) / 1000.0;

        let pedal = f64::from(i16::from_be_bytes([f3[2], f3[3]])) / 10.0;
        let vss_mph = f64::from(u16::from_be_bytes([f3[4], f3[5]])) / 100.0;
        let vct_des = f64::from(i16::from_be_bytes([f3[6], f3[7]])) / 10.0;

        let ect_f = f64::from(f4[1]) - 20.0;
        let act_f = f64::from(f4[2]) - 40.0;
        let rail_des = f64::from(u16::from_be_bytes([f4[4], f4[5]]));

        Some(vec![
            ("medg_global_knock_correction", knock_adj, f1.to_vec()),
            ("medg_cylinder_1_ignition", spark_cyl1, f1.to_vec()),
            ("medg_rpm", rpm, f0.to_vec()),
            ("medg_vss_mph", vss_mph, f3.to_vec()),
            ("medg_pedal", pedal, f3.to_vec()),
            ("medg_wgdc", wgdc, f2.to_vec()),
            ("medg_lambda_act", lambda_act, f1.to_vec()),
            ("medg_lambda_wot", lambda_wot, f2.to_vec()),
            ("medg_rail_act_psi", rail_act, f2.to_vec()),
            ("medg_rail_des_psi", rail_des, f4.to_vec()),
            ("medg_vct_des_deg", vct_des, f3.to_vec()),
            ("medg_ect_f", ect_f, f4.to_vec()),
            ("medg_act_f", act_f, f4.to_vec()),
            ("medg_tip_des_boost_psi", tip_des_inhg, f0.to_vec()),
            ("medg_tr_reason", tr_reason, f2.to_vec()),
            ("medg_cyl_cut", f64::from((flags2 >> 2) & 0x07), f1.to_vec()),
            ("medg_gear_pn", f64::from(status & 0x01), f0.to_vec()),
        ])
    }
}

fn decode_f32_be(bytes: &[u8]) -> Option<f64> {
    let raw = <[u8; 4]>::try_from(bytes.get(..4)?).ok()?;
    let value = f64::from(f32::from_be_bytes(raw));
    value.is_finite().then_some(value)
}

fn tip_des_boost_psi(tip_des_inhg: f64, baro_kpa: u8) -> f64 {
    (tip_des_inhg - f64::from(baro_kpa) * 0.295_300) * 0.491_154
}

fn decode_periodic_2a_frame(
    frame: &Medg981CanFrame,
    baro_kpa: Option<u8>,
) -> Vec<(&'static str, f64, Vec<u8>)> {
    if (frame.arb_id != 0x6A0 && frame.arb_id != 0x6A1) || frame.data.len() < 5 {
        return Vec::new();
    }
    let pid_lo = frame.data[0];
    let payload = &frame.data[1..];
    let raw = frame.data.clone();
    let mut out = Vec::new();
    match pid_lo {
        0x00 => {
            if let Some(rpm) = decode_f32_be(payload) {
                out.push(("medg_rpm", rpm, raw.clone()));
            }
            if payload.len() >= 7 {
                out.push(("medg_gear_pn", f64::from(payload[4]), raw.clone()));
                out.push(("medg_tr_reason", f64::from(payload[5]), raw.clone()));
                out.push(("medg_cyl_cut", f64::from(payload[6]), raw));
            }
        }
        0x01 => {
            if let Some(val) = decode_f32_be(payload) {
                out.push(("medg_global_knock_correction", val, raw));
            }
        }
        0x02 => {
            if let Some(val) = decode_f32_be(payload) {
                out.push(("medg_cylinder_1_ignition", val, raw));
            }
        }
        0x03 => {
            if let Some(val) = decode_f32_be(payload) {
                out.push(("medg_lambda_act", val, raw));
            }
        }
        0x04 => {
            if let Some(val) = decode_f32_be(payload) {
                out.push(("medg_rail_act_psi", val, raw));
            }
        }
        0x05 => {
            if let Some(val) = decode_f32_be(payload) {
                out.push(("medg_wgdc", val, raw));
            }
        }
        0x06 => {
            if let Some(val) = decode_f32_be(payload) {
                out.push(("medg_vct_des_deg", val, raw));
            }
        }
        0x07 => {
            if let Some(val) = decode_f32_be(payload) {
                out.push(("medg_pedal", val, raw));
            }
        }
        0x08 => {
            if let Some(val) = decode_f32_be(payload) {
                out.push(("medg_vss_mph", val, raw));
            }
        }
        0x09 => {
            if let Some(val) = decode_f32_be(payload) {
                out.push(("medg_ect_f", val, raw));
            }
        }
        0x0A => {
            if let Some(val) = decode_f32_be(payload) {
                out.push(("medg_act_f", val, raw));
            }
        }
        0x0B => {
            if let (Some(inhg), Some(baro)) = (decode_f32_be(payload), baro_kpa) {
                out.push(("medg_tip_des_boost_psi", tip_des_boost_psi(inhg, baro), raw));
            }
        }
        0x0C => {
            if let Some(val) = decode_f32_be(payload) {
                out.push(("medg_rail_des_psi", val, raw));
            }
        }
        0x0D => {
            if let Some(val) = decode_f32_be(payload) {
                out.push(("medg_lambda_wot", val, raw));
            }
        }
        _ => {}
    }
    out
}

impl OpenPort2Adapter {
    pub(super) fn read_medg981_samples(
        &mut self,
        signals: &[SignalDefinition],
    ) -> Result<Vec<Sample>, LogNookError> {
        if signals
            .iter()
            .any(|signal| !MEDG_TUNING_SIGNAL_IDS.contains(&signal.id.as_str()))
        {
            return Err(LogNookError::new("Unsupported MEDG9.8.1 signal"));
        }
        let started = self
            .started
            .ok_or_else(|| LogNookError::new("OpenPort adapter is not connected"))?;
        let session = self
            .session
            .as_deref_mut()
            .ok_or_else(|| LogNookError::new("OpenPort worker session is unavailable"))?;
        let source_id = format!("openport2:medg981:{}", self.provider_id);

        if self.medg.transport != Medg981Transport::Polling {
            let requested: HashMap<&str, &SignalDefinition> = signals
                .iter()
                .map(|signal| (signal.id.as_str(), signal))
                .collect();
            let wants_boost = requested.contains_key("medg_map_boost_psi");
            let wants_tip_des = requested.contains_key("medg_tip_des_boost_psi");
            if wants_boost || wants_tip_des {
                let _ = self.medg.ensure_baro(session)?;
            }

            let batch = match session.request(WorkerRequest::DrainMedg981 {
                timeout_ms: STREAM_DRAIN_TIMEOUT_MS,
            })? {
                WorkerResponse::Medg981Batch { transport, frames } => (transport, frames),
                response => return Err(unexpected_worker_response("MEDG9.8.1 stream drain", response)),
            };
            self.medg.transport = batch.0;

            let mut samples = Vec::new();
            let now = Instant::now();
            match batch.0 {
                Medg981Transport::Can5 => {
                    for frame in &batch.1 {
                        if let Some(decoded) = self.medg.can5.push(frame.arb_id, &frame.data, now) {
                            let elapsed_ns = started.elapsed().as_nanos().min(i64::MAX as u128) as i64;
                            let wall_ns = now_unix_ns();
                            for (sig_id, raw_val, raw_bytes) in decoded {
                                let Some(def) = requested.get(sig_id) else {
                                    continue;
                                };
                                let value = if sig_id == "medg_tip_des_boost_psi" {
                                    let Some(baro) = self.medg.baro_kpa else {
                                        continue;
                                    };
                                    tip_des_boost_psi(raw_val, baro)
                                } else {
                                    raw_val
                                };
                                samples.push(Sample {
                                    elapsed_ns,
                                    wall_time_unix_ns: wall_ns,
                                    source_id: source_id.clone(),
                                    ecu_id: Some("7E8".into()),
                                    signal_id: def.id.clone(),
                                    value,
                                    unit: def.unit.clone(),
                                    quality: SampleQuality::Valid,
                                    origin: SampleOrigin::Live,
                                    raw_bytes: Some(raw_bytes),
                                });
                            }
                        }
                    }
                }
                Medg981Transport::Periodic2a => {
                    for frame in &batch.1 {
                        let decoded = decode_periodic_2a_frame(frame, self.medg.baro_kpa);
                        if decoded.is_empty() {
                            continue;
                        }
                        let elapsed_ns = started.elapsed().as_nanos().min(i64::MAX as u128) as i64;
                        let wall_ns = now_unix_ns();
                        for (sig_id, value, raw_bytes) in decoded {
                            let Some(def) = requested.get(sig_id) else {
                                continue;
                            };
                            samples.push(Sample {
                                elapsed_ns,
                                wall_time_unix_ns: wall_ns,
                                source_id: source_id.clone(),
                                ecu_id: Some("7E8".into()),
                                signal_id: def.id.clone(),
                                value,
                                unit: def.unit.clone(),
                                quality: SampleQuality::Valid,
                                origin: SampleOrigin::Live,
                                raw_bytes: Some(raw_bytes),
                            });
                        }
                    }
                }
                Medg981Transport::Polling => {}
            }

            // Interleave measured MAP (Mode 01 PID 0x0B) best-effort every 50 ms.
            if let Some(boost_def) = requested.get("medg_map_boost_psi")
                && self
                    .medg
                    .next_map_read
                    .is_none_or(|next| Instant::now() >= next)
            {
                self.medg.next_map_read = Some(Instant::now() + STREAM_MAP_POLL_INTERVAL);
                if let Some((value, raw_bytes)) = self.medg.read_boost(session)? {
                    let elapsed_ns = started.elapsed().as_nanos().min(i64::MAX as u128) as i64;
                    samples.push(Sample {
                        elapsed_ns,
                        wall_time_unix_ns: now_unix_ns(),
                        source_id: source_id.clone(),
                        ecu_id: Some("7E8".into()),
                        signal_id: boost_def.id.clone(),
                        value,
                        unit: boost_def.unit.clone(),
                        quality: SampleQuality::Valid,
                        origin: SampleOrigin::Live,
                        raw_bytes: Some(raw_bytes),
                    });
                }
            }

            if self.medg.transport != Medg981Transport::Polling {
                return Ok(samples);
            }
        }

        // Direct polling fallback for core tuning signals.
        let mut samples = Vec::with_capacity(signals.len().min(3));
        for signal in signals {
            let measurement = match signal.id.as_str() {
                id if id == MEDG_TUNING_SIGNAL_IDS[0] => self.medg.read_boost(session)?,
                id if id == MEDG_TUNING_SIGNAL_IDS[1] => read_float(session, Medg981Read::Knock)?,
                id if id == MEDG_TUNING_SIGNAL_IDS[2] => {
                    read_float(session, Medg981Read::Ignition)?
                }
                _ => None,
            };
            if let Some((value, raw_bytes)) = measurement {
                let elapsed_ns = started.elapsed().as_nanos().min(i64::MAX as u128) as i64;
                samples.push(Sample {
                    elapsed_ns,
                    wall_time_unix_ns: now_unix_ns(),
                    source_id: source_id.clone(),
                    ecu_id: Some("7E8".into()),
                    signal_id: signal.id.clone(),
                    value,
                    unit: signal.unit.clone(),
                    quality: SampleQuality::Valid,
                    origin: SampleOrigin::Live,
                    raw_bytes: Some(raw_bytes),
                });
            }
        }
        Ok(samples)
    }
}

fn read_byte(
    session: &mut dyn WorkerSession,
    item: Medg981Read,
) -> Result<Option<u8>, LogNookError> {
    Ok(read(session, item)?
        .and_then(|data| <[u8; 1]>::try_from(data).ok())
        .map(|[value]| value))
}

fn read_float(
    session: &mut dyn WorkerSession,
    item: Medg981Read,
) -> Result<Option<(f64, Vec<u8>)>, LogNookError> {
    Ok(read(session, item)?.and_then(|data| {
        let bytes = <[u8; 4]>::try_from(data.as_slice()).ok()?;
        let value = f64::from(f32::from_be_bytes(bytes));
        value.is_finite().then_some((value, data))
    }))
}

fn read(
    session: &mut dyn WorkerSession,
    item: Medg981Read,
) -> Result<Option<Vec<u8>>, LogNookError> {
    match session.request(WorkerRequest::ReadMedg981 { item })? {
        WorkerResponse::Medg981Data {
            item: response_item,
            data,
        } if response_item == item => Ok(Some(data)),
        WorkerResponse::Error {
            kind:
                WorkerErrorKind::NoResponse
                | WorkerErrorKind::Timeout
                | WorkerErrorKind::MalformedResponse,
            ..
        } => Ok(None),
        response => Err(unexpected_worker_response(
            "MEDG9.8.1 measurement",
            response,
        )),
    }
}
