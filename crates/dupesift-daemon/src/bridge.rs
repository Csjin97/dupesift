//! 데몬 IPC 요청 처리 및 데이터 변환.
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use dupesift_core::Result;
use dupesift_core::types::{FileId, NormalizedPath, VideoDuration};
use dupesift_db::Database;
use dupesift_db::repo::{
    BatchFileRole, DeleteBatchMode, DeleteJournalRepo, DuplicateGroupsRepo, FileRecord, FilesRepo,
    FingerprintsRepo, MissingHoldsRepo, PartialMihRepo, RegroupQueueRepo, ResetRepo,
    ReviewDecision as DbReviewDecision, ReviewDecisionsRepo, ScanStateRepo, SimilarityEdgesRepo,
    SystemMetadataRepo, TaskQueueRepo, TaskState, TrustLevel as DbTrust,
};
use dupesift_fingerprint::format::decode_tier2;
use dupesift_ipc::protocol::{ReviewDecision, ReviewPairDecision, ReviewStatus};

/// 판단 한 번에 받는 파일 수 상한. 모든 쌍(n²/2)을 저장하므로 묶음 크기보다 넉넉한 값으로 막는다.
const MAX_REVIEW_FILES: usize = 256;
const MAX_BULK_REVIEW_GROUPS: usize = 500;

use dupesift_ipc::{
    Action, ActionResult, ClipOverlap, ClusterMemberDetail, ClusterStats, ClusterSummary,
    CrossGroupConflict, DaemonSettings, DeleteRequest, DeleteResult, FailedTask, FileDetail,
    FolderStat, GroupRole, IpcError, IpcErrorKind, MissingHold, MissingHoldAction, ParamMap,
    ProgressSnapshot, Redownload, Reply, Request, RequestHandler, Response, TrustLevel as IpcTrust,
    UndoResult,
};
use dupesift_matcher::cluster::Cluster;
use dupesift_matcher::partial::{is_intro_outro, plan_partial_clips};
use dupesift_matcher::ranking::{assign_best_copies_for_changes, assign_best_copies_for_groups};

use crate::delete::{DeleteMode, DeleteReject, FileRemover, plan_deletion};

const SNAPSHOT_EVERY_BATCHES: i64 = 10;
// UI의 가장 짧은 갱신 주기(자동 800ms, 사용자 지정 1s)보다 짧게 둬
// 연속 폴링이 동일한 DB 통계를 받지 않도록 하고 동시 요청만 합친다.
const PROGRESS_CACHE_TTL: std::time::Duration = std::time::Duration::from_millis(500);

const AUTOSTART_NAME: &str = "dupesift";

pub(super) fn cluster_crosses_roots(paths: &[String], roots: &[String]) -> bool {
    let mut owner: Option<String> = None;
    for path in paths {
        let current = roots
            .iter()
            .filter(|root| path_under_root(path, root))
            .max_by_key(|root| root.len())
            .map(|root| NormalizedPath::from_storage(root.clone()).compare_key());
        let Some(current) = current else { return true };
        if owner.as_ref().is_some_and(|first| first != &current) {
            return true;
        }
        owner = Some(current);
    }
    false
}

use crate::thumbnails::ThumbnailProvider;
use crate::watcher::{ChangeKind, ChangeTask};
use crate::{ShutdownToken, unix_now};

pub(crate) mod delete;
pub(crate) use delete::reconcile_pending_deletes;
pub(crate) use delete::remove_deleted_from_groups;
mod library_view;
mod precise_counts;
mod relocation;
mod run_control;
use library_view::{LibraryPublisher, LibrarySettings, LibraryViewSnapshot, PublishedView};
pub use relocation::{RelocateRefusal, RelocateResult};

/// 읽기 전용 IPC 요청(`ClusterSummaries`·HTTP 썸네일 등)이 쓰기 경로와
/// 같은 뮤텍스에 줄서지 않도록 별도로 여는 커넥션 풀. WAL 모드에서 리더는 서로
/// 블로킹하지 않으므로, 이 풀의 커넥션들은 라이터(`DaemonRequestHandler::db`)와
/// 완전히 독립적으로 동시에 조회를 처리할 수 있다.
pub struct ReadPool {
    conns: Vec<Mutex<Database>>,
    // The publisher scans all memberships in one WAL snapshot. Never lease this
    // connection to an RPC, even while the publisher is idle.
    snapshot_conn: Mutex<Database>,
    version_conn: Mutex<Database>,
    next: AtomicUsize,
}

impl ReadPool {
    const SIZE: usize = 4;

    pub fn open(path: &std::path::Path) -> Result<Self> {
        let mut conns = Vec::with_capacity(Self::SIZE);
        for _ in 0..Self::SIZE {
            conns.push(Mutex::new(dupesift_db::open_runtime(
                path,
                dupesift_db::ConnectionRole::Query,
            )?));
        }
        Ok(Self {
            conns,
            snapshot_conn: Mutex::new(dupesift_db::open_runtime(
                path,
                dupesift_db::ConnectionRole::Query,
            )?),
            version_conn: Mutex::new(dupesift_db::open_runtime(
                path,
                dupesift_db::ConnectionRole::VersionProbe,
            )?),
            next: AtomicUsize::new(0),
        })
    }

    fn data_version(&self) -> Result<i64> {
        let db = self
            .version_conn
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        db.data_version()
    }

    fn with<T>(&self, f: impl FnOnce(&Database) -> Result<T>) -> Result<T> {
        let idx = self.next.fetch_add(1, Ordering::Relaxed) % self.conns.len();
        Self::read(&self.conns[idx], "read_pool", f)
    }

    fn with_snapshot<T>(&self, f: impl FnOnce(&Database) -> Result<T>) -> Result<T> {
        Self::read(&self.snapshot_conn, "library_snapshot", f)
    }

    fn read<T>(
        conn: &Mutex<Database>,
        lane: &'static str,
        f: impl FnOnce(&Database) -> Result<T>,
    ) -> Result<T> {
        let wait_started = std::time::Instant::now();
        let db = conn.lock().unwrap_or_else(PoisonError::into_inner);
        let wait_ms = duration_ms(wait_started.elapsed());
        let hold_started = std::time::Instant::now();
        let operation = std::any::type_name_of_val(&f);
        let result = db.read_transaction(f);
        let hold_ms = duration_ms(hold_started.elapsed());
        drop(db);
        if wait_ms >= SLOW_CALL_THRESHOLD_MS || hold_ms >= SLOW_CALL_THRESHOLD_MS {
            tracing::info!(lane, operation, wait_ms, hold_ms, "db lock wait/hold");
        } else {
            tracing::trace!(lane, operation, wait_ms, hold_ms, "db lock wait/hold");
        }
        result
    }
}

#[cfg(test)]
type EvidenceReadHook = Arc<dyn Fn(&std::sync::atomic::AtomicBool) + Send + Sync>;

pub struct DaemonRequestHandler {
    #[cfg(test)]
    evidence_after_read: Mutex<Option<EvidenceReadHook>>,
    settings_write: Arc<tokio::sync::Mutex<()>>,
    #[cfg(test)]
    settings_after_save: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Runs where `resolve_missing_hold` lists the held directory (a stalled NAS listing).
    #[cfg(test)]
    missing_hold_listing: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    artifact_cleanup: Mutex<crate::operation_artifacts::CleanupManager>,
    /// Serializes delete-journal mutations (delete, link replacement, undo). Undo checks the newest
    /// batch and then moves files and finishes the journal; a concurrent undo or delete in between
    /// could restore one batch twice or let a stale undo clear a newer delete's DB state.
    journal_ops: Mutex<Option<KeepUndo>>,
    library_publisher: Option<LibraryPublisher>,
    library_view: PublishedView,
    db: Arc<Mutex<Database>>,
    read_pool: Option<Arc<ReadPool>>,
    shutdown: ShutdownToken,
    task_kind: String,
    remover: Arc<dyn FileRemover>,
    throttle_control: Arc<crate::throttle::ThrottleControl>,
    thumbnails: Option<Arc<ThumbnailProvider>>,
    backup_dir: Option<std::path::PathBuf>,
    snapshots: Arc<delete::BackgroundSnapshot>,
    metrics: crate::metrics::MetricsCollector,
    throughput: crate::metrics::ThroughputTracker,
    autostart_command: Option<String>,
    scan_executor: Option<crate::scan_exec::ScanExecutor>,
    run_controller: Option<Arc<crate::run_controller::RunController>>,
    log_control: Option<Arc<crate::logctl::LogControl>>,
    /// Folder settings are refreshed only when a persisted settings generation changes.
    library_settings: Mutex<Option<Arc<LibrarySettings>>>,
    progress_cache: ProgressCache,
    root_progress_cache: Mutex<Option<RootProgressCache>>,
    precise_counts: precise_counts::PreciseCountsCache,
}

/// Short-lived progress snapshot cache. Computation (`compute`, held for the whole DB read so
/// concurrent polls share one result) is separate from the slot lock, so invalidation never waits
/// for DB I/O. A computation that started before an invalidation does not store its result.
#[derive(Default)]
struct ProgressCache {
    compute: Mutex<()>,
    slot: Mutex<ProgressCacheSlot>,
}

#[derive(Default)]
struct ProgressCacheSlot {
    generation: u64,
    entry: Option<(Instant, i64, ProgressSnapshot)>,
}

impl ProgressCache {
    fn slot(&self) -> std::sync::MutexGuard<'_, ProgressCacheSlot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The cached snapshot if it is for `data_version` and younger than the TTL.
    fn fresh(&self, data_version: Option<i64>) -> Option<ProgressSnapshot> {
        self.slot()
            .entry
            .as_ref()
            .and_then(|(cached_at, cached_version, snapshot)| {
                (Some(*cached_version) == data_version && cached_at.elapsed() < PROGRESS_CACHE_TTL)
                    .then(|| snapshot.clone())
            })
    }

    /// Generation to pass to [`Self::store`]; read before computing.
    fn generation(&self) -> u64 {
        self.slot().generation
    }

    fn store(&self, generation: u64, data_version: i64, snapshot: ProgressSnapshot) {
        let mut slot = self.slot();
        if slot.generation == generation {
            slot.entry = Some((Instant::now(), data_version, snapshot));
        }
    }

    fn invalidate(&self) {
        let mut slot = self.slot();
        slot.generation = slot.generation.wrapping_add(1);
        slot.entry = None;
    }
}

struct RootProgressCache {
    settings_generation: u64,
    roots: Vec<String>,
    revision: Option<i64>,
    totals: Vec<dupesift_ipc::RootProgress>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThumbnailBinaryOutcome {
    Ok { bytes: Vec<u8>, etag: String },
    NotModified,
    NotFound,
}

impl DaemonRequestHandler {
    fn artifact_now_ms() -> u64 {
        u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
        )
        .unwrap_or(u64::MAX)
    }

    fn operation_artifacts_reply(&self, ids: Option<&[String]>) -> Reply {
        // Only the evidence read needs the database. Listing and preview hash whole backup files, so
        // they run after the lock is released instead of blocking every other request.
        let result = self
            .with_db(|db| {
                let path = db.path().map(std::path::Path::to_path_buf).ok_or_else(|| {
                    dupesift_core::Error::Unsupported(
                        "artifact cleanup requires a file database".into(),
                    )
                })?;
                Ok((path, crate::operation_artifacts::CurrentEvidence::read(db)?))
            })
            .and_then(|(path, current)| {
                let mut manager = self
                    .artifact_cleanup
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                match ids {
                    Some(ids) => manager
                        .preview(&path, &current, ids, Self::artifact_now_ms())
                        .map(Response::OperationArtifactPreview),
                    None => manager
                        .list(&path, &current)
                        .map(Response::OperationArtifactList),
                }
            });
        match result {
            Ok(response) => Reply::single(response),
            Err(error) => internal(&error),
        }
    }

    fn cleanup_operation_artifacts(&self, token: &str, confirmed: bool) -> Reply {
        let result = (|| {
            let reset = self.throttle_control.work_barrier.begin_reset().ok_or(
                dupesift_core::Error::Busy(dupesift_core::BusyKind::ExclusiveOperation),
            )?;
            let scan_reset = self
                .scan_executor
                .as_ref()
                .map(|executor| {
                    executor
                        .work_barrier
                        .begin_reset()
                        .ok_or(dupesift_core::Error::Busy(
                            dupesift_core::BusyKind::ScanOperation,
                        ))
                })
                .transpose()?;
            let timeout = std::time::Duration::from_secs(10);
            let started = Instant::now();
            if !reset.wait_drained(timeout)
                || scan_reset.as_ref().is_some_and(|scan| {
                    !scan.wait_drained(timeout.saturating_sub(started.elapsed()))
                })
            {
                return Err(dupesift_core::Error::Busy(
                    dupesift_core::BusyKind::ArtifactCleanupTimeout,
                ));
            }
            if self.shutdown.is_triggered() {
                return Err(dupesift_core::Error::Busy(
                    dupesift_core::BusyKind::ShuttingDown,
                ));
            }
            // Unlike list/preview, deletion keeps the DB lock: the evidence it checks (current
            // backup and pins) must not change between the read and the delete.
            self.with_db(|db| {
                let path = db.path().ok_or_else(|| {
                    dupesift_core::Error::Unsupported(
                        "artifact cleanup requires a file database".into(),
                    )
                })?;
                let current = crate::operation_artifacts::CurrentEvidence::read(db)?;
                self.artifact_cleanup
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .execute(path, &current, token, confirmed, Self::artifact_now_ms())
            })
        })();
        match result {
            Ok(result) => Reply::single(Response::OperationArtifactCleanup(result)),
            Err(error) => internal(&error),
        }
    }

