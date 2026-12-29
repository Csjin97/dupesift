use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use dupesift_core::types::NormalizedPath;
use dupesift_ipc::{BestCopyMode, CpuThrottle, DaemonSettings};

use crate::bridge::path_under_root;
use crate::cancel_registry::CancelRegistry;

/// 매칭 실행에 필요한 설정 한 묶음. 매칭 작업마다 같은 스냅샷을 넘겨, 설정 필드가 늘어도
/// 매칭 스레드로의 전달이 빠지지 않게 한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchingSettings {
    pub partial: bool,
    pub partial_max_distance: u32,
    /// 매칭 병렬 계산(rayon)에 쓸 스레드 수. 성능 모드의 작업자 예산과 같다.
    pub threads: usize,
    /// 적용된(active) 추천본 모드. 저장만 된 새 모드는 작업 경계의 전체 재선정에서 쓴다.
    pub best_copy_mode: BestCopyMode,
}

#[derive(Debug)]
pub struct ThrottleControl {
    pub(crate) coordinator_wake: Arc<crate::coordinator_wake::CoordinatorWake>,
    pub(crate) watch_wake: crate::watch_inbox::WatchWake,
    pub(crate) matching_active: AtomicBool,
    pub(crate) active_analysis: Mutex<crate::AnalysisRequirements>,
    pub(crate) pending_analysis: Mutex<Option<crate::AnalysisRequirements>>,
    pub(crate) work_barrier: Arc<crate::work_barrier::WorkBarrier>,
    cooldown_floor_ns: AtomicU64,
    max_performance: AtomicBool,
    level: AtomicU8,
    idle_workers: AtomicUsize,
    io_budget_cap: AtomicUsize,
    partial_clips: AtomicBool,
    best_copy_mode: Mutex<BestCopyMode>,
    precise_scan: AtomicBool,
    gpu_inference: AtomicBool,
    /// Shared with the GPU check thread, which publishes its verdict the moment it ends.
    gpu_inference_fallback: Arc<RwLock<Option<String>>>,
    precise_extracting: AtomicUsize,
    precise_verifying: AtomicBool,
    precise_pass_due: AtomicBool,
    learned_retry_at: AtomicI64,
    analysis_backfill_requested: AtomicBool,
    learned_backfill_requested: AtomicBool,
    precise_last_pass_finished_at: AtomicI64,
    precise_paused: AtomicBool,
    precise_audio_available: AtomicBool,
    precise_unavailable: RwLock<Option<String>>,
    precise_model_id: RwLock<String>,
    /// 파일 처리와 무관하게 매칭만 다시 돌려야 할 때(매칭 설정 변경). 연속 요청은 하나로 합친다.
    rematch_requested: AtomicBool,
    indexing_paused: AtomicBool,
    removed_roots: Mutex<Vec<RemovedFolders>>,
    removed_cleanup_pending: AtomicBool,
    settings_generation: AtomicU64,
    pending_settings: Mutex<Option<(u64, DaemonSettings)>>,
    active_decodes: CancelRegistry<NormalizedPath>,
    io_throttle: Mutex<IoThrottleState>,
}

#[derive(Debug)]
pub(crate) struct RemovedFolders {
    pub(crate) roots: Vec<NormalizedPath>,
    pub(crate) kept: Vec<NormalizedPath>,
}

impl RemovedFolders {
    pub(crate) fn contains(&self, path: &NormalizedPath) -> bool {
        let covers = |root: &NormalizedPath| path_under_root(path.as_str(), root.as_str());
        self.roots.iter().any(covers) && !self.kept.iter().any(covers)
    }
}

impl Default for ThrottleControl {
    fn default() -> Self {
        let level = CpuThrottle::Balanced;
        let work_barrier = Arc::new(crate::work_barrier::WorkBarrier::default());
        Self {
            coordinator_wake: Arc::clone(&work_barrier.wake),
            watch_wake: crate::watch_inbox::WatchWake::default(),
            matching_active: AtomicBool::new(false),
            active_analysis: Mutex::new(crate::AnalysisRequirements::default()),
            pending_analysis: Mutex::new(None),
            work_barrier,
            cooldown_floor_ns: AtomicU64::new(0),
            max_performance: AtomicBool::new(false),
            level: AtomicU8::new(cpu_throttle_to_u8(level)),
            idle_workers: AtomicUsize::new(0),
            io_budget_cap: AtomicUsize::new(0),
            partial_clips: AtomicBool::new(false),
            best_copy_mode: Mutex::new(BestCopyMode::default()),
            precise_scan: AtomicBool::new(false),
            gpu_inference: AtomicBool::new(false),
            gpu_inference_fallback: Arc::new(RwLock::new(None)),
            precise_extracting: AtomicUsize::new(0),
            precise_verifying: AtomicBool::new(false),
            precise_pass_due: AtomicBool::new(false),
            learned_retry_at: AtomicI64::new(i64::MAX),
            analysis_backfill_requested: AtomicBool::new(false),
            learned_backfill_requested: AtomicBool::new(false),
            precise_last_pass_finished_at: AtomicI64::new(0),
            precise_paused: AtomicBool::new(false),
            precise_audio_available: AtomicBool::new(false),
            precise_unavailable: RwLock::new(None),
            precise_model_id: RwLock::new(crate::precise::model::MODEL_ID.to_owned()),
            rematch_requested: AtomicBool::new(false),
            indexing_paused: AtomicBool::new(false),
            removed_roots: Mutex::new(Vec::new()),
            removed_cleanup_pending: AtomicBool::new(false),
            settings_generation: AtomicU64::new(0),
            pending_settings: Mutex::new(None),
            active_decodes: CancelRegistry::default(),
            io_throttle: Mutex::new(IoThrottleState::default()),
        }
    }
}

