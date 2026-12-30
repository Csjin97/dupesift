#![deny(unsafe_code)]
#![allow(missing_docs)]

/// 설정의 탐색 폴더를 빈 값·중복 없이 경로로 바꾼다. 탐색 폴더는 옵션 화면에서만 정한다.
/// 데몬 바이너리와 서버가 같은 규칙을 써야 하므로 여기 한 벌만 둔다.
#[must_use]
pub fn scan_roots(scan_folders: Vec<String>) -> Vec<std::path::PathBuf> {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    for folder in scan_folders {
        let path = scan_root_path(&folder);
        if !path.as_os_str().is_empty() && !roots.contains(&path) {
            roots.push(path);
        }
    }
    roots
}

pub(crate) fn scan_root_path(folder: &str) -> std::path::PathBuf {
    dupesift_core::NormalizedPath::from_storage(folder.to_owned()).to_native_path()
}

#[cfg(all(test, unix))]
mod scan_root_path_tests {
    #[test]
    fn encoded_scan_folder_reopens_its_native_unix_name() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let native =
            std::path::PathBuf::from(OsString::from_vec(b"/synthetic/folder-\xff".to_vec()));
        let stored = dupesift_core::NormalizedPath::new(&native)
            .as_str()
            .to_owned();

        assert_eq!(super::scan_roots(vec![stored]), vec![native]);
    }
}

pub mod activity;
mod autostart;
pub mod backup;
pub mod bridge;
mod cancel_registry;
mod coordinator_wake;
pub mod db_location;
pub mod delete;
pub mod diagnostics;
mod executor_status;
mod ffmpeg_power;
pub mod fingerprint_profile;
pub mod indexing;
mod linux_pressure;
mod lock;
pub mod logbuf;
pub mod logctl;
mod matching_exec;
pub mod metrics;
mod operation_artifacts;
pub mod path_profile;
mod pipeline;
pub mod precise;
pub mod priority;
mod rebuild_history;
mod reconcile;
pub mod redact;
pub mod restore;
mod review;
mod run_controller;
mod scan_exec;
mod scan_pass;
pub mod settings;
pub mod startup;
pub mod storage;
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support;
pub mod throttle;
pub mod thumbnails;
pub mod update_executor;
pub mod update_sidecar;
mod watch_inbox;
mod watch_recovery;
pub use watch_inbox::{EventSink, WatchLoss};
pub mod watcher;
mod work_barrier;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dupesift_core::{BusyKind, Error, Result};
use dupesift_db::Database;
use dupesift_db::repo::{Task, TaskQueueRepo, TaskState};
use dupesift_ipc::DaemonSettings;
use dupesift_matcher::ranking::assign_best_copies_with_mode;

pub use autostart::Autostart;
pub use bridge::{DaemonRequestHandler, ReadPool, ThumbnailBinaryOutcome};
pub use delete::{DeleteMode, DeleteReject, FileRemover, OsFileRemover};
pub use executor_status::{ExecutorState, ExecutorStatus, SubmitResult};
pub use indexing::{
    DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET, DENSIFY_PRIORITY, DecodeGateObserver,
    DecodeGateSnapshot, IndexingHandler,
};
pub use lock::UpdateLock;
pub use logbuf::{LogBuffer, LogBufferLayer};
pub use matching_exec::MatchingExecutor;
pub use run_controller::RunController;
pub use scan_exec::ScanExecutor;
pub use throttle::{
    Activity, MatchingSettings, RateLimiter, ThrottleConfig, ThrottleControl,
    cpu_throttle_cooldown, cpu_throttle_worker_budget,
};
pub use thumbnails::ThumbnailProvider;
pub use watcher::{
    ChangeKind, ChangeTask, FileWatcher, WatchConfig, WatchStats, enqueue_changes,
    enqueue_changes_guarded, enqueue_initial_scan, enqueue_initial_scan_until,
    enqueue_partial_backfill, run_event_loop,
};

/// 파일 작업과 매칭이 공유하는 내부 분석 요구 스냅샷.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnalysisRequirements {
    generation: i64,
    exact: bool,
    reencoded: bool,
    partial: bool,
}

impl AnalysisRequirements {
    pub fn new(exact: bool, reencoded: bool, partial: bool) -> dupesift_core::Result<Self> {
        if !(exact || reencoded || partial) {
            return Err(dupesift_core::Error::Unsupported(
                "at least one analysis kind is required".into(),
            ));
        }
        Ok(Self {
            generation: 0,
            exact,
            reencoded,
            partial,
        })
    }

    pub(crate) fn visual(self) -> bool {
        self.reencoded || self.partial
    }
}