    #[must_use]
    pub fn new(
        db: Arc<Mutex<Database>>,
        shutdown: ShutdownToken,
        task_kind: String,
        remover: Arc<dyn FileRemover>,
    ) -> Self {
        Self {
            settings_write: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(test)]
            evidence_after_read: Mutex::new(None),
            #[cfg(test)]
            settings_after_save: Mutex::new(None),
            #[cfg(test)]
            missing_hold_listing: Mutex::new(None),
            artifact_cleanup: Mutex::new(crate::operation_artifacts::CleanupManager::default()),
            journal_ops: Mutex::new(None),
            library_publisher: None,
            library_view: PublishedView::default(),
            db,
            read_pool: None,
            shutdown,
            task_kind,
            remover,
            throttle_control: Arc::new(crate::throttle::ThrottleControl::default()),
            thumbnails: None,
            backup_dir: None,
            snapshots: Arc::default(),
            metrics: crate::metrics::MetricsCollector::new(),
            throughput: crate::metrics::ThroughputTracker::new(),
            autostart_command: None,
            scan_executor: None,
            run_controller: None,
            log_control: None,
            library_settings: Mutex::new(None),
            progress_cache: ProgressCache::default(),
            root_progress_cache: Mutex::new(None),
            precise_counts: precise_counts::PreciseCountsCache::default(),
        }
    }

    #[must_use]
    pub fn with_read_pool(mut self, pool: Arc<ReadPool>) -> Self {
        match LibraryPublisher::spawn(&pool, &self.library_view) {
            Ok(publisher) => {
                if let Some(thread) = publisher.thread() {
                    self.throttle_control.coordinator_wake.set_follower(thread);
                }
                self.library_publisher = Some(publisher);
            }
            Err(error) => tracing::error!(%error, "library view publisher could not start"),
        }
        self.read_pool = Some(pool);
        self
    }

    fn published_library_view(&self) -> Result<Arc<LibraryViewSnapshot>> {
        self.library_view.get()
    }

    fn publish_after_action(&self) {
        let Some(publisher) = &self.library_publisher else {
            return;
        };
        let Ok(revision) =
            self.with_read_db(|db| SystemMetadataRepo::new(db.conn()).groups_revision())
        else {
            return;
        };
        publisher.wake();
        self.library_view.wait_for_revision(
            revision,
            std::time::Duration::from_secs(5),
            &self.shutdown,
        );
    }

    #[must_use]
    pub fn with_autostart_command(mut self, command: impl Into<String>) -> Self {
        self.autostart_command = Some(command.into());
        self
    }

    #[must_use]
    pub fn with_backup_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.backup_dir = Some(dir);
        self
    }

    /// Minimum time between post-delete snapshot starts (default five minutes).
    #[must_use]
    pub fn with_snapshot_min_interval(mut self, interval: std::time::Duration) -> Self {
        self.snapshots = Arc::new(delete::BackgroundSnapshot::with_min_interval(interval));
        self
    }

    #[must_use]
    pub fn with_thumbnails(mut self, provider: Arc<ThumbnailProvider>) -> Self {
        self.thumbnails = Some(provider);
        self
    }

    #[must_use]
    pub fn with_throttle_control(mut self, control: Arc<crate::throttle::ThrottleControl>) -> Self {
        self.throttle_control = control;
        self
    }

    #[must_use]
    pub fn with_scan_executor(mut self, executor: crate::scan_exec::ScanExecutor) -> Self {
        self.scan_executor = Some(executor);
        self
    }

    #[must_use]
    pub fn with_run_controller(
        mut self,
        controller: Arc<crate::run_controller::RunController>,
    ) -> Self {
        self.run_controller = Some(controller);
        self
    }

    #[must_use]
    pub fn with_log_control(mut self, control: Arc<crate::logctl::LogControl>) -> Self {
        self.log_control = Some(control);
        self
    }

    /// 읽기 전용 요청 처리에 쓴다. 풀이 붙어 있으면(운영 환경) 라이터와 무관한
    /// 별도 커넥션에서 동시에 실행되고, 없으면(인메모리 테스트 DB 등 파일 경로가
    /// 없는 경우) 기존처럼 `with_db`로 폴백한다.
    fn with_read_db<T>(&self, f: impl FnOnce(&Database) -> Result<T>) -> Result<T> {
        match &self.read_pool {
            Some(pool) => pool.with(f),
            None => self.with_db(f),
        }
    }

    fn with_db<T>(&self, f: impl FnOnce(&Database) -> Result<T>) -> Result<T> {
        let wait_started = std::time::Instant::now();
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        let wait_ms = duration_ms(wait_started.elapsed());
        let hold_started = std::time::Instant::now();
        let result = f(&db);
        record_db_access("writer", wait_ms, duration_ms(hold_started.elapsed()));
        result
    }

    fn with_db_mut<T>(&self, f: impl FnOnce(&mut Database) -> Result<T>) -> Result<T> {
        let wait_started = std::time::Instant::now();
        let mut db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        let wait_ms = duration_ms(wait_started.elapsed());
        let hold_started = std::time::Instant::now();
        let result = f(&mut db);
        record_db_access("writer", wait_ms, duration_ms(hold_started.elapsed()));
        if result.is_ok() {
            self.throttle_control.coordinator_wake.notify();
        }
        result
    }

    fn invalidate_progress_cache(&self) {
        self.progress_cache.invalidate();
    }

    fn db_data_version(&self) -> Option<i64> {
        if let Some(pool) = &self.read_pool {
            return pool.data_version().ok();
        }
        let db = self.db.lock().unwrap_or_else(PoisonError::into_inner);
        db.data_version().ok()
    }

    #[must_use]
    /// The scan executor failure, as
    /// `"<executor>: <error>"`. The run loop's own failure is reported by the engine state.
    pub fn executor_failure(&self) -> Option<String> {
        let failed = |name: &str, status: crate::ExecutorStatus| {
            status.is_failed().then(|| {
                format!(
                    "{name}: {}",
                    status.last_error.unwrap_or_else(|| "failed".into())
                )
            })
        };
        self.scan_executor
            .as_ref()
            .and_then(|e| failed("scan", e.status()))
    }

    #[must_use]
    pub fn matching_active(&self) -> bool {
        self.throttle_control
            .matching_active
            .load(Ordering::Acquire)
    }

    fn root_progress(
        &self,
        db: &Database,
        failed_paths: &[String],
    ) -> Result<Vec<dupesift_ipc::RootProgress>> {
        let generation = self.throttle_control.settings_generation();
        let mut cache = self
            .root_progress_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if cache
            .as_ref()
            .is_none_or(|cached| cached.settings_generation != generation)
        {
            let roots = crate::bridge::library_view::load_folder_settings(db)?.1;
            let cached = cache.get_or_insert_with(|| RootProgressCache {
                settings_generation: generation,
                roots: Vec::new(),
                revision: None,
                totals: Vec::new(),
            });
            cached.settings_generation = generation;
            if cached.roots != roots {
                cached.roots = roots;
                cached.revision = None;
            }
        }
        let cached = cache.as_mut().expect("root settings initialized above");
        let repo = dupesift_db::repo::ProgressRepo::new(db.conn());
        let revision = repo.revision()?;
        if cached.revision != Some(revision) {
            cached.totals = repo
                .roots(&cached.roots, failed_paths)?
                .into_iter()
                .map(|root| dupesift_ipc::RootProgress {
                    root: root.root,
                    pending: root.pending,
                    done: root.done,
                    failed: root.failed,
                })
                .collect();
            cached.revision = Some(revision);
        }
        Ok(cached.totals.clone())
    }

    #[allow(clippy::too_many_lines)]
    fn progress(&self) -> Reply {
        let process_metrics = self.metrics.sample();
        let (folder_scanning, scan_discovered) = self
            .scan_executor
            .as_ref()
            .map_or((false, 0), |e| (e.is_scanning(), e.discovered()));
        let (run_state, run_generation) = self
            .run_controller
            .as_ref()
            .map_or((dupesift_ipc::protocol::RunState::Idle, 0), |c| {
                c.snapshot()
            });
        let db_data_version = self.db_data_version();
        // UI 폴링은 잦고 일부 카운터는 종료된 작업 행을 순회한다.
        // DB 값은 짧게 재사용하고 프로세스·제어 상태는 아래에서 최신 값으로 갱신한다.
        let cache = &self.progress_cache;
        let mut cached_snapshot = cache.fresh(db_data_version);
        // 동시 폴링은 한 계산을 기다렸다가 그 결과를 쓴다(캐시 칸 잠금은 계산 중에 잡지 않는다).
        let compute_guard = cached_snapshot
            .is_none()
            .then(|| cache.compute.lock().unwrap_or_else(PoisonError::into_inner));
        if compute_guard.is_some() {
            cached_snapshot = cache.fresh(db_data_version);
        }
        let snapshot = if let Some(snapshot) = cached_snapshot {
            Ok(snapshot)
        } else {
            let generation = cache.generation();
            let snapshot = self.with_read_db(|db| {
                let repo = TaskQueueRepo::new(db.conn());
                let files_repo = FilesRepo::new(db.conn());
                let totals = dupesift_db::repo::ProgressRepo::new(db.conn()).totals()?;
                let throughput = self.throughput.update(totals.indexed_bytes);
                let pending_bytes = totals.pending_bytes;
                let done = totals.done;
                let mut current_files = Vec::new();
                repo.visit_priority_payload_by_state(TaskState::Running, |priority, payload| {
                    if priority >= 0
                        && let Some(change) =
                            payload.and_then(|bytes| ChangeTask::from_payload(bytes).ok())
                    {
                        current_files.push(change.path.as_str().to_owned());
                    }
                    Ok(())
                })?;

                let mut failed_foreground = Vec::new();
                repo.visit_by_state(TaskState::Failed, |task| {
                    if task.priority >= 0
                        && let Some(path) = task_path(task)
                    {
                        failed_foreground.push((
                            path,
                            task.last_error.clone().unwrap_or_default(),
                            task.attempts,
                        ));
                    }
                    Ok(())
                })?;
                let failed_paths: Vec<NormalizedPath> = failed_foreground
                    .iter()
                    .map(|(p, _, _)| NormalizedPath::from_storage(p.clone()))
                    .collect();
                let failed_active_hashed = files_repo.active_hashed_paths_in(&failed_paths)?;
                let mut failed_files = std::collections::BTreeSet::new();
                let mut excluded_class: std::collections::BTreeMap<
                    String,
                    crate::indexing::ReindexFailureClass,
                > = std::collections::BTreeMap::new();
                for (path, reason, attempts) in failed_foreground {
                    let normalized = NormalizedPath::from_storage(path.clone());
                    if failed_active_hashed.contains(&normalized.compare_key()) {
                        excluded_class.insert(
                            path,
                            crate::indexing::classify_reindex_failure(&reason, attempts),
                        );
                    } else {
                        failed_files.insert(path);
                    }
                }
                let failed = u64::try_from(failed_files.len()).unwrap_or(u64::MAX);
                let failed_paths: Vec<_> = failed_files.into_iter().collect();
                let roots = self.root_progress(db, &failed_paths)?;
                let partial_failed = u64::try_from(
                    excluded_class
                        .values()
                        .filter(|c| {
                            matches!(c, crate::indexing::ReindexFailureClass::PermanentSurface)
                        })
                        .count(),
                )
                .unwrap_or(u64::MAX);

                let fingerprints = FingerprintsRepo::new(db.conn());
                let mut partial_skipped: std::collections::BTreeMap<String, u64> =
                    std::collections::BTreeMap::new();
                let mut partial_skipped_total: u64 = 0;
                for (reason, count) in fingerprints.count_partial_skip_by_reason()? {
                    let n = u64::try_from(count).unwrap_or(0);
                    partial_skipped_total = partial_skipped_total.saturating_add(n);
                    partial_skipped.insert(reason, n);
                }
                let partial_done = totals.partial_done.saturating_sub(partial_skipped_total);
                let pending = totals.pending;
                let running = totals.running;
                let is_busy = running > 0 || folder_scanning;
                let cpu_usage_permille = if is_busy {
                    process_metrics.cpu_permille
                } else {
                    0
                };
                let throughput_bytes_per_sec = if is_busy { throughput } else { 0 };
                let precise_model_id = self.throttle_control.precise_model_id();
                let precise = self.precise_counts.counts(
                    db.conn(),
                    self.read_pool.as_ref(),
                    db_data_version,
                    &precise_model_id,
                    self.throttle_control.precise_scan_enabled(),
                    self.throttle_control.precise_audio_available(),
                )?;
                let precise_paused = self.throttle_control.is_precise_paused();
                let precise_extracting = self.throttle_control.is_precise_extracting();
                let precise_phase = self.compute_precise_phase(
                    run_state,
                    precise_extracting,
                    precise.pending,
                    precise_paused,
                );
                let precise_unavailable_reason = (precise_phase
                    == dupesift_ipc::PrecisePhase::Unavailable)
                    .then(|| self.throttle_control.precise_unavailable_reason())
                    .flatten();
                let live_finished = self.throttle_control.precise_last_pass_finished_at();
                let precise_last_pass_finished_at = if live_finished > 0 {
                    live_finished
                } else {
                    SystemMetadataRepo::new(db.conn())
                        .get("precise_last_pass_finished_at")?
                        .and_then(|v| v.parse::<i64>().ok())
                        .unwrap_or(0)
                };

                Ok(ProgressSnapshot {
                    pending,
                    running,
                    done,
                    failed,
                    cpu_usage_permille,
                    rss_bytes: process_metrics.rss_bytes,
                    throughput_bytes_per_sec,
                    pending_bytes,
                    current_files,
                    partial_pending: totals.partial_pending,
                    partial_running: totals.partial_running,
                    partial_done,
                    partial_skipped,
                    partial_failed,
                    folder_scanning,
                    scan_discovered,
                    groups_revision: SystemMetadataRepo::new(db.conn()).groups_revision()?,
                    run_state,
                    run_generation,
                    roots,
                    missing_holds: MissingHoldsRepo::new(db.conn()).visible_count()?,
                    precise_pending: precise.pending,
                    precise_done: precise.done,
                    precise_failed: precise.failed,
                    precise_phase,
                    precise_unavailable_reason,
                    precise_last_pass_finished_at,
                    precise_paused,
                    ..ProgressSnapshot::default()
                })
            });
            if let (Ok(snapshot), Some(data_version)) = (&snapshot, db_data_version) {
                cache.store(generation, data_version, snapshot.clone());
            }
            snapshot
        };
        drop(compute_guard);
        match snapshot {
            Ok(mut snapshot) => {
                if self.read_pool.is_some() {
                    // DB 세대가 먼저 노출되면 UI가 이전 목록을 새 세대로 기억해 이후 발행을 놓친다.
                    snapshot.groups_revision = self
                        .published_library_view()
                        .map_or(0, |view| view.revision());
                }
                snapshot.cpu_usage_permille = if snapshot.running > 0 || folder_scanning {
                    process_metrics.cpu_permille
                } else {
                    0
                };
                snapshot.rss_bytes = process_metrics.rss_bytes;
                snapshot.folder_scanning = folder_scanning;
                snapshot.scan_discovered = scan_discovered;
                snapshot.run_state = run_state;
                snapshot.run_generation = run_generation;
                snapshot.gpu_inference_fallback_reason =
                    self.throttle_control.gpu_inference_fallback_reason();
                snapshot.precise_paused = self.throttle_control.is_precise_paused();
                snapshot.precise_phase = self.compute_precise_phase(
                    run_state,
                    self.throttle_control.is_precise_extracting(),
                    snapshot.precise_pending,
                    snapshot.precise_paused,
                );
                snapshot.precise_unavailable_reason = (snapshot.precise_phase
                    == dupesift_ipc::PrecisePhase::Unavailable)
                    .then(|| self.throttle_control.precise_unavailable_reason())
                    .flatten();
                let live_finished = self.throttle_control.precise_last_pass_finished_at();
                if live_finished > 0 {
                    snapshot.precise_last_pass_finished_at = live_finished;
                }
                let pass = self
                    .scan_executor
                    .as_ref()
                    .map(|e| {
                        e.scan_pass().observe(
                            crate::unix_now(),
                            snapshot.pending.saturating_add(snapshot.running),
                            folder_scanning,
                        )
                    })
                    .unwrap_or_default();
                snapshot.pass_done = pass.done;
                snapshot.pass_total = pass.total;
                snapshot.pass_started_at = pass.started_at;
                snapshot.last_pass_finished_at = pass.last.finished_at;
                snapshot.last_pass_processed = pass.last.processed;
                snapshot.last_pass_failed = pass.last.failed;
                snapshot.last_pass_outcome = pass.last.outcome;
                if snapshot.running == 0 && !folder_scanning {
                    snapshot.throughput_bytes_per_sec = 0;
                }
                Reply::single(Response::Progress(snapshot))
            }
            Err(err) => internal(&err),
        }
    }

    /// 감시 루트별 스캔 현황. `scan_state`는 루트당 한 행이라 전체 조회 비용이 작다.
    fn folder_stats(&self) -> Reply {
        let started = Instant::now();
        let stats = self.with_read_db(|db| {
            let repo = ScanStateRepo::new(db.conn());
            Ok(repo
                .list_all()?
                .into_iter()
                .map(|entry| FolderStat {
                    root_path: entry.root_path.as_str().to_string(),
                    last_scan_at: entry.last_scan_at,
                    files_seen: entry.files_seen.max(0).unsigned_abs(),
                    bytes_seen: entry.bytes_seen.max(0).unsigned_abs(),
                })
                .collect::<Vec<_>>())
        });
        if started.elapsed().as_millis() >= 100 {
            tracing::info!(
                elapsed_ms = started.elapsed().as_millis(),
                "slow folder_stats request"
            );
        }
        match stats {
            Ok(stats) => Reply::single(Response::FolderStats(stats)),
            Err(err) => internal(&err),
        }
    }

    fn list_missing_holds(&self) -> Reply {
        match self.with_read_db(|db| MissingHoldsRepo::new(db.conn()).list_visible()) {
            Ok(rows) => Reply::single(Response::MissingHolds(
                rows.into_iter()
                    .map(|row| MissingHold {
                        dir_key: row.dir_key,
                        dir_path: row.dir_path,
                        file_count: row.file_count,
                        revision: row.revision,
                        first_seen_at: row.first_seen_at,
                        last_seen_at: row.last_seen_at,
                        last_online_at: row.last_online_at,
                    })
                    .collect(),
            )),
            Err(err) => internal(&err),
        }
    }

    /// Lists the directory outside the DB lock, then re-checks the hold inside the write
    /// transaction; any change since the screen loaded (revision, held file set, directory no
    /// longer empty) rejects without changing anything.
    fn resolve_missing_hold(
        &self,
        dir_key: &str,
        revision: i64,
        action: MissingHoldAction,
    ) -> Reply {
        let stale = || {
            Reply::single(Response::Action(ActionResult {
                accepted: false,
                detail: "missing hold changed; reload the list".to_owned(),
                code: Some("MISSING_HOLD_STALE".to_owned()),
                params: ParamMap::new(),
            }))
        };
        let now = unix_now();
        // 보류 폴더는 끊긴 NAS·SMB 마운트일 수 있어 목록 읽기가 오래 막힐 수 있다. 쓰기 트랜잭션과
        // 핸들러 DB 잠금 밖에서 먼저 비어 있는지 보고, 트랜잭션에서는 같은 보류(경로·리비전·파일 집합)인지만 다시 본다.
        let dir_path = match self.with_read_db(|db| MissingHoldsRepo::new(db.conn()).get(dir_key)) {
            Ok(Some(hold)) => hold.dir_path,
            Ok(None) => return stale(),
            Err(err) => return internal(&err),
        };
        #[cfg(test)]
        {
            let hook = self.missing_hold_listing.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook();
            }
        }
        let listed_empty =
            std::fs::read_dir(NormalizedPath::from_storage(dir_path.clone()).to_native_path())
                .is_ok_and(|mut entries| entries.next().is_none());
        if !listed_empty {
            return stale();
        }
        let outcome = self.with_db_mut(|db| {
            db.transaction(|conn| {
                let repo = MissingHoldsRepo::new(conn);
                let Some(hold) = repo.get(dir_key)? else {
                    return Ok(None);
                };
                if hold.dir_path != dir_path {
                    return Ok(None);
                }
                let dir = NormalizedPath::from_storage(hold.dir_path.clone());
                let current = repo.held_files(&dir)?;
                if hold.revision != revision || current.digest != hold.files_digest {
                    return Ok(None);
                }
                match action {
                    MissingHoldAction::Keep => {
                        repo.dismiss(dir_key, revision)?;
                        Ok(Some(0))
                    }
                    MissingHoldAction::ConfirmRemoved => {
                        let removes: Vec<ChangeTask> = current
                            .paths
                            .into_iter()
                            .map(|path| ChangeTask {
                                path,
                                change: ChangeKind::Remove,
                                size_bytes: 0,
                            })
                            .collect();
                        crate::watcher::enqueue_changes_into(
                            &TaskQueueRepo::new(conn),
                            &removes,
                            &self.task_kind,
                            0,
                            now,
                        )?;
                        repo.clear(dir_key)?;
                        Ok(Some(removes.len()))
                    }
                }
            })
        });
        match outcome {
            Ok(None) => stale(),
            Ok(Some(count)) => {
                let mut params = ParamMap::new();
                params.insert("files".to_owned(), count.to_string());
                Reply::single(Response::Action(ActionResult {
                    accepted: true,
                    detail: "missing hold resolved".to_owned(),
                    code: Some("MISSING_HOLD_RESOLVED".to_owned()),
                    params,
                }))
            }
            Err(err) => internal(&err),
        }
    }

    fn list_redownloads(&self) -> Reply {
        match self.with_read_db(|db| FilesRepo::new(db.conn()).list_redownloads()) {
            Ok(items) => Reply::single(Response::Redownloads(
                items
                    .into_iter()
                    .map(|item| Redownload {
                        file_id: item.file_id.0,
                        path: item.path.as_str().to_owned(),
                        size_bytes: item.size_bytes,
                        deleted_at: item.deleted_at,
                        deleted_path: item.deleted_path,
                    })
                    .collect(),
            )),
            Err(err) => internal(&err),
        }
    }

    /// Keeps re-downloaded files the user wants: they leave the list until a newer delete batch
    /// lists them again. Ids not listed now are skipped; `files` is the number kept.
    fn keep_redownloads(&self, ids: &mut Vec<i64>, slot: &mut Option<KeepUndo>) -> Reply {
        ids.sort_unstable();
        ids.dedup();
        let ids: Vec<FileId> = ids.iter().copied().map(FileId).collect();
        let mut nonce = [0; 32];
        if let Err(err) = getrandom::fill(&mut nonce) {
            return internal(&dupesift_core::Error::Database(err.to_string()));
        }
        let undo_token = blake3::hash(&nonce).to_hex().to_string();
        let now = unix_now();
        let outcome = self.with_db_mut(|db| {
            db.transaction(|conn| FilesRepo::new(conn).keep_with_undo(&ids, now))
        });
        match outcome {
            Ok(kept) => {
                let files = kept.len() as u64;
                *slot = (files > 0).then(|| KeepUndo {
                    token: undo_token.clone(),
                    kept,
                });
                Reply::single(Response::RedownloadsKept { files, undo_token })
            }
            Err(err) => internal(&err),
        }
    }

    fn undo_keep(&self, token: &str, slot: &mut Option<KeepUndo>) -> Reply {
        let Some(undo) = slot.take_if(|undo| undo.token == token) else {
            return Reply::single(Response::Action(ActionResult {
                accepted: false,
                detail: "Keep undo expired".into(),
                code: Some("KEEP_UNDO_EXPIRED".into()),
                params: ParamMap::new(),
            }));
        };
        match self
            .with_db_mut(|db| db.transaction(|conn| FilesRepo::new(conn).undo_keep(&undo.kept)))
        {
            Ok(()) => Reply::single(Response::Action(ActionResult {
                accepted: true,
                detail: "Keep undone".into(),
                code: None,
                params: ParamMap::new(),
            })),
            Err(err) => internal(&err),
        }
    }

    fn compute_precise_phase(
        &self,
        run_state: dupesift_ipc::protocol::RunState,
        is_extracting: bool,
        precise_pending: u64,
        precise_paused: bool,
    ) -> dupesift_ipc::protocol::PrecisePhase {
        if !self.throttle_control.precise_scan_enabled() {
            dupesift_ipc::protocol::PrecisePhase::Idle
        } else if self.throttle_control.precise_unavailable_reason().is_some() {
            dupesift_ipc::protocol::PrecisePhase::Unavailable
        } else if precise_paused || run_state != dupesift_ipc::protocol::RunState::Running {
            dupesift_ipc::protocol::PrecisePhase::Idle
        } else if self.throttle_control.is_precise_verifying() {
            dupesift_ipc::protocol::PrecisePhase::Verifying
        } else if is_extracting || precise_pending > 0 {
            dupesift_ipc::protocol::PrecisePhase::Extracting
        } else if self.throttle_control.is_precise_pass_due() {
            dupesift_ipc::protocol::PrecisePhase::Verifying
        } else {
            dupesift_ipc::protocol::PrecisePhase::Idle
        }
    }

    fn cluster_summaries(
        &self,
        trust: Option<IpcTrust>,
        limit: u32,
        offset: u32,
        review: Option<ReviewStatus>,
    ) -> Reply {
        let summaries = self.library_query_view().map(|(view, settings)| {
            view.page_summaries(
                trust,
                review,
                settings.mode,
                &settings.roots,
                offset as usize,
                limit as usize,
            )
        });
        match summaries {
            Ok(summaries) => Reply::single(Response::ClusterSummaries(summaries)),
            Err(err) => internal(&err),
        }
    }

    fn cluster_search_key(
        trust: Option<IpcTrust>,
        review: Option<ReviewStatus>,
        search: Option<&str>,
        sort: Option<dupesift_ipc::protocol::ClusterSort>,
        settings: &library_view::LibrarySettings,
    ) -> library_view::SearchKey {
        library_view::SearchKey {
            trust,
            review,
            mode: settings.mode,
            roots: settings.roots.clone(),
            search: search.unwrap_or_default().trim().to_lowercase(),
            sort,
        }
    }

    fn cluster_search(
        &self,
        trust: Option<IpcTrust>,
        review: Option<ReviewStatus>,
        search: Option<&str>,
        sort: Option<dupesift_ipc::protocol::ClusterSort>,
        limit: u32,
        offset: u32,
    ) -> Reply {
        let started = Instant::now();
        let page = self.library_query_view().map(|(view, settings)| {
            let key = Self::cluster_search_key(trust, review, search, sort, &settings);
            view.search_page(&key, offset as usize, limit as usize)
        });
        if started.elapsed().as_millis() >= 100 {
            tracing::info!(
                elapsed_ms = started.elapsed().as_millis(),
                "slow cluster_search request"
            );
        }
        match page {
            Ok(page) => Reply::single(Response::ClusterSummaries(page)),
            Err(err) => internal(&err),
        }
    }

    fn cluster_search_stats(
        &self,
        trust: Option<IpcTrust>,
        review: Option<ReviewStatus>,
        search: Option<&str>,
    ) -> Reply {
        let stats = self.library_query_view().map(|(view, settings)| {
            let key = Self::cluster_search_key(trust, review, search, None, &settings);
            view.search_stats(&key)
        });
        match stats {
            Ok(stats) => Reply::single(Response::ClusterStats(stats)),
            Err(err) => internal(&err),
        }
    }

    fn cluster_stats(&self, trust: Option<IpcTrust>, review: Option<ReviewStatus>) -> Reply {
        let started = Instant::now();
        let stats = self
            .library_query_view()
            .map(|(view, settings)| view.stats(trust, review, settings.mode, &settings.roots));
        if started.elapsed().as_millis() >= 100 {
            tracing::info!(
                elapsed_ms = started.elapsed().as_millis(),
                "slow cluster_stats request"
            );
        }
        match stats {
            Ok(stats) => Reply::single(Response::ClusterStats(stats)),
            Err(err) => internal(&err),
        }
    }

    fn cluster_tab_counts(&self, trust: Option<IpcTrust>, review: ReviewStatus) -> Reply {
        let counts = self
            .library_query_view()
            .map(|(view, settings)| view.tab_counts(trust, review, settings.mode, &settings.roots));
        match counts {
            Ok(counts) => Reply::single(Response::ClusterTabCounts(counts)),
            Err(err) => internal(&err),
        }
    }

    fn comparison_evidence(&self, left_file_id: i64, right_file_id: i64) -> Reply {
        self.comparison_evidence_cancellable(
            left_file_id,
            right_file_id,
            &std::sync::atomic::AtomicBool::new(false),
        )
    }

    #[allow(clippy::too_many_lines)]
    pub fn comparison_evidence_cancellable(
        &self,
        left_file_id: i64,
        right_file_id: i64,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Reply {
        struct RelationKinds {
            has_near: bool,
            has_whole: bool,
            has_partial: bool,
        }
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum LearnedRelationState {
            None,
            Confirmed,
            VetoHit,
        }
        struct EvidenceInputs {
            learned: Option<(FileId, dupesift_db::repo::PartialEdgeSpan)>,
            learned_state: LearnedRelationState,
            left: FileRecord,
            right: FileRecord,
            relations: RelationKinds,
            intro_outro: bool,
            left_tier1: Option<Vec<u8>>,
            right_tier1: Option<Vec<u8>>,
            left_tier2: Option<Vec<u8>>,
            right_tier2: Option<Vec<u8>>,
            left_partial: Option<Vec<u8>>,
            right_partial: Option<Vec<u8>>,
            left_audio: Option<Vec<u8>>,
            right_audio: Option<Vec<u8>>,
            left_embedding: Option<dupesift_db::repo::LearnedEmbedding>,
            right_embedding: Option<dupesift_db::repo::LearnedEmbedding>,
        }

        if left_file_id == right_file_id || cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Reply::single(Response::ComparisonEvidence(None));
        }
        let Some(work) = self.throttle_control.work_barrier.enter() else {
            return Reply::single(Response::ComparisonEvidence(None));
        };
        let left_id = FileId(left_file_id);
        let right_id = FileId(right_file_id);
        let precise_model_id = self.throttle_control.precise_model_id();

        let loaded = self.with_read_db(|db| {
            let files = FilesRepo::new(db.conn());
            let (Some(left), Some(right)) = (files.get(left_id)?, files.get(right_id)?) else {
                return Ok(None);
            };
            if left.deleted_at.is_some() || right.deleted_at.is_some() {
                return Ok(None);
            }
            if ReviewDecisionsRepo::new(db.conn()).get_valid_for_pair(left_id, right_id)?
                == Some(DbReviewDecision::NotDuplicate)
            {
                return Ok(None);
            }
            if DuplicateGroupsRepo::new(db.conn()).share_exact_group(left_id, right_id)? {
                return Ok(None);
            }
            let relations = SimilarityEdgesRepo::new(db.conn())
                .list_direct_pair_relations(left_id, right_id)?;
            let learned_repo = dupesift_db::repo::LearnedRelationsRepo::new(db.conn());
            let learned_rel = learned_repo.get(left_id, right_id)?;
            let learned_state = match learned_rel.as_ref() {
                Some(r) if r.veto_hit => LearnedRelationState::VetoHit,
                Some(r) if r.matched => LearnedRelationState::Confirmed,
                _ => LearnedRelationState::None,
            };
            let learned = if relations.is_empty() {
                learned_repo.active_alignment(left_id, right_id)?
            } else {
                None
            };
            let has_near = relations
                .iter()
                .any(|r| r.trust_level == DbTrust::VeryLikely && !r.non_transitive);
            let has_whole = relations
                .iter()
                .any(|r| r.trust_level == DbTrust::VeryLikely && r.non_transitive);
            let has_partial = relations.iter().any(|r| r.trust_level == DbTrust::Possible);
            let intro_outro = relations.iter().any(|r| r.intro_outro);
            if learned.is_none() && !(has_near || has_whole || has_partial) {
                return Ok(None);
            }

            let fingerprints = FingerprintsRepo::new(db.conn());
            let pair_ids = [left_id, right_id];
            let mut left_tier1 = None;
            let mut right_tier1 = None;
            if has_near {
                for (id, blob) in fingerprints.get_active_tier1_by_ids(&pair_ids)? {
                    if id == left_id {
                        left_tier1 = Some(blob);
                    } else if id == right_id {
                        right_tier1 = Some(blob);
                    }
                }
            }
            let mut left_tier2 = None;
            let mut right_tier2 = None;
            if has_near || has_whole {
                for (id, blob) in fingerprints.get_active_tier2_by_ids(&pair_ids)? {
                    if id == left_id {
                        left_tier2 = Some(blob);
                    } else if id == right_id {
                        right_tier2 = Some(blob);
                    }
                }
            }
            let mut left_partial = None;
            let mut right_partial = None;
            if has_partial {
                for (id, blob) in fingerprints.get_active_partial_by_ids(&pair_ids)? {
                    if id == left_id {
                        left_partial = Some(blob);
                    } else if id == right_id {
                        right_partial = Some(blob);
                    }
                }
            }

            let mut left_audio = None;
            let mut right_audio = None;
            for sig in
                dupesift_db::repo::FingerprintSignalsRepo::new(db.conn()).get_by_ids(&pair_ids)?
            {
                if sig.file_id == left_id {
                    left_audio = sig.audio_fingerprint;
                } else if sig.file_id == right_id {
                    right_audio = sig.audio_fingerprint;
                }
            }

            let mut left_embedding = None;
            let mut right_embedding = None;
            if learned.is_some() {
                for emb in dupesift_db::repo::LearnedEmbeddingsRepo::new(db.conn())
                    .get_by_ids(&pair_ids, &precise_model_id)?
                {
                    if emb.file_id == left_id {
                        left_embedding = Some(emb);
                    } else if emb.file_id == right_id {
                        right_embedding = Some(emb);
                    }
                }
            }

            Ok(Some(EvidenceInputs {
                learned,
                learned_state,
                left,
                right,
                relations: RelationKinds {
                    has_near,
                    has_whole,
                    has_partial,
                },
                intro_outro,
                left_tier1,
                right_tier1,
                left_tier2,
                right_tier2,
                left_partial,
                right_partial,
                left_audio,
                right_audio,
                left_embedding,
                right_embedding,
            }))
        });

        drop(work);
        let inputs = match loaded {
            Ok(Some(inputs)) => inputs,
            Ok(None) => return Reply::single(Response::ComparisonEvidence(None)),
            Err(err) => return internal(&err),
        };

        #[cfg(test)]
        {
            let hook = self.evidence_after_read.lock().unwrap().clone();
            if let Some(hook) = hook {
                hook(cancel);
            }
        }
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Reply::single(Response::ComparisonEvidence(None));
        }

        if !file_matches_on_disk_revision(&inputs.left)
            || !file_matches_on_disk_revision(&inputs.right)
        {
            return Reply::single(Response::ComparisonEvidence(None));
        }

        let alignment = inputs.learned.map(|(clip, span)| {
            let clip_range = (span.clip_start_ms, span.clip_end_ms);
            let source_range = (span.source_start_ms, span.source_end_ms);
            let (left, right) = if clip == left_id {
                (clip_range, source_range)
            } else {
                (source_range, clip_range)
            };
            (
                dupesift_matcher::MatchedScenePair {
                    left_timestamp_ms: left.0,
                    right_timestamp_ms: right.0,
                },
                dupesift_ipc::protocol::AlignmentExtent {
                    left_end_ms: left.1,
                    right_end_ms: right.1,
                    matched_scenes: span.matched_scenes,
                    clip_scenes: span.clip_scenes,
                },
            )
        });
        let matched = (|| -> Result<Option<dupesift_matcher::MatchedScenePair>> {
            if let Some((start, _)) = alignment {
                return Ok(Some(start));
            }
            let mut candidates = Vec::new();
            if inputs.relations.has_near
                && let (Some(lt1), Some(lt2), Some(rt1), Some(rt2)) = (
                    inputs.left_tier1.as_deref(),
                    inputs.left_tier2.as_deref(),
                    inputs.right_tier1.as_deref(),
                    inputs.right_tier2.as_deref(),
                )
                && let Some(pair) = dupesift_matcher::near::matched_near_scene_pair_cancellable(
                    left_id,
                    lt1,
                    lt2,
                    right_id,
                    rt1,
                    rt2,
                    dupesift_matcher::near::LshParams::default(),
                    cancel,
                )?
            {
                candidates.push(pair);
            }
            if inputs.relations.has_whole
                && let (Some(lt2), Some(rt2)) =
                    (inputs.left_tier2.as_deref(), inputs.right_tier2.as_deref())
                && let Some(pair) = dupesift_matcher::whole::matched_whole_scene_pair_cancellable(
                    left_id,
                    lt2,
                    right_id,
                    rt2,
                    dupesift_matcher::whole::WholeFileParams::default(),
                    cancel,
                )?
            {
                candidates.push(pair);
            }
            if inputs.relations.has_partial
                && let (Some(lp), Some(rp)) = (
                    inputs.left_partial.as_deref(),
                    inputs.right_partial.as_deref(),
                )
                && let Some(pair) =
                    dupesift_matcher::partial::matched_partial_scene_pair_cancellable(
                        left_id,
                        lp,
                        right_id,
                        rp,
                        dupesift_matcher::partial::partial_clip_params_with(
                            dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE,
                        ),
                        cancel,
                    )?
            {
                candidates.push(pair);
            }
            Ok(candidates.into_iter().min())
        })();

        let matched = match matched {
            Ok(Some(pair)) => pair,
            Ok(None) => return Reply::single(Response::ComparisonEvidence(None)),
            Err(dupesift_core::Error::Cancelled) => {
                return Reply::single(Response::ComparisonEvidence(None));
            }
            Err(err) => return internal(&err),
        };
        let left_duration_ms = inputs.left.duration.map_or(0, VideoDuration::as_millis);
        let right_duration_ms = inputs.right.duration.map_or(0, VideoDuration::as_millis);
        let left_audio = inputs
            .left_audio
            .as_deref()
            .and_then(dupesift_matcher::audio::AudioFingerprint::decode);
        let right_audio = inputs
            .right_audio
            .as_deref()
            .and_then(dupesift_matcher::audio::AudioFingerprint::decode);
        let veto_hit = inputs.learned_state == LearnedRelationState::VetoHit;

        let visual = (|| -> Result<dupesift_matcher::evidence::PairVisualEvidence> {
            if let Some((start, extent)) = alignment {
                let stored_matched = u32::try_from(extent.matched_scenes).unwrap_or(u32::MAX);
                let stored_clip = u32::try_from(extent.clip_scenes).unwrap_or(u32::MAX);
                if let (Some(le), Some(re)) = (&inputs.left_embedding, &inputs.right_embedding) {
                    let left_seq = dupesift_matcher::learned_verify::LearnedSequence::from_int8(
                        &le.blob,
                        usize::try_from(le.dims).unwrap_or(0),
                        le.scale,
                        le.phashes.clone(),
                    );
                    let right_seq = dupesift_matcher::learned_verify::LearnedSequence::from_int8(
                        &re.blob,
                        usize::try_from(re.dims).unwrap_or(0),
                        re.scale,
                        re.phashes.clone(),
                    );
                    return dupesift_matcher::evidence::collect_learned_visual_evidence(
                        &dupesift_matcher::evidence::LearnedEvidenceRequest {
                            left_seq: &left_seq,
                            right_seq: &right_seq,
                            left_duration_ms,
                            right_duration_ms,
                            left_start_ms: start.left_timestamp_ms,
                            left_end_ms: extent.left_end_ms,
                            right_start_ms: start.right_timestamp_ms,
                            right_end_ms: extent.right_end_ms,
                            stored_matched_scenes: stored_matched,
                            stored_clip_scenes: stored_clip,
                            veto_hit,
                            left_audio: left_audio.as_ref(),
                            right_audio: right_audio.as_ref(),
                        },
                        cancel,
                    );
                }
                let offset = i64::try_from(start.right_timestamp_ms)
                    .unwrap_or(i64::MAX)
                    .saturating_sub(i64::try_from(start.left_timestamp_ms).unwrap_or(i64::MAX));
                let (audio_verdict, audio_similarity_x1000) =
                    dupesift_matcher::evidence::summarize_pair_audio_cancellable(
                        left_audio.as_ref(),
                        right_audio.as_ref(),
                        Some(offset),
                        cancel,
                    )?;
                return Ok(dupesift_matcher::evidence::PairVisualEvidence {
                    segments: vec![dupesift_matcher::evidence::MatchedSegment {
                        left_start_ms: start.left_timestamp_ms,
                        left_end_ms: extent.left_end_ms.max(start.left_timestamp_ms),
                        right_start_ms: start.right_timestamp_ms,
                        right_end_ms: extent.right_end_ms.max(start.right_timestamp_ms),
                        matched_scenes: stored_matched.max(1),
                        total_scenes: stored_clip.max(stored_matched.max(1)),
                        intro_outro: false,
                    }],
                    matched_scenes: stored_matched.max(1),
                    total_scenes: stored_clip.max(stored_matched.max(1)),
                    continuity: dupesift_matcher::evidence::ContinuityKind::Continuous,
                    max_gap_ms: 0,
                    static_background_caution: veto_hit
                        && audio_verdict != dupesift_matcher::evidence::AudioVerdict::Confirmed,
                    differing_scenes: Vec::new(),
                    offset_ms: Some(offset),
                    audio_verdict,
                    audio_similarity_x1000,
                });
            }

            let phash_pair = if inputs.relations.has_partial {
                inputs
                    .left_partial
                    .as_deref()
                    .zip(inputs.right_partial.as_deref())
                    .or_else(|| {
                        inputs
                            .left_tier2
                            .as_deref()
                            .zip(inputs.right_tier2.as_deref())
                    })
            } else {
                inputs
                    .left_tier2
                    .as_deref()
                    .zip(inputs.right_tier2.as_deref())
                    .or_else(|| {
                        inputs
                            .left_partial
                            .as_deref()
                            .zip(inputs.right_partial.as_deref())
                    })
            };

            if let Some((lb, rb)) = phash_pair {
                return dupesift_matcher::evidence::collect_phash_visual_evidence(
                    &dupesift_matcher::evidence::PhashEvidenceRequest {
                        left_blob: lb,
                        right_blob: rb,
                        left_duration_ms,
                        right_duration_ms,
                        anchor: matched,
                        max_distance: dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE,
                        intro_outro: inputs.intro_outro,
                        veto_hit,
                        left_audio: left_audio.as_ref(),
                        right_audio: right_audio.as_ref(),
                    },
                    cancel,
                );
            }

            let offset = i64::try_from(matched.right_timestamp_ms)
                .unwrap_or(i64::MAX)
                .saturating_sub(i64::try_from(matched.left_timestamp_ms).unwrap_or(i64::MAX));
            let (audio_verdict, audio_similarity_x1000) =
                dupesift_matcher::evidence::summarize_pair_audio_cancellable(
                    left_audio.as_ref(),
                    right_audio.as_ref(),
                    Some(offset),
                    cancel,
                )?;
            Ok(dupesift_matcher::evidence::PairVisualEvidence {
                segments: vec![dupesift_matcher::evidence::MatchedSegment {
                    left_start_ms: matched.left_timestamp_ms,
                    left_end_ms: left_duration_ms.max(matched.left_timestamp_ms),
                    right_start_ms: matched.right_timestamp_ms,
                    right_end_ms: right_duration_ms.max(matched.right_timestamp_ms),
                    matched_scenes: 1,
                    total_scenes: 1,
                    intro_outro: inputs.intro_outro,
                }],
                matched_scenes: 1,
                total_scenes: 1,
                continuity: dupesift_matcher::evidence::ContinuityKind::Continuous,
                max_gap_ms: 0,
                static_background_caution: veto_hit
                    && audio_verdict != dupesift_matcher::evidence::AudioVerdict::Confirmed,
                differing_scenes: Vec::new(),
                offset_ms: Some(offset),
                audio_verdict,
                audio_similarity_x1000,
            })
        })();

        let visual = match visual {
            Ok(detail) => detail,
            Err(dupesift_core::Error::Cancelled) => {
                return Reply::single(Response::ComparisonEvidence(None));
            }
            Err(err) => return internal(&err),
        };

        let (audio_verdict, audio_similarity_x1000) =
            (visual.audio_verdict, visual.audio_similarity_x1000);

        if !dupesift_ipc::is_valid_timestamp_ms(matched.left_timestamp_ms)
            || !dupesift_ipc::is_valid_timestamp_ms(matched.right_timestamp_ms)
            || !file_matches_on_disk_revision(&inputs.left)
            || !file_matches_on_disk_revision(&inputs.right)
        {
            return Reply::single(Response::ComparisonEvidence(None));
        }

        let left_key = crate::thumbnails::thumbnail_key(
            inputs.left.path.as_str(),
            inputs.left.size_bytes,
            inputs.left.mtime_ns,
            inputs.left.content_hash.as_ref(),
            inputs.left.quick_hash.as_ref(),
        );
        let right_key = crate::thumbnails::thumbnail_key(
            inputs.right.path.as_str(),
            inputs.right.size_bytes,
            inputs.right.mtime_ns,
            inputs.right.content_hash.as_ref(),
            inputs.right.quick_hash.as_ref(),
        );

        let segments: Vec<dupesift_ipc::ComparisonSegment> = visual
            .segments
            .into_iter()
            .filter(|s| {
                dupesift_ipc::is_valid_timestamp_ms(s.left_start_ms)
                    && dupesift_ipc::is_valid_timestamp_ms(s.left_end_ms)
                    && dupesift_ipc::is_valid_timestamp_ms(s.right_start_ms)
                    && dupesift_ipc::is_valid_timestamp_ms(s.right_end_ms)
                    && s.left_start_ms <= s.left_end_ms
                    && s.right_start_ms <= s.right_end_ms
            })
            .map(|s| dupesift_ipc::ComparisonSegment {
                left_start_ms: s.left_start_ms,
                left_end_ms: s.left_end_ms,
                right_start_ms: s.right_start_ms,
                right_end_ms: s.right_end_ms,
                matched_scenes: s.matched_scenes,
                total_scenes: s.total_scenes,
                intro_outro: s.intro_outro,
            })
            .collect();

        let differing_scenes: Vec<dupesift_ipc::ComparisonSceneSample> = visual
            .differing_scenes
            .into_iter()
            .filter(|p| {
                dupesift_ipc::is_valid_timestamp_ms(p.left_timestamp_ms)
                    && dupesift_ipc::is_valid_timestamp_ms(p.right_timestamp_ms)
            })
            .take(dupesift_matcher::evidence::MAX_DIFFERING_SCENES)
            .map(|p| dupesift_ipc::ComparisonSceneSample {
                left_timestamp_ms: p.left_timestamp_ms,
                right_timestamp_ms: p.right_timestamp_ms,
                left_thumbnail_revision: crate::thumbnails::thumbnail_revision(
                    &left_key,
                    crate::thumbnails::ThumbnailFrame::for_request(Some(p.left_timestamp_ms), 0),
                ),
                right_thumbnail_revision: crate::thumbnails::thumbnail_revision(
                    &right_key,
                    crate::thumbnails::ThumbnailFrame::for_request(Some(p.right_timestamp_ms), 0),
                ),
            })
            .collect();

        let picture_source = if alignment.is_some() {
            dupesift_ipc::PictureMatchSource::Learned
        } else if inputs.learned_state == LearnedRelationState::Confirmed {
            dupesift_ipc::PictureMatchSource::Both
        } else {
            dupesift_ipc::PictureMatchSource::Phash
        };
        let audio_status = match audio_verdict {
            dupesift_matcher::evidence::AudioVerdict::Confirmed => {
                dupesift_ipc::AudioMatchStatus::Confirmed
            }
            dupesift_matcher::evidence::AudioVerdict::Mismatch => {
                dupesift_ipc::AudioMatchStatus::Mismatch
            }
            dupesift_matcher::evidence::AudioVerdict::Unavailable => {
                dupesift_ipc::AudioMatchStatus::Unavailable
            }
        };
        let continuity = match visual.continuity {
            dupesift_matcher::evidence::ContinuityKind::Continuous => {
                dupesift_ipc::AlignmentContinuity::Continuous
            }
            dupesift_matcher::evidence::ContinuityKind::Fragmented => {
                dupesift_ipc::AlignmentContinuity::Fragmented
            }
            dupesift_matcher::evidence::ContinuityKind::None => {
                dupesift_ipc::AlignmentContinuity::None
            }
        };

        Reply::single(Response::ComparisonEvidence(Some(
            dupesift_ipc::ComparisonFramePair {
                left: dupesift_ipc::ComparisonFrameSide {
                    file_id: left_file_id,
                    timestamp_ms: matched.left_timestamp_ms,
                    thumbnail_revision: crate::thumbnails::thumbnail_revision(
                        &left_key,
                        crate::thumbnails::ThumbnailFrame::for_request(
                            Some(matched.left_timestamp_ms),
                            0,
                        ),
                    ),
                },
                right: dupesift_ipc::ComparisonFrameSide {
                    file_id: right_file_id,
                    timestamp_ms: matched.right_timestamp_ms,
                    thumbnail_revision: crate::thumbnails::thumbnail_revision(
                        &right_key,
                        crate::thumbnails::ThumbnailFrame::for_request(
                            Some(matched.right_timestamp_ms),
                            0,
                        ),
                    ),
                },
                kind: if alignment.is_some() {
                    dupesift_ipc::ComparisonEvidenceKind::LearnedAlignment
                } else {
                    dupesift_ipc::ComparisonEvidenceKind::SceneMatch
                },
                alignment: alignment.map(|(_, extent)| extent),
                segments,
                summary: dupesift_ipc::ComparisonEvidenceSummary {
                    picture_source,
                    matched_scenes: visual.matched_scenes,
                    total_scenes: visual.total_scenes,
                    audio_status,
                    audio_similarity_x1000,
                    continuity,
                    max_gap_ms: visual.max_gap_ms.min(dupesift_ipc::MAX_SAFE_TIMESTAMP_MS),
                    static_background_caution: visual.static_background_caution,
                },
                differing_scenes,
            },
        )))
    }

    pub fn thumbnail_binary_cancellable(
        &self,
        file_id: i64,
        timestamp_ms: Option<u64>,
        expected_revision: Option<&str>,
        if_none_match: Option<&str>,
        waiter_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    ) -> Result<ThumbnailBinaryOutcome, String> {
        if timestamp_ms.is_some_and(|ms| !dupesift_ipc::is_valid_timestamp_ms(ms)) {
            return Err("timestamp_ms exceeds maximum safe integer".to_owned());
        }
        if waiter_cancel
            .as_ref()
            .is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire))
        {
            return Ok(ThumbnailBinaryOutcome::NotFound);
        }
        let Some(_work) = self.throttle_control.work_barrier.enter() else {
            return Ok(ThumbnailBinaryOutcome::NotFound);
        };
        let located = self
            .with_read_db(|db| {
                let files = FilesRepo::new(db.conn());
                Ok(files.get(FileId(file_id))?.map(|record| {
                    let key = crate::thumbnails::thumbnail_key(
                        record.path.as_str(),
                        record.size_bytes,
                        record.mtime_ns,
                        record.content_hash.as_ref(),
                        record.quick_hash.as_ref(),
                    );
                    let frame = crate::thumbnails::ThumbnailFrame::for_request(
                        timestamp_ms,
                        record.duration.map_or(0, VideoDuration::as_millis),
                    )
                    .with_source_revision(record.size_bytes, record.mtime_ns);
                    (record, key, frame)
                }))
            })
            .map_err(|e| e.to_string())?;

        let Some((record, key, frame)) = located else {
            return Ok(ThumbnailBinaryOutcome::NotFound);
        };
        if record.deleted_at.is_some()
            || (timestamp_ms.is_some() && !file_matches_on_disk_revision(&record))
        {
            return Ok(ThumbnailBinaryOutcome::NotFound);
        }
        let path = record.path.to_native_path();

        if timestamp_ms.is_some()
            && expected_revision.is_some_and(|revision| {
                revision != crate::thumbnails::thumbnail_revision(&key, frame)
            })
        {
            return Ok(ThumbnailBinaryOutcome::NotFound);
        }
        let etag = frame.key(&key).to_hex();
        if if_none_match
            .is_some_and(|header_val| header_val.trim_matches('"') == etag || header_val == etag)
        {
            return Ok(ThumbnailBinaryOutcome::NotModified);
        }

        let bytes = self.thumbnails.as_ref().and_then(|provider| {
            provider.image_bytes_cancellable(&path, &key, frame, waiter_cancel)
        });

        if timestamp_ms.is_some() && !file_matches_on_disk_revision(&record) {
            return Ok(ThumbnailBinaryOutcome::NotFound);
        }

        match bytes {
            Some(b) => Ok(ThumbnailBinaryOutcome::Ok { bytes: b, etag }),
            None => Ok(ThumbnailBinaryOutcome::NotFound),
        }
    }

    pub fn notify_thumbnail_waiter_cancelled(&self) {
        if let Some(provider) = self.thumbnails.as_ref() {
            provider.notify_any_waiter_cancelled();
        }
    }

    fn partial_overlaps_for_group(db: &Database, group_id: i64) -> Result<Vec<ClipOverlap>> {
        let groups = DuplicateGroupsRepo::new(db.conn());
        let fingerprints = FingerprintsRepo::new(db.conn());
        let edges_repo = SimilarityEdgesRepo::new(db.conn());
        let pmih = PartialMihRepo::new(db.conn());
        let members = groups.list_members(group_id)?;
        let member_set: std::collections::BTreeSet<FileId> = members.iter().copied().collect();

        let edges: Vec<_> = edges_repo
            .list_for_group(group_id)?
            .into_iter()
            .filter(|e| member_set.contains(&e.file_a) && member_set.contains(&e.file_b))
            .collect();
        let spans_complete = !edges.is_empty()
            && edges
                .iter()
                .all(|e| e.partial_span.is_some_and(|s| s.clip_scenes > 0));

        if spans_complete {
            let mut out = Vec::with_capacity(edges.len());
            for edge in &edges {
                let Some(span) = edge.partial_span else {
                    continue;
                };
                let (clip, source) = orient_clip_source(&pmih, edge.file_a, edge.file_b)?;
                out.push(ClipOverlap {
                    clip_file_id: clip.0,
                    source_file_id: source.0,
                    matched_scenes: u32::try_from(span.matched_scenes).unwrap_or(u32::MAX),
                    clip_scenes: u32::try_from(span.clip_scenes).unwrap_or(u32::MAX),
                    start_ms: span.source_start_ms,
                    end_ms: span.source_end_ms,
                    clip_start_ms: span.clip_start_ms,
                    clip_end_ms: span.clip_end_ms,
                    intro_outro: edge.intro_outro,
                });
            }
            tracing::debug!(
                group_id,
                overlaps = out.len(),
                "partial_overlaps persisted spans"
            );
            return Ok(out);
        }

        // 부분 클립 판정은 (클립, 원본) 쌍마다 독립이라(다른 파일이 투표·검증에 끼지 않음) 구성원만
        // 색인해도 구성원 쌍의 결과는 라이브러리 전체 색인과 같다. 그래서 POSSIBLE도 구성원만 읽는다.
        let mut corpus = Vec::with_capacity(members.len());
        for (id, blob) in fingerprints.get_active_partial_by_ids(&members)? {
            corpus.push((id, decode_tier2(&blob)?));
        }
        let corpus_size = corpus.len();
        let params = dupesift_matcher::partial::partial_clip_params_with(
            dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE,
        );
        let plan = plan_partial_clips(corpus, params);
        tracing::debug!(
            group_id,
            corpus_size,
            matches = plan.matches.len(),
            skipped_short = plan.skipped_short,
            dropped_single_vote = plan.dropped_single_vote,
            "partial_overlaps recompute"
        );
        let files = FilesRepo::new(db.conn());
        let mut out = Vec::new();
        for m in plan.matches {
            if member_set.contains(&m.clip) && member_set.contains(&m.alignment.source) {
                let clip_dur_ms = files
                    .get(m.clip)?
                    .and_then(|f| f.duration)
                    .map(VideoDuration::as_millis);
                let source_dur_ms = files
                    .get(m.alignment.source)?
                    .and_then(|f| f.duration)
                    .map(VideoDuration::as_millis);
                out.push(ClipOverlap {
                    clip_file_id: m.clip.0,
                    source_file_id: m.alignment.source.0,
                    matched_scenes: u32::try_from(m.alignment.matched_scenes).unwrap_or(u32::MAX),
                    clip_scenes: u32::try_from(m.alignment.clip_scenes).unwrap_or(u32::MAX),
                    start_ms: m.alignment.start_ms,
                    end_ms: m.alignment.end_ms,
                    clip_start_ms: m.alignment.clip_start_ms,
                    clip_end_ms: m.alignment.clip_end_ms,
                    intro_outro: is_intro_outro(
                        &m.alignment,
                        m.explained_x1000,
                        clip_dur_ms,
                        source_dur_ms,
                    ),
                });
            }
        }
        Ok(out)
    }

    fn partial_overlaps(&self, group_ids: &[i64]) -> Reply {
        let started = Instant::now();
        // 그룹마다 읽기 연결을 다시 잡지 않고 한 번 잡은 연결로 모두 읽는다.
        let overlaps = self.with_read_db(|db| {
            let mut overlaps = Vec::new();
            for &group_id in group_ids {
                overlaps.extend(Self::partial_overlaps_for_group(db, group_id)?);
            }
            Ok(overlaps)
        });
        let overlaps = match overlaps {
            Ok(overlaps) => overlaps,
            Err(err) => return internal(&err),
        };
        if started.elapsed().as_millis() >= 100 {
            tracing::debug!(
                elapsed_ms = started.elapsed().as_millis(),
                group_count = group_ids.len(),
                "slow partial_overlaps request"
            );
        }
        Reply::single(Response::PartialOverlaps(overlaps))
    }

    fn cross_group_conflicts(&self, group_ids: &[i64]) -> Reply {
        let conflicts = self.with_read_db(|db| {
            let groups = DuplicateGroupsRepo::new(db.conn());
            let files = FilesRepo::new(db.conn());
            let mut out = Vec::new();
            let mut seen_files = std::collections::HashSet::new();
            // 요청 순서·구성원 순서대로 고유 파일을 모은 뒤, 소속 그룹은 파일마다가 아니라 한 번에 읽는다.
            let mut ordered_files = Vec::new();
            for &group_id in group_ids {
                for file_id in groups.list_members(group_id)? {
                    if seen_files.insert(file_id) {
                        ordered_files.push(file_id);
                    }
                }
            }
            let mut containing_by_file: HashMap<FileId, Vec<_>> = HashMap::new();
            for (file_id, group) in groups.find_groups_containing_many(&ordered_files)? {
                containing_by_file.entry(file_id).or_default().push(group);
            }
            for file_id in ordered_files {
                let containing = containing_by_file.remove(&file_id).unwrap_or_default();
                if containing.len() < 2 {
                    continue;
                }
                let mut any_best = false;
                let mut any_candidate = false;
                let memberships: Vec<GroupRole> = containing
                    .iter()
                    .map(|g| {
                        let is_best = g.best_file_id == Some(file_id);
                        if is_best {
                            any_best = true;
                        } else {
                            any_candidate = true;
                        }
                        GroupRole {
                            group_id: g.id,
                            trust: db_to_ipc_trust(g.trust_level),
                            is_best,
                        }
                    })
                    .collect();
                if any_best
                    && any_candidate
                    && let Some(record) = files.get(file_id)?
                {
                    out.push(CrossGroupConflict {
                        file_id: file_id.0,
                        path: record.path.as_str().to_owned(),
                        memberships,
                    });
                }
            }
            Ok(out)
        });
        match conflicts {
            Ok(conflicts) => Reply::single(Response::CrossGroupConflicts(conflicts)),
            Err(err) => internal(&err),
        }
    }

    fn action(&self, action: Action) -> Reply {
        // 진입 차단보다 먼저 명령 순서를 정해 초기화와 대기 중 제어의 교착을 피한다.
        let _command = if matches!(
            &action,
            Action::StartAll | Action::PauseAll | Action::StopAll | Action::ResetAll
        ) {
            if let Some(controller) = &self.run_controller {
                let Some(guard) = controller.command_guard() else {
                    return Reply::single(Response::Action(ActionResult {
                        accepted: false,
                        detail: "다른 실행 제어가 진행 중입니다. 완료 후 다시 시도해 주세요."
                            .to_owned(),
                        code: Some("COMMAND_IN_PROGRESS".to_owned()),
                        params: ParamMap::new(),
                    }));
                };
                Some(guard)
            } else {
                None
            }
        } else {
            None
        };
        // 초기화 자신은 배타 진입한다.
        let _work = if matches!(
            &action,
            Action::ResetAll | Action::OperationArtifactCleanup { .. }
        ) {
            None
        } else {
            let Some(work) = self.throttle_control.work_barrier.enter() else {
                return reset_in_progress_reply();
            };
            Some(work)
        };
        self.dispatch_action(action)
    }

    fn dispatch_action(&self, action: Action) -> Reply {
        let mut journal = matches!(
            &action,
            Action::MoveToTrash(_)
                | Action::DeletePermanent(_)
                | Action::ReplaceWithLink { .. }
                | Action::DeleteRedownloaded { .. }
                | Action::UndoLastDelete { .. }
                | Action::KeepRedownloads { .. }
                | Action::UndoKeepRedownloads { .. }
        )
        .then(|| {
            self.journal_ops
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        if !matches!(&action, Action::UndoKeepRedownloads { .. })
            && let Some(slot) = journal.as_deref_mut()
        {
            *slot = None;
        }
        match action {
            Action::OperationArtifactCleanup {
                preview_token,
                confirmed,
            } => self.cleanup_operation_artifacts(&preview_token, confirmed),
            Action::Rescan { path } => self.enqueue_rescan(&path),
            Action::ForceRescan { path } => self.enqueue_force_rescan(&path),
            Action::MoveToTrash(req) => self.delete_files(&req, DeleteMode::Trash),
            Action::DeletePermanent(req) => self.delete_files(&req, DeleteMode::Permanent),
            Action::ReplaceWithLink { request, kind } => self.replace_with_link(&request, kind),
            Action::ResolveMissingHold {
                dir_key,
                revision,
                action,
            } => self.resolve_missing_hold(&dir_key, revision, action),
            Action::DeleteRedownloaded {
                file_ids,
                permanent,
            } => self.delete_redownloaded(
                &file_ids,
                if permanent {
                    DeleteMode::Permanent
                } else {
                    DeleteMode::Trash
                },
            ),
            Action::KeepRedownloads { mut file_ids } => self.keep_redownloads(
                &mut file_ids,
                journal.as_deref_mut().expect("journal locked"),
            ),
            Action::UndoKeepRedownloads { undo_token } => {
                self.undo_keep(&undo_token, journal.as_deref_mut().expect("journal locked"))
            }
            Action::SetSettings(settings) => self.set_settings(&settings),
            Action::UndoLastDelete { expected_batch_id } => {
                self.undo_last_delete(expected_batch_id)
            }
            Action::ExportDiagnostics { dest } => Self::export_diagnostics(&dest),
            Action::StartAll => self.start_all(),
            Action::PauseAll => self.pause_all(),
            Action::StopAll => self.stop_all(),
            Action::ResetAll => self.reset_all(),
            Action::SetReviewDecision { file_ids, decision } => {
                self.review_decision(&file_ids, Some(decision))
            }
            Action::ClearReviewDecision { file_ids } => self.review_decision(&file_ids, None),
            Action::BulkSetReviewDecision { groups, decision } => {
                self.bulk_review_decision(&groups, Some(decision))
            }
            Action::BulkClearReviewDecision { groups } => self.bulk_review_decision(&groups, None),
            Action::RestoreReviewDecisions { groups, decisions } => {
                self.restore_review_decisions(&groups, &decisions)
            }
            Action::RelocateFolder { old, new, apply } => {
                self.relocate_folder_reply(&old, &new, apply)
            }
            Action::SuggestRelocation { new } => self.suggest_relocation_reply(&new),
            Action::ClearLearnedEmbeddings => self.clear_learned_embeddings(),
            Action::SetPrecisePaused { paused } => self.set_precise_paused(paused),
        }
    }

    fn set_precise_paused(&self, paused: bool) -> Reply {
        let was_paused = self.throttle_control.is_precise_paused();
        self.throttle_control.set_precise_paused(paused);
        if !paused && was_paused && self.throttle_control.precise_scan_enabled() {
            self.throttle_control.request_learned_backfill();
            self.throttle_control.set_precise_pass_due(true);
            self.throttle_control.request_rematch();
        }
        self.throttle_control.coordinator_wake.notify();
        Reply::single(Response::PrecisePaused(paused))
    }

    fn clear_learned_embeddings(&self) -> Reply {
        if self.throttle_control.precise_scan_enabled() {
            return Reply::single(Response::Error(IpcError::new(
                IpcErrorKind::BadRequest,
                "learned.clear_while_precise_enabled",
                "cannot clear learned embeddings while precise scan is enabled",
            )));
        }
        let cleared = self.with_db_mut(|db| {
            db.transaction(|tx| {
                dupesift_db::repo::LearnedRelationsRepo::new(tx).clear_all()?;
                let count = dupesift_db::repo::LearnedEmbeddingsRepo::new(tx).delete_all()?;
                dupesift_db::repo::FingerprintSignalsRepo::new(tx).clear_audio()?;
                SystemMetadataRepo::new(tx).delete("precise_last_pass_finished_at")?;
                Ok(count)
            })
        });
        match cleared {
            Ok(count) => {
                self.throttle_control.set_precise_last_pass_finished_at(0);
                Reply::single(Response::LearnedEmbeddingsCleared(count))
            }
            Err(err) => internal(&err),
        }
    }

    /// `file_ids` 사이의 모든 쌍에 판단을 저장하거나(`Some`) 지운다(`None`). 묶음 목록이 판단을 반영하도록
    /// 같은 트랜잭션에서 `groups_revision`을 올린다.
    fn review_decision(&self, file_ids: &[i64], decision: Option<ReviewDecision>) -> Reply {
        if !(2..=MAX_REVIEW_FILES).contains(&file_ids.len()) {
            let mut params = ParamMap::new();
            params.insert("max".to_owned(), MAX_REVIEW_FILES.to_string());
            return Reply::single(Response::Action(ActionResult {
                accepted: false,
                detail: format!("review decision needs 2..={MAX_REVIEW_FILES} files"),
                code: Some("REVIEW_NEEDS_FILES".to_owned()),
                params,
            }));
        }
        let ids: Vec<FileId> = file_ids.iter().copied().map(FileId).collect();
        let decision = decision.map(db_review_decision);
        let now = unix_now();
        let outcome = self.with_db_mut(|db| {
            db.transaction(|conn| {
                if !review_files_active(&FilesRepo::new(conn), &ids)? {
                    return Ok(None);
                }
                let repo = ReviewDecisionsRepo::new(conn);
                let pairs = match decision {
                    Some(d) => repo.set_for_files(&ids, d, now)?,
                    None => repo.clear_for_files(&ids)?,
                };
                SystemMetadataRepo::new(conn).bump_groups_revision()?;
                Ok(Some(pairs))
            })
        });
        match outcome {
            Ok(None) => review_files_inactive_reply(),
            Ok(Some(pairs)) => {
                let mut params = ParamMap::new();
                params.insert("pairs".to_owned(), pairs.to_string());
                Reply::single(Response::Action(ActionResult {
                    accepted: true,
                    detail: format!("{pairs} pairs"),
                    code: Some("REVIEW_PAIRS_UPDATED".to_owned()),
                    params,
                }))
            }
            Err(err) => internal(&err),
        }
    }

    fn bulk_review_decision(&self, groups: &[Vec<i64>], decision: Option<ReviewDecision>) -> Reply {
        if let Some(rejected) = review_groups_rejection(groups) {
            return rejected;
        }
        let db_decision = decision.map(db_review_decision);
        let now = unix_now();
        let outcome = self.with_db_mut(|db| {
            db.transaction(|conn| {
                let files_repo = FilesRepo::new(conn);
                let id_groups: Vec<Vec<FileId>> = groups
                    .iter()
                    .map(|g| g.iter().copied().map(FileId).collect())
                    .collect();
                // Validate every group before writing so a rejection leaves nothing changed.
                for ids in &id_groups {
                    if !review_files_active(&files_repo, ids)? {
                        return Ok(None);
                    }
                }
                let repo = ReviewDecisionsRepo::new(conn);
                let mut total_pairs: usize = 0;
                for ids in &id_groups {
                    let pairs = match db_decision {
                        Some(d) => repo.set_for_files(ids, d, now)?,
                        None => repo.clear_for_files(ids)?,
                    };
                    total_pairs = total_pairs.saturating_add(pairs);
                }
                SystemMetadataRepo::new(conn).bump_groups_revision()?;
                Ok(Some(total_pairs))
            })
        });
        match outcome {
            Ok(None) => review_files_inactive_reply(),
            Ok(Some(pairs)) => {
                let mut params = ParamMap::new();
                params.insert("pairs".to_owned(), pairs.to_string());
                Reply::single(Response::Action(ActionResult {
                    accepted: true,
                    detail: format!("{pairs} pairs"),
                    code: Some("REVIEW_PAIRS_UPDATED".to_owned()),
                    params,
                }))
            }
            Err(err) => internal(&err),
        }
    }

    fn review_pair_decisions(&self, groups: &[Vec<i64>]) -> Reply {
        if let Some(rejected) = review_groups_rejection(groups) {
            return rejected;
        }
        let pairs = self.with_read_db(|db| {
            let repo = ReviewDecisionsRepo::new(db.conn());
            let mut out = std::collections::BTreeMap::new();
            for file_ids in groups {
                let ids: Vec<FileId> = file_ids.iter().copied().map(FileId).collect();
                out.extend(
                    repo.list_valid_among(&ids)?
                        .into_iter()
                        .map(|pair| ((pair.a.0, pair.b.0), ipc_review_decision(pair.decision))),
                );
            }
            Ok(out)
        });
        match pairs {
            Ok(pairs) => Reply::single(Response::ReviewPairDecisions(
                pairs
                    .into_iter()
                    .map(|((file_a, file_b), decision)| ReviewPairDecision {
                        file_a,
                        file_b,
                        decision,
                    })
                    .collect(),
            )),
            Err(err) => internal(&err),
        }
    }

    /// Clears every pair inside `groups` and writes `decisions` back, so an undo returns each pair
    /// to the decision it had (or to none) before the last change.
    fn restore_review_decisions(
        &self,
        groups: &[Vec<i64>],
        decisions: &[ReviewPairDecision],
    ) -> Reply {
        if let Some(rejected) = review_groups_rejection(groups) {
            return rejected;
        }
        let inside = |a: i64, b: i64| {
            a != b
                && groups
                    .iter()
                    .any(|group| group.contains(&a) && group.contains(&b))
        };
        if !decisions.iter().all(|d| inside(d.file_a, d.file_b)) {
            return Reply::single(Response::Action(ActionResult {
                accepted: false,
                detail: "restored pairs must lie inside the given groups".to_owned(),
                code: Some("REVIEW_NEEDS_FILES".to_owned()),
                params: ParamMap::new(),
            }));
        }
        let now = unix_now();
        let outcome = self.with_db_mut(|db| {
            db.transaction(|conn| {
                let files_repo = FilesRepo::new(conn);
                let id_groups: Vec<Vec<FileId>> = groups
                    .iter()
                    .map(|g| g.iter().copied().map(FileId).collect())
                    .collect();
                for ids in &id_groups {
                    if !review_files_active(&files_repo, ids)? {
                        return Ok(None);
                    }
                }
                let repo = ReviewDecisionsRepo::new(conn);
                for ids in &id_groups {
                    repo.clear_for_files(ids)?;
                }
                for d in decisions {
                    repo.set_for_files(
                        &[FileId(d.file_a), FileId(d.file_b)],
                        db_review_decision(d.decision),
                        now,
                    )?;
                }
                SystemMetadataRepo::new(conn).bump_groups_revision()?;
                Ok(Some(decisions.len()))
            })
        });
        match outcome {
            Ok(None) => review_files_inactive_reply(),
            Ok(Some(pairs)) => {
                let mut params = ParamMap::new();
                params.insert("pairs".to_owned(), pairs.to_string());
                Reply::single(Response::Action(ActionResult {
                    accepted: true,
                    detail: format!("{pairs} pairs restored"),
                    code: Some("REVIEW_PAIRS_UPDATED".to_owned()),
                    params,
                }))
            }
            Err(err) => internal(&err),
        }
    }

    fn export_diagnostics(dest: &str) -> Reply {
        let records = crate::diagnostics::recent_log_records();
        match crate::diagnostics::write_diagnostic_bundle(&records, std::path::Path::new(dest)) {
            Ok(_) => {
                tracing::info!(
                    stage = "diagnostics",
                    count = records.len(),
                    "diagnostic bundle exported",
                );
                let mut params = ParamMap::new();
                params.insert("count".to_owned(), records.len().to_string());
                Reply::single(Response::Action(ActionResult {
                    accepted: true,
                    detail: format!("{} log event(s) exported", records.len()),
                    code: Some("DIAGNOSTICS_EXPORTED".to_owned()),
                    params,
                }))
            }
            Err(err) => {
                tracing::warn!(stage = "diagnostics", error = %err, "diagnostic bundle export failed");
                let mut params = ParamMap::new();
                params.insert("error".to_owned(), err.to_string());
                Reply::single(Response::Action(ActionResult {
                    accepted: false,
                    detail: format!("export failed: {err}"),
                    code: Some("DIAGNOSTICS_EXPORT_FAILED".to_owned()),
                    params,
                }))
            }
        }
    }

    fn failed_tasks(&self, limit: u32) -> Reply {
        let tasks = self.with_read_db(|db| {
            let repo = TaskQueueRepo::new(db.conn());
            let files = FilesRepo::new(db.conn());
            let failed_rows: Vec<(dupesift_db::repo::Task, String)> = repo
                .list_by_state(TaskState::Failed)?
                .into_iter()
                .filter(|task| task.priority >= 0)
                .filter_map(|task| task_path(&task).map(|path| (task, path)))
                .collect();
            let failed_paths: Vec<NormalizedPath> = failed_rows
                .iter()
                .map(|(_, path)| NormalizedPath::from_storage(path.clone()))
                .collect();
            let active_hashed = files.active_hashed_paths_in(&failed_paths)?;
            let mut by_path: std::collections::HashMap<String, FailedTask> =
                std::collections::HashMap::new();
            for (task, path) in failed_rows {
                if active_hashed.contains(&NormalizedPath::from_storage(path.clone()).compare_key())
                {
                    continue;
                }
                let attempts = u32::try_from(task.attempts).unwrap_or(0);
                let reason = task.last_error.unwrap_or_else(|| "task failed".to_owned());
                match by_path.get_mut(&path) {
                    Some(entry) => {
                        entry.attempts = entry.attempts.saturating_add(attempts);
                        entry.task_id = task.id;
                        entry.reason = reason;
                    }
                    None => {
                        by_path.insert(
                            path.clone(),
                            FailedTask {
                                task_id: task.id,
                                path,
                                reason,
                                attempts,
                            },
                        );
                    }
                }
            }
            let mut out: Vec<FailedTask> = by_path.into_values().collect();
            out.sort_by_key(|t| std::cmp::Reverse(t.task_id));
            out.truncate(limit as usize);
            Ok(out)
        });
        match tasks {
            Ok(tasks) => Reply::single(Response::FailedTasks(tasks)),
            Err(err) => internal(&err),
        }
    }

    /// Probes devices with FFmpeg on the first request only (each probe is time-bounded), so opening the
    /// Options page repeatedly does not spawn FFmpeg again. A GPU added while the daemon runs appears
    /// after a restart.
    fn hwaccel_devices(&self) -> Reply {
        static DEVICES: std::sync::OnceLock<Vec<dupesift_ipc::HwaccelDevice>> =
            std::sync::OnceLock::new();
        let devices = DEVICES.get_or_init(|| {
            let Some(bins) = self.thumbnails.as_ref().and_then(|t| t.ffmpeg()) else {
                return Vec::new();
            };
            dupesift_parser::fallback::list_hardware_decode_devices(bins)
                .into_iter()
                .map(|d| dupesift_ipc::HwaccelDevice {
                    id: d.id,
                    label: d.label,
                    available: d.available,
                    reason: d.reason,
                })
                .collect()
        });
        Reply::single(Response::HwaccelDevices(devices.clone()))
    }
}

pub(crate) fn reconcile_deleted_under_root(
    db: &Database,
    root: &NormalizedPath,
    on_disk: &std::collections::HashSet<String>,
) -> Result<Vec<ChangeTask>> {
    let db_active = FilesRepo::new(db.conn()).list_active_paths_under_root(root)?;
    let native_root = root.to_native_path();
    let mut probe = crate::reconcile::MissingProbe::new(&native_root);
    let mut removes = Vec::new();
    for db_path in db_active {
        if !on_disk.contains(db_path.as_str()) {
            let native = db_path.to_native_path();
            if probe.is_missing(&native) {
                removes.push(ChangeTask {
                    path: db_path,
                    change: ChangeKind::Remove,
                    size_bytes: 0,
                });
            }
        }
    }
    if probe.still_online() {
        probe.record_holds(db.conn(), true, unix_now())?;
    } else {
        removes.clear();
    }
    Ok(removes)
}

#[cfg(test)]
pub(crate) fn force_rescan_teardown(db: &mut Database, changes: &[ChangeTask]) -> Result<usize> {
    let now = unix_now();
    db.transaction(|conn| force_rescan_teardown_into(conn, changes, now))
}

pub(crate) fn force_rescan_teardown_into(
    conn: &rusqlite::Connection,
    changes: &[ChangeTask],
    now: i64,
) -> Result<usize> {
    let files = FilesRepo::new(conn);
    let groups = DuplicateGroupsRepo::new(conn);
    let fingerprints = FingerprintsRepo::new(conn);
    let regroup = dupesift_db::repo::RegroupQueueRepo::new(conn);
    let mut torn_down = 0usize;
    let mut groups_changed = false;
    for change in changes {
        if !matches!(change.change, ChangeKind::ForceUpsert) {
            continue;
        }
        let Some(existing) = files.find_by_path(&change.path)? else {
            continue;
        };
        for group in groups.find_groups_containing(existing.id)? {
            delete::queue_near_survivors_for_regroup(&groups, &regroup, &group, existing.id, now)?;
            groups.remove_member(group.id, existing.id)?;
            groups_changed = true;
            if !groups.has_at_least_two_members(group.id)? {
                groups.delete(group.id)?;
            }
        }
        fingerprints.delete(existing.id)?;
        files.clear_content_hash(existing.id)?;
        regroup.mark(existing.id, now)?;
        torn_down += 1;
    }
    // 화면·클러스터 캐시는 이 값의 변화로만 다시 읽는다. 일시정지 중에는 다음 매칭 패스가 늦게 오므로
    // 그룹을 바꾼 이 트랜잭션에서 올린다.
    if groups_changed {
        SystemMetadataRepo::new(conn).bump_groups_revision()?;
    }
    Ok(torn_down)
}

/// `path`가 `root` 자신이거나 그 아래인지. Windows는 대소문자를 무시한다(경로 비교 키).
pub(crate) fn path_under_root(path: &str, root: &str) -> bool {
    let path = storage_compare_key(path);
    let root = storage_compare_key(root);
    let root = root.trim_end_matches('/');
    path == root
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// `NormalizedPath::from_storage(s).compare_key()`와 같은 키(Windows는 `\`를 `/`로 본다).
/// 이미 정규화된 입력은 한 번만 복사한다.
fn storage_compare_key(s: &str) -> String {
    if cfg!(windows) && s.contains('\\') {
        dupesift_core::path_compare_key(&s.replace('\\', "/"))
    } else {
        dupesift_core::path_compare_key(s)
    }
}

/// 등록 폴더 아래에서 제외 규칙에 걸리는 폴더 안에 있는 파일인지. 탐색기가 건너뛰는 규칙과 같다
/// (`ScanOptions::is_excluded_dir_name`, 등록 폴더 자신은 검사하지 않는다).
pub(crate) fn path_is_excluded(path: &str, roots: &[String], rules: &[String]) -> bool {
    let options = dupesift_scanner::ScanOptions::default().with_excludes(rules);
    let parts: Vec<&str> = path.split('/').collect();
    roots.iter().any(|root| {
        // 등록 폴더 아래인지는 경로 조각마다 비교 키로 보고(Windows 대소문자 무시), 그 아래 폴더 이름은
        // 원래 표기로 제외 규칙과 비교한다(탐색기와 같은 규칙).
        let root = NormalizedPath::from_storage(root.clone());
        let root_parts: Vec<&str> = root.as_str().trim_end_matches('/').split('/').collect();
        parts.len() > root_parts.len()
            && root_parts.iter().zip(&parts).all(|(r, p)| {
                dupesift_core::path_compare_key(r) == dupesift_core::path_compare_key(p)
            })
            && parts[root_parts.len()..parts.len() - 1]
                .iter()
                .any(|dir| options.is_excluded_dir_name(dir))
    })
}

#[cfg(windows)]
fn path_unsupported_for_delete(path: &str) -> bool {
    matches!(
        path.strip_prefix("//"),
        Some(rest) if rest.starts_with("?/") || rest == "?" || rest.starts_with("./") || rest == "."
    )
}

#[cfg(not(windows))]
fn path_unsupported_for_delete(_path: &str) -> bool {
    false
}

fn fs_mtime_ns(meta: &std::fs::Metadata) -> Option<i64> {
    dupesift_core::metadata_mtime_nanos(meta)
}

pub(crate) fn file_matches_on_disk_revision(record: &FileRecord) -> bool {
    let native = record.path.to_native_path();
    std::fs::metadata(&native).is_ok_and(|meta| {
        meta.is_file()
            && i64::try_from(meta.len()).ok() == Some(record.size_bytes)
            && fs_mtime_ns(&meta) == Some(record.mtime_ns)
    })
}

const SLOW_CALL_THRESHOLD_MS: u64 = 50;

use dupesift_core::duration_ms;

fn record_db_access(lane: &'static str, wait_ms: u64, hold_ms: u64) {
    if wait_ms > SLOW_CALL_THRESHOLD_MS || hold_ms > SLOW_CALL_THRESHOLD_MS {
        tracing::info!(lane, wait_ms, hold_ms, "db lock wait/hold");
    } else {
        tracing::trace!(lane, wait_ms, hold_ms, "db lock wait/hold");
    }
}

fn request_kind(request: &Request) -> &'static str {
    match request {
        Request::OperationArtifactList => "operation_artifact_list",
        Request::OperationArtifactPreview { .. } => "operation_artifact_preview",
        Request::Progress => "progress",
        Request::Action(_) => "action",
        Request::PartialOverlaps { .. } => "partial_overlaps",
        Request::GetSettings => "get_settings",
        Request::ClusterSummaries { .. } => "cluster_summaries",
        Request::ClusterStats { .. } => "cluster_stats",
        Request::ClusterTabCounts { .. } => "cluster_tab_counts",
        Request::ClusterChanges { .. } => "cluster_changes",
        Request::ClusterPage { .. } => "cluster_page",
        Request::FailedTasks { .. } => "failed_tasks",
        Request::CrossGroupConflicts { .. } => "cross_group_conflicts",
        Request::FolderStats => "folder_stats",
        Request::ListRedownloads => "list_redownloads",
        Request::CountRedownloads => "count_redownloads",
        Request::ClusterLocate { .. } => "cluster_locate",
        Request::ListHwaccelDevices => "list_hwaccel_devices",
        Request::ListMissingHolds => "list_missing_holds",
        Request::ComparisonEvidence { .. } => "comparison_evidence",
        Request::ReviewPairDecisions { .. } => "review_pair_decisions",
        Request::ClusterSearch { .. } => "cluster_search",
        Request::ClusterSearchStats { .. } => "cluster_search_stats",
    }
}

impl DaemonRequestHandler {
    /// Runs actions in order, like `handle(Request::Action(..))` each, but waits for the
    /// library view once at the end instead of after every action. A bulk delete of 257 groups
    /// spent about 3 s of 5.2 s in those per-group waits.
    pub fn handle_actions(&self, actions: Vec<Action>) -> Vec<Reply> {
        let replies = actions
            .into_iter()
            .map(|action| {
                let reply = self.action(action);
                self.invalidate_progress_cache();
                reply
            })
            .collect();
        self.publish_after_action();
        replies
    }

    /// Undoes delete batches newest first (`batch_ids` ends with the newest) and stops at the
    /// first one that does not restore. One trash listing and one library view wait per call;
    /// 173 single undos spent about 7 s of 17 s on those.
    pub fn undo_delete_batches(&self, batch_ids: &[i64]) -> Vec<Reply> {
        let replies = self.undo_batches(batch_ids);
        self.invalidate_progress_cache();
        self.publish_after_action();
        replies
    }
}

impl RequestHandler for DaemonRequestHandler {
    fn handle(&self, request: Request) -> Reply {
        let kind = request_kind(&request);
        let started = std::time::Instant::now();
        let reply = match request {
            Request::OperationArtifactList => self.operation_artifacts_reply(None),
            Request::OperationArtifactPreview { artifact_ids } => {
                self.operation_artifacts_reply(Some(&artifact_ids))
            }
            Request::Progress => self.progress(),
            Request::Action(action) => {
                let reply = self.action(action);
                self.invalidate_progress_cache();
                self.publish_after_action();
                reply
            }
            Request::PartialOverlaps { group_ids } => self.partial_overlaps(&group_ids),
            Request::GetSettings => self.get_settings(),
            Request::ClusterSummaries {
                trust,
                limit,
                offset,
                review,
            } => self.cluster_summaries(trust, limit, offset, review),
            Request::ClusterStats { trust, review } => self.cluster_stats(trust, review),
            Request::ClusterTabCounts { trust, review } => self.cluster_tab_counts(trust, review),
            Request::ClusterPage {
                query,
                limit,
                offset,
            } => match self.cluster_page(&query, limit, offset) {
                Ok(page) => Reply::single(Response::ClusterPage(page)),
                Err(err) => internal(&err),
            },
            Request::ClusterChanges {
                query,
                base_token,
                limit,
            } => match self.cluster_changes(&query, base_token, limit) {
                Ok(changes) => Reply::single(Response::ClusterChanges(changes)),
                Err(err) => internal(&err),
            },
            Request::ClusterLocate { group_id, reviews } => {
                match self.cluster_locate(group_id, &reviews) {
                    Ok(location) => Reply::single(Response::ClusterLocation(location)),
                    Err(err) => internal(&err),
                }
            }
            Request::CountRedownloads => {
                match self.with_read_db(|db| FilesRepo::new(db.conn()).count_redownloads()) {
                    Ok(count) => Reply::single(Response::RedownloadCount(count)),
                    Err(err) => internal(&err),
                }
            }
            Request::FailedTasks { limit } => self.failed_tasks(limit),
            Request::CrossGroupConflicts { group_ids } => self.cross_group_conflicts(&group_ids),
            Request::FolderStats => self.folder_stats(),
            Request::ListRedownloads => self.list_redownloads(),
            Request::ListHwaccelDevices => self.hwaccel_devices(),
            Request::ListMissingHolds => self.list_missing_holds(),
            Request::ComparisonEvidence {
                left_file_id,
                right_file_id,
            } => self.comparison_evidence(left_file_id, right_file_id),
            Request::ReviewPairDecisions { groups } => self.review_pair_decisions(&groups),
            Request::ClusterSearch {
                trust,
                review,
                search,
                sort,
                limit,
                offset,
            } => self.cluster_search(trust, review, search.as_deref(), sort, limit, offset),
            Request::ClusterSearchStats {
                trust,
                review,
                search,
            } => self.cluster_search_stats(trust, review, search.as_deref()),
        };
        let elapsed_ms = duration_ms(started.elapsed());
        if elapsed_ms > SLOW_CALL_THRESHOLD_MS {
            tracing::info!(kind, elapsed_ms, "ipc handler duration");
        } else {
            tracing::trace!(kind, elapsed_ms, "ipc handler duration");
        }
        reply
    }
}

/// 묶음 ID: 구성원 파일 집합의 해시(53비트, JS 수로 정확히 표현된다). 그룹 ID는 매칭 패스마다 새로
/// 만들어져 첫 그룹 ID를 묶음 ID로 쓰면 매칭 중 ID가 계속 바뀌었고, UI의 선택·카드·목록 순서 유지가 모두
/// 풀렸다(유사(추정) 800개에서 선택·썸네일이 안 되는 증상, 2026-10-17). 같은 구성원 집합이 두 번 나오면 뒤의
/// 것에 salt를 더해 겹치지 않게 한다(목록 순서가 결정적이라 ID도 결정적이다). 가장 작은 구성원 ID는 한 파일이
/// 여러 묶음(전이 묶음과 유사(추정) fan-out)에 들어가 겹쳐서 쓰지 않는다.
fn stable_cluster_ids(clusters: &[(Cluster, ReviewStatus)]) -> Vec<i64> {
    const ID_MASK: u64 = (1 << 53) - 1;
    let mut seen = std::collections::HashSet::new();
    clusters
        .iter()
        .map(|(cluster, _)| {
            let mut members: Vec<i64> = cluster.members.iter().map(|m| m.file_id.0).collect();
            members.sort_unstable();
            let mut salt = 0u64;
            loop {
                // FNV-1a 64
                let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                for byte in salt
                    .to_le_bytes()
                    .into_iter()
                    .chain(members.iter().flat_map(|m| m.to_le_bytes()))
                {
                    h = (h ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
                }
                let id = i64::try_from((h & ID_MASK).max(1)).unwrap_or(1);
                if seen.insert(id) {
                    break id;
                }
                salt += 1;
            }
        })
        .collect()
}

fn cluster_all_tagged_intro_outro(cluster: &Cluster, tagged: &HashMap<i64, bool>) -> bool {
    !cluster.group_ids.is_empty()
        && cluster
            .group_ids
            .iter()
            .all(|gid| tagged.get(gid).copied().unwrap_or(false))
}

#[cfg(test)]
pub(crate) fn cluster_best(
    groups: &DuplicateGroupsRepo<'_>,
    cluster: &Cluster,
) -> Result<Option<i64>> {
    let mut chosen: Option<(i64, i64)> = None;
    for &gid in &cluster.group_ids {
        if let Some(group) = groups.get(gid)?
            && group.trust_level == cluster.representative_trust
            && let Some(best) = group.best_file_id
        {
            let keep = chosen.is_none_or(|(prev_gid, _)| gid < prev_gid);
            if keep {
                chosen = Some((gid, best.0));
            }
        }
    }
    Ok(chosen.map(|(_, best)| best))
}

fn orient_clip_source(pmih: &PartialMihRepo<'_>, a: FileId, b: FileId) -> Result<(FileId, FileId)> {
    let ca = pmih.scene_count(a)?;
    let cb = pmih.scene_count(b)?;
    Ok(match (ca, cb) {
        (Some(ca), Some(cb)) if cb < ca => (b, a),
        _ => (a, b),
    })
}

fn task_path(task: &dupesift_db::repo::Task) -> Option<String> {
    task.payload
        .as_deref()
        .and_then(|bytes| ChangeTask::from_payload(bytes).ok())
        .map(|change| change.path.as_str().to_owned())
}

fn reclaimable_from_totals(total: i64, max: Option<i64>, best_size: Option<i64>) -> u64 {
    let Some(kept) = best_size.or(max) else {
        return 0;
    };
    u64::try_from(total - kept).unwrap_or(0)
}

/// Computes `(reclaimable_bytes, max_size_bytes)` in a single pass without allocation.
/// Keeps the first entry marked best, or the largest entry when none is marked best.
fn calculate_reclaimable_with_max(entries: impl IntoIterator<Item = (i64, bool)>) -> (u64, i64) {
    let mut total: i64 = 0;
    let mut max: Option<i64> = None;
    let mut best_size: Option<i64> = None;
    for (size, is_best) in entries {
        total += size;
        max = Some(max.map_or(size, |current| current.max(size)));
        if best_size.is_none() && is_best {
            best_size = Some(size);
        }
    }
    (
        reclaimable_from_totals(total, max, best_size),
        max.unwrap_or(0),
    )
}

#[cfg(test)]
fn calculate_reclaimable(all_sizes: &[i64], best_size: Option<i64>) -> u64 {
    let mut total: i64 = 0;
    let mut max: Option<i64> = None;
    for &size in all_sizes {
        total += size;
        max = Some(max.map_or(size, |current| current.max(size)));
    }
    reclaimable_from_totals(total, max, best_size)
}

#[cfg(test)]
fn reclaimable_within(sizes: &[i64]) -> u64 {
    calculate_reclaimable_with_max(sizes.iter().map(|&size| (size, false))).0
}

fn file_record_to_detail(
    record: &FileRecord,
    is_best: bool,
    thumbnail: Option<String>,
) -> FileDetail {
    FileDetail {
        file_id: record.id.0,
        path: record.path.as_str().to_owned(),
        size_bytes: record.size_bytes,
        width: record.resolution.map(|r| r.width),
        height: record.resolution.map(|r| r.height),
        duration_ms: record
            .duration
            .map(dupesift_core::types::VideoDuration::as_millis),
        bitrate_bps: record.bitrate_bps,
        codec: record.codec.as_ref().map(|c| c.short_name().to_owned()),
        container: record.container.clone(),
        is_best,
        thumbnail,
        thumbnail_revision: crate::thumbnails::thumbnail_revision(
            &crate::thumbnails::thumbnail_key(
                record.path.as_str(),
                record.size_bytes,
                record.mtime_ns,
                record.content_hash.as_ref(),
                record.quick_hash.as_ref(),
            ),
            crate::thumbnails::ThumbnailFrame::for_request(
                None,
                record.duration.map_or(0, VideoDuration::as_millis),
            ),
        ),
    }
}

fn internal(err: &dupesift_core::Error) -> Reply {
    Reply::single(Response::Error(IpcError::from_core(
        IpcErrorKind::Internal,
        err,
    )))
}

/// True when every requested review file is distinct (at least two) and still active.
fn db_review_decision(decision: ReviewDecision) -> DbReviewDecision {
    match decision {
        ReviewDecision::NotDuplicate => DbReviewDecision::NotDuplicate,
        ReviewDecision::KeepBoth => DbReviewDecision::KeepBoth,
        ReviewDecision::Hold => DbReviewDecision::Hold,
    }
}

fn ipc_review_decision(decision: DbReviewDecision) -> ReviewDecision {
    match decision {
        DbReviewDecision::NotDuplicate => ReviewDecision::NotDuplicate,
        DbReviewDecision::KeepBoth => ReviewDecision::KeepBoth,
        DbReviewDecision::Hold => ReviewDecision::Hold,
    }
}

/// Rejection for a multi-group review request outside the group-count or per-group file limits.
fn review_groups_rejection(groups: &[Vec<i64>]) -> Option<Reply> {
    let (max, detail) = if groups.is_empty() || groups.len() > MAX_BULK_REVIEW_GROUPS {
        (
            MAX_BULK_REVIEW_GROUPS,
            format!("bulk review decision needs 1..={MAX_BULK_REVIEW_GROUPS} groups"),
        )
    } else if groups
        .iter()
        .any(|file_ids| !(2..=MAX_REVIEW_FILES).contains(&file_ids.len()))
    {
        (
            MAX_REVIEW_FILES,
            format!("review decision needs 2..={MAX_REVIEW_FILES} files"),
        )
    } else {
        return None;
    };
    let mut params = ParamMap::new();
    params.insert("max".to_owned(), max.to_string());
    Some(Reply::single(Response::Action(ActionResult {
        accepted: false,
        detail,
        code: Some("REVIEW_NEEDS_FILES".to_owned()),
        params,
    })))
}

struct KeepUndo {
    token: String,
    kept: Vec<dupesift_db::repo::KeptRedownload>,
}

fn review_files_active(
    files: &FilesRepo<'_>,
    ids: &[FileId],
) -> Result<bool, dupesift_core::Error> {
    let requested: BTreeSet<_> = ids.iter().copied().collect();
    Ok(requested.len() >= 2 && files.list_active_by_ids(ids)?.len() == requested.len())
}

/// Rejection when a review decision names files that were deleted or moved since the list loaded.
fn review_files_inactive_reply() -> Reply {
    Reply::single(Response::Action(ActionResult {
        accepted: false,
        detail: "review files are no longer active".to_owned(),
        code: Some("REVIEW_FILES_INACTIVE".to_owned()),
        params: ParamMap::new(),
    }))
}

/// Rejection for writes that arrive while `ResetAll` holds the work barrier.
fn reset_in_progress_reply() -> Reply {
    Reply::single(Response::Action(ActionResult {
        accepted: false,
        detail: "초기화 중입니다. 완료 후 다시 시도해 주세요.".to_owned(),
        code: Some("RESET_IN_PROGRESS".to_owned()),
        params: ParamMap::new(),
    }))
}

fn db_to_ipc_trust(trust: DbTrust) -> IpcTrust {
    match trust {
        DbTrust::Exact => IpcTrust::Exact,
        DbTrust::VeryLikely => IpcTrust::VeryLikely,
        DbTrust::Possible => IpcTrust::Possible,
    }
}

#[cfg(test)]
fn ipc_to_db_trust(trust: IpcTrust) -> DbTrust {
    match trust {
        IpcTrust::Exact => DbTrust::Exact,
        IpcTrust::VeryLikely => DbTrust::VeryLikely,
        IpcTrust::Possible => DbTrust::Possible,
    }
}

#[cfg(test)]
mod tests;
