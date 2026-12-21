use dupesift_core::Result;
use dupesift_daemon::{
    Daemon, DaemonConfig, DaemonRequestHandler, FileWatcher, IndexingHandler, ReadPool,
    RunController, ScanExecutor, ShutdownToken, ThrottleControl, ThumbnailProvider, WatchConfig,
    WatchStats, activity, unix_now,
};
use dupesift_db::Database;
use dupesift_ipc::DaemonSettings;
use dupesift_parser::fallback::FfmpegBinaries;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub use dupesift_daemon::scan_roots;

#[cfg(test)]
mod watcher_tests {
    use super::*;

    #[tokio::test]
    async fn empty_start_observes_a_folder_added_after_startup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("watch.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let shutdown = ShutdownToken::new();
        let throttle = Arc::new(ThrottleControl::default());
        let handle = spawn_watcher(
            &path,
            &[],
            "scan",
            &[],
            shutdown.clone(),
            Arc::clone(&throttle),
            ScanExecutor::spawn(
                path.clone(),
                "scan".into(),
                shutdown.clone(),
                Arc::default(),
            ),
        )
        .expect("빈 루트 watcher");
        let root = dir.path().join("media");
        std::fs::create_dir(&root).unwrap();
        let settings = DaemonSettings {
            auto_index: true,
            scan_folders: vec![root.to_string_lossy().into_owned()],
            ..DaemonSettings::default()
        };
        dupesift_daemon::settings::save(&db, &settings).unwrap();
        // Like the RPC path, announce the change: without a new settings generation the watcher
        // rereads the DB only on its 30 s safety tick, past this test's 8 s deadline. The test
        // passed only when the watcher thread happened to load settings after the save.
        throttle.queue_settings(settings);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let mut observed = false;
        let mut sequence = 0;
        while std::time::Instant::now() < deadline {
            sequence += 1;
            std::fs::write(root.join(format!("sample-{sequence}.mp4")), b"synthetic").unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            if dupesift_db::repo::TaskQueueRepo::new(db.conn())
                .count_pending_by_kind("scan")
                .unwrap()
                > 0
            {
                observed = true;
                break;
            }
        }
        shutdown.trigger();
        handle.await.unwrap().unwrap();
        assert!(observed);
    }
}

/// 클라이언트 RPC 요청을 처리하는 `DaemonRequestHandler` 인스턴스를 조립합니다.
#[allow(clippy::too_many_arguments)]
pub fn build_request_handler(
    db: Arc<Mutex<Database>>,
    db_path: &Path,
    shutdown: ShutdownToken,
    task_kind: String,
    thumbnails: Arc<ThumbnailProvider>,
    throttle_control: Arc<ThrottleControl>,
    scan_executor: ScanExecutor,
    run_controller: Arc<RunController>,
    backup_dir: PathBuf,
) -> Arc<DaemonRequestHandler> {
    let mut req_handler = DaemonRequestHandler::new(
        db,
        shutdown,
        task_kind,
        Arc::new(dupesift_daemon::OsFileRemover),
    )
    .with_thumbnails(thumbnails)
    .with_throttle_control(throttle_control)
    .with_scan_executor(scan_executor)
    .with_run_controller(run_controller)
    .with_backup_dir(backup_dir);

    // 옵션의 "시스템 시작 시 자동 실행"은 등록할 명령이 있어야 동작한다.
    // 데스크톱 셸이 넣어주던 값이라, 서버 단독 배포에서는 자기 실행 파일을 쓴다.
    match std::env::current_exe() {
        Ok(exe) => {
            req_handler = req_handler
                .with_autostart_command(dupesift_daemon::Autostart::command_for_executable(&exe));
        }
        Err(err) => {
            tracing::warn!(error = %err, "could not resolve current exe; autostart stays disabled");
        }
    }

    match ReadPool::open(db_path) {
        Ok(pool) => req_handler = req_handler.with_read_pool(Arc::new(pool)),
        Err(error) => {
            tracing::warn!(%error, "read pool unavailable; queries use the write connection");
        }
    }
    Arc::new(req_handler)
}