impl Default for AnalysisRequirements {
    fn default() -> Self {
        Self {
            generation: 0,
            exact: true,
            reencoded: true,
            partial: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ParallelWorkerConfig {
    pub db_path: PathBuf,
    pub bins: dupesift_parser::fallback::FfmpegBinaries,
    pub budget: usize,
    pub fallback_budget: usize,
    pub task_kind: String,
    pub now: fn() -> i64,
    pub single_flight: Arc<crate::indexing::SingleFlight>,
    pub analysis_requirements: AnalysisRequirements,
    pub partial_clips_enabled: bool,
    pub decode_concurrency: std::sync::Arc<dupesift_parser::fallback::DecodeConcurrency>,
    pub partial_gate: std::sync::Arc<crate::indexing::PartialDecodeGate>,
    pub base_decode_gate: std::sync::Arc<crate::indexing::BaseDecodeGate>,
    pub seq_read_gate: std::sync::Arc<crate::indexing::BaseDecodeGate>,
    pub volume_read_gates: std::sync::Arc<crate::indexing::VolumeReadGates>,
    /// 인덱싱 시점 썸네일 저장소. 없으면 저장하지 않는다.
    pub thumbnails: Option<Arc<crate::ThumbnailProvider>>,
    /// 통합 파이프라인의 학습 추론 풀(프레임 큐 한도·ONNX 세션 공유).
    pub learned_pool: Arc<crate::precise::infer_pool::LearnedInferencePool>,
}

pub trait TaskHandler {
    fn preload_partial_page(&mut self) -> Result<bool> {
        Ok(false)
    }
    fn record_indexed_completion(&mut self, _at: std::time::Instant) {}
    fn matching_cadence(&self) -> Option<indexing::RebuildCadence> {
        None
    }
    fn after_match_request(
        &mut self,
        processed: usize,
        foreground_drained: bool,
        fully_drained: bool,
    ) -> Result<()> {
        self.after_burst_chunk(processed, foreground_drained || fully_drained)
    }
    fn matching_handler(&self) -> Result<Option<Box<dyn TaskHandler + Send>>> {
        Ok(None)
    }
    fn handle(&mut self, task: &Task) -> Result<()>;

    #[must_use]
    fn as_parallel_worker(&self) -> Option<ParallelWorkerConfig> {
        None
    }

    fn link_shutdown(&mut self, _flag: Arc<std::sync::atomic::AtomicBool>) {}

    fn link_cancel_source(&mut self, _control: Arc<ThrottleControl>) {}

    fn set_analysis_requirements(&mut self, _requirements: AnalysisRequirements) {}

    fn set_partial_clips_live(&mut self, _enabled: bool) {}

    fn set_partial_max_distance_live(&mut self, _max_distance: u32) {}

    fn set_best_copy_mode_live(&mut self, _mode: dupesift_core::types::BestCopyMode) {}

    /// 매칭 설정 한 묶음을 적용한다. 거리 상한을 먼저 바꿔, 함께 켜지는 부분 클립 인덱스가 새 값으로 만들어지게 한다.
    fn apply_matching_settings(&mut self, settings: MatchingSettings) {
        self.set_partial_max_distance_live(settings.partial_max_distance);
        self.set_partial_clips_live(settings.partial);
        self.set_best_copy_mode_live(settings.best_copy_mode);
    }

    /// 켜져 있으면 다음 매칭 패스 동안 인덱싱 결과 반영을 막아 세대 충돌 없이 끝까지 계산한다.
    /// 낙관적 재시도가 계속 실패할 때만 매칭 실행기가 켠다.
    fn set_matching_exclusive(&mut self, _exclusive: bool) {}

    fn set_decode_budget(&mut self, _budget: usize) {}

    fn set_hdd_decode_slots(&mut self, _slots: usize) {}

    fn set_scan_roots(&mut self, _roots: &[String]) {}

    /// Releases idle ONNX sessions held by the unified indexer when learned analysis is turned off.
    fn release_learned_sessions(&mut self) {}

    /// Re-enables the learned inference pool when learned analysis is turned back on.
    fn enable_learned_sessions(&mut self) {}

    fn trailing_rebuild(&mut self) -> Result<()> {
        Ok(())
    }

    #[must_use]
    fn burst_chunk_size(&self) -> Option<usize> {
        None
    }

    fn after_burst_chunk(&mut self, processed: usize, drained: bool) -> Result<()> {
        let _ = processed;
        if drained {
            self.trailing_rebuild()?;
        }
        Ok(())
    }
}

fn apply_pending_analysis_requirements<H: TaskHandler>(
    db: &mut Database,
    handler: &mut H,
    control: &ThrottleControl,
    pipeline_empty: bool,
    _task_kind: &str,
    _now: i64,
) -> Result<bool> {
    if !pipeline_empty
        || control
            .matching_active
            .load(std::sync::atomic::Ordering::Acquire)
    {
        return Ok(false);
    }
    let mut pending = control
        .pending_analysis
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let Some(mut requirements) = *pending else {
        return Ok(false);
    };
    let (generation, exact, reencoded, partial) =
        dupesift_db::repo::AnalysisStateRepo::new(db.conn()).applied_requirements()?;
    let changed = (exact, reencoded, partial)
        != (
            requirements.exact,
            requirements.reencoded,
            requirements.partial,
        );
    requirements.generation = generation
        .checked_add(i64::from(changed))
        .ok_or_else(|| Error::Database("analysis generation exhausted".into()))?;
    if changed {
        db.transaction(|conn| {
            dupesift_db::repo::AnalysisStateRepo::new(conn).apply_requirements(
                requirements.generation,
                requirements.exact,
                requirements.reencoded,
                requirements.partial,
            )?;
            let groups = dupesift_db::repo::DuplicateGroupsRepo::new(conn);
            if changed && !requirements.exact {
                groups.delete_by_trust(dupesift_db::repo::TrustLevel::Exact)?;
            }
            if changed && !requirements.reencoded {
                groups.delete_by_trust(dupesift_db::repo::TrustLevel::VeryLikely)?;
            }
            if changed && !requirements.partial {
                groups.delete_by_trust(dupesift_db::repo::TrustLevel::Possible)?;
                dupesift_db::repo::PartialMihRepo::new(conn).clear_persisted_state()?;
                TaskQueueRepo::new(conn)
                    .delete_pending_at_priority(crate::indexing::PARTIAL_PRIORITY)?;
            }
            if changed && !requirements.visual() {
                // 기본 분석 재분석은 스캔 Upsert와 같은 우선순위라 여기서 지우지 않는다. 남은 작업은 실행 시
                // 새 요구로 해시만 확인하고 끝난다.
                TaskQueueRepo::new(conn)
                    .delete_pending_at_priority(crate::indexing::DENSIFY_PRIORITY)?;
            }
            dupesift_db::repo::ProgressRepo::new(conn).rebuild()?;
            if changed {
                dupesift_db::repo::SystemMetadataRepo::new(conn).bump_groups_revision()?;
            }
            Ok(())
        })?;
    }
    control.request_analysis_backfill();
    handler.set_analysis_requirements(requirements);
    *control
        .active_analysis
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = requirements;
    control.set_partial_clips(requirements.partial);
    *pending = None;
    if changed && dupesift_db::repo::FilesRepo::new(db.conn()).has_active()? {
        control.request_rematch();
    }
    Ok(true)
}

fn apply_pending_runtime_settings<H: TaskHandler>(
    db: &mut Database,
    handler: &mut H,
    control: &ThrottleControl,
    task_kind: &str,
    now: i64,
    active: &mut DaemonSettings,
) {
    let Some((generation, settings)) = control.take_runtime_settings(active) else {
        return;
    };

    apply_runtime_settings_snapshot(
        db,
        handler,
        control,
        task_kind,
        now,
        active,
        (generation, settings),
    );
}

fn apply_runtime_settings_snapshot<H: TaskHandler>(
    db: &mut Database,
    handler: &mut H,
    control: &ThrottleControl,
    _task_kind: &str,
    now: i64,
    active: &mut DaemonSettings,
    (generation, mut settings): (u64, DaemonSettings),
) {
    // 세 분석 종류(완전 동일·재인코딩·부분 클립)는 항상 켜져 있어 설정으로 바뀌지 않는다.
    // 분석 요구 경계는 시작 때 한 번 적용한다(`Daemon::run_throttled`).
    // 새 모드는 전체 재선정이 끝나야 적용된다. 실패하면 이전 모드를 유지하고 다음 경계에서 다시
    // 시도해, 그룹마다 모드가 섞인 채 재시도 계기가 사라지지 않게 한다.
    if settings.best_copy_mode != active.best_copy_mode
        && let Err(error) = assign_best_copies_with_mode(db, now, settings.best_copy_mode)
    {
        tracing::warn!(error = %error, "could not re-pick best copies after best-copy-mode change; retrying at the next task boundary");
        control.retry_settings(generation, settings.clone());
        settings.best_copy_mode = active.best_copy_mode;
    }
    control.set_best_copy_mode(settings.best_copy_mode);

    control.set_level(settings.cpu_throttle);
    control.set_idle_workers(crate::settings::clamp_idle_workers(
        settings.idle_worker_count,
    ));
    control.set_io_budget_cap(crate::storage::detect_io_budget_cap(&settings.scan_folders));
    handler.set_scan_roots(&settings.scan_folders);
    control.set_partial_clips(true);
    let learned_was_on = active.learned_analysis_enabled;
    control.set_precise_scan(settings.learned_analysis_enabled);
    if settings.learned_analysis_enabled {
        handler.enable_learned_sessions();
        if !learned_was_on {
            control.request_learned_backfill();
            control.set_precise_pass_due(true);
            control.request_rematch();
        }
    } else {
        handler.release_learned_sessions();
    }
    dupesift_parser::fallback::set_file_execution_budget(std::time::Duration::from_secs(
        u64::from(settings.decode_file_budget_minutes) * 60,
    ));
    control.apply_acceleration_settings(&settings);
    handler.apply_matching_settings(control.matching_settings());

    let priority = if control.is_max_performance() {
        crate::priority::restore_normal_priority()
    } else {
        crate::priority::lower_process_priority()
    };
    if let Err(error) = priority {
        tracing::warn!(error = %error, "could not adjust process priority for CPU throttle");
    }

    *active = settings;
    tracing::info!(generation, "runtime settings applied at task boundary");
}

#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub kind: String,
    pub poll_interval: Duration,
    pub throttle: ThrottleConfig,
    pub throttle_control: Arc<ThrottleControl>,
    /// 전역 시작/일시정지/전체정지 게이트. 이 필드를 명시적으로 지정하지 않으면
    /// (`Default`) 언제나 `Running`으로 통과시켜, 이 컨트롤러 없이 `run_throttled`를
    /// 직접 구동하는 기존 테스트·도구의 동작을 그대로 유지한다.
    pub run_controller: Arc<RunController>,
    /// 검사 회차. 걷기 실행기(`ScanExecutor::spawn`)와 같은 값을 넘겨야 한 회차로 합쳐진다.
    pub scan_pass: Arc<scan_pass::ScanPass>,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        let throttle_control = Arc::new(ThrottleControl::default());
        Self {
            kind: "scan".to_owned(),
            poll_interval: Duration::from_millis(250),
            throttle: ThrottleConfig::default(),
            run_controller: Arc::new(RunController::always_on(Arc::clone(&throttle_control))),
            throttle_control,
            scan_pass: Arc::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepResult {
    pub id: i64,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunStats {
    pub recovered: usize,
    pub processed: usize,
    pub failed: usize,
}

#[derive(Clone)]
pub struct ShutdownToken {
    inner: Arc<Shared>,
}

struct Shared {
    triggered: Mutex<bool>,
    condvar: Condvar,
    notify: tokio::sync::Notify,
    flag: Arc<std::sync::atomic::AtomicBool>,
    coordinator: Mutex<Option<Arc<coordinator_wake::CoordinatorWake>>>,
    watch_wake: watch_inbox::WatchWake,
}

impl ShutdownToken {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Shared {
                triggered: Mutex::new(false),
                condvar: Condvar::new(),
                notify: tokio::sync::Notify::new(),
                flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                coordinator: Mutex::new(None),
                watch_wake: watch_inbox::WatchWake::default(),
            }),
        }
    }

    pub fn trigger(&self) {
        self.inner
            .flag
            .store(true, std::sync::atomic::Ordering::Release);
        {
            let mut guard = self
                .inner
                .triggered
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *guard = true;
        }
        self.inner.condvar.notify_all();
        self.inner.notify.notify_waiters();
        self.inner.watch_wake.notify();
        self.wake_coordinator();
    }

    pub(crate) fn wake_coordinator(&self) {
        if let Some(wake) = &*self
            .inner
            .coordinator
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            wake.notify();
        }
    }

    #[must_use]
    pub fn shutdown_flag(&self) -> Arc<std::sync::atomic::AtomicBool> {
        Arc::clone(&self.inner.flag)
    }

    pub async fn cancelled(&self) {
        let notified = self.inner.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.is_triggered() {
            return;
        }
        notified.await;
    }

    #[must_use]
    pub fn is_triggered(&self) -> bool {
        *self
            .inner
            .triggered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn wait_timeout(&self, dur: Duration) {
        let mut guard = self
            .inner
            .triggered
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *guard {
            return;
        }
        let deadline = std::time::Instant::now() + dur;
        while !*guard {
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline - now;
            let (next_guard, timeout_result) = self
                .inner
                .condvar
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next_guard;
            if timeout_result.timed_out() {
                break;
            }
        }
    }
}

impl Default for ShutdownToken {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) const BUSY_LIVELOCK_THRESHOLD: u32 = 10;

const WORKER_IDLE_RETRY_INTERVAL: Duration = Duration::from_millis(75);
/// 할 일이 전혀 없을 때의 안전망 주기. 새 작업·설정·매칭 완료는 `coordinator_wake`로 즉시 깨운다.
const WORKER_QUIESCENT_WAIT: Duration = Duration::from_secs(5);

// 작업 자체가 아닌 큐 기록만 다시 시도한다. 종료 시 RUNNING 행은 다음 시작에서 복구한다.
fn retry_queue_write<T>(
    shutdown: &ShutdownToken,
    operation: &'static str,
    mut write: impl FnMut() -> Result<T>,
) -> Result<Option<T>> {
    let mut attempts = 0u64;
    loop {
        match write() {
            Ok(value) => return Ok(Some(value)),
            Err(Error::Busy(BusyKind::DatabaseLocked)) => {
                attempts = attempts.saturating_add(1);
                if shutdown.is_triggered() {
                    tracing::warn!(
                        operation,
                        "DB contention during shutdown; pending queue recovers on next start"
                    );
                    return Ok(None);
                }
                if attempts.is_power_of_two() {
                    tracing::warn!(
                        operation,
                        attempts,
                        "DB write contention; retrying queue write"
                    );
                }
                shutdown.wait_timeout(Duration::from_millis(250));
            }
            Err(error) => return Err(error),
        }
    }
}

/// 실행 루프 단계가 일시적 오류(`Error::Busy`)로 실패했을 때 다음 회차까지 기다리는 시간.
/// 큐 기록(작업 꺼내기·결과 기록·배분)은 `retry_queue_write`가 따로 다시 시도한다.
const BUSY_RETRY_INTERVAL: Duration = Duration::from_secs(2);

/// 실행 루프 한 회차의 일시적 오류(DB 잠김 등 `Error::Busy`)는 엔진을 멈추지 않고 경고만 남긴 뒤
/// 다음 회차에서 다시 한다. 그 밖의 오류는 그대로 돌려준다.
macro_rules! retry_on_busy {
    ($expr:expr, $shutdown:expr, $step:literal) => {
        match $expr {
            Ok(value) => value,
            Err(Error::Busy(reason)) => {
                tracing::warn!(
                    step = $step,
                    reason = %reason,
                    "run loop step hit a transient busy error; retrying next turn",
                );
                $shutdown.wait_timeout(BUSY_RETRY_INTERVAL);
                continue;
            }
            Err(err) => return Err(err),
        }
    };
}

/// 매칭 패스 접수 결과를 실행 루프 기준으로 바꾼다. 초기화·산출물 정리가 작업 배리어를 닫는 중이라
/// 거부된 접수(`Stopping`)는 오류가 아니다: 오류로 돌려주면 실행 루프가 끝나 엔진이 `Failed`로 남는다.
/// 이때 이번 회차가 소비한 재매칭 요청·재시도 예약을 되돌리고 `Ok(false)`를 돌려준다(배리어가 열리면 다시 낸다).
/// 종료는 `Stopping`으로 오지 않는다(루프가 접수 전에 멈춘다). 실행기 실패는 그대로 오류다.
fn accept_matching_submit(
    submitted: SubmitResult<()>,
    control: &ThrottleControl,
    matcher: &mut matching_exec::MatchingExecutor,
    rematch: bool,
    retry: bool,
) -> Result<bool> {
    if submitted.is_stopping() {
        if rematch {
            control.request_rematch();
        }
        if retry {
            matcher.restore_due_retry();
        }
        return Ok(false);
    }
    submitted.into_result().map(|()| true)
}

/// RUNNING이 이만큼 오래 이어지면 멈춘 작업으로 보고 경고한다(파일당 디코드 시간 상한 + 여유).
const STUCK_MARGIN_SECS: i64 = 600;
const STUCK_CHECK_INTERVAL_SECS: i64 = 60;

/// 오래 RUNNING으로 남은 작업을 작업마다 한 번씩 경고로 남기고, 새로 경고한 작업 id를 돌려준다.
/// 끝나지 않는 읽기·디코드는 CPU·디스크를 쓰지 않아 다른 로그가 없으므로, 어느 파일에서 멈췄는지
/// 운영 로그로 찾게 한다. 작업자가 아직 살아 있을 수 있어 대기열로 되돌리지는 않는다(결과가 두 번 쓰인다).
fn warn_stuck_running_tasks(
    db: &Database,
    now: i64,
    threshold_secs: i64,
    warned: &mut std::collections::HashSet<i64>,
) -> Vec<i64> {
    let running = match TaskQueueRepo::new(db.conn()).list_by_state(TaskState::Running) {
        Ok(tasks) => tasks,
        Err(error) => {
            tracing::debug!(%error, "stuck-task check skipped");
            return Vec::new();
        }
    };
    warned.retain(|id| running.iter().any(|task| task.id == *id));
    let mut newly = Vec::new();
    for task in running {
        let Some(started_at) = task.started_at else {
            continue;
        };
        let running_secs = now.saturating_sub(started_at);
        if running_secs < threshold_secs || !warned.insert(task.id) {
            continue;
        }
        let redacted_path = task
            .payload
            .as_deref()
            .and_then(|p| ChangeTask::from_payload(p).ok())
            .map(|change| crate::redact::redact_fs_path(change.path.to_native_path()));
        tracing::warn!(
            task_id = task.id,
            running_secs,
            path = redacted_path.as_deref().unwrap_or("-"),
            "task exceeded decode budget; may be stuck (restart requeues)",
        );
        newly.push(task.id);
    }
    newly
}

fn busy_backoff_secs(kind: &BusyKind) -> i64 {
    match kind {
        BusyKind::SequentialReadGate => crate::indexing::SEQ_READ_GATE_BACKOFF_SECS,
        BusyKind::PartialDecodeGate | BusyKind::BaseDecodeGate => 3,
        BusyKind::DatabaseLocked => 2,
        _ => 30,
    }
}

pub struct Daemon {
    config: DaemonConfig,
    busy_counts: Arc<Mutex<HashMap<i64, u32>>>,
}

impl Daemon {
    #[must_use]
    pub fn new(config: DaemonConfig) -> Self {
        Self {
            config,
            busy_counts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    #[cfg(test)]
    pub fn busy_count_for(&self, task_id: i64) -> u32 {
        *self
            .busy_counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&task_id)
            .unwrap_or(&0)
    }

    pub fn recover(db: &Database) -> Result<usize> {
        let repo = TaskQueueRepo::new(db.conn());
        let recovered = repo.requeue_running()?;
        let now = unix_now();
        for (enqueued_at, attempts) in repo.future_enqueued_pending(now)? {
            tracing::warn!(
                gate = "GATE-159",
                delta_secs = enqueued_at - now,
                attempts,
                "recovery found a future-enqueued PENDING task"
            );
        }
        repo.reset_future_enqueued_pending(now)?;
        Ok(recovered)
    }

    pub fn step<H: TaskHandler>(
        &self,
        db: &Database,
        handler: &mut H,
        now: i64,
    ) -> Result<Option<StepResult>> {
        self.step_inner(db, handler, now, false, &ShutdownToken::new())
    }

    #[allow(clippy::too_many_lines)]
    fn step_inner<H: TaskHandler>(
        &self,
        db: &Database,
        handler: &mut H,
        now: i64,
        prefer_partial: bool,
        shutdown: &ShutdownToken,
    ) -> Result<Option<StepResult>> {
        let repo = TaskQueueRepo::new(db.conn());
        let claimed = retry_queue_write(shutdown, "claim_task", || {
            if prefer_partial {
                match repo.dequeue_next_at_priority(
                    &self.config.kind,
                    crate::indexing::PARTIAL_PRIORITY,
                    now,
                )? {
                    Some(task) => Ok(Some(task)),
                    None => repo.dequeue_next(&self.config.kind, now),
                }
            } else {
                repo.dequeue_next(&self.config.kind, now)
            }
        })?
        .flatten();
        let Some(task) = claimed else {
            return Ok(None);
        };
        if task.enqueued_at > now {
            retry_queue_write(shutdown, "requeue_future_task", || {
                repo.requeue_busy_task(task.id, task.enqueued_at, task.attempts - 1)
            })?;
            return Ok(None);
        }
        let id = task.id;
        if let Some(change) = task
            .payload
            .as_deref()
            .and_then(|p| ChangeTask::from_payload(p).ok())
            && change.change != ChangeKind::Remove
            && self.config.throttle_control.is_path_removed(&change.path)
        {
            retry_queue_write(shutdown, "discard_removed_task", || repo.mark_done(id, now))?;
            return Ok(None);
        }
        self.finish_task(db, &task, &handler.handle(&task), now, shutdown)
    }

    /// 작업 결과를 DB에 반영한다. 결과는 이미 계산됐으므로 DB가 잠깐 잠겨(`Error::Busy`) 쓰기가 실패해도
    /// 버리지 않고 다시 쓴다. 버리면 그 작업이 RUNNING으로 남아 재시작 전까지 처리되지 않는다.
    fn finish_task(
        &self,
        db: &Database,
        task: &Task,
        result: &Result<()>,
        now: i64,
        shutdown: &ShutdownToken,
    ) -> Result<Option<StepResult>> {
        retry_queue_write(shutdown, "finish_task", || {
            self.finish_task_once(db, task, result, now)
        })
        .map(Option::flatten)
    }

    fn finish_task_once(
        &self,
        db: &Database,
        task: &Task,
        result: &Result<()>,
        now: i64,
    ) -> Result<Option<StepResult>> {
        let repo = TaskQueueRepo::new(db.conn());
        let id = task.id;
        // 늦게 온 완료(재대기 뒤 다른 워커가 이미 끝낸 작업)는 상태를 바꾸지 않으므로 회차에 세지 않는다.
        let transitioned;
        let outcome = match result {
            Ok(()) => {
                transitioned = repo.mark_done(id, now)?;
                self.busy_counts
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id);
                Outcome::Done
            }
            Err(Error::Busy(reason)) => {
                let backoff_secs = busy_backoff_secs(reason);
                repo.requeue_busy_task(id, now + backoff_secs, task.attempts - 1)?;
                {
                    let mut counts = self
                        .busy_counts
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let n = counts.entry(id).or_insert(0);
                    *n += 1;
                    if *n == BUSY_LIVELOCK_THRESHOLD {
                        tracing::warn!(
                            gate = "GATE-159-mid",
                            task_id = id,
                            attempts = task.attempts,
                            consecutive_busy = *n,
                            backoff_secs,
                            "task may be stuck in busy-backoff livelock"
                        );
                    }
                }
                tracing::debug!(
                    id,
                    reason = %reason,
                    backoff_secs,
                    "task busy; requeued with backoff"
                );
                return Ok(None);
            }
            Err(Error::Cancelled) => {
                let is_removal = task
                    .payload
                    .as_deref()
                    .and_then(|p| ChangeTask::from_payload(p).ok())
                    .is_some_and(|c| self.config.throttle_control.is_path_removed(&c.path));
                let ran_secs = task.started_at.map_or(-1, |s| now - s);
                self.busy_counts
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id);
                if is_removal {
                    repo.mark_done(id, now)?;
                    tracing::debug!(
                        id,
                        ran_secs,
                        "decode cancelled by folder removal; task dropped"
                    );
                } else {
                    repo.requeue_busy_task(id, now, task.attempts - 1)?;
                    tracing::debug!(id, ran_secs, "decode cancelled by pause; task requeued");
                }
                return Ok(None);
            }
            Err(err) => {
                let err_str = err.to_string();
                let limit = 2000;
                let trimmed_err = if err_str.len() > limit {
                    let suffix: String = err_str.chars().take(limit).collect();
                    format!("{suffix} ... (truncated)")
                } else {
                    err_str
                };
                transitioned = repo.mark_failed(id, now, &trimmed_err)?;
                self.busy_counts
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&id);
                Outcome::Failed
            }
        };
        if transitioned && task.priority >= 0 {
            self.config.scan_pass.task_finished(
                task.started_at.unwrap_or(0),
                now,
                matches!(outcome, Outcome::Done),
            );
        }
        Ok(Some(StepResult { id, outcome }))
    }

    pub fn run<H, C>(
        &self,
        db: &mut Database,
        handler: &mut H,
        shutdown: &ShutdownToken,
        clock: C,
    ) -> Result<RunStats>
    where
        H: TaskHandler,
        C: Fn() -> i64 + Send + Sync,
    {
        self.run_throttled(db, handler, shutdown, clock, || Activity::Idle)
    }

