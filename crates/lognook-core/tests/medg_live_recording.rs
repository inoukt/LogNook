use lognook_core::{
    EngineEvent, LogNookEngine, MEDG_TUNING_SIGNAL_IDS, MedgTuningLogAdapter,
    query_recording_window,
};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[test]
fn live_medg_samples_reach_the_graph_events_and_recording_once_per_observation() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("lognook-medg-live-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("live.csv");
    let recording = dir.join("tuning.lognook");
    fs::write(
        &path,
        "time_s,logging_mode,map_boost_psi,knock_adj,spark_cyl1,map_sample_s,knock_sample_s,ignition_sample_s
",
    )
    .unwrap();

    let (send, receive) = mpsc::channel();
    let mut engine = LogNookEngine::new(move |event| {
        let _ = send.send(event);
    });
    let ids = MEDG_TUNING_SIGNAL_IDS.map(str::to_owned);
    let connected = engine
        .connect_adapter(Box::new(MedgTuningLogAdapter::new(path.clone())), &ids)
        .unwrap();
    assert!(connected.read_only);
    engine.start_recording(&recording).unwrap();

    let mut writer = OpenOptions::new().append(true).open(&path).unwrap();
    writer
        .write_all(
            concat!(
                "0.000,can5,nan,0,0,,,
",
                "0.050,can5,5,-1,12,0.050,0.048,0.048
",
                "0.075,can5,5,-1,12,0.050,0.048,0.048
",
                "0.101,can5,7,-2,10,0.101,0.098,0.098
",
            )
            .as_bytes(),
        )
        .unwrap();
    writer.flush().unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut events = Vec::new();
    while events.len() < 6 {
        let wait = deadline.saturating_duration_since(Instant::now());
        match receive.recv_timeout(wait).expect("live MEDG event") {
            EngineEvent::Sample(sample) => events.push(sample),
            EngineEvent::Error(message) => panic!("live MEDG engine error: {message}"),
            _ => {}
        }
    }
    let summary = engine.stop_recording().unwrap();
    assert_eq!(summary.sample_count, 6);
    engine.disconnect().unwrap();
    let saved = query_recording_window(&recording, &ids, 0, 1_000_000_000, 1000).unwrap();
    assert_eq!(saved.len(), 6);
    for (signal, expected, spacing) in [
        (&ids[0], [5.0, 7.0], 51_000_000),
        (&ids[1], [-1.0, -2.0], 50_000_000),
        (&ids[2], [12.0, 10.0], 50_000_000),
    ] {
        let live = events
            .iter()
            .filter(|sample| &sample.signal_id == signal)
            .collect::<Vec<_>>();
        assert_eq!(
            live.iter().map(|point| point.value).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(live[1].elapsed_ns - live[0].elapsed_ns, spacing);
        let recorded = saved
            .iter()
            .filter(|sample| &sample.signal_id == signal)
            .collect::<Vec<_>>();
        assert_eq!(
            recorded.iter().map(|point| point.value).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(recorded[1].elapsed_ns - recorded[0].elapsed_ns, spacing);
    }

    drop(writer);
    drop(engine);
    let _ = fs::remove_file(path);
    let _ = fs::remove_file(recording);
    let _ = fs::remove_dir(dir);
}