const IO_THROTTLE_BURST_BYTES: u64 = 8 * 1024 * 1024;
const IO_THROTTLE_POLL: Duration = Duration::from_millis(50);

/// RAII guard tracking an in-flight learned extraction worker on [`ThrottleControl`].
pub struct PreciseExtractingGuard<'a>(&'a ThrottleControl);

impl Drop for PreciseExtractingGuard<'_> {
    fn drop(&mut self) {
        self.0.precise_extracting.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug)]
struct IoThrottleState {
    rate: u64,
    started: Instant,
    limiter: RateLimiter,
}

impl Default for IoThrottleState {
    fn default() -> Self {
        Self {
            rate: 1,
            started: Instant::now(),
            limiter: RateLimiter::new(1, IO_THROTTLE_BURST_BYTES, 0),
        }
    }
}

impl ThrottleControl {
    pub fn queue_analysis_requirements(&self, requirements: crate::AnalysisRequirements) {
        *self
            .pending_analysis
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(requirements);
        self.coordinator_wake.notify();
    }
    pub fn analysis_requirements(&self) -> crate::AnalysisRequirements {
        *self
            .active_analysis
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[must_use]
    pub fn is_matching_active(&self) -> bool {
        self.matching_active.load(Ordering::Acquire)
    }

    /// 설정이 새로 큐에 들어갈 때마다 오른다. 감시자는 이 값이 바뀐 때만 DB 설정을 다시 읽는다.
    pub fn settings_generation(&self) -> u64 {
        self.settings_generation.load(Ordering::Acquire)
    }

    pub fn queue_settings(&self, settings: DaemonSettings) -> u64 {
        let generation = self.settings_generation.fetch_add(1, Ordering::AcqRel) + 1;
        *self
            .pending_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((generation, settings));
        self.coordinator_wake.notify();
        self.watch_wake.notify();
        generation
    }

    /// 적용에 실패한 설정을 다음 작업 경계에서 다시 시도하도록 되돌려 놓는다. 그 사이 새로 저장된
    /// 설정이 있으면 그쪽이 최신이므로 덮지 않는다.
    pub(crate) fn retry_settings(&self, generation: u64, settings: DaemonSettings) {
        let mut pending = self
            .pending_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.is_none() {
            *pending = Some((generation, settings));
        }
    }

    #[must_use]
    pub fn settings_pending(&self) -> bool {
        self.pending_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn take_pending_settings(&self) -> Option<(u64, DaemonSettings)> {
        self.pending_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    // 실행 중인 매칭은 작업 스냅샷을 유지한다. 스레드 예산은 다음 매칭 작업부터 바뀐다.
    fn runtime_settings(
        &self,
        desired: &DaemonSettings,
        active: &DaemonSettings,
    ) -> DaemonSettings {
        let mut next = desired.clone();
        if self.matching_active.load(Ordering::Acquire) {
            next.learned_analysis_enabled = active.learned_analysis_enabled;
            next.best_copy_mode = active.best_copy_mode;
        }
        next
    }

    pub(crate) fn settings_require_boundary(&self, active: &DaemonSettings) -> bool {
        if self
            .pending_analysis
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            return true;
        }
        self.pending_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|(_, desired)| self.runtime_settings(desired, active) != *active)
    }

    pub(crate) fn take_runtime_settings(
        &self,
        active: &DaemonSettings,
    ) -> Option<(u64, DaemonSettings)> {
        let mut pending = self
            .pending_settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (generation, desired) = pending.as_ref()?;
        let next = self.runtime_settings(desired, active);
        if next == *desired {
            pending.take()
        } else if next != *active {
            Some((*generation, next))
        } else {
            None
        }
    }

    pub fn set_level(&self, level: CpuThrottle) {
        let floor = if level == CpuThrottle::Eco {
            u64::try_from(cpu_throttle_cooldown(CpuThrottle::Eco).as_nanos()).unwrap_or(u64::MAX)
        } else {
            0
        };
        self.cooldown_floor_ns.store(floor, Ordering::Relaxed);
        self.max_performance
            .store(matches!(level, CpuThrottle::Full), Ordering::Relaxed);
        self.level
            .store(cpu_throttle_to_u8(level), Ordering::Relaxed);
    }

    #[must_use]
    pub fn level(&self) -> CpuThrottle {
        cpu_throttle_from_u8(self.level.load(Ordering::Relaxed))
    }

    #[must_use]
    pub fn is_max_performance(&self) -> bool {
        self.max_performance.load(Ordering::Relaxed)
    }

    pub fn set_idle_workers(&self, workers: Option<usize>) {
        self.idle_workers
            .store(workers.unwrap_or(0), Ordering::Relaxed);
    }

    #[must_use]
    pub fn idle_workers_override(&self) -> Option<usize> {
        match self.idle_workers.load(Ordering::Relaxed) {
            0 => None,
            n => Some(n),
        }
    }

    pub fn set_io_budget_cap(&self, cap: usize) {
        self.io_budget_cap.store(cap, Ordering::Relaxed);
    }

    #[must_use]
    pub fn io_budget_cap(&self) -> Option<usize> {
        match self.io_budget_cap.load(Ordering::Relaxed) {
            0 => None,
            cap => Some(cap),
        }
    }

    pub fn set_partial_clips(&self, enabled: bool) {
        self.partial_clips.store(enabled, Ordering::Relaxed);
    }

    #[must_use]
    pub fn partial_clips_enabled(&self) -> bool {
        self.partial_clips.load(Ordering::Relaxed)
    }

    /// Apply persisted GPU settings at startup and at the next task boundary.
    pub fn apply_acceleration_settings(&self, settings: &DaemonSettings) {
        dupesift_parser::fallback::set_hwaccel_device(settings.hwaccel_device.clone());
        crate::thumbnails::set_hwaccel_enabled(settings.hwaccel_decode);
        self.set_gpu_inference(settings.gpu_inference);
    }

    pub fn set_gpu_inference(&self, enabled: bool) {
        self.gpu_inference.store(enabled, Ordering::Release);
        if !enabled {
            self.set_gpu_inference_fallback(None);
        }
    }

    #[must_use]
    pub fn gpu_inference(&self) -> bool {
        self.gpu_inference.load(Ordering::Acquire)
    }

    /// Why requested GPU inference runs on the CPU instead (`None` when GPU inference is off or
    /// in use).
    pub fn set_gpu_inference_fallback(&self, reason: Option<String>) {
        *self
            .gpu_inference_fallback
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = reason;
    }

    /// The fallback reason cell, for a thread that outlives the borrow of this control.
    pub(crate) fn gpu_inference_fallback_cell(&self) -> Arc<RwLock<Option<String>>> {
        Arc::clone(&self.gpu_inference_fallback)
    }

    #[must_use]
    pub fn gpu_inference_fallback_reason(&self) -> Option<String> {
        if !self.gpu_inference() {
            return None;
        }
        self.gpu_inference_fallback
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Learned analysis toggle (single unified pipeline). Turning it off cancels in-flight
    /// learned inference cleanly without failing pHash indexing.
    pub fn set_precise_scan(&self, enabled: bool) {
        self.precise_scan.store(enabled, Ordering::Release);
    }

    #[must_use]
    pub fn precise_scan_enabled(&self) -> bool {
        self.precise_scan.load(Ordering::Acquire)
    }

    /// Marks one active `split-noref` learned extraction in flight; decrements on drop.
    #[must_use]
    pub fn enter_precise_extracting(&self) -> PreciseExtractingGuard<'_> {
        self.precise_extracting.fetch_add(1, Ordering::AcqRel);
        PreciseExtractingGuard(self)
    }

    #[must_use]
    pub fn is_precise_extracting(&self) -> bool {
        self.precise_extracting.load(Ordering::Acquire) > 0
    }

    pub fn set_precise_verifying(&self, verifying: bool) {
        self.precise_verifying.store(verifying, Ordering::SeqCst);
    }

    pub fn set_precise_unavailable(&self, reason: Option<String>) {
        *self
            .precise_unavailable
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = reason;
    }

    #[must_use]
    pub fn precise_unavailable_reason(&self) -> Option<String> {
        self.precise_unavailable
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn is_precise_verifying(&self) -> bool {
        self.precise_verifying.load(Ordering::Acquire)
    }

    pub fn set_precise_pass_due(&self, due: bool) {
        self.precise_pass_due.store(due, Ordering::Release);
    }

    pub(crate) fn take_precise_pass_due(&self) -> bool {
        self.precise_pass_due.swap(false, Ordering::AcqRel)
    }

    pub(crate) fn schedule_learned_retry(&self, now: i64) {
        let due = now.saturating_add(60);
        if self.learned_retry_at.fetch_min(due, Ordering::AcqRel) > due {
            self.coordinator_wake.notify();
        }
    }

    pub(crate) fn learned_retry_wait(&self, now: i64) -> Option<Duration> {
        let due = self.learned_retry_at.load(Ordering::Acquire);
        (due != i64::MAX && self.precise_scan_enabled() && !self.is_precise_paused())
            .then(|| Duration::from_secs(u64::try_from(due.saturating_sub(now)).unwrap_or(0)))
    }

    pub(crate) fn take_due_learned_retry(&self, now: i64) -> bool {
        self.learned_retry_at
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |due| {
                (due <= now && due != i64::MAX).then_some(i64::MAX)
            })
            .is_ok()
    }

    pub(crate) fn request_analysis_backfill(&self) {
        self.analysis_backfill_requested
            .store(true, Ordering::Release);
        self.coordinator_wake.notify();
    }

    pub(crate) fn take_analysis_backfill_request(&self) -> bool {
        self.analysis_backfill_requested
            .swap(false, Ordering::AcqRel)
    }

    pub(crate) fn request_learned_backfill(&self) {
        self.learned_backfill_requested
            .store(true, Ordering::Release);
        self.coordinator_wake.notify();
    }

    pub(crate) fn take_learned_backfill_request(&self) -> bool {
        self.learned_backfill_requested
            .swap(false, Ordering::AcqRel)
    }

    #[must_use]
    pub fn is_precise_pass_due(&self) -> bool {
        self.precise_pass_due.load(Ordering::Acquire)
    }

    pub fn set_precise_last_pass_finished_at(&self, finished_at: i64) {
        self.precise_last_pass_finished_at
            .store(finished_at, Ordering::Release);
    }

    #[must_use]
    pub fn precise_last_pass_finished_at(&self) -> i64 {
        self.precise_last_pass_finished_at.load(Ordering::Acquire)
    }

    pub fn set_precise_paused(&self, paused: bool) {
        self.precise_paused.store(paused, Ordering::Release);
        if !paused && self.is_precise_pass_due() {
            self.request_rematch();
        } else {
            self.coordinator_wake.notify();
        }
    }

    #[must_use]
    pub fn is_precise_paused(&self) -> bool {
        self.precise_paused.load(Ordering::Acquire)
    }

    /// Whether the bundled FFmpeg can extract the precise audio route (Chromaprint muxer), checked
    /// once when the precise worker starts. Without it audio work is not scheduled or counted.
    pub fn set_precise_audio_available(&self, available: bool) {
        self.precise_audio_available
            .store(available, Ordering::Release);
    }

    #[must_use]
    pub fn precise_audio_available(&self) -> bool {
        self.precise_audio_available.load(Ordering::Acquire)
    }

    /// Active precise-scan `model_id` resolved from `model.json` (or the default SSCD id).
    pub fn set_precise_model_id(&self, model_id: String) {
        let mut current = self
            .precise_model_id
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *current != model_id {
            *current = model_id;
            self.request_learned_backfill();
        }
    }

    #[must_use]
    pub fn precise_model_id(&self) -> String {
        self.precise_model_id
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// 지금 매칭에 쓸 설정. 매칭 작업을 낼 때마다 새로 읽는다.
    #[must_use]
    pub fn matching_settings(&self) -> MatchingSettings {
        let cores = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        MatchingSettings {
            partial: self.partial_clips_enabled(),
            partial_max_distance: dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE,
            threads: cpu_throttle_worker_budget(
                self.level(),
                self.idle_workers_override(),
                cores,
                Activity::Idle,
            ),
            best_copy_mode: *self
                .best_copy_mode
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        }
    }

    /// 적용된 추천본 모드를 다음 매칭 작업 스냅샷에 싣는다.
    pub fn set_best_copy_mode(&self, mode: BestCopyMode) {
        *self
            .best_copy_mode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = mode;
    }

    pub fn request_rematch(&self) {
        self.rematch_requested.store(true, Ordering::Release);
        self.coordinator_wake.notify();
    }

    /// 재매칭 요청이 있었으면 한 번 true를 돌려주고 지운다.
    pub fn take_rematch_request(&self) -> bool {
        self.rematch_requested.swap(false, Ordering::AcqRel)
    }

    pub fn set_indexing_enabled(&self, enabled: bool) {
        self.indexing_paused.store(!enabled, Ordering::Relaxed);
        if enabled && self.is_precise_pass_due() {
            self.request_rematch();
        } else {
            self.coordinator_wake.notify();
        }
        if !enabled {
            // 곧바로 재개해도 이미 전달한 취소는 기존 작업에서 사라지지 않는다.
            self.active_decodes.cancel_all();
        }
    }

    #[must_use]
    pub fn indexing_enabled(&self) -> bool {
        !self.indexing_paused.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn cancel_flag(&self) -> &AtomicBool {
        &self.indexing_paused
    }

    #[must_use]
    pub fn register_decode(&self, path: &NormalizedPath) -> DecodeRegistration<'_> {
        let token = self.active_decodes.register(path.clone());
        if self.is_path_removed(path) {
            token.store(true, Ordering::Relaxed);
        }
        DecodeRegistration {
            control: self,
            token,
        }
    }

    fn deregister_decode(&self, token: &Arc<AtomicBool>) {
        self.active_decodes.deregister(token);
    }

    pub fn mark_roots_removed(&self, roots: &[NormalizedPath]) {
        self.mark_folders_removed(RemovedFolders {
            roots: roots.to_vec(),
            kept: Vec::new(),
        });
    }

    pub(crate) fn mark_folders_removed(&self, mut scope: RemovedFolders) {
        scope.roots.retain(|root| {
            !scope
                .kept
                .iter()
                .any(|kept| path_under_root(root.as_str(), kept.as_str()))
        });
        if scope.roots.is_empty() {
            return;
        }
        scope.kept.retain(|kept| {
            scope
                .roots
                .iter()
                .any(|root| path_under_root(kept.as_str(), root.as_str()))
        });
        {
            let mut removed = self
                .removed_roots
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.active_decodes
                .cancel_matching(|path| scope.contains(path));
            removed.push(scope);
            self.removed_cleanup_pending.store(true, Ordering::Relaxed);
        }
    }

    pub fn is_path_removed(&self, path: &NormalizedPath) -> bool {
        let removed = self
            .removed_roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        removed.iter().any(|scope| scope.contains(path))
    }

    #[must_use]
    pub fn removed_cleanup_pending(&self) -> bool {
        self.removed_cleanup_pending.load(Ordering::Relaxed)
    }

    pub(crate) fn clear_removed_cleanup_pending(&self) {
        self.removed_cleanup_pending.store(false, Ordering::Relaxed);
    }

    pub fn clear_removed_root_overlap(&self, added: &NormalizedPath) {
        let mut removed = self
            .removed_roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        removed.retain_mut(|scope| {
            scope
                .roots
                .retain(|root| !path_under_root(root.as_str(), added.as_str()));
            if scope.contains(added) {
                scope.kept.push(added.clone());
            }
            !scope.roots.is_empty()
        });
    }

    #[must_use]
    pub fn effective_cooldown(&self, activity_cooldown: Duration) -> Duration {
        if self.max_performance.load(Ordering::Relaxed) {
            Duration::ZERO
        } else {
            let floor = Duration::from_nanos(self.cooldown_floor_ns.load(Ordering::Relaxed));
            activity_cooldown.max(floor)
        }
    }

    pub fn throttle_io(&self, bytes: usize, should_cancel: impl Fn() -> bool) {
        self.throttle_io_bytes(u64::try_from(bytes).unwrap_or(u64::MAX), &should_cancel);
    }

    /// Waits until `bytes` fit the mode's disk rate. Charges above the burst go in burst-sized
    /// parts: the limiter lets any single charge through once its bucket is full, so one large
    /// charge (a decoder's span of a file) would otherwise pass at burst cost.
    fn throttle_io_bytes(&self, bytes: u64, should_cancel: &dyn Fn() -> bool) {
        let Some(rate) = cpu_throttle_io_rate(self.level()) else {
            return;
        };
        let mut left = bytes;
        while left > 0 {
            let part = left.min(IO_THROTTLE_BURST_BYTES);
            loop {
                if should_cancel() {
                    return;
                }
                let wait = {
                    let mut state = self
                        .io_throttle
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if state.rate != rate {
                        state.rate = rate;
                        state.started = Instant::now();
                        state.limiter = RateLimiter::new(rate, IO_THROTTLE_BURST_BYTES, 0);
                    }
                    let now_ns =
                        i64::try_from(state.started.elapsed().as_nanos()).unwrap_or(i64::MAX);
                    state.limiter.acquire(part, now_ns)
                };
                if wait.is_zero() {
                    break;
                }
                std::thread::sleep(wait.min(IO_THROTTLE_POLL));
            }
            left -= part;
        }
    }
}

/// The mode's disk rate applies to decoder reads (FFmpeg reads its input itself; the parser
/// charges the bytes as frames arrive, see `dupesift_parser::cancel::ReadPacer`).
impl dupesift_parser::cancel::ReadThrottle for ThrottleControl {
    fn charge_read(&self, bytes: u64, cancelled: &dyn Fn() -> bool) {
        self.throttle_io_bytes(bytes, cancelled);
    }
}

/// Decode cancel: the global pause flag plus this file's removal token. It also carries the
/// mode's disk rate for the decode's own reads.
#[must_use]
pub(crate) fn decode_cancel<'a>(
    control: Option<&'a ThrottleControl>,
    registration: Option<&'a DecodeRegistration<'_>>,
) -> dupesift_parser::cancel::Cancel<'a> {
    dupesift_parser::cancel::Cancel {
        pause: control.map(ThrottleControl::cancel_flag),
        removal: registration.map(DecodeRegistration::token),
        read_throttle: control.map(|c| c as &dyn dupesift_parser::cancel::ReadThrottle),
    }
}