    #[allow(clippy::missing_panics_doc, clippy::too_many_lines)]
    pub fn run_throttled<H, C, A>(
        &self,
        db: &mut Database,
        handler: &mut H,
        shutdown: &ShutdownToken,
        clock: C,
        activity: A,
    ) -> Result<RunStats>
    where
        H: TaskHandler,
        C: Fn() -> i64 + Send + Sync,
        A: Fn() -> Activity,
    {
        *shutdown
            .inner
            .coordinator
            .lock()
            .unwrap_or_else(PoisonError::into_inner) =
            Some(Arc::clone(&self.config.throttle_control.coordinator_wake));
        let recovered =
            retry_queue_write(shutdown, "recover_tasks", || Self::recover(&*db))?.unwrap_or(0);
        handler.link_shutdown(shutdown.shutdown_flag());
        handler.link_cancel_source(Arc::clone(&self.config.throttle_control));
        let mut active_settings = crate::settings::load(db);
        self.config
            .throttle_control
            .set_best_copy_mode(active_settings.best_copy_mode);
        self.config
            .throttle_control
            .apply_acceleration_settings(&active_settings);
        handler.set_scan_roots(&active_settings.scan_folders);
        self.config
            .throttle_control
            .set_precise_scan(active_settings.learned_analysis_enabled);
        if active_settings.learned_analysis_enabled {
            handler.enable_learned_sessions();
            self.config.throttle_control.request_learned_backfill();
            self.config.throttle_control.set_precise_pass_due(true);
            self.config.throttle_control.request_rematch();
        }
        if self
            .config
            .throttle_control
            .pending_analysis
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
        {
            // 세 분류는 항상 켜져 있다. DB 적용 기록과 다르면(이전 버전 DB) 시작 경계에서 적용한다.
            self.config
                .throttle_control
                .queue_analysis_requirements(AnalysisRequirements::new(true, true, true)?);
        }
        if let Err(error) = apply_pending_analysis_requirements(
            db,
            handler,
            &self.config.throttle_control,
            true,
            &self.config.kind,
            clock(),
        ) {
            tracing::warn!(%error, "analysis policy boundary failed at startup; retrying in loop");
        }
        let mut stats = RunStats {
            recovered,
            processed: 0,
            failed: 0,
        };
        // 풀보다 먼저 선언하여 비정상 반환 때도 워커 join 뒤에 소유권을 반환한다.
        let mut work_lease = None;
        let mut pipeline = handler
            .as_parallel_worker()
            .map(|config| {
                pipeline::Pipeline::new(&config, Arc::clone(&self.config.throttle_control))
            })
            .transpose()?;
        let mut matcher = handler
            .matching_handler()?
            .map(|worker| {
                matching_exec::MatchingExecutor::spawn(
                    worker,
                    Arc::clone(&self.config.throttle_control),
                    shutdown.clone(),
                )
            })
            .transpose()?;
        let mut completed_since_match = 0usize;
        let mut foreground_drain = ForegroundDrain::default();
        let mut backfill = watcher::BackfillFeeder::default();
        let mut last_decode_budget = None;
        let mut seq_claims: usize = 0;
        let mut stuck_warned = std::collections::HashSet::new();
        let mut last_stuck_check = i64::MIN;
        let mut pressure_logger = linux_pressure::Logger::default();
        while !shutdown.is_triggered()
            || pipeline.as_ref().is_some_and(|pool| !pool.is_empty())
            || matcher
                .as_ref()
                .is_some_and(matching_exec::MatchingExecutor::is_busy)
        {
            pressure_logger.log_due();
            let now_check = clock();
            if now_check.saturating_sub(last_stuck_check) >= STUCK_CHECK_INTERVAL_SECS {
                last_stuck_check = now_check;
                let threshold =
                    i64::from(active_settings.decode_file_budget_minutes) * 60 + STUCK_MARGIN_SECS;
                warn_stuck_running_tasks(db, now_check, threshold, &mut stuck_warned);
            }
            if let Some(matcher) = &mut matcher {
                retry_on_busy!(matcher.collect(), shutdown, "matcher_collect");
            } else if pipeline.is_none() && !shutdown.is_triggered() {
                let fully_drained = retry_on_busy!(
                    TaskQueueRepo::new(db.conn()).count_pending_by_kind(&self.config.kind),
                    shutdown,
                    "rematch_pending"
                ) == 0;
                if self.config.throttle_control.take_rematch_request() {
                    retry_on_busy!(
                        handler.after_match_request(0, true, fully_drained),
                        shutdown,
                        "rematch"
                    );
                }
            }
            let matching = matcher
                .as_ref()
                .is_some_and(matching_exec::MatchingExecutor::is_busy);
            if pipeline.as_ref().is_none_or(pipeline::Pipeline::is_empty) && !matching {
                work_lease.take();
            }
            if work_lease.is_none() {
                work_lease = self.config.throttle_control.work_barrier.enter();
                if work_lease.is_none() {
                    self.config
                        .throttle_control
                        .coordinator_wake
                        .wait(WORKER_IDLE_RETRY_INTERVAL);
                    continue;
                }
            }
            let mut completed_this_turn = false;
            if let Some(pool) = &mut pipeline {
                for (task, result, completed_at) in pool.collect() {
                    completed_this_turn = true;
                    if let Some(step) = self.finish_task(db, &task, &result, clock(), shutdown)? {
                        match step.outcome {
                            Outcome::Done => stats.processed += 1,
                            Outcome::Failed => stats.failed += 1,
                        }
                        if task.priority >= 0 {
                            foreground_drain.foreground_completed();
                        }
                        completed_since_match += 1;
                        handler.record_indexed_completion(completed_at);
                    }
                }
                if shutdown.is_triggered()
                    || !self.config.throttle_control.indexing_enabled()
                    || !self.config.run_controller.is_running()
                {
                    for task in pool.cancel_ready() {
                        self.finish_task(db, &task, &Err(Error::Cancelled), clock(), shutdown)?;
                    }
                }
            }
            if shutdown.is_triggered() {
                if pipeline.as_ref().is_none_or(pipeline::Pipeline::is_empty) && !matching {
                    handler.release_learned_sessions();
                    break;
                }
                self.config
                    .throttle_control
                    .coordinator_wake
                    .wait(WORKER_IDLE_RETRY_INTERVAL);
                continue;
            }
            if pipeline.as_ref().is_none_or(pipeline::Pipeline::is_empty) {
                if !matching {
                    self.config
                        .scan_pass
                        .settle(clock(), || scan_pass::outstanding_foreground(db));
                    if self.config.run_controller.state()
                        == dupesift_ipc::protocol::RunState::Stopping
                    {
                        self.config.run_controller.finish_stop();
                    }
                }
                if let Err(error) = apply_pending_analysis_requirements(
                    db,
                    handler,
                    &self.config.throttle_control,
                    true,
                    &self.config.kind,
                    clock(),
                ) {
                    tracing::warn!(%error, "analysis policy boundary failed; previous policy retained");
                    self.config
                        .throttle_control
                        .coordinator_wake
                        .wait(WORKER_IDLE_RETRY_INTERVAL);
                    continue;
                }
                apply_pending_runtime_settings(
                    db,
                    handler,
                    &self.config.throttle_control,
                    &self.config.kind,
                    clock(),
                    &mut active_settings,
                );
            }
            let refill = self.config.throttle_control.indexing_enabled()
                && self.config.run_controller.is_running();
            if let Err(error) = backfill.feed_due(
                db,
                &self.config.kind,
                clock(),
                &self.config.throttle_control,
                self.config.throttle_control.analysis_requirements(),
                refill,
            ) {
                tracing::warn!(%error, "could not maintain the bounded analysis backfill");
                self.config.throttle_control.request_analysis_backfill();
                self.config.throttle_control.request_learned_backfill();
            }
            if !self.config.throttle_control.indexing_enabled()
                || !self.config.run_controller.is_running()
            {
                // 일시정지 중에도 명시적 재매칭·예약된 재시도는 기존처럼 처리한다.
                if pipeline.as_ref().is_none_or(pipeline::Pipeline::is_empty) && !matching {
                    let retry_wait = matcher
                        .as_ref()
                        .and_then(matching_exec::MatchingExecutor::retry_wait);
                    if retry_wait.is_none_or(|wait| wait.is_zero()) {
                        let repo = TaskQueueRepo::new(db.conn());
                        let fully_drained = retry_on_busy!(
                            repo.count_pending_by_kind(&self.config.kind),
                            shutdown,
                            "paused_rematch_pending"
                        ) == 0;
                        let foreground_drained = fully_drained
                            || retry_on_busy!(
                                repo.count_ready_foreground_by_kind(&self.config.kind, clock()),
                                shutdown,
                                "paused_rematch_foreground"
                            ) == 0;
                        let rematch = self.config.throttle_control.take_rematch_request();
                        let retry = matcher
                            .as_mut()
                            .is_some_and(matching_exec::MatchingExecutor::take_due_retry);
                        if rematch || retry {
                            foreground_drain.observe(foreground_drained);
                            let accepted = if let Some(matcher) = &mut matcher {
                                let submitted = matcher.submit_stage(
                                    completed_since_match,
                                    true,
                                    fully_drained,
                                    self.config.throttle_control.matching_settings(),
                                );
                                retry_on_busy!(
                                    accept_matching_submit(
                                        submitted,
                                        &self.config.throttle_control,
                                        matcher,
                                        rematch,
                                        retry
                                    ),
                                    shutdown,
                                    "paused_rematch"
                                )
                            } else {
                                retry_on_busy!(
                                    handler.after_match_request(
                                        completed_since_match,
                                        true,
                                        fully_drained
                                    ),
                                    shutdown,
                                    "paused_rematch"
                                );
                                true
                            };
                            if accepted {
                                completed_since_match = 0;
                                foreground_drain.submitted();
                                last_decode_budget = None;
                            }
                        }
                    }
                }
                if self.config.throttle_control.removed_cleanup_pending() {
                    let repo = TaskQueueRepo::new(db.conn());
                    let pending_tasks = match repo.list_by_state(TaskState::Pending) {
                        Ok(tasks) => tasks,
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "paused drain: list_by_state failed; skipping pass",
                            );
                            shutdown.wait_timeout(self.config.poll_interval);
                            continue;
                        }
                    };
                    let now_val = clock();
                    let mut drained = 0usize;
                    // 일시적 오류(Busy)로 PENDING에 남긴 작업이 있으면 정리 표시를 유지해 다음 주기에 다시 한다.
                    // 그 밖의 오류는 재개 뒤 일반 처리에 맡긴다(매 주기 같은 실패를 되풀이하지 않는다).
                    let mut transient_left = false;
                    for task in pending_tasks {
                        if let Some(change) = task
                            .payload
                            .as_deref()
                            .and_then(|p| ChangeTask::from_payload(p).ok())
                            && self.config.throttle_control.is_path_removed(&change.path)
                        {
                            if change.change == ChangeKind::Remove {
                                match handler.handle(&task) {
                                    Ok(()) => {
                                        if let Err(err) = repo.mark_done(task.id, now_val) {
                                            transient_left |= matches!(err, Error::Busy(_));
                                            tracing::warn!(
                                                task_id = task.id,
                                                error = %err,
                                                "paused drain: mark_done failed for \
                                                 Remove task; left PENDING",
                                            );
                                        } else {
                                            drained += 1;
                                        }
                                    }
                                    Err(err) => {
                                        transient_left |= matches!(err, Error::Busy(_));
                                        tracing::warn!(
                                            task_id = task.id,
                                            error = %err,
                                            "paused drain: Remove handler failed; \
                                             task left PENDING for retry",
                                        );
                                    }
                                }
                            } else if let Err(err) = repo.mark_done(task.id, now_val) {
                                transient_left |= matches!(err, Error::Busy(_));
                                tracing::warn!(
                                    task_id = task.id,
                                    error = %err,
                                    "paused drain: mark_done failed for stale task; \
                                     left PENDING",
                                );
                            } else {
                                drained += 1;
                            }
                        }
                    }
                    if drained == 0 && !transient_left {
                        self.config.throttle_control.clear_removed_cleanup_pending();
                    }
                }
                // 정지 중에는 재매칭 예약·제거 정리가 남았을 때만 주기적으로 다시 본다.
                let paused_wait = if self.config.throttle_control.removed_cleanup_pending()
                    || matcher
                        .as_ref()
                        .and_then(matching_exec::MatchingExecutor::retry_wait)
                        .is_some()
                {
                    self.config.poll_interval
                } else {
                    WORKER_QUIESCENT_WAIT.max(self.config.poll_interval)
                };
                self.config
                    .throttle_control
                    .coordinator_wake
                    .wait(paused_wait);
                continue;
            }
            handler.apply_matching_settings(self.config.throttle_control.matching_settings());
            let current_activity = activity();
            let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
            let budget = cpu_throttle_worker_budget(
                self.config.throttle_control.level(),
                self.config.throttle_control.idle_workers_override(),
                cores,
                current_activity,
            );
            let io_cap = self.config.throttle_control.io_budget_cap();
            let hdd_decode_slots = storage::hdd_decode_slots(budget, io_cap, cores);
            dupesift_parser::fallback::set_video_decode_threads(storage::hdd_decode_threads(
                budget,
                hdd_decode_slots,
            ));
            let budget = io_cap.map_or(budget, |cap| crate::storage::clamp_budget(budget, cap));

            // Each completion re-reads the foreground-drained state: a drained snapshot taken before a
            // scan enqueued its files otherwise kept the partial-phase headroom (one decode slot) for
            // the whole run (cold HDD run, 2026-12-03).
            if last_decode_budget != Some((budget, hdd_decode_slots)) || completed_this_turn {
                handler.set_hdd_decode_slots(hdd_decode_slots);
                handler.set_decode_budget(budget.max(1));
                last_decode_budget = Some((budget, hdd_decode_slots));
            }

