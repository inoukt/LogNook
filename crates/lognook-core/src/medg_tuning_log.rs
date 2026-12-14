//! Read-only adapter for an explicitly selected MEDG981 tuning log CSV.
use crate::{
    ConnectionCapabilities, DeviceDescriptor, HardwareAdapter, LogNookError, Sample, SampleOrigin,
    SampleQuality, SignalDefinition,
};
use csv::{ReaderBuilder, StringRecord};
use std::{
    fs::File,
    io::{BufRead, BufReader, Cursor, Read, Seek, SeekFrom},
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const MEDG_TUNING_SIGNAL_IDS: [&str; 3] = [
    "medg_map_boost_psi",
    "medg_global_knock_correction",
    "medg_cylinder_1_ignition",
];
const MAX_ROW_BYTES: usize = 16 * 1024;
const MAX_ROWS_PER_READ: usize = 256;

/// Streams complete rows from a user-selected kit export. Timestamped columns are emitted
/// only on timestamp advancement. Legacy exports are rejected because freshness is unknown.
pub struct MedgTuningLogAdapter {
    path: PathBuf,
    reader: Option<BufReader<File>>,
    pending: Vec<u8>,
    indexes: [usize; 3],
    times: [usize; 3],
    time_index: usize,
    last_times: [Option<f64>; 3],
    first_sample_time: Option<f64>,
    host_anchor_ns: i64,
    discard_initial_fragment: bool,
}

impl MedgTuningLogAdapter {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            reader: None,
            pending: Vec::new(),
            indexes: [0; 3],
            times: [0; 3],
            time_index: 0,
            last_times: [None; 3],
            first_sample_time: None,
            host_anchor_ns: 0,
            discard_initial_fragment: false,
        }
    }
}

pub(crate) fn medg_signal_definitions() -> Vec<SignalDefinition> {
    [
        (
            MEDG_TUNING_SIGNAL_IDS[0],
            "Measured manifold boost",
            "psi",
            -30.0,
            100.0,
            "Measured manifold pressure relative to the barometric reference.",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[1],
            "Global knock correction",
            "deg",
            -30.0,
            30.0,
            "Global knock correction from the kit log.",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[2],
            "Cylinder 1 delivered ignition",
            "deg",
            -30.0,
            80.0,
            "Delivered cylinder 1 ignition timing from the MEDG981 kit log.",
        ),
    ]
    .into_iter()
    .map(|(id, name, unit, min, max, description)| SignalDefinition {
        id: id.into(),
        name: name.into(),
        service: 0,
        pid: 0,
        unit: unit.into(),
        min,
        max,
        description: description.into(),
    })
    .collect()
}

fn parse_number(record: &StringRecord, index: usize, field: &str) -> Result<f64, LogNookError> {
    let raw = record.get(index).unwrap_or("").trim();
    let value: f64 = raw
        .parse()
        .map_err(|_| LogNookError::new(format!("Invalid MEDG tuning CSV {field}: {raw}")))?;
    if !value.is_finite() {
        return Err(LogNookError::new(format!(
            "Non-finite MEDG tuning CSV {field}"
        )));
    }
    Ok(value)
}