/// 디렉토리 파일 시스템 이벤트를 감시하는 백그라운드 워처 스레드를 생성합니다.
pub fn spawn_watcher(
    db_path: &Path,
    roots: &[PathBuf],
    kind: &str,
    exclude_rules: &[String],
    shutdown: ShutdownToken,
    throttle_control: Arc<ThrottleControl>,
    scan_executor: ScanExecutor,
) -> Option<tokio::task::JoinHandle<Result<WatchStats>>> {
    // 빈 설정으로 시작해도 이후 추가되는 폴더를 감시할 실행기를 유지한다.
    let config = WatchConfig {
        task_kind: kind.to_owned(),
        options: dupesift_scanner::ScanOptions::default().with_excludes(exclude_rules),
        throttle_control: Some(throttle_control),
        scan_executor: Some(scan_executor),
        ..WatchConfig::default()
    };
    let mut watcher = match FileWatcher::new(config) {
        Ok(watcher) => watcher,
        Err(err) => {
            tracing::warn!(error = %err, "could not create file watcher; running without it");
            return None;
        }
    };
    for root in roots {
        if let Err(err) = watcher.watch(root) {
            tracing::warn!(root = %dupesift_daemon::redact::redact_fs_path(root), error = %err, "could not watch path; skipping it");
        } else {
            tracing::info!(root = %dupesift_daemon::redact::redact_fs_path(root), "watching for changes");
        }
    }

    let watch_db_path = db_path.to_owned();
    Some(tokio::task::spawn_blocking(move || {
        let mut db = dupesift_db::open_runtime(&watch_db_path, dupesift_db::ConnectionRole::Index)?;
        watcher.run(&mut db, &shutdown)
    }))
}

/// 인덱싱 엔진 상태 열거형
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineState {
    Starting,
    Running,
    Degraded,
    ShuttingDown,
    Failed,
}

/// 인덱싱 엔진 및 의존 컴포넌트 헬스 상태
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EngineStatus {
    pub state: EngineState,
    pub message: Option<String>,
    pub ffmpeg_available: bool,
    pub db_accessible: bool,
}

/// 준비된 요청 핸들러 자리(시작 전에는 비어 있다). 서버 상태와 bootstrap 라우트가 함께 본다.
pub type HandlerSlot = Arc<tokio::sync::RwLock<Option<Arc<DaemonRequestHandler>>>>;

impl EngineStatus {
    /// 실행 루프는 살아 있지만 실행기(폴더 탐색)가 실패했으면 그 작업은 멈춘다. 엔진 상태를 보고하는
    /// 곳(`engine_status` RPC, `/health/ready`)이 같은 판정을 쓰도록 여기서 `Degraded`로 낮춘다.
    #[must_use]
    pub fn with_executor_failure(mut self, failure: Option<String>) -> Self {
        if self.state == EngineState::Running
            && let Some(failure) = failure
        {
            self.state = EngineState::Degraded;
            self.message = Some(failure);
        }
        self
    }

    /// 핸들러 자리의 실행기 실패까지 반영한 현재 엔진 상태.
    pub async fn effective(status: &tokio::sync::RwLock<Self>, handler: &HandlerSlot) -> Self {
        let st = status.read().await.clone();
        let failure = handler
            .read()
            .await
            .as_ref()
            .and_then(|h| h.executor_failure());
        st.with_executor_failure(failure)
    }
}

impl Default for EngineStatus {
    fn default() -> Self {
        Self {
            state: EngineState::Starting,
            message: None,
            ffmpeg_available: false,
            db_accessible: false,
        }
    }
}

