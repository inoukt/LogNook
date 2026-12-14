use super::{OpenPort2Adapter, WorkerSession, now_unix_ns, unexpected_worker_response};
use crate::{
    LogNookError, MEDG_TUNING_SIGNAL_IDS, Sample, SampleOrigin, SampleQuality, SignalDefinition,
};
use lognook_j2534_protocol::{Medg981Read, WorkerErrorKind, WorkerRequest, WorkerResponse};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct TuningMeasurements {
    baro_kpa: Option<u8>,
    next_baro_read: Option<Instant>,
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
        let mut samples = Vec::with_capacity(signals.len());
        for signal in signals {
            let measurement = match signal.id.as_str() {
                id if id == MEDG_TUNING_SIGNAL_IDS[0] => self.medg.read_boost(session)?,
                id if id == MEDG_TUNING_SIGNAL_IDS[1] => read_float(session, Medg981Read::Knock)?,
                _ => read_float(session, Medg981Read::Ignition)?,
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

impl TuningMeasurements {
    fn read_boost(
        &mut self,
        session: &mut dyn WorkerSession,
    ) -> Result<Option<(f64, Vec<u8>)>, LogNookError> {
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
        let Some(baro) = self.baro_kpa else {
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