pub struct DecodeRegistration<'a> {
    control: &'a ThrottleControl,
    token: Arc<AtomicBool>,
}

impl DecodeRegistration<'_> {
    #[must_use]
    pub fn token(&self) -> &AtomicBool {
        self.token.as_ref()
    }
}

impl Drop for DecodeRegistration<'_> {
    fn drop(&mut self) {
        self.control.deregister_decode(&self.token);
    }
}

#[must_use]
pub fn cpu_throttle_cooldown(level: CpuThrottle) -> Duration {
    match level {
        CpuThrottle::Full => Duration::ZERO,
        CpuThrottle::Balanced => Duration::from_millis(50),
        CpuThrottle::Eco => Duration::from_millis(200),
    }
}

#[must_use]
pub fn cpu_throttle_io_rate(level: CpuThrottle) -> Option<u64> {
    match level {
        CpuThrottle::Full => None,
        CpuThrottle::Balanced => Some(256 * 1024 * 1024),
        CpuThrottle::Eco => Some(64 * 1024 * 1024),
    }
}

fn cpu_throttle_to_u8(level: CpuThrottle) -> u8 {
    match level {
        CpuThrottle::Full => 0,
        CpuThrottle::Balanced => 1,
        CpuThrottle::Eco => 2,
    }
}

