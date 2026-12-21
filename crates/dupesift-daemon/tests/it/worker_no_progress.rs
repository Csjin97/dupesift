use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dupesift_core::NormalizedPath;
use dupesift_core::Result;
use dupesift_daemon::indexing::IndexingHandler;
use dupesift_daemon::{
    ChangeKind, ChangeTask, Daemon, DaemonConfig, ParallelWorkerConfig, ShutdownToken, TaskHandler,
    ThrottleControl, throttle::Activity, unix_now,
};
use dupesift_db::repo::{NewTask, Task, TaskQueueRepo, TaskState};
use dupesift_parser::fallback::FfmpegBinaries;

struct ParallelOnlyHandler {
    config: ParallelWorkerConfig,
    reported: Arc<std::sync::atomic::AtomicUsize>,
}

impl TaskHandler for ParallelOnlyHandler {
    fn handle(&mut self, _task: &Task) -> Result<()> {
        unreachable!(
            "parallel-only test handler: the parallel worker path must never call \
             TaskHandler::handle() — it dispatches through its own IndexingWorker"
        );
    }

    fn after_burst_chunk(&mut self, processed: usize, _drained: bool) -> Result<()> {
        self.reported
            .fetch_add(processed, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    fn as_parallel_worker(&self) -> Option<ParallelWorkerConfig> {
        Some(self.config.clone())
    }

    fn set_analysis_requirements(&mut self, requirements: dupesift_daemon::AnalysisRequirements) {
        self.config.analysis_requirements = requirements;
    }

    fn set_partial_clips_live(&mut self, enabled: bool) {
        self.config.partial_clips_enabled = enabled;
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn parallel_burst_completes_despite_one_permanently_busy_task() {
    let dir = tempfile::tempdir().expect("tempdir");

    let locked_path = dir.path().join("recording.mp4");
    std::fs::write(&locked_path, b"placeholder").expect("create locked file");
    #[cfg(windows)]
    let _lock_handle = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&locked_path)
            .expect("open exclusive lock handle")
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&locked_path)
            .expect("read locked-file permissions")
            .permissions();
        permissions.set_mode(0o000);
        std::fs::set_permissions(&locked_path, permissions)
            .expect("make fixture unreadable on Unix");
    }

    let db_path = dir.path().join("no_progress.db");
    {
        const BASE: i64 = 1_700_000_000;
        const COMPLETABLE: usize = 5;

        let setup_db = dupesift_db::open_file(&db_path).expect("open setup db");
        let repo = TaskQueueRepo::new(setup_db.conn());

        let locked_change = ChangeTask {
            path: NormalizedPath::new(&locked_path),
            change: ChangeKind::Upsert,
            size_bytes: 0,
        };
        repo.enqueue(&NewTask {
            kind: "scan".to_owned(),
            priority: 0,
            payload: Some(locked_change.to_payload().expect("encode locked change")),
            enqueued_at: BASE,
            size_bytes: 0,
        })
        .expect("enqueue locked task");

        for i in 0..COMPLETABLE {
            let change = ChangeTask {
                path: NormalizedPath::new(format!("Z:/gone/removed_{i}.mp4")),
                change: ChangeKind::Remove,
                size_bytes: 0,
            };
            repo.enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: 0,
                payload: Some(change.to_payload().expect("encode remove change")),
                enqueued_at: BASE,
                size_bytes: 0,
            })
            .expect("enqueue remove task");
        }
    }

    let bins = FfmpegBinaries::new(
        PathBuf::from("nonexistent-ffmpeg"),
        PathBuf::from("nonexistent-ffprobe"),
    );
    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let config_source = IndexingHandler::new(handler_db, bins, unix_now);
    let config = config_source
        .as_parallel_worker()
        .expect("IndexingHandler must support the parallel path");

    let mut run_db = dupesift_db::open_file(&db_path).expect("open run db");
    let reported = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut handler = ParallelOnlyHandler {
        config,
        reported: Arc::clone(&reported),
    };

    let shutdown = ShutdownToken::new();
    let throttle_control = Arc::new(ThrottleControl::default());
    throttle_control.set_level(dupesift_ipc::CpuThrottle::Full);
    throttle_control.set_idle_workers(Some(2));
    let daemon_config = DaemonConfig {
        kind: "scan".to_owned(),
        throttle_control,
        ..DaemonConfig::default()
    };
    let daemon = Daemon::new(daemon_config);

    let worker_shutdown = shutdown.clone();
    let _stop_worker = crate::common::ShutdownOnDrop(shutdown.clone());
    let worker_thread = std::thread::spawn(move || {
        daemon.run_throttled(
            &mut run_db,
            &mut handler,
            &worker_shutdown,
            unix_now,
            || Activity::UserActive,
        )
    });

    let poll_db = dupesift_db::open_file(&db_path).expect("open poll db");
    let poll_repo = TaskQueueRepo::new(poll_db.conn());
    let removes_deadline = Instant::now() + Duration::from_secs(10);
    let mut done_count = 0u64;
    while Instant::now() < removes_deadline {
        done_count = poll_repo.count_by_state(TaskState::Done).unwrap_or(0);
        if done_count >= 5 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        done_count, 5,
        "the 5 completable Remove tasks did not all finish within 10s — \
         unrelated to the HIGH-2 fix itself, this would indicate the queue \
         setup/dispatch broke"
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    while reported.load(std::sync::atomic::Ordering::SeqCst) < 5 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    shutdown.trigger();
    let join_result = worker_thread.join();
    assert!(
        reported.load(std::sync::atomic::Ordering::SeqCst) >= 5,
        "잠긴 파일이 남아 있어도 조정 스레드는 완료된 작업을 보고해야 한다"
    );

    join_result
        .expect("worker thread panicked")
        .expect("run_throttled returned an error");
}