            if let Some(pool) = &mut pipeline {
                let budget = budget.max(hdd_decode_slots);
                let budget = if should_spawn_parallel_workers(budget) {
                    budget
                } else {
                    1
                };
                let mut wait = WORKER_IDLE_RETRY_INTERVAL;
                pool.set_cooldown(
                    self.config
                        .throttle_control
                        .effective_cooldown(self.config.throttle.cooldown(current_activity)),
                );
                if let Some(mut config) = handler.as_parallel_worker() {
                    config.task_kind.clone_from(&self.config.kind);
                    if pool.is_empty() {
                        watcher::retry_learned_if_due(
                            clock(),
                            &self.config.throttle_control,
                            &config.learned_pool,
                        );
                    }
                    let repo = TaskQueueRepo::new(db.conn());
                    // backfill을 새로 배정하기 전에 전경 완료 경계를 관측한다.
                    let pending = if pool.is_empty() {
                        Some(retry_on_busy!(
                            repo.count_pending_by_kind(&self.config.kind),
                            shutdown,
                            "count_pending"
                        ))
                    } else {
                        None
                    };
                    let retry_wait = matcher
                        .as_ref()
                        .and_then(matching_exec::MatchingExecutor::retry_wait);
                    // 초기화 배리어가 닫히는 중이면 접수가 거부되므로 재매칭 요청·재시도 예약을 소비하지 않는다.
                    let can_submit = !matching
                        && retry_wait.is_none_or(|wait| wait.is_zero())
                        && !self.config.throttle_control.work_barrier.is_closing();
                    foreground_drain.observe(match pending {
                        Some(0) => true,
                        Some(_) => {
                            retry_on_busy!(
                                repo.count_ready_foreground_by_kind(&self.config.kind, clock()),
                                shutdown,
                                "count_ready_foreground"
                            ) == 0
                        }
                        None => false,
                    });
                    let rematch = can_submit
                        && pending.is_some()
                        && self.config.throttle_control.take_rematch_request();
                    let retry = can_submit
                        && pending.is_some()
                        && matcher
                            .as_mut()
                            .is_some_and(matching_exec::MatchingExecutor::take_due_retry);
                    retry_queue_write(shutdown, "dispatch_tasks", || {
                        if shutdown.is_triggered()
                            || !self.config.throttle_control.indexing_enabled()
                            || !self.config.run_controller.is_running()
                        {
                            return Ok(());
                        }
                        pool.dispatch(
                            &repo,
                            &config,
                            budget,
                            clock(),
                            !self
                                .config
                                .throttle_control
                                .settings_require_boundary(&active_settings),
                        )
                    })?;
                    let drained = pool.is_empty() && pending == Some(0);
                    let cadence = handler.burst_chunk_size().unwrap_or(1);
                    let schedule = matcher
                        .as_ref()
                        .and_then(matching_exec::MatchingExecutor::cadence)
                        .or_else(|| handler.matching_cadence());
                    let due =
                        schedule.and_then(|schedule| schedule.next_due_at(completed_since_match));
                    let now = clock();
                    if (foreground_drain.pending
                        || rematch
                        || retry
                        || due.is_some_and(|due| now >= due)
                        || (completed_since_match > 0
                            && (drained
                                || (schedule.is_none()
                                    && (completed_since_match >= cadence || pool.is_empty())))))
                        && can_submit
                    {
                        let accepted = if let Some(matcher) = &mut matcher {
                            let submitted = matcher.submit_stage(
                                completed_since_match,
                                foreground_drain.pending || rematch || retry,
                                drained,
                                self.config.throttle_control.matching_settings(),
                            );
                            retry_on_busy!(
                                accept_matching_submit(
                                    submitted,
                                    &self.config.throttle_control,
                                    matcher,
                                    rematch,
                                    retry
                                ),
                                shutdown,
                                "matcher_submit"
                            )
                        } else {
                            retry_on_busy!(
                                handler.after_match_request(
                                    completed_since_match,
                                    foreground_drain.pending || rematch || retry,
                                    drained
                                ),
                                shutdown,
                                "after_burst_chunk"
                            );
                            true
                        };
                        if accepted {
                            completed_since_match = 0;
                            foreground_drain.submitted();
                            last_decode_budget = None;
                        }
                        if accepted && drained {
                            tracing::debug!(
                                stage = "worker_lifecycle",
                                reason = "kind_drained",
                                "pipeline drained; workers retained"
                            );
                        }
                    } else if !matching {
                        // 실패한 패스의 지난 주기 시각으로 백오프를 우회하거나 바쁘게 돌지 않는다.
                        if let Some(retry_wait) = retry_wait.filter(|wait| !wait.is_zero()) {
                            wait = wait.min(retry_wait);
                        } else if let Some(due) = due {
                            wait = wait.min(Duration::from_secs(
                                u64::try_from(due.saturating_sub(now)).unwrap_or(0),
                            ));
                        }
                    }
                    if (!pool.is_empty() || pending.is_some_and(|count| count > 0))
                        && let Some(slot_wait) = pool.slot_retry_wait()
                    {
                        wait = wait.min(slot_wait);
                    }
                    if pool.is_empty()
                        && let Some(retry_wait) = matcher
                            .as_ref()
                            .and_then(matching_exec::MatchingExecutor::retry_wait)
                    {
                        wait = wait.min(retry_wait);
                    }
                    // 대기 작업·실행 중 작업·매칭·예약 시각이 모두 없으면 짧은 주기로 DB를 다시 묻지 않는다.
                    if pool.is_empty()
                        && pending == Some(0)
                        && !matching
                        && due.is_none()
                        && !foreground_drain.pending
                        && retry_wait.is_none_or(|wait| wait.is_zero())
                        && matcher
                            .as_ref()
                            .and_then(matching_exec::MatchingExecutor::retry_wait)
                            .is_none()
                    {
                        wait = self
                            .config
                            .throttle_control
                            .learned_retry_wait(clock())
                            .map_or(WORKER_QUIESCENT_WAIT, |retry| {
                                retry.min(WORKER_QUIESCENT_WAIT)
                            });
                    }
                }
                pool.wait(wait);
                continue;
            }

            let prefer_partial = seq_claims.is_multiple_of(crate::indexing::PARTIAL_CADENCE);
            seq_claims = seq_claims.wrapping_add(1);
            match retry_on_busy!(
                self.step_inner(&*db, handler, clock(), prefer_partial, shutdown),
                shutdown,
                "step"
            ) {
                Some(result) => {
                    match result.outcome {
                        Outcome::Done => stats.processed += 1,
                        Outcome::Failed => stats.failed += 1,
                    }
                    let cooldown = self
                        .config
                        .throttle_control
                        .effective_cooldown(self.config.throttle.cooldown(current_activity));
                    if !cooldown.is_zero() {
                        shutdown.wait_timeout(cooldown);
                    }
                }
                None => self
                    .config
                    .throttle_control
                    .coordinator_wake
                    .wait(Duration::from_millis(1500)),
            }
        }
        Ok(stats)
    }

    pub async fn run_async<H, C>(
        self,
        db: Database,
        handler: H,
        shutdown: ShutdownToken,
        clock: C,
    ) -> Result<RunStats>
    where
        H: TaskHandler + Send + 'static,
        C: Fn() -> i64 + Send + Sync + 'static,
    {
        self.run_async_throttled(db, handler, shutdown, clock, || Activity::Idle)
            .await
    }

    pub async fn run_async_throttled<H, C, A>(
        self,
        mut db: Database,
        mut handler: H,
        shutdown: ShutdownToken,
        clock: C,
        activity: A,
    ) -> Result<RunStats>
    where
        H: TaskHandler + Send + 'static,
        C: Fn() -> i64 + Send + Sync + 'static,
        A: Fn() -> Activity + Send + 'static,
    {
        tokio::task::spawn_blocking(move || {
            self.run_throttled(&mut db, &mut handler, &shutdown, clock, activity)
        })
        .await
        .map_err(|err| Error::Database(format!("daemon worker task panicked: {err}")))?
    }
}

pub fn install_signal_handlers(shutdown: ShutdownToken) {
    tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        tracing::info!("shutdown signal received; draining in-flight task then stopping");
        shutdown.trigger();
    });
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    res = tokio::signal::ctrl_c() => {
                        if let Err(err) = res {
                            tracing::warn!(error = %err, "error awaiting Ctrl+C");
                        }
                    }
                    _ = term.recv() => {}
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to install SIGTERM handler; Ctrl+C only");
                if let Err(err) = tokio::signal::ctrl_c().await {
                    tracing::warn!(error = %err, "error awaiting Ctrl+C");
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::warn!(error = %err, "error awaiting Ctrl+C");
        }
    }
}

#[must_use]
pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[derive(Default)]
struct ForegroundDrain {
    pending: bool,
    armed: bool,
}

impl ForegroundDrain {
    fn foreground_completed(&mut self) {
        self.armed = true;
    }

    fn observe(&mut self, drained: bool) {
        if drained && self.armed {
            self.pending = true;
            self.armed = false;
        }
    }

    fn submitted(&mut self) {
        self.pending = false;
    }
}