fn cpu_throttle_from_u8(value: u8) -> CpuThrottle {
    match value {
        1 => CpuThrottle::Balanced,
        2 => CpuThrottle::Eco,
        _ => CpuThrottle::Full,
    }
}

/// 사용자가 지정한 워커 수는 `Full` 모드의 상한으로 해석한다.
/// 자동 모드에서는 전체/절반/약 1/4 코어를 사용한다.
#[must_use]
pub fn cpu_throttle_worker_budget(
    level: CpuThrottle,
    full_ceiling: Option<usize>,
    cores: usize,
    activity: Activity,
) -> usize {
    let full = full_ceiling.unwrap_or(cores).clamp(1, cores.max(1));
    match (level, activity) {
        (CpuThrottle::Full, _) => full,
        (CpuThrottle::Balanced, Activity::Idle) => full.div_ceil(2).max(1),
        (CpuThrottle::Eco, Activity::Idle) => full.div_ceil(4).max(1),
        (CpuThrottle::Balanced, Activity::UserActive) => full.min(2),
        (CpuThrottle::Eco, Activity::UserActive) => 1,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Idle,
    UserActive,
}

#[derive(Debug, Clone)]
pub struct RateLimiter {
    rate_per_sec: u64,
    capacity: u64,
    available: u64,
    last_ns: i64,
}

impl RateLimiter {
    #[must_use]
    pub fn new(rate_per_sec: u64, capacity: u64, now_ns: i64) -> Self {
        let capacity = capacity.max(1);
        Self {
            rate_per_sec: rate_per_sec.max(1),
            capacity,
            available: capacity,
            last_ns: now_ns,
        }
    }

    fn refill(&mut self, now_ns: i64) {
        let elapsed_ns = u128::try_from(now_ns.saturating_sub(self.last_ns)).unwrap_or(0);
        let added = elapsed_ns.saturating_mul(u128::from(self.rate_per_sec)) / 1_000_000_000;
        let added = u64::try_from(added).unwrap_or(u64::MAX);
        self.available = self.available.saturating_add(added).min(self.capacity);
        self.last_ns = now_ns;
    }

    pub fn acquire(&mut self, cost: u64, now_ns: i64) -> Duration {
        self.refill(now_ns);
        if self.available >= cost || self.available >= self.capacity {
            self.available = self.available.saturating_sub(cost);
            return Duration::ZERO;
        }
        let deficit = cost - self.available;
        let wait_ns = (u128::from(deficit) * 1_000_000_000).div_ceil(u128::from(self.rate_per_sec));
        Duration::from_nanos(u64::try_from(wait_ns).unwrap_or(u64::MAX))
    }

    #[must_use]
    pub fn available(&self) -> u64 {
        self.available
    }

    #[must_use]
    pub fn rate_per_sec(&self) -> u64 {
        self.rate_per_sec
    }

    #[must_use]
    pub fn capacity(&self) -> u64 {
        self.capacity
    }
}

#[derive(Debug, Clone)]
pub struct ThrottleConfig {
    pub idle_workers: usize,
    pub active_workers: usize,
    pub idle_disk_bytes_per_sec: u64,
    pub active_disk_bytes_per_sec: u64,
    pub disk_burst_bytes: u64,
    pub active_cooldown: Duration,
}

impl Default for ThrottleConfig {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        Self {
            idle_workers: cores.div_ceil(2).max(1),
            active_workers: 1,
            idle_disk_bytes_per_sec: 256 * 1024 * 1024,
            active_disk_bytes_per_sec: 16 * 1024 * 1024,
            disk_burst_bytes: 64 * 1024 * 1024,
            active_cooldown: Duration::from_millis(25),
        }
    }
}

