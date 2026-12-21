use std::sync::Arc;
use std::time::{Duration, Instant};

use dupesift_daemon::{
    Activity, Daemon, DaemonConfig, DecodeGateObserver, IndexingHandler, ShutdownToken,
    ThrottleConfig, ThrottleControl, cpu_throttle_worker_budget,
};
use dupesift_ipc::CpuThrottle;
use dupesift_synth::FfmpegBinaries;

const NOW: i64 = 1_700_000_000;
fn now() -> i64 {
    NOW
}

fn expected_decode_budget(io_cap: usize, idle_workers: usize) -> usize {
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let budget =
        cpu_throttle_worker_budget(CpuThrottle::Full, Some(idle_workers), cores, Activity::Idle);
    dupesift_daemon::storage::clamp_budget(budget, io_cap)
}

fn observed_base_gate_cap(io_cap: usize, idle_workers: usize) -> usize {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("hdd_clamp_238.db");

    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let bins = FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into());
    let mut handler = IndexingHandler::new(handler_db, bins, now);
    let observer = DecodeGateObserver::default();
    handler.observe_gates(&observer);

    let throttle_control = Arc::new(ThrottleControl::default());
    throttle_control.set_level(CpuThrottle::Full);
    throttle_control.set_idle_workers(Some(idle_workers));
    throttle_control.set_io_budget_cap(io_cap);

    let config = DaemonConfig {
        kind: "scan".to_owned(),
        poll_interval: Duration::from_millis(20),
        throttle: ThrottleConfig::default(),
        throttle_control,
        ..DaemonConfig::default()
    };
    let daemon = Daemon::new(config);

    let shutdown = ShutdownToken::new();
    let run_shutdown = shutdown.clone();
    let mut worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let join = std::thread::spawn(move || {
        daemon
            .run_throttled(&mut worker_db, &mut handler, &run_shutdown, now, || {
                Activity::Idle
            })
            .expect("run_throttled")
    });

    let expected = expected_decode_budget(io_cap, idle_workers);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut cap = None;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        if let Some(snap) = observer.snapshot()
            && snap.base_gate_cap == expected
        {
            cap = Some(snap.base_gate_cap);
            break;
        }
    }

    shutdown.trigger();
    let _ = join.join().expect("worker thread panicked");
    assert!(
        cap.is_some(),
        "the worker loop never published a burst budget within the deadline \
         (io_cap={io_cap}, idle_workers={idle_workers}, expected={expected})",
    );
    cap.expect("gate capacity must be observed")
}

#[test]
fn hdd_cap_clamps_decode_budget_ssd_path_unchanged() {
    let unclamped = observed_base_gate_cap(0, 8);
    assert_eq!(
        unclamped,
        expected_decode_budget(0, 8),
        "SSD path (io_budget_cap unset) must keep the host-limited worker budget",
    );

    let clamped = observed_base_gate_cap(1, 8);
    assert_eq!(
        clamped, 1,
        "HDD path (io_budget_cap = 1) must clamp the worker budget to one",
    );

    if unclamped > 1 {
        assert!(
            clamped < unclamped,
            "the HDD clamp must reduce concurrent decode workers ({clamped} < {unclamped})",
        );
    }
}

#[test]
fn hdd_cap_at_or_above_budget_is_a_noop() {
    let cap_above = observed_base_gate_cap(8, 4);
    assert_eq!(
        cap_above,
        expected_decode_budget(8, 4),
        "a cap at or above the host-limited budget must not raise concurrency",
    );
}
