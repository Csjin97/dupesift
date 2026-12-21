mod common;
use common::{encode_clip, resolve_ffmpeg, resolve_synth_ffmpeg};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dupesift_daemon::indexing::IndexingHandler;
use dupesift_daemon::logbuf::LogBuffer;
use dupesift_daemon::{Daemon, DaemonConfig, ShutdownToken, unix_now};
use dupesift_db::repo::{TaskQueueRepo, TaskState};
use dupesift_ipc::{Action, RequestHandler};
use tracing_subscriber::layer::SubscriberExt;

const HARD_TIMEOUT: Duration = Duration::from_secs(45);

#[allow(clippy::too_many_lines)]
fn main_test_body() {
    // Encode with the libx264 generator, index with the pinned bundle the product ships.
    let (Some(generator), Some(bins)) = (resolve_synth_ffmpeg(), resolve_ffmpeg()) else {
        eprintln!(
            "SKIP: needs a libx264 FFmpeg for corpus encoding \
             (DUPESIFT_GEN_FFMPEG_DIR or data/eval/ffmpeg) and the pinned bundle"
        );
        return;
    };
    let corpus_dir = tempfile::tempdir().expect("corpus tempdir");
    let watch_root = corpus_dir.path().to_path_buf();

    let slow = watch_root.join("slow.mp4");
    encode_clip(generator.ffmpeg(), &slow, 20, 96, 96, 15);
    let small_count = 8usize;
    for i in 0..small_count {
        let small = watch_root.join(format!("small_{i:02}.mp4"));
        encode_clip(generator.ffmpeg(), &small, 1, 48, 48, 15);
    }
    let total_files = 1 + small_count;
    eprintln!("[224-1c] corpus ready: 1 slow + {small_count} small files");

    let log_buffer = LogBuffer::new(65536);
    let subscriber = tracing_subscriber::registry().with(log_buffer.layer());
    let _ = tracing::subscriber::set_global_default(subscriber);

    let db_path = corpus_dir.path().join("keepalive.db");
    let mut worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let bridge_db = Arc::new(Mutex::new(
        dupesift_db::open_file(&db_path).expect("open bridge db"),
    ));

    let task_kind = "scan".to_owned();
    let shutdown = ShutdownToken::new();

    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler =
        IndexingHandler::new(handler_db, bins.clone(), unix_now).with_task_kind(task_kind.clone());

    let remover: Arc<dyn dupesift_daemon::delete::FileRemover> =
        Arc::new(dupesift_daemon::delete::OsFileRemover);
    let request_handler = dupesift_daemon::bridge::DaemonRequestHandler::new(
        Arc::clone(&bridge_db),
        shutdown.clone(),
        task_kind,
        remover,
    );
    let root_str = watch_root.to_str().expect("utf8 path").to_owned();
    let _ = request_handler.handle(dupesift_ipc::Request::Action(Action::ForceRescan {
        path: root_str,
    }));

    {
        let pending = TaskQueueRepo::new(bridge_db.lock().unwrap().conn())
            .list_by_state(TaskState::Pending)
            .expect("list pending after enqueue");
        assert!(
            pending.len() >= total_files,
            "force-rescan enqueued {} tasks, expected >= {total_files}",
            pending.len()
        );
    }

    let throttle_control = Arc::new(dupesift_daemon::ThrottleControl::default());
    throttle_control.set_level(dupesift_ipc::CpuThrottle::Full);
    let daemon_config = DaemonConfig {
        throttle_control,
        ..DaemonConfig::default()
    };
    let daemon = Daemon::new(daemon_config);
    let worker_shutdown = shutdown.clone();
    let worker_thread = std::thread::spawn(move || {
        daemon.run_throttled(
            &mut worker_db,
            &mut handler,
            &worker_shutdown,
            unix_now,
            || dupesift_daemon::throttle::Activity::UserActive,
        )
    });

    let poll_db = dupesift_db::open_file(&db_path).expect("open poll db");
    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let repo = TaskQueueRepo::new(poll_db.conn());
        let pending = repo.count_by_state(TaskState::Pending).unwrap_or(0);
        let running = repo.count_by_state(TaskState::Running).unwrap_or(0);
        if pending == 0 && running == 0 {
            break;
        }
        if worker_thread.is_finished() {
            break;
        }
        if start.elapsed() > HARD_TIMEOUT {
            break;
        }
    }
    let elapsed = start.elapsed();

    shutdown.trigger();
    let stats = worker_thread
        .join()
        .expect("worker thread panicked")
        .expect("run_throttled");

    let repo = TaskQueueRepo::new(poll_db.conn());
    let done = repo
        .count_distinct_files_by_state(TaskState::Done)
        .unwrap_or(0);
    let pending_left = repo.count_by_state(TaskState::Pending).unwrap_or(0);
    let running_left = repo.count_by_state(TaskState::Running).unwrap_or(0);

    eprintln!(
        "[224-1c] elapsed={:.1}s processed={} failed={} done_files={} pending_left={} running_left={}",
        elapsed.as_secs_f64(),
        stats.processed,
        stats.failed,
        done,
        pending_left,
        running_left,
    );

    assert_eq!(
        pending_left + running_left,
        0,
        "not fully drained within {HARD_TIMEOUT:?} (elapsed {elapsed:?}) — a file's task was \
         orphaned behind a busy-backoff with no worker left alive to retry it \
         (the exact GATE-224 #10 failure mode this fix addresses)"
    );

    assert!(elapsed < HARD_TIMEOUT, "drain exceeded the hard timeout");
    // Draining alone also holds when every decode fails; the corpus is valid, so all must index.
    assert_eq!(stats.failed, 0, "valid synthetic clips failed to index");
    assert_eq!(
        usize::try_from(done).unwrap_or(0),
        total_files,
        "every file in the corpus is indexed"
    );

    let lifecycle_lines: Vec<String> = log_buffer
        .snapshot(usize::MAX)
        .into_iter()
        .filter(|r| r.message.contains("worker_lifecycle") || r.target.contains("worker_lifecycle"))
        .map(|r| format!("{} {}", r.target, r.message))
        .collect();
    eprintln!(
        "[224-1c] worker_lifecycle log lines: {}",
        lifecycle_lines.len()
    );
    assert!(
        !lifecycle_lines.is_empty(),
        "expected worker_lifecycle debug lines (Phase 0 instrumentation) — none captured"
    );
    assert!(
        lifecycle_lines.iter().any(|l| l.contains("kind_drained")),
        "expected at least one worker to exit via kind_drained (genuine empty-queue exit)"
    );
}

#[test]
#[ignore = "-1c regression: needs a real ffmpeg (libx264) and several wall-clock seconds; \
            run explicitly with --ignored --nocapture."]
fn workers_survive_busy_backoff_and_fully_drain_the_corpus() {
    // 테스트 하네스의 다른 스레드와 환경변수 쓰기가 경합하지 않게 자식 시작 시 지정한다.
    if std::env::var("DUPESIFT_SEQ_READ_MAX").as_deref() != Ok("1") {
        let status = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "workers_survive_busy_backoff_and_fully_drain_the_corpus",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("DUPESIFT_SEQ_READ_MAX", "1")
            .status()
            .expect("isolated keepalive test");
        assert!(status.success(), "isolated keepalive test failed: {status}");
        return;
    }
    main_test_body();
}