/// 백그라운드 인덱싱 데몬 비동기 루프를 구동합니다.
///
/// 데몬 조립에 필요한 의존성을 그대로 받는 지점이라 인자가 많다. 묶기 위한
/// 중간 구조체를 두면 호출부와 필드가 함께 늘어나므로 lint만 여기서 끈다.
#[allow(clippy::too_many_arguments)]
pub fn spawn_background_daemon(
    config: DaemonConfig,
    db_path: PathBuf,
    ffmpeg: Result<FfmpegBinaries>,
    settings: &DaemonSettings,
    shutdown: ShutdownToken,
    throttle_control: Arc<ThrottleControl>,
    thumbnails: Arc<ThumbnailProvider>,
    engine_status: Arc<tokio::sync::RwLock<EngineStatus>>,
) -> tokio::task::JoinHandle<()> {
    let settings = settings.clone();
    let task_kind = config.kind.clone();
    let daemon = Daemon::new(config);

    tokio::spawn(async move {
        let inner_engine = Arc::clone(&engine_status);
        let inner_shutdown = shutdown.clone();

        let daemon_task = tokio::spawn(async move {
            let bins = match ffmpeg {
                Ok(b) => {
                    let mut st = inner_engine.write().await;
                    st.ffmpeg_available = true;
                    b
                }
                Err(err) => {
                    tracing::error!(error = %err, "FFmpeg binaries not found or invalid; background indexing disabled");
                    let mut st = inner_engine.write().await;
                    st.state = EngineState::Degraded;
                    st.message = Some(format!("FFmpeg unavailable: {err}"));
                    return;
                }
            };

            let h_db = match dupesift_db::open_runtime(&db_path, dupesift_db::ConnectionRole::Index)
            {
                Ok(db) => db,
                Err(err) => {
                    tracing::error!(path = %dupesift_daemon::redact::redact_fs_path(&db_path), error = %err, "failed to open background handler database");
                    let mut st = inner_engine.write().await;
                    st.state = EngineState::Failed;
                    st.message = Some(format!("Database open failed: {err}"));
                    return;
                }
            };

            let db = match dupesift_db::open_runtime(
                &db_path,
                dupesift_db::ConnectionRole::Maintenance,
            ) {
                Ok(db) => {
                    let mut st = inner_engine.write().await;
                    st.db_accessible = true;
                    db
                }
                Err(err) => {
                    tracing::error!(path = %dupesift_daemon::redact::redact_fs_path(&db_path), error = %err, "failed to open background daemon database");
                    let mut st = inner_engine.write().await;
                    st.state = EngineState::Failed;
                    st.message = Some(format!("Database open failed: {err}"));
                    return;
                }
            };

            // 부분 클립 분석은 항상 켜져 있다.
            let partial_clips = true;
            throttle_control.set_partial_clips(partial_clips);
            throttle_control.set_precise_scan(settings.learned_analysis_enabled);
            dupesift_parser::fallback::set_file_execution_budget(std::time::Duration::from_secs(
                u64::from(settings.decode_file_budget_minutes) * 60,
            ));

            let handler = IndexingHandler::new(h_db, bins, unix_now)
                .with_task_kind(task_kind)
                .with_partial_clips(partial_clips)
                .with_thumbnails(thumbnails);

            {
                let mut st = inner_engine.write().await;
                st.state = EngineState::Running;
                st.message = None;
            }

            let loop_res = daemon
                .run_async_throttled(db, handler, inner_shutdown, unix_now, activity::current)
                .await;

            if let Err(err) = loop_res {
                tracing::error!(error = %err, "daemon indexing loop stopped with error");
                let mut st = inner_engine.write().await;
                st.state = EngineState::Failed;
                st.message = Some(format!("Indexing loop error: {err}"));
            } else {
                let mut st = inner_engine.write().await;
                if st.state != EngineState::Failed {
                    st.state = EngineState::ShuttingDown;
                }
            }
        });

        // 데몬 런타임 패닉 및 비정상 종료 실시간 감시
        match daemon_task.await {
            Ok(()) => {
                tracing::debug!("background daemon task finished");
            }
            Err(join_err) if join_err.is_panic() => {
                tracing::error!("background daemon task panicked at runtime!");
                let mut st = engine_status.write().await;
                st.state = EngineState::Failed;
                st.message = Some("Background daemon task panicked unexpectedly".to_owned());
            }
            Err(join_err) => {
                tracing::warn!(error = %join_err, "background daemon task aborted or cancelled");
            }
        }
    })
}