impl ThrottleConfig {
    #[must_use]
    pub fn worker_budget(&self, activity: Activity) -> usize {
        let workers = match activity {
            Activity::Idle => self.idle_workers,
            Activity::UserActive => self.active_workers,
        };
        workers.max(1)
    }

    #[must_use]
    pub fn disk_rate(&self, activity: Activity) -> u64 {
        match activity {
            Activity::Idle => self.idle_disk_bytes_per_sec,
            Activity::UserActive => self.active_disk_bytes_per_sec,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub fn disk_limiter(&self, activity: Activity, now_ns: i64) -> RateLimiter {
        RateLimiter::new(self.disk_rate(activity), self.disk_burst_bytes, now_ns)
    }

    #[must_use]
    pub fn cooldown(&self, activity: Activity) -> Duration {
        match activity {
            Activity::Idle => Duration::ZERO,
            Activity::UserActive => self.active_cooldown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC_NS: i64 = 1_000_000_000;

    #[test]
    fn pending_settings_coalesces_to_the_latest_generation() {
        let control = ThrottleControl::default();
        let first = control.queue_settings(DaemonSettings {
            cpu_throttle: CpuThrottle::Balanced,
            ..DaemonSettings::default()
        });
        let latest_settings = DaemonSettings {
            cpu_throttle: CpuThrottle::Eco,
            ..DaemonSettings::default()
        };
        let latest = control.queue_settings(latest_settings.clone());
        assert!(latest > first);
        assert!(control.settings_pending());
        assert_eq!(
            control.take_pending_settings(),
            Some((latest, latest_settings))
        );
        assert!(!control.settings_pending());
    }

    #[test]
    fn limiter_starts_full() {
        let limiter = RateLimiter::new(1_000, 1_000, 0);
        assert_eq!(limiter.available(), 1_000);
        assert_eq!(limiter.capacity(), 1_000);
        assert_eq!(limiter.rate_per_sec(), 1_000);
    }

    #[test]
    fn limiter_clamps_zero_rate_and_capacity_to_one() {
        let limiter = RateLimiter::new(0, 0, 0);
        assert_eq!(limiter.rate_per_sec(), 1);
        assert_eq!(limiter.capacity(), 1);
    }

    #[test]
    fn acquire_within_budget_is_immediate_and_consumes() {
        let mut limiter = RateLimiter::new(1_000, 1_000, 0);
        assert_eq!(limiter.acquire(400, 0), Duration::ZERO);
        assert_eq!(limiter.available(), 600);
        assert_eq!(limiter.acquire(600, 0), Duration::ZERO);
        assert_eq!(limiter.available(), 0);
    }

    #[test]
    fn acquire_beyond_budget_returns_exact_wait_without_consuming() {
        let mut limiter = RateLimiter::new(1_000, 1_000, 0);
        assert_eq!(limiter.acquire(1_000, 0), Duration::ZERO);
        assert_eq!(limiter.acquire(500, 0), Duration::from_millis(500));
        assert_eq!(limiter.available(), 0);
    }

    #[test]
    fn tokens_refill_over_time_up_to_capacity() {
        let mut limiter = RateLimiter::new(1_000, 1_000, 0);
        assert_eq!(limiter.acquire(1_000, 0), Duration::ZERO);
        assert_eq!(limiter.acquire(250, SEC_NS / 4), Duration::ZERO);
        assert_eq!(limiter.available(), 0);
        let mut full = RateLimiter::new(1_000, 1_000, 0);
        assert_eq!(full.acquire(1_000, 0), Duration::ZERO);
        full.acquire(0, 10 * SEC_NS);
        assert_eq!(full.available(), 1_000);
    }

    #[test]
    fn partial_refill_sizes_the_next_wait() {
        let mut limiter = RateLimiter::new(1_000, 1_000, 0);
        assert_eq!(limiter.acquire(1_000, 0), Duration::ZERO);
        assert_eq!(limiter.acquire(251, SEC_NS / 4), Duration::from_millis(1));
    }

    #[test]
    fn oversized_cost_passes_once_bucket_is_full() {
        let mut limiter = RateLimiter::new(1_000, 1_000, 0);
        assert_eq!(limiter.acquire(5_000, 0), Duration::ZERO);
        assert_eq!(limiter.available(), 0);
    }

    #[test]
    fn worker_budget_throttles_harder_when_active() {
        let cfg = ThrottleConfig {
            idle_workers: 8,
            active_workers: 2,
            ..ThrottleConfig::default()
        };
        assert_eq!(cfg.worker_budget(Activity::Idle), 8);
        assert_eq!(cfg.worker_budget(Activity::UserActive), 2);
    }

    #[test]
    fn worker_budget_is_never_zero() {
        let cfg = ThrottleConfig {
            idle_workers: 0,
            active_workers: 0,
            ..ThrottleConfig::default()
        };
        assert_eq!(cfg.worker_budget(Activity::Idle), 1);
        assert_eq!(cfg.worker_budget(Activity::UserActive), 1);
    }

    #[test]
    fn disk_rate_is_lower_when_active() {
        let cfg = ThrottleConfig::default();
        assert!(cfg.disk_rate(Activity::UserActive) < cfg.disk_rate(Activity::Idle));
    }

    #[test]
    fn cooldown_is_zero_when_idle_and_set_when_active() {
        let cfg = ThrottleConfig {
            active_cooldown: Duration::from_millis(40),
            ..ThrottleConfig::default()
        };
        assert_eq!(cfg.cooldown(Activity::Idle), Duration::ZERO);
        assert_eq!(
            cfg.cooldown(Activity::UserActive),
            Duration::from_millis(40)
        );
    }

    #[test]
    fn disk_limiter_is_sized_for_the_activity() {
        let cfg = ThrottleConfig {
            active_disk_bytes_per_sec: 7_777,
            disk_burst_bytes: 9_999,
            ..ThrottleConfig::default()
        };
        let limiter = cfg.disk_limiter(Activity::UserActive, 0);
        assert_eq!(limiter.rate_per_sec(), 7_777);
        assert_eq!(limiter.capacity(), 9_999);
    }

    #[test]
    fn default_idle_budget_is_at_least_one() {
        let cfg = ThrottleConfig::default();
        assert!(cfg.idle_workers >= 1);
        assert_eq!(cfg.active_workers, 1);
    }

    #[test]
    fn cpu_throttle_cooldown_is_zero_for_full_and_grows_with_strictness() {
        assert_eq!(cpu_throttle_cooldown(CpuThrottle::Full), Duration::ZERO);
        let balanced = cpu_throttle_cooldown(CpuThrottle::Balanced);
        let eco = cpu_throttle_cooldown(CpuThrottle::Eco);
        assert!(
            Duration::ZERO < balanced && balanced < eco,
            "stricter settings pause longer: full=0 < balanced={balanced:?} < eco={eco:?}",
        );
    }

    #[test]
    fn io_rate_is_unlimited_for_full_and_lower_for_eco() {
        assert_eq!(cpu_throttle_io_rate(CpuThrottle::Full), None);
        assert!(
            cpu_throttle_io_rate(CpuThrottle::Eco) < cpu_throttle_io_rate(CpuThrottle::Balanced)
        );
    }

    #[test]
    fn throttle_control_default_only_passes_through_the_activity_cooldown() {
        let c = ThrottleControl::default();
        assert!(!c.is_max_performance());
        assert_eq!(c.effective_cooldown(Duration::ZERO), Duration::ZERO);
        assert_eq!(
            c.effective_cooldown(Duration::from_millis(25)),
            Duration::from_millis(25),
        );
    }

    #[test]
    fn throttle_control_eco_floors_the_cooldown_even_when_idle() {
        let c = ThrottleControl::default();
        c.set_level(CpuThrottle::Eco);
        assert!(!c.is_max_performance());
        assert_eq!(
            c.effective_cooldown(Duration::ZERO),
            cpu_throttle_cooldown(CpuThrottle::Eco),
        );
        assert_eq!(
            c.effective_cooldown(Duration::from_millis(1)),
            cpu_throttle_cooldown(CpuThrottle::Eco),
        );
    }

    #[test]
    fn decoder_read_charges_are_paced_beyond_the_burst() {
        use dupesift_parser::cancel::ReadThrottle;

        // One charge of 4 bursts (a decoder's span of a file): the first burst is free, the other
        // three wait at the Eco rate. A single limiter acquire would have let it all through.
        let c = ThrottleControl::default();
        c.set_level(CpuThrottle::Eco);
        let rate = cpu_throttle_io_rate(CpuThrottle::Eco).unwrap();
        let started = Instant::now();
        c.charge_read(4 * IO_THROTTLE_BURST_BYTES, &|| false);
        let expected = Duration::from_millis(3 * IO_THROTTLE_BURST_BYTES * 1000 / rate);
        assert!(
            started.elapsed() >= expected * 9 / 10,
            "{:?} < {expected:?}",
            started.elapsed()
        );

        // Full mode has no disk rate; a cancelled wait returns at once.
        c.set_level(CpuThrottle::Full);
        let started = Instant::now();
        c.charge_read(64 * IO_THROTTLE_BURST_BYTES, &|| false);
        c.set_level(CpuThrottle::Eco);
        c.charge_read(64 * IO_THROTTLE_BURST_BYTES, &|| true);
        assert!(started.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn decode_cancel_carries_the_disk_rate_only_with_a_control() {
        let c = ThrottleControl::default();
        assert!(decode_cancel(Some(&c), None).read_throttle.is_some());
        assert!(decode_cancel(None, None).read_throttle.is_none());
    }

    #[test]
    fn throttle_control_idle_workers_override_roundtrips_and_clears() {
        let c = ThrottleControl::default();
        assert_eq!(c.idle_workers_override(), None);
        c.set_idle_workers(Some(7));
        assert_eq!(c.idle_workers_override(), Some(7));
        c.set_idle_workers(Some(0));
        assert_eq!(c.idle_workers_override(), None);
        c.set_idle_workers(Some(4));
        assert_eq!(c.idle_workers_override(), Some(4));
        c.set_idle_workers(None);
        assert_eq!(c.idle_workers_override(), None);
    }

    #[test]
    fn throttle_control_full_is_max_performance_and_ignores_cooldowns() {
        let c = ThrottleControl::default();
        c.set_level(CpuThrottle::Eco);
        c.set_level(CpuThrottle::Full);
        assert!(c.is_max_performance());
        assert_eq!(
            c.effective_cooldown(Duration::from_secs(10)),
            Duration::ZERO
        );
    }

    #[test]
    fn throttle_control_level_defaults_to_balanced_and_roundtrips() {
        let c = ThrottleControl::default();
        assert_eq!(c.level(), CpuThrottle::Balanced);
        assert!(!c.is_max_performance());
        assert_eq!(c.effective_cooldown(Duration::ZERO), Duration::ZERO,);
        c.set_level(CpuThrottle::Balanced);
        assert_eq!(c.level(), CpuThrottle::Balanced);
        assert_eq!(c.effective_cooldown(Duration::ZERO), Duration::ZERO,);
        c.set_level(CpuThrottle::Eco);
        assert_eq!(c.level(), CpuThrottle::Eco);
        assert_eq!(
            c.effective_cooldown(Duration::ZERO),
            cpu_throttle_cooldown(CpuThrottle::Eco),
        );
        c.set_level(CpuThrottle::Full);
        assert_eq!(c.level(), CpuThrottle::Full);
        assert_eq!(c.effective_cooldown(Duration::ZERO), Duration::ZERO,);
    }

    #[test]
    fn manual_worker_count_is_a_full_mode_ceiling_not_a_mode_bypass() {
        let cores = 32;
        assert_eq!(
            cpu_throttle_worker_budget(CpuThrottle::Full, Some(12), cores, Activity::Idle),
            12
        );
        assert_eq!(
            cpu_throttle_worker_budget(CpuThrottle::Balanced, Some(12), cores, Activity::Idle),
            6
        );
        assert_eq!(
            cpu_throttle_worker_budget(CpuThrottle::Eco, Some(12), cores, Activity::Idle),
            3
        );
    }

    #[test]
    fn active_user_budget_distinguishes_all_three_modes() {
        let cores = 32;
        assert_eq!(
            cpu_throttle_worker_budget(CpuThrottle::Full, Some(12), cores, Activity::UserActive),
            12
        );
        assert_eq!(
            cpu_throttle_worker_budget(
                CpuThrottle::Balanced,
                Some(12),
                cores,
                Activity::UserActive
            ),
            2
        );
        assert_eq!(
            cpu_throttle_worker_budget(CpuThrottle::Eco, Some(12), cores, Activity::UserActive),
            1
        );
    }

    fn np(p: &str) -> NormalizedPath {
        NormalizedPath::new(p)
    }

    fn fired(reg: &DecodeRegistration<'_>) -> bool {
        reg.token().load(Ordering::Relaxed)
    }

    #[test]
    fn register_decode_under_removed_root_pre_fires_and_off_root_stays_clear() {
        let c = ThrottleControl::default();
        c.mark_roots_removed(&[np("C:/lib/a")]);
        let under = c.register_decode(&np("C:/lib/a/sub/clip.mp4"));
        assert!(fired(&under), "decode under a removed root must pre-fire");
        let exact = c.register_decode(&np("C:/lib/a"));
        assert!(fired(&exact), "the removed root path itself must pre-fire");
        let off = c.register_decode(&np("C:/lib/b/clip.mp4"));
        assert!(
            !fired(&off),
            "a decode off every removed root must not fire"
        );
        let near = c.register_decode(&np("C:/lib/ab/clip.mp4"));
        assert!(
            !fired(&near),
            "a string-prefix that is not a path segment must not fire"
        );
    }

    #[test]
    fn mark_roots_removed_fires_in_flight_token() {
        let c = ThrottleControl::default();
        let reg = c.register_decode(&np("C:/lib/a/clip.mp4"));
        assert!(!fired(&reg), "decode starts clear before any removal");
        c.mark_roots_removed(&[np("C:/lib/a")]);
        assert!(
            fired(&reg),
            "removing the folder must fire the in-flight token"
        );
    }

    #[test]
    fn deregister_is_by_identity_not_path() {
        let c = ThrottleControl::default();
        let a = c.register_decode(&np("C:/lib/a/clip.mp4"));
        let b = c.register_decode(&np("C:/lib/a/clip.mp4"));
        drop(a);
        c.mark_roots_removed(&[np("C:/lib/a")]);
        assert!(fired(&b), "the surviving same-path decode must still fire");
        drop(b);
        assert_eq!(
            c.active_decodes.len(),
            0,
            "every guard's Drop must deregister its own token by identity",
        );
    }

    #[test]
    fn clear_removed_root_overlap_unblocks_a_readded_folder() {
        let c = ThrottleControl::default();
        c.mark_roots_removed(&[np("C:/lib/a")]);
        c.clear_removed_root_overlap(&np("C:/lib/a/c"));
        let child = c.register_decode(&np("C:/lib/a/c/clip.mp4"));
        assert!(
            !fired(&child),
            "a re-added child must not be pre-fired by a stale parent"
        );
        c.mark_roots_removed(&[np("C:/lib/d/e")]);
        c.clear_removed_root_overlap(&np("C:/lib/d"));
        let parent = c.register_decode(&np("C:/lib/d/e/clip.mp4"));
        assert!(
            !fired(&parent),
            "a re-added parent must clear a stale child root"
        );
    }

    #[test]
    fn is_path_removed_gate() {
        let c = ThrottleControl::default();
        c.mark_roots_removed(&[np("C:/videos")]);

        assert!(c.is_path_removed(&np("C:/videos")), "exact root match");
        assert!(c.is_path_removed(&np("C:/videos/clip.mp4")), "child path");
        assert!(
            c.is_path_removed(&np("C:/videos/sub/a.mp4")),
            "nested child"
        );
        assert!(
            !c.is_path_removed(&np("C:/other/clip.mp4")),
            "unrelated path"
        );
        assert!(
            !c.is_path_removed(&np("C:/videosbak/clip.mp4")),
            "prefix-only, not a subpath"
        );

        c.clear_removed_root_overlap(&np("C:/videos"));
        assert!(
            !c.is_path_removed(&np("C:/videos/clip.mp4")),
            "re-added root clears removal"
        );
    }
}
