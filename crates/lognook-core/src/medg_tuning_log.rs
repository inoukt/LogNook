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

pub const MEDG_CORE_SIGNAL_IDS: [&str; 3] = [
    "medg_map_boost_psi",
    "medg_global_knock_correction",
    "medg_cylinder_1_ignition",
];

pub const MEDG_TUNING_SIGNAL_IDS: [&str; 18] = [
    "medg_map_boost_psi",
    "medg_global_knock_correction",
    "medg_cylinder_1_ignition",
    "medg_rpm",
    "medg_vss_mph",
    "medg_pedal",
    "medg_wgdc",
    "medg_lambda_act",
    "medg_lambda_wot",
    "medg_rail_act_psi",
    "medg_rail_des_psi",
    "medg_vct_des_deg",
    "medg_ect_f",
    "medg_act_f",
    "medg_tip_des_boost_psi",
    "medg_tr_reason",
    "medg_cyl_cut",
    "medg_gear_pn",
];

struct MedgExtraSpec {
    signal_id: &'static str,
    csv_column: &'static str,
    unit: &'static str,
}

const MEDG_EXTRA_SPECS: [MedgExtraSpec; 15] = [
    MedgExtraSpec { signal_id: "medg_rpm", csv_column: "rpm", unit: "rpm" },
    MedgExtraSpec { signal_id: "medg_vss_mph", csv_column: "vss_mph", unit: "mph" },
    MedgExtraSpec { signal_id: "medg_pedal", csv_column: "pedal", unit: "counts" },
    MedgExtraSpec { signal_id: "medg_wgdc", csv_column: "wgdc", unit: "frac" },
    MedgExtraSpec { signal_id: "medg_lambda_act", csv_column: "lambda_act", unit: "λ" },
    MedgExtraSpec { signal_id: "medg_lambda_wot", csv_column: "lambda_wot", unit: "λ" },
    MedgExtraSpec { signal_id: "medg_rail_act_psi", csv_column: "rail_act", unit: "psi" },
    MedgExtraSpec { signal_id: "medg_rail_des_psi", csv_column: "rail_des", unit: "psi" },
    MedgExtraSpec { signal_id: "medg_vct_des_deg", csv_column: "vct_des", unit: "deg" },
    MedgExtraSpec { signal_id: "medg_ect_f", csv_column: "ect_f", unit: "°F" },
    MedgExtraSpec { signal_id: "medg_act_f", csv_column: "act_f", unit: "°F" },
    MedgExtraSpec { signal_id: "medg_tip_des_boost_psi", csv_column: "tip_des_boost_psi", unit: "psi" },
    MedgExtraSpec { signal_id: "medg_tr_reason", csv_column: "tr_reason", unit: "code" },
    MedgExtraSpec { signal_id: "medg_cyl_cut", csv_column: "cyl_cut", unit: "cyl" },
    MedgExtraSpec { signal_id: "medg_gear_pn", csv_column: "gear_pn", unit: "state" },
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
    extra_indexes: [Option<usize>; 15],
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
            extra_indexes: [None; 15],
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
            "Live global knock spark adjustment (negative = retard, positive = advance).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[2],
            "Cylinder 1 delivered ignition",
            "deg",
            -30.0,
            80.0,
            "Delivered cylinder 1 ignition timing in degrees BTDC.",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[3],
            "Engine RPM",
            "rpm",
            0.0,
            8000.0,
            "Engine speed from MEDG9.8.1 RAM (0x0080383C).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[4],
            "Vehicle speed",
            "mph",
            0.0,
            180.0,
            "Vehicle speed from MEDG9.8.1 RAM (0x007F9440).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[5],
            "Accelerator pedal",
            "counts",
            0.0,
            700.0,
            "Accelerator pedal raw counts (~0 closed, ~570+ WOT; 0x00801698).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[6],
            "Wastegate duty cycle",
            "frac",
            -0.2,
            1.2,
            "Turbo wastegate duty cycle fraction (0.00..1.00; 0x008040B4).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[7],
            "Actual wideband lambda",
            "λ",
            0.5,
            2.0,
            "Actual wideband equivalence ratio (1.00 = stoich; 0x0080272C).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[8],
            "Commanded WOT lambda",
            "λ",
            0.5,
            1.5,
            "Commanded WOT target lambda (0x00803704).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[9],
            "Actual DI rail pressure",
            "psi",
            0.0,
            3000.0,
            "Actual direct-injection HPFP fuel rail pressure (0x00802F64).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[10],
            "Desired DI rail pressure",
            "psi",
            0.0,
            3000.0,
            "Desired direct-injection HPFP fuel rail pressure (0x00803000).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[11],
            "Desired intake VCT",
            "deg",
            -60.0,
            60.0,
            "Desired intake VCT cam angle in degrees (negative = advance; 0x00801BD4).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[12],
            "Coolant temperature (ECT)",
            "°F",
            -40.0,
            280.0,
            "Engine coolant temperature in °F (0x00800A58).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[13],
            "Manifold air charge temp (ACT)",
            "°F",
            -40.0,
            240.0,
            "Post-intercooler manifold air charge temperature in °F (0x00802064, DID 0x03CA).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[14],
            "Desired TIP boost",
            "psi",
            -20.0,
            40.0,
            "Desired turbo inlet pressure relative to baro (0x008041D8).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[15],
            "Torque reduction reason",
            "code",
            0.0,
            32.0,
            "PCM torque reduction code (7 = 6F55 shift, 1 = TCS/launch, 9 = P/N ETC; 0x007F8B64).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[16],
            "Active cylinder fuel cut",
            "cyl",
            0.0,
            6.0,
            "Number of cylinders currently under fuel cut (0..6; 0x007F8A9B).",
        ),
        (
            MEDG_TUNING_SIGNAL_IDS[17],
            "Gear status (P/N vs Gear)",
            "state",
            0.0,
            1.0,
            "0 = Park/Neutral, 1 = In Gear (0x008035A8).",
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
        for (slot, spec) in self.extra_indexes.iter_mut().zip(MEDG_EXTRA_SPECS.iter()) {
            *slot = headers.iter().position(|h| h == spec.csv_column);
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
    fn read_samples(&mut self, signals: &[SignalDefinition]) -> Result<Vec<Sample>, LogNookError> {
        let reader = self
            .reader
            .as_mut()
            .ok_or_else(|| LogNookError::new("MEDG tuning CSV is not connected"))?;
        let wants = |id: &str| signals.is_empty() || signals.iter().any(|s| s.id == id);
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
                if !wants(MEDG_TUNING_SIGNAL_IDS[i]) {
                    continue;
                }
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
            if let Some(snapshot_t) = fresh_times[2].or(fresh_times[1]) {
                let offset_ns = ((snapshot_t - self.first_sample_time.unwrap_or(snapshot_t)) * 1e9)
                    .round()
                    .max(0.0) as i64;
                for (index, spec) in self.extra_indexes.iter().zip(MEDG_EXTRA_SPECS.iter()) {
                    let Some(col) = *index else {
                        continue;
                    };
                    if !wants(spec.signal_id) {
                        continue;
                    }
                    let raw = row.get(col).unwrap_or("").trim();
                    if raw.is_empty() {
                        continue;
                    }
                    let Ok(value) = raw.parse::<f64>() else {
                        continue;
                    };
                    if !value.is_finite() {
                        continue;
                    }
                    out.push(Sample {
                        elapsed_ns: offset_ns,
                        wall_time_unix_ns: self.host_anchor_ns.saturating_add(offset_ns),
                        source_id: "medg981-csv".into(),
                        ecu_id: Some("engine".into()),
                        signal_id: spec.signal_id.into(),
                        value,
                        unit: spec.unit.into(),
                        quality: SampleQuality::Valid,
                        origin: SampleOrigin::Live,
                        raw_bytes: None,
                    });
                }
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

    #[test]
    fn expanded_kit_csv_emits_all_18_medg_signals_on_fresh_snapshots() {
        use std::io::Write;
        let header = "time_s,map_boost_psi,knock_adj,spark_cyl1,rpm,vss_mph,pedal,wgdc,lambda_act,lambda_wot,rail_act,rail_des,vct_des,ect_f,act_f,tip_des_boost_psi,tr_reason,cyl_cut,gear_pn,map_sample_s,knock_sample_s,ignition_sample_s\n";
        let path = fixture(header);
        let mut adapter = MedgTuningLogAdapter::new(path.clone());
        let caps = adapter.connect().unwrap();
        assert_eq!(caps.supported_signals.len(), 18);
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(
            file,
            "1.000,12.5,-1.25,14.5,4200,55.2,580.0,0.65,0.82,0.80,1750,1800,-12.0,185.0,118.0,13.1,7,0,1,1.000,1.000,1.000"
        )
        .unwrap();
        // Repeated snapshot must emit 0 samples.
        writeln!(
            file,
            "1.020,12.5,-1.25,14.5,4200,55.2,580.0,0.65,0.82,0.80,1750,1800,-12.0,185.0,118.0,13.1,7,0,1,1.000,1.000,1.000"
        )
        .unwrap();
        file.flush().unwrap();
        let samples = adapter.read_samples(&[]).unwrap();
        assert_eq!(samples.len(), 18);
        assert_eq!(
            samples.iter().find(|s| s.signal_id == "medg_rpm").unwrap().value,
            4200.0
        );
        assert_eq!(
            samples.iter().find(|s| s.signal_id == "medg_act_f").unwrap().value,
            118.0
        );
        assert_eq!(
            samples.iter().find(|s| s.signal_id == "medg_tr_reason").unwrap().value,
            7.0
        );
        fs::remove_file(path).ok();
    }
}