/// The activity-aware worker budget (`cpu_throttle_worker_budget`: balanced keeps two workers while
/// the user is active, eco one) already decides parallelism; this gate used to drop balanced to one
/// worker whenever the user was active, overriding that budget.
fn should_spawn_parallel_workers(budget: usize) -> bool {
    budget > 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn step_retries_sqlite_contention_without_rerunning_completed_work() {
        struct Handler {
            writer: Option<Database>,
            release: Option<std::thread::JoinHandle<()>>,
            calls: usize,
        }
        impl TaskHandler for Handler {
            fn handle(&mut self, _: &Task) -> Result<()> {
                self.calls += 1;
                let writer = self.writer.take().unwrap();
                writer.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
                self.release = Some(std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(150));
                    writer.conn().execute_batch("COMMIT").unwrap();
                }));
                Ok(())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("contention.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let writer = dupesift_db::open_file(&path).unwrap();
        db.conn().busy_timeout(Duration::ZERO).unwrap();
        let daemon = Daemon::new(DaemonConfig::default());
        let repo = TaskQueueRepo::new(db.conn());
        let id = repo
            .enqueue(&dupesift_db::repo::NewTask {
                kind: daemon.config.kind.clone(),
                priority: 0,
                payload: None,
                enqueued_at: 0,
                size_bytes: 0,
            })
            .unwrap();
        let mut handler = Handler {
            writer: Some(writer),
            release: None,
            calls: 0,
        };
        let result = daemon.step(&db, &mut handler, 1);
        handler.release.take().unwrap().join().unwrap();
        assert!(
            result.is_ok(),
            "완료 기록 경합으로 루프를 중단하면 안 된다: {result:?}"
        );
        assert_eq!(handler.calls, 1, "완료한 디코드는 다시 실행하지 않는다");
        assert_eq!(repo.list_by_state(TaskState::Done).unwrap()[0].id, id);
    }

    #[test]
    fn queue_contention_retries_claim_and_preserves_failure_or_cancel_results() {
        for result in [
            Ok(()),
            Err(Error::Busy(BusyKind::DatabaseLocked)),
            Err(Error::Cancelled),
            Err(Error::Unsupported("synthetic".into())),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("queue.db");
            let db = dupesift_db::open_file(&path).unwrap();
            let writer = dupesift_db::open_file(&path).unwrap();
            db.conn().busy_timeout(Duration::ZERO).unwrap();
            let daemon = Daemon::new(DaemonConfig::default());
            let repo = TaskQueueRepo::new(db.conn());
            repo.enqueue(&dupesift_db::repo::NewTask {
                kind: daemon.config.kind.clone(),
                priority: 0,
                payload: None,
                enqueued_at: 0,
                size_bytes: 0,
            })
            .unwrap();
            writer.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
            let release = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                writer.conn().execute_batch("COMMIT").unwrap();
                writer
            });
            let task = retry_queue_write(&ShutdownToken::new(), "claim_test", || {
                repo.dequeue_next(&daemon.config.kind, 1)
            })
            .unwrap()
            .unwrap()
            .unwrap();
            let writer = release.join().unwrap();
            writer.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
            let release = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                writer.conn().execute_batch("COMMIT").unwrap();
            });
            let expected = match &result {
                Ok(()) => TaskState::Done,
                Err(Error::Busy(_) | Error::Cancelled) => TaskState::Pending,
                Err(_) => TaskState::Failed,
            };
            let outcome = daemon.finish_task(&db, &task, &result, 2, &ShutdownToken::new());
            release.join().unwrap();
            assert!(outcome.is_ok());
            let rows = repo.list_by_state(expected).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].attempts, i32::from(expected != TaskState::Pending));
        }
    }

    #[test]
    fn queue_contention_shutdown_leaves_task_recoverable_and_other_errors_escape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shutdown.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let writer = dupesift_db::open_file(&path).unwrap();
        db.conn().busy_timeout(Duration::ZERO).unwrap();
        let daemon = Daemon::new(DaemonConfig::default());
        let repo = TaskQueueRepo::new(db.conn());
        repo.enqueue(&dupesift_db::repo::NewTask {
            kind: daemon.config.kind.clone(),
            priority: 0,
            payload: None,
            enqueued_at: 0,
            size_bytes: 0,
        })
        .unwrap();
        let task = repo.dequeue_next(&daemon.config.kind, 1).unwrap().unwrap();
        writer.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
        let shutdown = ShutdownToken::new();
        let trigger = shutdown.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            trigger.trigger();
        });
        assert!(
            daemon
                .finish_task(&db, &task, &Ok(()), 2, &shutdown)
                .unwrap()
                .is_none()
        );
        thread.join().unwrap();
        assert_eq!(repo.list_by_state(TaskState::Running).unwrap().len(), 1);
        writer.conn().execute_batch("COMMIT").unwrap();
        assert_eq!(Daemon::recover(&db).unwrap(), 1);
        assert_eq!(repo.list_by_state(TaskState::Pending).unwrap().len(), 1);
        for error in [
            Error::Database("synthetic".into()),
            Error::Busy(dupesift_core::BusyKind::Other("file changed".into())),
        ] {
            let mut calls = 0;
            let mut error = Some(error);
            let result: Result<Option<()>> =
                retry_queue_write(&ShutdownToken::new(), "non_db_error", || {
                    calls += 1;
                    Err(error.take().unwrap())
                });
            assert!(result.is_err());
            assert_eq!(calls, 1);
        }
    }

    #[derive(Default)]
    struct SettingsBoundaryHandler {
        partial_clips: bool,
        learned_released: usize,
        learned_enabled: usize,
    }

    impl TaskHandler for SettingsBoundaryHandler {
        fn handle(&mut self, _task: &Task) -> Result<()> {
            Ok(())
        }

        fn set_partial_clips_live(&mut self, enabled: bool) {
            self.partial_clips = enabled;
        }

        fn release_learned_sessions(&mut self) {
            self.learned_released += 1;
        }

        fn enable_learned_sessions(&mut self) {
            self.learned_enabled += 1;
        }
    }

    #[test]
    fn runtime_settings_resume_while_matching_and_defer_matching_fields() {
        use std::sync::mpsc;
        struct BlockedMatcher(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl TaskHandler for BlockedMatcher {
            fn handle(&mut self, _: &Task) -> Result<()> {
                unreachable!()
            }
            fn after_burst_chunk(&mut self, _: usize, _: bool) -> Result<()> {
                self.0.send(()).unwrap();
                self.1.recv_timeout(Duration::from_secs(3)).unwrap();
                Ok(())
            }
        }
        for mixed in [false, true] {
            let mut db = dupesift_db::open_in_memory().unwrap();
            let control = Arc::new(ThrottleControl::default());
            let mut active = DaemonSettings::default();
            let old_best_copy = active.best_copy_mode;
            let mut handler = SettingsBoundaryHandler::default();
            let (started, start) = mpsc::channel();
            let (finish, end) = mpsc::channel();
            let mut matcher = matching_exec::MatchingExecutor::spawn(
                Box::new(BlockedMatcher(started, end)),
                Arc::clone(&control),
                ShutdownToken::new(),
            )
            .unwrap();
            matcher
                .submit(0, true, control.matching_settings())
                .unwrap();
            start.recv_timeout(Duration::from_secs(2)).unwrap();
            control.queue_settings(DaemonSettings {
                cpu_throttle: dupesift_ipc::CpuThrottle::Full,
                best_copy_mode: if mixed {
                    dupesift_ipc::BestCopyMode::MinSize
                } else {
                    old_best_copy
                },
                ..active.clone()
            });
            {
                apply_pending_runtime_settings(
                    &mut db,
                    &mut handler,
                    &control,
                    "scan",
                    0,
                    &mut active,
                );
            }
            let applied_before_finish = control.level() == dupesift_ipc::CpuThrottle::Full;
            let best_copy_during_match = active.best_copy_mode;
            let pending = control.settings_pending();
            let can_resume_indexing = !control.settings_require_boundary(&active);
            finish.send(()).unwrap();
            while matcher.is_busy() {
                matcher.collect().unwrap();
                std::thread::yield_now();
            }
            assert!(
                applied_before_finish,
                "성능 설정은 긴 매칭 종료 전에 적용한다"
            );
            assert_eq!(best_copy_during_match, old_best_copy);
            assert_eq!(pending, mixed);
            assert!(
                can_resume_indexing,
                "매칭 설정 대기만으로 새 claim을 막지 않는다"
            );
            apply_pending_runtime_settings(&mut db, &mut handler, &control, "scan", 0, &mut active);
            assert_eq!(
                active.best_copy_mode,
                if mixed {
                    dupesift_ipc::BestCopyMode::MinSize
                } else {
                    old_best_copy
                }
            );
            assert!(!control.settings_pending());
        }
    }

    #[test]
    fn shutdown_pause_and_settings_wake_the_same_coordinator_wait() {
        let control = Arc::new(ThrottleControl::default());
        let shutdown = ShutdownToken::new();
        *shutdown.inner.coordinator.lock().unwrap() = Some(Arc::clone(&control.coordinator_wake));
        for action in 0..3 {
            let (started, ready) = std::sync::mpsc::channel();
            let wake = Arc::clone(&control.coordinator_wake);
            let thread = std::thread::spawn(move || {
                started.send(()).unwrap();
                wake.wait(Duration::from_secs(60));
                started.send(()).unwrap();
            });
            ready.recv_timeout(Duration::from_secs(1)).unwrap();
            match action {
                0 => control.set_indexing_enabled(false),
                1 => {
                    control.queue_settings(DaemonSettings::default());
                }
                _ => shutdown.trigger(),
            }
            let signalled = ready.recv_timeout(Duration::from_secs(5));
            control.coordinator_wake.notify();
            thread.join().unwrap();
            signalled.expect("제어 이벤트가 coordinator 대기를 끝내야 한다");
        }
        assert!(shutdown.is_triggered());
        assert!(!control.indexing_enabled());
    }

    #[test]
    fn daemon_start_applies_persisted_gpu_settings_without_a_pending_change() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let settings = DaemonSettings {
            gpu_inference: true,
            hwaccel_decode: true,
            hwaccel_device: Some(
                if cfg!(windows) {
                    "2"
                } else {
                    "/dev/dri/renderD129"
                }
                .into(),
            ),
            ..DaemonSettings::default()
        };
        crate::settings::save(&db, &settings).unwrap();
        let daemon = Daemon::new(DaemonConfig::default());
        let shutdown = ShutdownToken::new();
        shutdown.trigger();
        daemon
            .run(
                &mut db,
                &mut SettingsBoundaryHandler::default(),
                &shutdown,
                || 0,
            )
            .unwrap();
        let args = dupesift_parser::fallback::hwaccel_input_args();
        let enabled = crate::thumbnails::hwaccel_enabled();
        dupesift_parser::fallback::set_hwaccel_device(None);
        crate::thumbnails::set_hwaccel_enabled(false);
        assert!(daemon.config.throttle_control.gpu_inference());
        assert!(enabled);
        if cfg!(any(windows, target_os = "linux"))
            && std::env::var_os("DUPESIFT_HWACCEL_DEVICE").is_none()
        {
            assert_eq!(args.unwrap().last(), settings.hwaccel_device.as_ref());
        }
    }

    #[test]
    fn pending_settings_do_not_change_live_state_until_task_boundary() {
        let mut db = dupesift_db::open_in_memory().expect("open db");
        let control = ThrottleControl::default();
        control.set_level(dupesift_ipc::CpuThrottle::Balanced);
        control.set_partial_clips(false);
        let mut active = DaemonSettings {
            cpu_throttle: dupesift_ipc::CpuThrottle::Balanced,
            learned_analysis_enabled: false,
            ..DaemonSettings::default()
        };
        let desired = DaemonSettings {
            cpu_throttle: dupesift_ipc::CpuThrottle::Full,
            idle_worker_count: Some(2),
            learned_analysis_enabled: true,
            hwaccel_decode: true,
            gpu_inference: false,
            ..active.clone()
        };
        control.queue_settings(desired.clone());
        crate::thumbnails::set_hwaccel_enabled(false);

        assert_eq!(control.level(), dupesift_ipc::CpuThrottle::Balanced);
        assert!(!control.precise_scan_enabled());

        let mut handler = SettingsBoundaryHandler::default();
        apply_pending_runtime_settings(&mut db, &mut handler, &control, "scan", 0, &mut active);

        assert_eq!(active, desired);
        assert_eq!(control.level(), dupesift_ipc::CpuThrottle::Full);
        assert_eq!(
            control.idle_workers_override(),
            crate::settings::clamp_idle_workers(Some(2))
        );
        assert!(control.partial_clips_enabled());
        assert!(control.precise_scan_enabled());
        assert!(handler.partial_clips);
        assert!(
            crate::thumbnails::hwaccel_enabled(),
            "옵션의 하드웨어 가속은 작업 경계에서 적용된다"
        );
        assert!(!control.settings_pending());
        assert_eq!(handler.learned_enabled, 1);
        assert_eq!(handler.learned_released, 0);
        assert!(control.take_learned_backfill_request());

        assert!(!control.gpu_inference());
        let mut inference = desired.clone();
        inference.gpu_inference = true;
        control.queue_settings(inference.clone());
        assert!(!control.gpu_inference());
        apply_pending_runtime_settings(&mut db, &mut handler, &control, "scan", 1, &mut active);
        assert!(control.gpu_inference());
        assert!(crate::thumbnails::hwaccel_enabled());
        inference.hwaccel_decode = false;
        control.queue_settings(inference);
        assert!(crate::thumbnails::hwaccel_enabled());
        apply_pending_runtime_settings(&mut db, &mut handler, &control, "scan", 2, &mut active);
        assert!(control.gpu_inference());
        assert!(!crate::thumbnails::hwaccel_enabled());
        assert_eq!(handler.learned_released, 0);
        assert!(!control.take_learned_backfill_request());

        // Turning learned OFF releases/disables sessions; turning it back ON re-enables them.
        let mut off = desired.clone();
        off.learned_analysis_enabled = false;
        control.queue_settings(off);
        apply_pending_runtime_settings(&mut db, &mut handler, &control, "scan", 1, &mut active);
        assert_eq!(handler.learned_released, 1);

        control.queue_settings(desired);
        apply_pending_runtime_settings(&mut db, &mut handler, &control, "scan", 2, &mut active);
        assert_eq!(handler.learned_enabled, 4);

        crate::thumbnails::set_hwaccel_enabled(false);
    }

    #[test]
    fn exact_only_setting_applies_analysis_requirements_at_the_boundary() {
        let mut db = dupesift_db::open_in_memory().expect("open db");
        let control = ThrottleControl::default();
        control.queue_analysis_requirements(AnalysisRequirements::new(true, false, false).unwrap());
        let mut handler = SettingsBoundaryHandler::default();
        assert!(
            apply_pending_analysis_requirements(&mut db, &mut handler, &control, true, "scan", 0)
                .unwrap()
        );
        assert!(control.take_analysis_backfill_request());
        let (_, exact, reencoded, partial) = dupesift_db::repo::AnalysisStateRepo::new(db.conn())
            .applied_requirements()
            .unwrap();
        assert_eq!((exact, reencoded, partial), (true, false, false));
        let requirements = control.analysis_requirements();
        assert!(
            !requirements.visual(),
            "완전 동일만이면 인덱싱용 영상 디코드를 하지 않는다"
        );
    }

    #[test]
    fn best_copy_mode_change_repicks_at_task_boundary_without_reindex() {
        use dupesift_core::types::NormalizedPath;
        use dupesift_db::repo::{DuplicateGroupsRepo, FilesRepo, NewFile, TrustLevel};
        use dupesift_ipc::BestCopyMode;

        let mut db = dupesift_db::open_in_memory().expect("open db");
        let files = FilesRepo::new(db.conn());
        let big = files
            .insert(&NewFile {
                path: NormalizedPath::new("/lib/big.mp4"),
                size_bytes: 100_000_000,
                ..NewFile::default()
            })
            .expect("insert big");
        let small = files
            .insert(&NewFile {
                path: NormalizedPath::new("/lib/small.mp4"),
                size_bytes: 10_000_000,
                ..NewFile::default()
            })
            .expect("insert small");
        let groups = DuplicateGroupsRepo::new(db.conn());
        let group = groups.create(TrustLevel::Exact, 0).expect("create group");
        groups.add_member(group, big).expect("add big");
        groups.add_member(group, small).expect("add small");
        groups.set_best(group, Some(big), 1).expect("seed best");

        let control = ThrottleControl::default();
        let mut active = DaemonSettings::default();
        let desired = DaemonSettings {
            best_copy_mode: BestCopyMode::MinSize,
            ..active.clone()
        };
        crate::settings::save(&db, &desired).expect("persist settings");
        control.queue_settings(desired.clone());

        assert_eq!(
            DuplicateGroupsRepo::new(db.conn())
                .list_all()
                .expect("groups")[0]
                .best_file_id,
            Some(big),
            "best copy must remain unchanged before the task boundary"
        );

        let mut handler = SettingsBoundaryHandler::default();
        apply_pending_runtime_settings(&mut db, &mut handler, &control, "scan", 2, &mut active);

        assert_eq!(active, desired);
        assert_eq!(
            DuplicateGroupsRepo::new(db.conn())
                .list_all()
                .expect("groups")[0]
                .best_file_id,
            Some(small),
            "MinSize must select the smaller file at the task boundary"
        );
    }

    /// A failed full re-pick keeps the old mode in force (for the next matching job too) and the
    /// change pending, so the next boundary retries and every group ends on the saved mode.
    #[test]
    fn failed_best_copy_repick_keeps_the_old_mode_and_retries() {
        use dupesift_core::types::NormalizedPath;
        use dupesift_db::repo::{DuplicateGroupsRepo, FilesRepo, NewFile, TrustLevel};
        use dupesift_ipc::BestCopyMode;

        let mut db = dupesift_db::open_in_memory().expect("open db");
        let files = FilesRepo::new(db.conn());
        let insert = |name: &str, size_bytes| {
            files
                .insert(&NewFile {
                    path: NormalizedPath::new(format!("/lib/{name}.mp4")),
                    size_bytes,
                    ..NewFile::default()
                })
                .expect("insert")
        };
        let big = insert("big", 100_000_000);
        let small = insert("small", 10_000_000);
        let groups = DuplicateGroupsRepo::new(db.conn());
        let group = groups.create(TrustLevel::Exact, 0).expect("create group");
        groups.add_member(group, big).expect("add big");
        groups.add_member(group, small).expect("add small");
        groups.set_best(group, Some(big), 1).expect("seed best");
        let best = |db: &dupesift_db::Database| {
            DuplicateGroupsRepo::new(db.conn())
                .list_all()
                .expect("groups")[0]
                .best_file_id
        };

        let control = ThrottleControl::default();
        let mut active = DaemonSettings::default();
        let old_mode = active.best_copy_mode;
        let desired = DaemonSettings {
            best_copy_mode: BestCopyMode::MinSize,
            ..active.clone()
        };
        crate::settings::save(&db, &desired).expect("persist settings");
        control.queue_settings(desired.clone());
        db.conn()
            .execute_batch(
                "CREATE TEMP TRIGGER fail_repick BEFORE UPDATE ON duplicate_groups \
                 BEGIN SELECT RAISE(ABORT, 'synthetic repick failure'); END;",
            )
            .expect("install failure");

        let mut handler = SettingsBoundaryHandler::default();
        apply_pending_runtime_settings(&mut db, &mut handler, &control, "scan", 2, &mut active);
        assert_eq!(
            active.best_copy_mode, old_mode,
            "failed re-pick keeps the old mode"
        );
        assert_eq!(control.matching_settings().best_copy_mode, old_mode);
        assert!(control.settings_pending(), "the change waits for a retry");
        assert_eq!(best(&db), Some(big));

        db.conn()
            .execute_batch("DROP TRIGGER fail_repick")
            .expect("remove failure");
        apply_pending_runtime_settings(&mut db, &mut handler, &control, "scan", 3, &mut active);
        assert_eq!(active, desired);
        assert_eq!(
            control.matching_settings().best_copy_mode,
            BestCopyMode::MinSize
        );
        assert!(!control.settings_pending());
        assert_eq!(
            best(&db),
            Some(small),
            "the retry re-picks with the saved mode"
        );
    }

    #[test]
    fn db_lock_backoff_is_short_not_the_locked_file_fallback() {
        assert_eq!(busy_backoff_secs(&BusyKind::DatabaseLocked), 2);
        assert_eq!(
            busy_backoff_secs(&BusyKind::Other("sqlite write contention".into())),
            30
        );
    }

    #[test]
    fn shutdown_token_starts_untriggered() {
        let token = ShutdownToken::new();
        assert!(!token.is_triggered());
    }

    #[test]
    fn shutdown_token_trigger_sets_flag() {
        let token = ShutdownToken::new();
        token.trigger();
        assert!(token.is_triggered());
    }

    #[test]
    fn shutdown_token_wait_timeout_returns_immediately_when_triggered() {
        let token = ShutdownToken::new();
        token.trigger();
        // 이미 켜진 토큰은 기다리지 않는다. 기다렸다면 60초가 걸리므로 넉넉한 상한도 부하에 흔들리지 않는다.
        let start = Instant::now();
        token.wait_timeout(Duration::from_secs(60));
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn shutdown_token_wait_timeout_returns_after_duration_when_not_triggered() {
        let token = ShutdownToken::new();
        let start = Instant::now();
        token.wait_timeout(Duration::from_millis(100));
        assert!(start.elapsed() >= Duration::from_millis(70));
    }

    #[test]
    fn foreground_drain_does_not_submit_on_start_or_resume_without_completion() {
        for initially_drained in [true, false] {
            let mut edge = ForegroundDrain::default();
            edge.observe(initially_drained);
            edge.observe(true);
            assert!(!edge.pending);
            edge.foreground_completed();
            edge.observe(true);
            assert!(edge.pending);
        }
    }

    #[test]
    fn foreground_drain_submits_once_and_retains_edge_while_matching() {
        let mut edge = super::ForegroundDrain::default();
        edge.foreground_completed();
        edge.observe(false);
        edge.observe(true);
        assert!(edge.pending);
        edge.observe(true);
        assert!(edge.pending);
        edge.submitted();
        edge.observe(true);
        assert!(!edge.pending);
        edge.foreground_completed();
        edge.observe(true);
        assert!(edge.pending);
    }

    #[test]
    fn foreground_drain_does_not_resubmit_for_backfill_jobs() {
        let mut edge = super::ForegroundDrain::default();
        edge.foreground_completed();
        edge.observe(false);
        edge.observe(true);
        let mut submissions = usize::from(edge.pending);
        edge.submitted();
        for _ in 0..8 {
            edge.observe(false);
            edge.observe(true);
            submissions += usize::from(edge.pending);
            edge.submitted();
        }
        assert_eq!(submissions, 1);
    }

    #[test]
    fn parallel_workers_follow_the_activity_aware_budget() {
        use crate::throttle::{Activity::UserActive, cpu_throttle_worker_budget};
        use dupesift_ipc::protocol::CpuThrottle;
        let spawn = super::should_spawn_parallel_workers;
        // Balanced while the user is active keeps the two workers its budget computes.
        assert!(spawn(cpu_throttle_worker_budget(
            CpuThrottle::Balanced,
            None,
            8,
            UserActive
        )));
        // Eco while active stays serial.
        assert!(!spawn(cpu_throttle_worker_budget(
            CpuThrottle::Eco,
            None,
            8,
            UserActive
        )));
        assert!(spawn(4));
        assert!(!spawn(1));
    }

    #[test]
    fn stuck_running_task_is_warned_once_until_it_finishes() {
        use dupesift_db::repo::NewTask;
        let db = dupesift_db::open_in_memory().expect("open db");
        let repo = TaskQueueRepo::new(db.conn());
        repo.enqueue(&NewTask {
            kind: "scan".to_owned(),
            priority: 0,
            payload: None,
            enqueued_at: 0,
            size_bytes: 0,
        })
        .expect("enqueue");
        let task = repo
            .dequeue_next("scan", 100)
            .expect("dequeue")
            .expect("task");
        let mut warned = std::collections::HashSet::new();

        assert!(warn_stuck_running_tasks(&db, 100 + 599, 600, &mut warned).is_empty());
        assert_eq!(
            warn_stuck_running_tasks(&db, 100 + 600, 600, &mut warned),
            vec![task.id]
        );
        assert!(warn_stuck_running_tasks(&db, 100 + 900, 600, &mut warned).is_empty());

        repo.mark_done(task.id, 1_000).expect("done");
        assert!(warn_stuck_running_tasks(&db, 2_000, 600, &mut warned).is_empty());
        assert!(warned.is_empty(), "finished tasks are forgotten");
    }

    /// 실행 루프 한 단계가 DB 잠김(`Error::Busy`)으로 실패해도 엔진이 멈추지 않고 다음 회차에 다시 한다.
    /// 예전에는 이 오류가 `run_throttled`를 끝내 엔진이 "오류 · 작업 중단"이 됐다(2026-10-15 Unraid 로그).
    #[test]
    fn count_busy_does_not_consume_rematch_request() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Handler {
            config: Option<ParallelWorkerConfig>,
            calls: usize,
            shutdown: ShutdownToken,
        }
        impl TaskHandler for Handler {
            fn handle(&mut self, _: &Task) -> Result<()> {
                Ok(())
            }
            fn as_parallel_worker(&self) -> Option<ParallelWorkerConfig> {
                self.config.clone()
            }
            fn after_burst_chunk(&mut self, _: usize, _: bool) -> Result<()> {
                self.calls += 1;
                self.shutdown.trigger();
                Ok(())
            }
        }
        for (parallel, paused, lock_at) in [
            (false, false, 0),
            (true, false, 2),
            (true, false, 3),
            (true, true, 2),
            (true, true, 3),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("busy.db");
            let mut db = dupesift_db::open_file(&path).unwrap();
            db.conn().busy_timeout(Duration::ZERO).unwrap();
            TaskQueueRepo::new(db.conn())
                .enqueue(&dupesift_db::repo::NewTask {
                    kind: "scan".into(),
                    priority: -100,
                    enqueued_at: 1000,
                    payload: None,
                    size_bytes: 0,
                })
                .unwrap();
            let indexing = IndexingHandler::new(
                dupesift_db::open_file(&path).unwrap(),
                dupesift_parser::fallback::FfmpegBinaries::new("missing".into(), "missing".into()),
                || 100,
            );
            let locker = Mutex::new(rusqlite::Connection::open(&path).unwrap());
            let calls = AtomicUsize::new(0);
            let shutdown = ShutdownToken::new();
            let mut handler = Handler {
                config: parallel.then(|| indexing.as_parallel_worker().unwrap()),
                calls: 0,
                shutdown: shutdown.clone(),
            };
            let config = DaemonConfig {
                poll_interval: Duration::from_millis(5),
                ..DaemonConfig::default()
            };
            config.throttle_control.set_indexing_enabled(!paused);
            config.throttle_control.request_rematch();
            let control = Arc::clone(&config.throttle_control);
            Daemon::new(config)
                .run(&mut db, &mut handler, &shutdown, || {
                    match calls.fetch_add(1, Ordering::Relaxed) {
                        n if n == lock_at => locker
                            .lock()
                            .unwrap()
                            .execute_batch(
                                "BEGIN IMMEDIATE; UPDATE task_queue SET priority=priority",
                            )
                            .unwrap(),
                        n if n == lock_at + 1 => {
                            locker.lock().unwrap().execute_batch("COMMIT").unwrap();
                            assert!(control.take_rematch_request(), "count Busy가 요청을 보존해야 한다: parallel={parallel}, paused={paused}, lock_at={lock_at}");
                            control.request_rematch();
                        }
                        n if n > 12 => shutdown.trigger(),
                        _ => {}
                    }
                    100
                })
                .unwrap();
            assert_eq!(handler.calls, 1, "parallel={parallel}, paused={paused}");
        }
    }

    #[test]
    fn transient_busy_in_a_loop_step_does_not_stop_the_engine() {
        struct BusyOnce {
            calls: usize,
            shutdown: ShutdownToken,
        }
        impl TaskHandler for BusyOnce {
            fn handle(&mut self, _task: &dupesift_db::repo::Task) -> dupesift_core::Result<()> {
                Ok(())
            }
            fn after_burst_chunk(&mut self, _processed: usize, _drained: bool) -> Result<()> {
                self.calls += 1;
                if self.calls == 1 {
                    return Err(Error::Busy(dupesift_core::BusyKind::DatabaseLocked));
                }
                self.shutdown.trigger();
                Ok(())
            }
        }

        let mut db = dupesift_db::open_in_memory().expect("open db");
        let daemon = Daemon::new(DaemonConfig {
            poll_interval: Duration::from_millis(5),
            ..DaemonConfig::default()
        });
        let shutdown = ShutdownToken::new();
        let mut handler = BusyOnce {
            calls: 0,
            shutdown: shutdown.clone(),
        };
        // 첫 회차의 재매칭이 잠김으로 실패하면, 다음 회차에 다시 요청해야 두 번째 호출이 생긴다.
        daemon.config.throttle_control.request_rematch();
        let control = Arc::clone(&daemon.config.throttle_control);
        let rerequest = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            control.request_rematch();
        });
        let result =
            daemon.run_throttled(&mut db, &mut handler, &shutdown, || 0, || Activity::Idle);
        rerequest.join().expect("rerequest thread");
        assert!(
            result.is_ok(),
            "busy must not stop the run loop: {result:?}"
        );
        assert_eq!(handler.calls, 2);
    }

    /// 초기화·산출물 정리가 작업 배리어를 닫는 순간 매칭 접수가 거부(`Stopping`)돼도 실행 루프는
    /// 끝나지 않고, 소비한 재매칭 요청은 배리어가 열린 뒤 한 번 처리된다. 예전에는 `Err(Cancelled)`로
    /// 루프가 끝나 서버 엔진이 `Failed`로 고정됐다. 닫는 시점을 회차 안 여러 위치로 옮겨 가며 확인한다.
    #[test]
    fn barrier_closing_at_matching_submit_keeps_the_loop_and_the_request() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Matching {
            calls: Arc<AtomicUsize>,
            shutdown: ShutdownToken,
        }
        impl TaskHandler for Matching {
            fn handle(&mut self, _: &Task) -> Result<()> {
                Ok(())
            }
            fn after_match_request(&mut self, _: usize, _: bool, _: bool) -> Result<()> {
                self.calls.fetch_add(1, Ordering::Relaxed);
                self.shutdown.trigger();
                Ok(())
            }
        }
        struct Handler {
            calls: Arc<AtomicUsize>,
            shutdown: ShutdownToken,
        }
        impl TaskHandler for Handler {
            fn handle(&mut self, _: &Task) -> Result<()> {
                Ok(())
            }
            fn matching_handler(&self) -> Result<Option<Box<dyn TaskHandler + Send>>> {
                Ok(Some(Box::new(Matching {
                    calls: Arc::clone(&self.calls),
                    shutdown: self.shutdown.clone(),
                })))
            }
        }
        for close_at in 0..12 {
            let mut db = dupesift_db::open_in_memory().expect("open db");
            let shutdown = ShutdownToken::new();
            let calls = Arc::new(AtomicUsize::new(0));
            let mut handler = Handler {
                calls: Arc::clone(&calls),
                shutdown: shutdown.clone(),
            };
            let config = DaemonConfig {
                poll_interval: Duration::from_millis(5),
                ..DaemonConfig::default()
            };
            config.throttle_control.set_indexing_enabled(false);
            config.throttle_control.request_rematch();
            let control = Arc::clone(&config.throttle_control);
            let reset = Mutex::new(None);
            let ticks = AtomicUsize::new(0);
            let result = Daemon::new(config).run_throttled(
                &mut db,
                &mut handler,
                &shutdown,
                || {
                    match ticks.fetch_add(1, Ordering::Relaxed) {
                        n if n == close_at => {
                            *reset.lock().unwrap() = control.work_barrier.begin_reset();
                        }
                        n if n == close_at + 4 => {
                            reset.lock().unwrap().take();
                        }
                        n if n > 400 => shutdown.trigger(),
                        _ => {}
                    }
                    100
                },
                || Activity::Idle,
            );
            assert!(
                result.is_ok(),
                "a closing barrier must not stop the run loop: close_at={close_at}, {result:?}"
            );
            assert_eq!(
                calls.load(Ordering::Relaxed),
                1,
                "the rematch request must survive the barrier: close_at={close_at}"
            );
        }
    }

    /// 일시정지 중 제거 폴더의 Remove 작업이 일시적 Busy로 실패하면 정리 표시를 유지해 다음 주기에 다시
    /// 한다. 예전에는 처리 건수가 0이라 표시가 바로 꺼져, 재개 전까지 지운 폴더의 파일이 남았다.
    #[test]
    fn paused_removed_folder_cleanup_retries_after_a_transient_failure() {
        use dupesift_core::types::NormalizedPath;
        struct BusyOnce {
            calls: usize,
            shutdown: ShutdownToken,
        }
        impl TaskHandler for BusyOnce {
            fn handle(&mut self, _: &Task) -> Result<()> {
                self.calls += 1;
                if self.calls == 1 {
                    return Err(Error::Busy(dupesift_core::BusyKind::DatabaseLocked));
                }
                self.shutdown.trigger();
                Ok(())
            }
        }
        let mut db = dupesift_db::open_in_memory().expect("open db");
        let config = DaemonConfig {
            poll_interval: Duration::from_millis(5),
            ..DaemonConfig::default()
        };
        crate::watcher::enqueue_changes(
            &mut db,
            &[ChangeTask {
                path: NormalizedPath::new("/library/removed/a.mp4"),
                change: ChangeKind::Remove,
                size_bytes: 0,
            }],
            &config.kind,
            0,
            100,
        )
        .expect("enqueue remove");
        config.throttle_control.set_indexing_enabled(false);
        config
            .throttle_control
            .mark_roots_removed(&[NormalizedPath::new("/library/removed")]);
        let shutdown = ShutdownToken::new();
        let mut handler = BusyOnce {
            calls: 0,
            shutdown: shutdown.clone(),
        };
        // 고치기 전에는 두 번째 시도가 오지 않으므로 제한 시간 뒤 멈춘다.
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let guard = {
            let shutdown = shutdown.clone();
            std::thread::spawn(move || {
                let _ = wait.recv_timeout(Duration::from_secs(3));
                shutdown.trigger();
            })
        };
        let result = Daemon::new(config).run_throttled(
            &mut db,
            &mut handler,
            &shutdown,
            || 100,
            || Activity::Idle,
        );
        drop(done);
        guard.join().expect("guard thread");
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(
            handler.calls, 2,
            "the Remove task must be retried while paused"
        );
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .list_by_state(TaskState::Pending)
                .expect("pending")
                .len(),
            0
        );
    }

    #[test]
    fn gate_159_mid_busy_count_accumulates_and_thresholds_once() {
        use dupesift_core::Error;
        use dupesift_db::repo::{NewTask, TaskQueueRepo};

        const BASE: i64 = 1_700_000_000;
        const STEP: i64 = 31;

        struct AlwaysBusy;
        impl TaskHandler for AlwaysBusy {
            fn handle(&mut self, _task: &dupesift_db::repo::Task) -> dupesift_core::Result<()> {
                Err(Error::Busy(dupesift_core::BusyKind::Other(
                    "synthetic-gate-busy".to_owned(),
                )))
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let db = dupesift_db::open_file(&dir.path().join("gate159.db")).expect("open db");
        let repo = TaskQueueRepo::new(db.conn());
        let task_id = repo
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: 0,
                payload: None,
                enqueued_at: BASE,
                size_bytes: 0,
            })
            .expect("enqueue");

        let daemon = Daemon::new(DaemonConfig {
            kind: "scan".to_owned(),
            poll_interval: Duration::from_millis(5),
            ..DaemonConfig::default()
        });
        let mut handler = AlwaysBusy;

        for step in 0..BUSY_LIVELOCK_THRESHOLD {
            let now = BASE + i64::from(step) * STEP;
            let res = daemon.step(&db, &mut handler, now).expect("step");
            assert!(res.is_none(), "busy step should return None");
            assert_eq!(
                daemon.busy_count_for(task_id),
                step + 1,
                "count should be {} after step {}",
                step + 1,
                step,
            );
        }

        let now_extra = BASE + i64::from(BUSY_LIVELOCK_THRESHOLD) * STEP;
        let res = daemon
            .step(&db, &mut handler, now_extra)
            .expect("extra step");
        assert!(res.is_none());
        assert_eq!(
            daemon.busy_count_for(task_id),
            BUSY_LIVELOCK_THRESHOLD + 1,
            "count should be threshold+1 after one extra step (no second WARN)",
        );
    }

    #[test]
    fn seq_read_gate_busy_takes_the_short_gate_backoff() {
        use dupesift_core::Error;
        use dupesift_db::repo::{NewTask, TaskQueueRepo};

        const BASE: i64 = 1_700_000_000;

        struct SeqReadBusy;
        impl TaskHandler for SeqReadBusy {
            fn handle(&mut self, _task: &dupesift_db::repo::Task) -> dupesift_core::Result<()> {
                Err(Error::Busy(BusyKind::SequentialReadGate))
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let db = dupesift_db::open_file(&dir.path().join("seqread-backoff.db")).expect("open db");
        let repo = TaskQueueRepo::new(db.conn());
        repo.enqueue(&NewTask {
            kind: "scan".to_owned(),
            priority: 0,
            payload: None,
            enqueued_at: BASE,
            size_bytes: 0,
        })
        .expect("enqueue");

        let daemon = Daemon::new(DaemonConfig {
            kind: "scan".to_owned(),
            poll_interval: Duration::from_millis(5),
            ..DaemonConfig::default()
        });
        let mut handler = SeqReadBusy;

        let res = daemon.step(&db, &mut handler, BASE).expect("busy step");
        assert!(res.is_none(), "busy step should return None");

        assert!(
            repo.dequeue_next("scan", BASE)
                .expect("dequeue at +0s")
                .is_none(),
            "must not be claimable immediately after a busy-requeue"
        );
        let claimed = repo.dequeue_next("scan", BASE + 1).expect("dequeue at +1s");
        assert!(
            claimed.is_some(),
            "seq-read gate Busy must requeue on the shortened 1s gate backoff \
, not the old 3s value or the 30s locked-file one",
        );
    }

    #[test]
    fn busy_backoff_secs_only_seq_read_reason_changed() {
        assert_eq!(
            busy_backoff_secs(&BusyKind::SequentialReadGate),
            1,
            "seq-read gate reason must use the shortened -1a-lite backoff"
        );
        assert_eq!(
            busy_backoff_secs(&BusyKind::PartialDecodeGate),
            3,
            "partial-decode gate backoff must be unchanged by -1a-lite"
        );
        assert_eq!(
            busy_backoff_secs(&BusyKind::BaseDecodeGate),
            3,
            "base-decode gate backoff must be unchanged by -1a-lite"
        );
        assert_eq!(
            busy_backoff_secs(&BusyKind::FileLocked("synthetic locked file".into())),
            30,
            "the unlisted (locked-file) fallback must be unchanged by -1a-lite"
        );
    }

    #[test]
    fn step_propagates_mark_done_failure_on_cancelled_removal_instead_of_swallowing_it() {
        use dupesift_core::Error;
        use dupesift_core::types::NormalizedPath;
        use dupesift_db::repo::{NewTask, Task, TaskQueueRepo};

        // 데코드 도중에 폴더가 삭제된 상황을 흉내낸다: dequeue 시점에는 아직
        // is_path_removed가 false라서 step_inner의 사전 스킵 분기를 타지 않고
        // handler.handle()까지 도달해야 하며, handle() 안에서 비로소 removed로
        // 표시하고 테이블을 지운 뒤 Cancelled를 반환해야 Cancelled 분기의
        // mark_done 실패 경로를 재현할 수 있다.
        struct CancelViaMidFlightRemoval<'a> {
            conn: &'a rusqlite::Connection,
            throttle_control: Arc<ThrottleControl>,
            removed_root: NormalizedPath,
        }

        impl TaskHandler for CancelViaMidFlightRemoval<'_> {
            fn handle(&mut self, _task: &Task) -> dupesift_core::Result<()> {
                self.throttle_control
                    .mark_roots_removed(std::slice::from_ref(&self.removed_root));
                self.conn
                    .execute("DROP TABLE task_queue", [])
                    .expect("drop task_queue to force a mark_done fault");
                Err(Error::Cancelled)
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let db =
            dupesift_db::open_file(&dir.path().join("cancel-removal-fault.db")).expect("open db");
        let repo = TaskQueueRepo::new(db.conn());

        let removed_root = NormalizedPath::new("C:/removed-root");
        let change = crate::watcher::ChangeTask {
            path: NormalizedPath::new("C:/removed-root/clip.mp4"),
            change: crate::watcher::ChangeKind::Upsert,
            size_bytes: 0,
        };
        repo.enqueue(&NewTask {
            kind: "scan".to_owned(),
            priority: 0,
            payload: Some(change.to_payload().expect("encode change")),
            enqueued_at: 1_700_000_000,
            size_bytes: 0,
        })
        .expect("enqueue upsert task");

        let throttle_control = Arc::new(ThrottleControl::default());
        let daemon = Daemon::new(DaemonConfig {
            kind: "scan".to_owned(),
            poll_interval: Duration::from_millis(5),
            throttle_control: Arc::clone(&throttle_control),
            ..DaemonConfig::default()
        });
        let mut handler = CancelViaMidFlightRemoval {
            conn: db.conn(),
            throttle_control,
            removed_root,
        };

        let res = daemon.step(&db, &mut handler, 1_700_000_100);
        assert!(
            res.is_err(),
            "mark_done failure on the cancelled+folder-removed path must propagate \
             as an error, not be silently swallowed and return Ok(None): {res:?}"
        );
    }

    struct ParallelOnlyHandler {
        config: ParallelWorkerConfig,
    }
    impl TaskHandler for ParallelOnlyHandler {
        fn handle(&mut self, _task: &dupesift_db::repo::Task) -> Result<()> {
            unreachable!("parallel-only test handler: sequential path never used")
        }
        fn as_parallel_worker(&self) -> Option<ParallelWorkerConfig> {
            Some(self.config.clone())
        }
        fn set_analysis_requirements(&mut self, requirements: AnalysisRequirements) {
            self.config.analysis_requirements = requirements;
            self.config.partial_clips_enabled = requirements.partial;
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn parallel_workers_survive_short_gate_contention_without_no_progress_exit() {
        use dupesift_db::repo::{
            FilesRepo, Fingerprint, FingerprintsRepo, NewFile, NewTask, TaskQueueRepo, TaskState,
        };
        use dupesift_parser::fallback::{DecodeConcurrency, FfmpegBinaries};
        use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
        use std::time::{Duration as StdDuration, Instant};

        let dir = tempfile::tempdir().expect("tempdir");
        let file_path = dir.path().join("contended.mp4");
        std::fs::write(&file_path, b"placeholder").expect("create file");

        let db_path = dir.path().join("no_progress_horizon.db");
        let task_id = {
            let setup_db = dupesift_db::open_file(&db_path).expect("open setup db");
            let repo = TaskQueueRepo::new(setup_db.conn());
            // 이미 인덱싱된 파일의 재확인 경로로 FFmpeg 없이 실제 DONE 전환을 검증한다.
            let metadata = std::fs::metadata(&file_path).expect("파일 메타데이터");
            let quick_hash =
                dupesift_fingerprint::quick_hash_file(&file_path, metadata.len(), || false, |_| {})
                    .expect("기존 표본 해시 계산");
            let file_id = FilesRepo::new(setup_db.conn())
                .insert(&NewFile {
                    path: dupesift_core::NormalizedPath::new(&file_path),
                    size_bytes: i64::try_from(metadata.len()).expect("파일 크기"),
                    mtime_ns: crate::indexing::mtime_nanos(&metadata),
                    quick_hash: Some(quick_hash),
                    quick_hash_version: Some(dupesift_fingerprint::QUICK_HASH_VERSION),
                    ..NewFile::default()
                })
                .expect("기존 파일 저장");
            let fps = FingerprintsRepo::new(setup_db.conn());
            fps.upsert(&Fingerprint {
                file_id,
                tier1_global: vec![1],
                tier2_temporal: None,
                format_version: 1,
                created_at: 1_700_000_000,
            })
            .expect("기존 지문 저장");
            fps.set_partial(file_id, &[1]).expect("기존 부분 지문 저장");
            let change = crate::watcher::ChangeTask {
                path: dupesift_core::NormalizedPath::new(&file_path),
                change: crate::watcher::ChangeKind::Upsert,
                size_bytes: 0,
            };
            repo.enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: 0,
                payload: Some(change.to_payload().expect("encode change")),
                enqueued_at: 1_700_000_000,
                size_bytes: 0,
            })
            .expect("enqueue upsert task")
        };

        let seq_gate = Arc::new(crate::indexing::BaseDecodeGate::new(1));
        let held_permit = seq_gate
            .try_acquire()
            .expect("acquire the only seq_read_gate permit");

        let config = ParallelWorkerConfig {
            db_path: db_path.clone(),
            bins: FfmpegBinaries::new(
                PathBuf::from("nonexistent-ffmpeg"),
                PathBuf::from("nonexistent-ffprobe"),
            ),
            budget: DEFAULT_DECODE_BUDGET,
            fallback_budget: DEFAULT_FALLBACK_DECODE_BUDGET,
            task_kind: "scan".to_owned(),
            now: unix_now,
            single_flight: Arc::new(crate::indexing::SingleFlight::default()),
            analysis_requirements: AnalysisRequirements::default(),
            partial_clips_enabled: false,
            decode_concurrency: Arc::new(DecodeConcurrency::new(4)),
            partial_gate: Arc::new(crate::indexing::PartialDecodeGate::new(1)),
            base_decode_gate: Arc::new(crate::indexing::BaseDecodeGate::new(4)),
            seq_read_gate: Arc::clone(&seq_gate),
            volume_read_gates: Arc::new(crate::indexing::VolumeReadGates::new(4)),
            thumbnails: None,
            learned_pool: Arc::new(crate::precise::infer_pool::LearnedInferencePool::default()),
        };

        let mut handler = ParallelOnlyHandler { config };

        let mut run_db = dupesift_db::open_file(&db_path).expect("open run db");
        let shutdown = ShutdownToken::new();
        let throttle_control = Arc::new(ThrottleControl::default());
        throttle_control.set_level(dupesift_ipc::CpuThrottle::Full);
        throttle_control.set_idle_workers(Some(8));
        let daemon = Daemon::new(DaemonConfig {
            kind: "scan".to_owned(),
            throttle_control,
            ..DaemonConfig::default()
        });

        let worker_shutdown = shutdown.clone();
        let poll_count = Arc::new(AtomicUsize::new(0));
        let activity_count = Arc::new(AtomicUsize::new(0));
        let worker_poll_count = Arc::clone(&poll_count);
        let worker_activity_count = Arc::clone(&activity_count);
        let worker_thread = std::thread::spawn(move || {
            daemon.run_throttled(
                &mut run_db,
                &mut handler,
                &worker_shutdown,
                || {
                    worker_poll_count.fetch_add(1, AtomicOrdering::Relaxed);
                    unix_now()
                },
                || {
                    worker_activity_count.fetch_add(1, AtomicOrdering::Relaxed);
                    Activity::UserActive
                },
            )
        });

        let observe_until = Instant::now() + StdDuration::from_secs(8);
        while Instant::now() < observe_until {
            std::thread::sleep(StdDuration::from_millis(200));
        }
        // 관측 실패 시에도 아래에서 permit과 워커를 정리한 뒤 단언한다.
        let observer_db = dupesift_db::open_file(&db_path);
        let blocked_task = observer_db
            .as_ref()
            .map(|db| TaskQueueRepo::new(db.conn()).get(task_id));
        let blocked_polls = poll_count.load(AtomicOrdering::Relaxed);
        let blocked_bursts = activity_count.load(AtomicOrdering::Relaxed);

        drop(held_permit);
        let complete_until = Instant::now() + StdDuration::from_secs(10);
        let mut completed_task = None;
        if let Ok(db) = &observer_db {
            while Instant::now() < complete_until {
                let result = TaskQueueRepo::new(db.conn()).get(task_id);
                let finished = !matches!(
                    &result,
                    Ok(Some(task)) if matches!(task.state, TaskState::Pending | TaskState::Running)
                );
                completed_task = Some(result);
                if finished {
                    break;
                }
                std::thread::sleep(StdDuration::from_millis(25));
            }
        }
        shutdown.trigger();
        let join_result = worker_thread.join();

        let blocked_task = blocked_task
            .expect("관측 DB 열기")
            .expect("대기 중 작업 조회")
            .expect("대기 중 작업 유지");
        assert_eq!(blocked_task.state, TaskState::Pending);
        assert_eq!(
            blocked_task.attempts, 0,
            "대기 중에는 작업을 점유하지 않는다"
        );
        assert!(blocked_task.started_at.is_none());
        assert_eq!(blocked_task.enqueued_at, 1_700_000_000);
        assert!(
            blocked_polls >= 3,
            "게이트 대기 중에도 워커가 작업 큐를 반복 확인해야 한다: {blocked_polls}"
        );
        assert!(
            blocked_bursts >= 3,
            "준비 작업이 없어도 조정 스레드는 활동 상태와 자원 예산을 계속 확인해야 한다"
        );
        let completed_task = completed_task
            .expect("해제 후 작업 관측")
            .expect("해제 후 작업 조회")
            .expect("작업 유지");
        assert_eq!(
            completed_task.state,
            TaskState::Done,
            "last_error={:?}",
            completed_task.last_error
        );
        assert_eq!(completed_task.attempts, 1, "해제 후 한 번만 실행해야 한다");
        let stats = join_result
            .expect("worker thread panicked")
            .expect("run_throttled returned an error");
        assert_eq!(stats.processed, 1);
        assert_eq!(stats.failed, 0);
    }
}

#[cfg(test)]
mod analysis_boundary_tests {
    use super::*;
    use std::sync::atomic::Ordering;
    struct Handler;
    impl TaskHandler for Handler {
        fn handle(&mut self, _task: &dupesift_db::repo::Task) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn partial_snapshot_waits_when_matching_starts_before_policy_boundary() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let control = ThrottleControl::default();
        control.queue_analysis_requirements(AnalysisRequirements::new(true, true, true).unwrap());
        // 런타임 스냅샷을 읽은 직후 매칭이 시작하는 경합을 재현한다.
        control.matching_active.store(true, Ordering::Release);
        assert!(
            !apply_pending_analysis_requirements(&mut db, &mut Handler, &control, true, "scan", 0)
                .unwrap()
        );
        assert!(!control.partial_clips_enabled());
        assert!(!control.analysis_requirements().partial);
        assert!(
            !dupesift_db::repo::AnalysisStateRepo::new(db.conn())
                .applied_requirements()
                .unwrap()
                .3
        );
        control.matching_active.store(false, Ordering::Release);
        assert!(
            apply_pending_analysis_requirements(&mut db, &mut Handler, &control, true, "scan", 0)
                .unwrap()
        );
        assert!(control.partial_clips_enabled());
        assert!(control.analysis_requirements().partial);
        assert!(
            dupesift_db::repo::AnalysisStateRepo::new(db.conn())
                .applied_requirements()
                .unwrap()
                .3
        );
    }

    #[test]
    fn analysis_backfill_failed_base_is_not_requeued_without_permanent_analysis_skip() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let id = dupesift_db::repo::FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: dupesift_core::types::NormalizedPath::new("/synthetic/retry-base.mp4"),
                size_bytes: 42,
                mtime_ns: 1,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            watcher::enqueue_analysis_backfill(&mut db, "scan", 1, AnalysisRequirements::default())
                .unwrap(),
            1
        );
        let task = TaskQueueRepo::new(db.conn())
            .dequeue_next("scan", 1)
            .unwrap()
            .unwrap();
        TaskQueueRepo::new(db.conn())
            .mark_failed(task.id, 1, "synthetic decode failure")
            .unwrap();
        // 일반 스캔처럼 같은 크기의 실패 기록이 있으면 다시 디코드하지 않는다. 미확보 사실은 그대로 남는다.
        assert_eq!(
            watcher::enqueue_analysis_backfill(&mut db, "scan", 1, AnalysisRequirements::default())
                .unwrap(),
            0
        );
        assert!(
            dupesift_db::repo::FingerprintsRepo::new(db.conn())
                .get(id)
                .unwrap()
                .is_none()
        );
        assert!(
            !dupesift_db::repo::AnalysisStateRepo::new(db.conn())
                .has_current_evidence(id)
                .unwrap()
        );
    }

    #[test]
    fn analysis_backfill_off_then_on_keeps_missing_evidence() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let path = dupesift_core::types::NormalizedPath::new("/synthetic/toggle.mp4");
        let id = dupesift_db::repo::FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path,
                size_bytes: 42,
                mtime_ns: 1,
                ..Default::default()
            })
            .unwrap();
        let control = ThrottleControl::default();
        let mut feeder = watcher::BackfillFeeder::default();
        for enabled in [true, false, true] {
            control.queue_analysis_requirements(
                AnalysisRequirements::new(true, enabled, false).unwrap(),
            );
            apply_pending_analysis_requirements(&mut db, &mut Handler, &control, true, "scan", 1)
                .unwrap();
            feeder
                .feed_due(
                    &mut db,
                    "scan",
                    1,
                    &control,
                    control.analysis_requirements(),
                    enabled,
                )
                .unwrap();
            // 처음 켤 때 한 번 넣는다. 끄면 전경 Upsert라 남지만(실행 시 해시만 확인) 다시 켜도 중복 등록하지 않는다.
            assert_eq!(
                TaskQueueRepo::new(db.conn())
                    .count_by_state(TaskState::Pending)
                    .unwrap(),
                1
            );
            assert!(
                dupesift_db::repo::FingerprintsRepo::new(db.conn())
                    .get(id)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[test]
    fn analysis_backfill_cancel_removal_and_retry_preserve_queue_contract() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let path = dupesift_core::types::NormalizedPath::new("C:/synthetic/backfill/clip.mp4");
        let id = dupesift_db::repo::FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: path.clone(),
                size_bytes: 42,
                mtime_ns: 1,
                ..Default::default()
            })
            .unwrap();
        let control = Arc::new(ThrottleControl::default());
        let daemon = Daemon::new(DaemonConfig {
            throttle_control: control.clone(),
            ..Default::default()
        });
        watcher::enqueue_analysis_backfill(&mut db, "scan", 1, AnalysisRequirements::default())
            .unwrap();
        for error in [
            Error::Busy(dupesift_core::BusyKind::Other(
                "synthetic contention".into(),
            )),
            Error::Cancelled,
        ] {
            let task = TaskQueueRepo::new(db.conn())
                .dequeue_next("scan", 100)
                .unwrap()
                .unwrap();
            daemon.finish_task_once(&db, &task, &Err(error), 1).unwrap();
            assert_eq!(
                watcher::enqueue_analysis_backfill(
                    &mut db,
                    "scan",
                    1,
                    AnalysisRequirements::default()
                )
                .unwrap(),
                0
            );
            assert_eq!(
                TaskQueueRepo::new(db.conn())
                    .count_by_state(TaskState::Pending)
                    .unwrap(),
                1
            );
        }
        control.mark_roots_removed(&[dupesift_core::types::NormalizedPath::new(
            "C:/synthetic/backfill",
        )]);
        dupesift_db::repo::FilesRepo::new(db.conn())
            .mark_deleted(id, 2)
            .unwrap();
        assert!(daemon.step(&db, &mut Handler, 100).unwrap().is_none());
        assert_eq!(
            watcher::enqueue_analysis_backfill(&mut db, "scan", 3, AnalysisRequirements::default())
                .unwrap(),
            0
        );
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_by_state(TaskState::Pending)
                .unwrap(),
            0
        );
    }

    #[test]
    fn analysis_backfill_restart_recovers_interrupted_enqueue() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("interrupted.db");
        {
            let db = dupesift_db::open_file(&path).unwrap();
            let id = dupesift_db::repo::FilesRepo::new(db.conn())
                .insert(&dupesift_db::repo::NewFile {
                    path: dupesift_core::types::NormalizedPath::new("/synthetic/interrupted.mp4"),
                    size_bytes: 42,
                    mtime_ns: 1,
                    ..Default::default()
                })
                .unwrap();
            dupesift_db::repo::AnalysisStateRepo::new(db.conn())
                .mark_hash_checked(id, 42, 1)
                .unwrap();
            // 요구만 commit하고 등록 전에 종료한 상태.
            dupesift_db::repo::AnalysisStateRepo::new(db.conn())
                .apply_requirements(1, true, true, false)
                .unwrap();
        }
        for restart in 0..2 {
            let mut db = dupesift_db::open_file(&path).unwrap();
            let control = Arc::new(ThrottleControl::default());
            let daemon = Daemon::new(DaemonConfig {
                throttle_control: Arc::clone(&control),
                ..Default::default()
            });
            let token = ShutdownToken::new();
            token.trigger();
            daemon
                .run_throttled(&mut db, &mut Handler, &token, || 10, || Activity::Idle)
                .unwrap();
            watcher::BackfillFeeder::default()
                .feed_due(
                    &mut db,
                    "scan",
                    10,
                    &control,
                    control.analysis_requirements(),
                    true,
                )
                .unwrap();
            let repo = TaskQueueRepo::new(db.conn());
            assert_eq!(repo.count_by_state(TaskState::Pending).unwrap(), 1);
            if restart == 0 {
                assert!(repo.dequeue_next("scan", 10).unwrap().is_some());
            }
        }
    }

    #[test]
    fn unchanged_restart_does_not_rebuild_progress() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        dupesift_db::repo::FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: dupesift_core::types::NormalizedPath::new("/synthetic/restart.mp4"),
                ..dupesift_db::repo::NewFile::default()
            })
            .unwrap();
        // Sync DB requirements to the always-on analysis kinds before simulating an unchanged restart.
        dupesift_db::repo::AnalysisStateRepo::new(db.conn())
            .apply_requirements(1, true, true, true)
            .unwrap();
        db.conn().execute_batch("CREATE TRIGGER reject_rebuild BEFORE DELETE ON progress_paths BEGIN SELECT RAISE(ABORT,'unexpected rebuild'); END; CREATE TRIGGER reject_requirement_write BEFORE UPDATE ON analysis_requirements BEGIN SELECT RAISE(ABORT,'unexpected requirements write'); END;").unwrap();
        let control = Arc::new(ThrottleControl::default());
        let daemon = Daemon::new(DaemonConfig {
            throttle_control: control.clone(),
            ..DaemonConfig::default()
        });
        let token = ShutdownToken::new();
        token.trigger();
        daemon
            .run_throttled(&mut db, &mut Handler, &token, || 0, || Activity::Idle)
            .unwrap();
        assert!(control.pending_analysis.lock().unwrap().is_none());
    }

    #[test]
    fn startup_busy_retries_analysis_boundary() {
        struct BusyHandler {
            path: std::path::PathBuf,
            token: ShutdownToken,
            applied: bool,
        }
        impl TaskHandler for BusyHandler {
            fn handle(&mut self, _: &dupesift_db::repo::Task) -> Result<()> {
                Ok(())
            }
            fn link_cancel_source(&mut self, _: Arc<ThrottleControl>) {
                let conn = rusqlite::Connection::open(&self.path).unwrap();
                conn.execute_batch("BEGIN IMMEDIATE").unwrap();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(100));
                    conn.execute_batch("ROLLBACK").unwrap();
                });
            }
            fn set_analysis_requirements(&mut self, _: AnalysisRequirements) {
                self.applied = true;
                self.token.trigger();
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("busy.db");
        let mut db = dupesift_db::open_file(&path).unwrap();
        db.conn().busy_timeout(Duration::ZERO).unwrap();
        let control = Arc::new(ThrottleControl::default());
        control.queue_analysis_requirements(AnalysisRequirements::new(true, false, false).unwrap());
        let daemon = Daemon::new(DaemonConfig {
            throttle_control: control.clone(),
            ..DaemonConfig::default()
        });
        let token = ShutdownToken::new();
        let guard_token = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            guard_token.trigger();
        });
        let mut handler = BusyHandler {
            path,
            token: token.clone(),
            applied: false,
        };
        daemon
            .run_throttled(&mut db, &mut handler, &token, || 0, || Activity::Idle)
            .unwrap();
        assert!(handler.applied);
        assert!(!control.analysis_requirements().visual());
        assert!(
            !dupesift_db::repo::AnalysisStateRepo::new(db.conn())
                .applied_requirements()
                .unwrap()
                .2
        );
    }

    #[test]
    fn restart_applies_saved_analysis_kinds_before_claim() {
        // v42부터 분석 정책은 저장된 설정이 소유한다. 적용 기록과 다르면(적용 전 중단) 사용자의 저장값을 따른다.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("restart.db");
        {
            let db = dupesift_db::open_file(&path).unwrap();
            dupesift_db::repo::AnalysisStateRepo::new(db.conn())
                .apply_requirements(1, true, false, false)
                .unwrap();
            crate::settings::save(
                &db,
                &DaemonSettings {
                    learned_analysis_enabled: true,
                    ..DaemonSettings::default()
                },
            )
            .unwrap();
        }
        let mut db = dupesift_db::open_file(&path).unwrap();
        let control = Arc::new(ThrottleControl::default());
        let daemon = Daemon::new(DaemonConfig {
            throttle_control: control.clone(),
            ..DaemonConfig::default()
        });
        let token = ShutdownToken::new();
        token.trigger();
        daemon
            .run_throttled(&mut db, &mut Handler, &token, || 0, || Activity::Idle)
            .unwrap();
        let (_, exact, reencoded, partial) = dupesift_db::repo::AnalysisStateRepo::new(db.conn())
            .applied_requirements()
            .unwrap();
        assert_eq!((exact, reencoded, partial), (true, true, true));
        assert!(control.precise_scan_enabled());
    }
    #[test]
    fn disable_similarity_waits_for_matching_snapshot() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let control = ThrottleControl::default();
        control.queue_analysis_requirements(AnalysisRequirements::new(true, false, false).unwrap());
        control.matching_active.store(true, Ordering::Release);
        assert!(
            !apply_pending_analysis_requirements(&mut db, &mut Handler, &control, true, "scan", 0)
                .unwrap()
        );
        assert!(control.analysis_requirements().visual());
        control.matching_active.store(false, Ordering::Release);
        assert!(
            apply_pending_analysis_requirements(&mut db, &mut Handler, &control, true, "scan", 0)
                .unwrap()
        );
        assert!(!control.analysis_requirements().visual());
    }
    #[test]
    fn analysis_boundary_failure_keeps_previous_active_policy() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let file = dupesift_db::repo::FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: dupesift_core::types::NormalizedPath::new("/synthetic/boundary.mp4"),
                ..dupesift_db::repo::NewFile::default()
            })
            .unwrap();
        let groups = dupesift_db::repo::DuplicateGroupsRepo::new(db.conn());
        let group = groups
            .create(dupesift_db::repo::TrustLevel::VeryLikely, 0)
            .unwrap();
        groups.add_member(group, file).unwrap();
        let control = ThrottleControl::default();
        control.queue_analysis_requirements(AnalysisRequirements::new(true, false, false).unwrap());
        // 요구 갱신과 그룹 정리 뒤 재구축을 실패시켜 전체 트랜잭션의 복원을 확인한다.
        db.conn().execute_batch("CREATE TRIGGER reject_analysis BEFORE DELETE ON progress_paths BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;").unwrap();
        assert!(
            apply_pending_analysis_requirements(&mut db, &mut Handler, &control, true, "scan", 0)
                .is_err()
        );
        assert!(control.analysis_requirements().visual());
        assert_eq!(
            dupesift_db::repo::AnalysisStateRepo::new(db.conn())
                .generation()
                .unwrap(),
            0
        );
        assert_eq!(
            dupesift_db::repo::DuplicateGroupsRepo::new(db.conn())
                .find_groups_containing(file)
                .unwrap()
                .len(),
            1
        );
        db.conn()
            .execute_batch("DROP TRIGGER reject_analysis")
            .unwrap();
        assert!(
            apply_pending_analysis_requirements(&mut db, &mut Handler, &control, true, "scan", 0)
                .unwrap()
        );
        assert!(!control.analysis_requirements().visual());
        assert!(
            dupesift_db::repo::DuplicateGroupsRepo::new(db.conn())
                .find_groups_containing(file)
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn disable_similarity_during_analysis_cannot_republish_after_boundary() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let control = ThrottleControl::default();
        control.queue_analysis_requirements(AnalysisRequirements::new(true, false, false).unwrap());
        assert!(
            !apply_pending_analysis_requirements(&mut db, &mut Handler, &control, false, "scan", 0)
                .unwrap()
        );
        assert!(control.analysis_requirements().visual());
        assert!(
            apply_pending_analysis_requirements(&mut db, &mut Handler, &control, true, "scan", 0)
                .unwrap()
        );
        assert_eq!(
            dupesift_db::repo::AnalysisStateRepo::new(db.conn())
                .generation()
                .unwrap(),
            control.analysis_requirements().generation
        );
        assert!(!control.analysis_requirements().visual());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn startup_with_learned_enabled_and_zero_tasks_requests_rematch_and_clears_precise_pass_due() {
        use dupesift_db::repo::{
            AnalysisStateRepo, FilesRepo, Fingerprint, FingerprintsRepo, LearnedEmbedding,
            LearnedEmbeddingsRepo, NewFile, SourceVersion, TaskQueueRepo,
        };
        use dupesift_fingerprint::format::{FORMAT_VERSION, encode_tier1_with_crops, encode_tier2};
        use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
        use dupesift_ipc::protocol::DaemonSettings;

        struct RematchCapture {
            config: Option<ParallelWorkerConfig>,
            control: Arc<ThrottleControl>,
            shutdown: ShutdownToken,
            calls: usize,
            saw_fully_drained: bool,
            saw_due_on_entry: bool,
        }

        impl TaskHandler for RematchCapture {
            fn handle(&mut self, _task: &dupesift_db::repo::Task) -> Result<()> {
                Ok(())
            }
            fn as_parallel_worker(&self) -> Option<ParallelWorkerConfig> {
                self.config.clone()
            }
            fn after_match_request(
                &mut self,
                _processed: usize,
                _foreground_drained: bool,
                fully_drained: bool,
            ) -> Result<()> {
                self.calls += 1;
                self.saw_fully_drained |= fully_drained;
                self.saw_due_on_entry |= self.control.is_precise_pass_due();
                if fully_drained {
                    self.control.set_precise_pass_due(false);
                }
                self.shutdown.trigger();
                Ok(())
            }
        }

        for parallel in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("already-indexed.db");
            let mut db = dupesift_db::open_file(&path).unwrap();

            let settings = DaemonSettings {
                learned_analysis_enabled: true,
                ..DaemonSettings::default()
            };
            crate::settings::save(&db, &settings).unwrap();

            let config = DaemonConfig {
                poll_interval: Duration::from_millis(5),
                ..DaemonConfig::default()
            };
            let model_id = config.throttle_control.precise_model_id();

            let file_id = FilesRepo::new(db.conn())
                .insert(&NewFile {
                    path: dupesift_core::types::NormalizedPath::new("/synthetic/already-done.mp4"),
                    size_bytes: 1_024,
                    mtime_ns: 0,
                    duration: Some(dupesift_core::VideoDuration::from_millis(5_000)),
                    ..NewFile::default()
                })
                .unwrap();
            let tier1 = dupesift_fingerprint::build_tier1(
                dupesift_core::VideoDuration::from_millis(5_000),
                dupesift_core::Codec::H264,
                &[],
                &[],
            );
            let tier2_bytes = encode_tier2(&Tier2Fingerprint {
                scenes: vec![SceneHash {
                    timestamp_ms: 0,
                    phash: 1,
                }],
            })
            .unwrap();
            let fps_repo = FingerprintsRepo::new(db.conn());
            fps_repo
                .upsert(&Fingerprint {
                    file_id,
                    tier1_global: encode_tier1_with_crops(&tier1, None).unwrap(),
                    tier2_temporal: Some(tier2_bytes.clone()),
                    format_version: u32::from(FORMAT_VERSION),
                    created_at: 100,
                })
                .unwrap();
            fps_repo.set_partial(file_id, &tier2_bytes).unwrap();
            let analysis_state = AnalysisStateRepo::new(db.conn());
            analysis_state
                .apply_requirements(1, true, true, true)
                .unwrap();
            analysis_state.mark_hash_checked(file_id, 1_024, 0).unwrap();
            assert!(
                LearnedEmbeddingsRepo::new(db.conn())
                    .store_done(
                        &LearnedEmbedding {
                            file_id,
                            model_id,
                            content_hash: None,
                            sample_count: 1,
                            dims: 512,
                            scale: 1.0 / 127.0,
                            blob: vec![0u8; 512],
                            reused: 0,
                            phashes: Some(vec![0u64; 1]),
                        },
                        SourceVersion {
                            size_bytes: 1_024,
                            mtime_ns: 0,
                        },
                        100,
                    )
                    .unwrap()
            );

            let indexing = IndexingHandler::new(
                dupesift_db::open_file(&path).unwrap(),
                dupesift_parser::fallback::FfmpegBinaries::new("missing".into(), "missing".into()),
                || 100,
            );
            let shutdown = ShutdownToken::new();
            let control = Arc::clone(&config.throttle_control);
            let mut handler = RematchCapture {
                config: parallel.then(|| indexing.as_parallel_worker().unwrap()),
                control: Arc::clone(&control),
                shutdown: shutdown.clone(),
                calls: 0,
                saw_fully_drained: false,
                saw_due_on_entry: false,
            };

            let wd_shutdown = shutdown.clone();
            // The handler triggers shutdown after its rematch call; this only stops a hung run.
            // A 400 ms deadline cut slow machines off before the call (flaky), so wait long but
            // return as soon as the handler's shutdown fires.
            let wd = std::thread::spawn(move || {
                wd_shutdown.wait_timeout(Duration::from_secs(30));
                wd_shutdown.trigger();
            });

            Daemon::new(config)
                .run(&mut db, &mut handler, &shutdown, || 100)
                .unwrap();
            wd.join().unwrap();

            assert_eq!(
                TaskQueueRepo::new(db.conn())
                    .count_pending_by_kind("scan")
                    .unwrap(),
                0,
                "already-indexed DB should queue 0 backfill tasks (parallel={parallel})"
            );
            assert_eq!(
                handler.calls, 1,
                "startup with learned_analysis_enabled=true must trigger rematch/post-stage when 0 file tasks are queued (parallel={parallel})"
            );
            assert!(
                handler.saw_fully_drained && handler.saw_due_on_entry,
                "post-stage must see fully_drained=true and precise_pass_due=true (parallel={parallel})"
            );
            assert!(
                !control.is_precise_pass_due(),
                "precise_pass_due must clear to false so precise_phase returns Idle (parallel={parallel})"
            );
        }
    }
}