impl HardwareAdapter for MedgTuningLogAdapter {
    fn connect(&mut self) -> Result<ConnectionCapabilities, LogNookError> {
        let file = File::open(&self.path)
            .map_err(|e| LogNookError::new(format!("Cannot open selected MEDG tuning CSV: {e}")))?;
        let mut reader = BufReader::new(file);
        let mut header_line = Vec::new();
        (&mut reader)
            .take((MAX_ROW_BYTES + 1) as u64)
            .read_until(b'\n', &mut header_line)
            .map_err(|e| LogNookError::new(format!("Cannot read MEDG tuning CSV header: {e}")))?;
        if header_line.len() > MAX_ROW_BYTES || !header_line.ends_with(b"\n") {
            return Err(LogNookError::new(
                "MEDG tuning CSV needs a complete header line",
            ));
        }
        let mut parser = ReaderBuilder::new()
            .has_headers(false)
            .flexible(false)
            .from_reader(Cursor::new(header_line));
        let headers = parser
            .records()
            .next()
            .ok_or_else(|| LogNookError::new("MEDG tuning CSV header is empty"))?
            .map_err(|e| LogNookError::new(format!("Invalid MEDG tuning CSV header: {e}")))?;
        for (i, required) in ["map_boost_psi", "knock_adj", "spark_cyl1"]
            .iter()
            .enumerate()
        {
            self.indexes[i] = headers.iter().position(|h| h == *required).ok_or_else(|| {
                LogNookError::new(format!(
                    "Selected CSV is not a MEDG981 tuning export: missing {required}"
                ))
            })?;
        }
        let names = ["map_sample_s", "knock_sample_s", "ignition_sample_s"];
        self.time_index = headers.iter().position(|h| h == "time_s").ok_or_else(|| {
            LogNookError::new(
                "This live MEDG981 CSV needs time_s and all three per-channel timestamps. Restart the kit logger with freshness timestamps enabled; archived CSVs remain available through file import.",
            )
        })?;
        for (i, name) in names.iter().enumerate() {
            self.times[i] = headers.iter().position(|h| h == *name).ok_or_else(|| {
                LogNookError::new(format!(
                    "Live MEDG981 CSV needs {name}. Restart the kit logger with freshness timestamps enabled."
                ))
            })?;
        }
        let header_end = reader
            .stream_position()
            .map_err(|e| LogNookError::new(format!("Cannot inspect MEDG CSV tail: {e}")))?;
        let end = reader
            .seek(SeekFrom::End(0))
            .map_err(|e| LogNookError::new(format!("Cannot seek MEDG CSV tail: {e}")))?;
        self.discard_initial_fragment = false;
        if end > header_end {
            let mut last_byte = [0];
            reader
                .seek(SeekFrom::Start(end - 1))
                .and_then(|_| reader.read_exact(&mut last_byte))
                .map_err(|e| LogNookError::new(format!("Cannot seek MEDG CSV tail: {e}")))?;
            self.discard_initial_fragment = last_byte[0] != b'\n';
        }
        self.pending.clear();
        self.first_sample_time = None;
        self.last_times = [None; 3];
        self.reader = Some(reader);
        Ok(ConnectionCapabilities {
            device: DeviceDescriptor {
                stable_id: format!("medg981-csv:{}", self.path.display()),
                hardware_family: "MEDG981 tuning log CSV".into(),
                firmware: Some("read-only CSV adapter".into()),
                path: Some(self.path.display().to_string()),
            },
            protocol: "MEDG981 tuning log CSV (read-only)".into(),
            read_only: true,
            diagnostics: Default::default(),
            supported_signals: medg_signal_definitions(),
        })
    }
    fn read_samples(&mut self, _signals: &[SignalDefinition]) -> Result<Vec<Sample>, LogNookError> {
        let reader = self
            .reader
            .as_mut()
            .ok_or_else(|| LogNookError::new("MEDG tuning CSV is not connected"))?;
        let mut out = Vec::new();
        for _ in 0..MAX_ROWS_PER_READ {
            let remaining = MAX_ROW_BYTES + 1 - self.pending.len();
            let n = (&mut *reader)
                .take(remaining as u64)
                .read_until(b'\n', &mut self.pending)
                .map_err(|e| LogNookError::new(format!("MEDG tuning CSV read failed: {e}")))?;
            if n == 0 {
                break;
            }
            if self.pending.len() > MAX_ROW_BYTES {
                return Err(LogNookError::new("MEDG tuning CSV row exceeds 16 KiB"));
            }
            if !self.pending.ends_with(b"\n") {
                break;
            }
            if self.discard_initial_fragment {
                self.discard_initial_fragment = false;
                self.pending.clear();
                continue;
            }
            let mut parser = ReaderBuilder::new()
                .has_headers(false)
                .from_reader(Cursor::new(self.pending.as_slice()));
            let row = parser
                .records()
                .next()
                .ok_or_else(|| LogNookError::new("Empty MEDG tuning CSV row"))?
                .map_err(|e| LogNookError::new(format!("Invalid MEDG tuning CSV row: {e}")))?;
            self.pending.clear();
            let row_t = parse_number(&row, self.time_index, "time_s")?;
            if row_t < 0.0 {
                return Err(LogNookError::new("Invalid MEDG row time"));
            }
            let mut fresh_times = [None; 3];
            for (i, fresh_time) in fresh_times.iter_mut().enumerate() {
                let raw_ts = row.get(self.times[i]).unwrap_or("").trim();
                if raw_ts.is_empty() {
                    continue;
                }
                let t = parse_number(&row, self.times[i], "sample timestamp")?;
                if t < 0.0 || t - row_t > 0.001 || self.last_times[i].is_some_and(|prev| t < prev) {
                    return Err(LogNookError::new(
                        "Invalid, future, or decreasing MEDG sample timestamp",
                    ));
                }
                if self.last_times[i] != Some(t) {
                    *fresh_time = Some(t);
                }
            }
            if self.first_sample_time.is_none() {
                self.first_sample_time = fresh_times.into_iter().flatten().reduce(f64::min);
                self.host_anchor_ns = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
                    .min(i64::MAX as u128) as i64;
            }
            for (i, fresh_time) in fresh_times.into_iter().enumerate() {
                let Some(t) = fresh_time else {
                    continue;
                };
                let value = parse_number(
                    &row,
                    self.indexes[i],
                    ["map_boost_psi", "knock_adj", "spark_cyl1"][i],
                )?;
                self.last_times[i] = Some(t);
                let offset_ns = ((t - self.first_sample_time.unwrap_or(t)) * 1e9)
                    .round()
                    .max(0.0) as i64;
                out.push(Sample {
                    elapsed_ns: offset_ns,
                    wall_time_unix_ns: self.host_anchor_ns.saturating_add(offset_ns),
                    source_id: "medg981-csv".into(),
                    ecu_id: Some("engine".into()),
                    signal_id: MEDG_TUNING_SIGNAL_IDS[i].into(),
                    value,
                    unit: ["psi", "deg", "deg"][i].into(),
                    quality: SampleQuality::Valid,
                    origin: SampleOrigin::Live,
                    raw_bytes: None,
                });
            }
        }
        out.sort_by_key(|sample| sample.elapsed_ns);
        Ok(out)
    }
    fn sample_interval(&self) -> Duration {
        Duration::from_millis(20)
    }
    fn disconnect(&mut self) {
        self.reader = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fn fixture(body: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "medg-log-{}-{}.csv",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::write(&p, body).unwrap();
        p
    }
    #[test]
    fn timestamped_rows_keep_per_channel_freshness_and_bursts() {
        let p = fixture(
            "time_s,map_boost_psi,knock_adj,spark_cyl1,map_sample_s,knock_sample_s,ignition_sample_s\n",
        );
        let mut a = MedgTuningLogAdapter::new(p.clone());
        a.connect().unwrap();
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        write!(
            file,
            "1.000,10,-1,20,1.000000,1.000000,1.000000\n1.100,nan,-1,20,,1.100000,1.000000"
        )
        .unwrap();
        file.flush().unwrap();
        let first = a.read_samples(&[]).unwrap();
        assert_eq!(first.len(), 3);
        write!(file, "\n1.200,11,-2,21,1.200000,1.200000,1.200000").unwrap();
        file.flush().unwrap();
        assert_eq!(a.read_samples(&[]).unwrap().len(), 1);
        writeln!(file).unwrap();
        file.flush().unwrap();
        let rows = a.read_samples(&[]).unwrap();
        fs::remove_file(p).ok();
        assert_eq!(rows.len(), 3);
        assert_eq!(
            rows.iter().map(|s| s.elapsed_ns).collect::<Vec<_>>(),
            vec![200_000_000; 3]
        );
    }
    #[test]
    fn follows_after_an_existing_partial_row_and_preserves_channel_offsets() {
        use std::io::Write;

        let path = fixture(concat!(
            "time_s,map_boost_psi,knock_adj,spark_cyl1,map_sample_s,knock_sample_s,ignition_sample_s\n",
            "3.000,10,-1,20,3.000,3.000,3.000\n",
            "3.099,11,-2"
        ));
        let mut adapter = MedgTuningLogAdapter::new(path.clone());
        adapter.connect().unwrap();
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, ",21,3.075,3.090,3.090").unwrap();
        writeln!(file, "3.200,12,-3,22,3.170,3.195,3.200").unwrap();

        let samples = adapter.read_samples(&[]).unwrap();
        assert_eq!(samples.len(), 3);
        assert_eq!(samples[0].value, 12.0);
        assert_eq!(samples[1].elapsed_ns, 25_000_000);
        assert_eq!(samples[2].elapsed_ns, 30_000_000);
        assert_eq!(
            samples[1].wall_time_unix_ns - samples[0].wall_time_unix_ns,
            25_000_000
        );
        adapter.disconnect();
        drop(file);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_legacy_exports_without_freshness_and_invalid_values() {
        let p = fixture("map_boost_psi,knock_adj,spark_cyl1\n4,0,10\n");
        let mut a = MedgTuningLogAdapter::new(p.clone());
        assert!(
            a.connect()
                .unwrap_err()
                .to_string()
                .contains("Restart the kit logger")
        );
        fs::remove_file(p).ok();
        let p = fixture(
            "time_s,map_boost_psi,knock_adj,spark_cyl1,map_sample_s,knock_sample_s,ignition_sample_s\n",
        );
        let mut a = MedgTuningLogAdapter::new(p.clone());
        a.connect().unwrap();
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        writeln!(f, "1,NaN,0,10,1,1,1").unwrap();
        assert!(a.read_samples(&[]).is_err());
        fs::remove_file(p).ok();
    }
}
