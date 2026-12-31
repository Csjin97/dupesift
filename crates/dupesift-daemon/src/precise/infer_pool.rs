//! Bounded RGB frame queue (per-file + global memory caps) and shared throttled inference pool
//! for the unified indexing pipeline.
//!
//! Each decoding file streams 1 fps `rgb24` frames into a [`FileFrameQueue`] capped by both
//! `per_file_bytes` and a shared [`GlobalFrameBudget`]. When either cap is full, the decode
//! thread blocks (stalling FFmpeg stdout reads rather than growing memory) and wakes immediately
//! on slot release or cancellation. Inference workers check out ONNX [`ModelSession`]s sized by
//! [`super::session_plan`] from the current throttle worker budget.

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use dupesift_core::{Error, Result};
use dupesift_parser::fallback::FfmpegBinaries;

use super::gpu_probe::ProbeFailure;
use super::model::{ModelManifest, ResolvedManifest};
use super::runtime::ModelSession;
use super::{BATCH_SIZE, eval, model, runtime, session_plan};
use crate::Activity;
use crate::throttle::ThrottleControl;

/// Default per-file RGB frame queue cap: `2 * BATCH_SIZE` frames at 256×256×3 (~6 MiB).
pub const DEFAULT_PER_FILE_QUEUE_BYTES: usize = 2 * BATCH_SIZE * 256 * 256 * 3;
/// Default global RGB frame queue cap across all concurrent decoding files (64 MiB).
pub const DEFAULT_GLOBAL_QUEUE_BYTES: usize = 64 * 1024 * 1024;
const WAIT_POLL: Duration = Duration::from_millis(25);
const UNAVAILABLE_RETRY: Duration = Duration::from_secs(600);
const REPLACEMENT_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum number of live detached hung inference threads tolerated before learned analysis is
/// marked unavailable (`detached_hung_threads > MAX_DETACHED_HUNG_THREADS`), so hung ORT sessions
/// (about 64 MiB marginal committed memory plus process baseline) cannot accumulate unboundedly
/// while a single slow/hung thread
/// retires only its own slot.
pub(crate) const MAX_DETACHED_HUNG_THREADS: usize = 1;

/// Memory bounds for queued RGB frames between decode and inference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameQueueLimits {
    pub per_file_bytes: usize,
    pub global_bytes: usize,
}

impl Default for FrameQueueLimits {
    fn default() -> Self {
        Self {
            per_file_bytes: DEFAULT_PER_FILE_QUEUE_BYTES,
            global_bytes: DEFAULT_GLOBAL_QUEUE_BYTES,
        }
    }
}

/// Shared byte budget capping total queued RGB frames across all concurrent files.
#[derive(Debug)]
pub struct GlobalFrameBudget {
    max_bytes: usize,
    state: Mutex<BudgetState>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct BudgetState {
    used_bytes: usize,
    peak_bytes: usize,
}

impl GlobalFrameBudget {
    #[must_use]
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes: max_bytes.max(1),
            state: Mutex::new(BudgetState::default()),
            changed: Condvar::new(),
        }
    }

    #[must_use]
    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    #[must_use]
    pub fn used_bytes(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .used_bytes
    }

    #[must_use]
    pub fn peak_bytes(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .peak_bytes
    }

    /// Blocks until `bytes` fits within `max_bytes` (or nothing is queued, so a single oversized
    /// frame can still make progress), or returns `None` if `cancelled()` fires first.
    pub fn acquire(
        self: &Arc<Self>,
        bytes: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<FrameBudgetPermit> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if cancelled() {
                return None;
            }
            if state.used_bytes == 0 || state.used_bytes.saturating_add(bytes) <= self.max_bytes {
                state.used_bytes = state.used_bytes.saturating_add(bytes);
                if state.used_bytes > state.peak_bytes {
                    state.peak_bytes = state.used_bytes;
                }
                return Some(FrameBudgetPermit {
                    budget: Arc::clone(self),
                    bytes,
                });
            }
            let (next, _) = self
                .changed
                .wait_timeout(state, WAIT_POLL)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
        }
    }

    fn release(&self, bytes: usize) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.used_bytes = state.used_bytes.saturating_sub(bytes);
        self.changed.notify_all();
    }
}

/// RAII permit returning `bytes` to [`GlobalFrameBudget`] on drop.
#[derive(Debug)]
pub struct FrameBudgetPermit {
    budget: Arc<GlobalFrameBudget>,
    bytes: usize,
}

impl Drop for FrameBudgetPermit {
    fn drop(&mut self) {
        self.budget.release(self.bytes);
    }
}

/// One queued RGB frame carrying its global memory permit.
#[derive(Debug)]
pub struct QueuedRgbFrame {
    pub pixels: Vec<u8>,
    permit: FrameBudgetPermit,
}

/// Result of pushing a frame into [`FileFrameQueue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    Pushed,
    /// Consumer stopped (e.g. learned branch failed or model became unavailable); decode may
    /// discard remaining RGB frames and finish pHash.
    ConsumerClosed,
    /// Caller's cancel predicate fired while waiting for space.
    Cancelled,
}

/// Per-file bounded RGB frame queue backed by both a per-file byte limit and a shared
/// [`GlobalFrameBudget`].
#[derive(Debug)]
pub struct FileFrameQueue {
    per_file_bytes: usize,
    global: Arc<GlobalFrameBudget>,
    consumer_closed: AtomicBool,
    state: Mutex<QueueState>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct QueueState {
    frames: VecDeque<QueuedRgbFrame>,
    queued_bytes: usize,
    peak_bytes: usize,
    producer_closed: bool,
}

impl FileFrameQueue {
    #[must_use]
    pub fn new(per_file_bytes: usize, global: Arc<GlobalFrameBudget>) -> Self {
        Self {
            per_file_bytes: per_file_bytes.max(1),
            global,
            consumer_closed: AtomicBool::new(false),
            state: Mutex::new(QueueState::default()),
            changed: Condvar::new(),
        }
    }

    #[must_use]
    pub fn peak_bytes(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .peak_bytes
    }

    /// True once [`Self::close_consumer`] has been called.
    #[must_use]
    pub fn is_consumer_closed(&self) -> bool {
        self.consumer_closed.load(Ordering::Acquire)
    }

    /// Pushes one RGB frame, stalling when either the per-file byte limit or the global byte
    /// limit is reached. Accounts by `pixels.capacity()` so over-allocated buffers cannot exceed
    /// the heap memory cap.
    pub fn push(&self, pixels: Vec<u8>, cancelled: &dyn Fn() -> bool) -> PushOutcome {
        let bytes = pixels.capacity();
        // Wait for per-file space before acquiring global budget so a file blocked on its own
        // limit never holds global budget permits unnecessarily.
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if self.consumer_closed.load(Ordering::Acquire) {
                    return PushOutcome::ConsumerClosed;
                }
                if cancelled() {
                    return PushOutcome::Cancelled;
                }
                if state.queued_bytes == 0
                    || state.queued_bytes.saturating_add(bytes) <= self.per_file_bytes
                {
                    break;
                }
                let (next, _) = self
                    .changed
                    .wait_timeout(state, WAIT_POLL)
                    .unwrap_or_else(PoisonError::into_inner);
                state = next;
            }
        }

        // Check `consumer_closed` via AtomicBool without locking `self.state` so we never nest
        // `global.state -> queue.state` (avoiding ABBA deadlock with `FrameBudgetPermit::drop`).
        let Some(permit) = self.global.acquire(bytes, &|| {
            cancelled() || self.consumer_closed.load(Ordering::Acquire)
        }) else {
            return if self.consumer_closed.load(Ordering::Acquire) {
                PushOutcome::ConsumerClosed
            } else {
                PushOutcome::Cancelled
            };
        };

        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if self.consumer_closed.load(Ordering::Acquire) {
            // Release queue lock before dropping `permit` (which locks `global.state`).
            drop(state);
            drop(permit);
            return PushOutcome::ConsumerClosed;
        }
        state.queued_bytes = state.queued_bytes.saturating_add(bytes);
        if state.queued_bytes > state.peak_bytes {
            state.peak_bytes = state.queued_bytes;
        }
        state.frames.push_back(QueuedRgbFrame { pixels, permit });
        self.changed.notify_all();
        PushOutcome::Pushed
    }

    /// Pops the next frame, blocking until one arrives, the producer or consumer closes, or
    /// `cancelled()` fires.
    pub fn pop(&self, cancelled: &dyn Fn() -> bool) -> Option<QueuedRgbFrame> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if cancelled() || self.consumer_closed.load(Ordering::Acquire) {
                return None;
            }
            if let Some(frame) = state.frames.pop_front() {
                state.queued_bytes = state.queued_bytes.saturating_sub(frame.permit.bytes);
                self.changed.notify_all();
                return Some(frame);
            }
            if state.producer_closed {
                return None;
            }
            let (next, _) = self
                .changed
                .wait_timeout(state, WAIT_POLL)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
        }
    }

    /// Signals EOF from the producer (FFmpeg stream ended).
    pub fn close_producer(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.producer_closed = true;
        self.changed.notify_all();
    }

    /// Signals that the consumer stopped early (error / model unavailable / cancel), dropping
    /// any queued frames outside the queue lock so their global budget permits are released
    /// without lock-order inversion and any stalled producer wakes immediately.
    pub fn close_consumer(&self) {
        self.consumer_closed.store(true, Ordering::Release);
        let drained = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let drained = std::mem::take(&mut state.frames);
            state.queued_bytes = 0;
            self.changed.notify_all();
            drained
        };
        drop(drained);
        self.global.changed.notify_all();
    }
}

/// Preparation outcome before decoding a file.
pub enum LearnedPrep {
    /// Model and inference backend are ready for this file.
    Ready(Box<ModelManifest>),
    /// Model/runtime is currently unavailable; pHash continues while learned stays Unavailable.
    Unavailable,
}

/// Injectable inference callback used by tests (and unit/integration failure-isolation suites).
#[cfg(test)]
pub type TestInferCallback = dyn Fn(&[f32], usize) -> Result<Vec<f32>> + Send + Sync;

/// Injectable inference callback that also receives the per-run [`InferCancelHandle`] so tests can
/// simulate ONNX Runtime `RunOptions::terminate()` unblocking an in-flight run.
#[cfg(test)]
pub(crate) type TestCancellableInferCallback =
    dyn Fn(&[f32], usize, &InferCancelHandle) -> Result<Vec<f32>> + Send + Sync;

#[derive(Clone)]
enum Backend {
    Onnx,
    #[cfg(test)]
    Custom {
        manifest: Box<ModelManifest>,
        infer: Arc<TestInferCallback>,
    },
    #[cfg(test)]
    CustomCancellable {
        manifest: Box<ModelManifest>,
        infer: Arc<TestCancellableInferCallback>,
    },
    #[cfg(test)]
    AlwaysUnavailable(String),
}

struct ActiveSlotCheckout {
    generation: u64,
    retired: Arc<AtomicBool>,
}

/// Cross-thread abort handle that terminates an active `ort::session::RunOptions` call on
/// stall, cancel, or shutdown and tracks detached hung inference threads, session replenishment,
/// and their checked-out slot generation.
#[derive(Default)]
struct HungLifecycle {
    detached: bool,
    exited: bool,
    replenishing: bool,
    cancelled_at: Option<Instant>,
    active_slot: Option<ActiveSlotCheckout>,
}

#[derive(Default)]
pub(crate) struct InferCancelHandle {
    cancelled: AtomicBool,
    run_options: Mutex<Option<Arc<ort::session::RunOptions>>>,
    lifecycle: Mutex<HungLifecycle>,
}

impl InferCancelHandle {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        {
            let mut lifecycle = self
                .lifecycle
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if lifecycle.cancelled_at.is_none() {
                lifecycle.cancelled_at = Some(Instant::now());
            }
        }
        if let Some(opts) = self
            .run_options
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            let _ = opts.terminate();
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn cancelled_elapsed(&self) -> Option<Duration> {
        self.lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cancelled_at
            .map(|at| at.elapsed())
    }

    pub(crate) fn is_replenishing(&self) -> bool {
        self.lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replenishing
    }

    fn attach_run_options(&self, opts: &Arc<ort::session::RunOptions>) -> RunOptionsGuard<'_> {
        {
            let mut guard = self
                .run_options
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *guard = Some(Arc::clone(opts));
        }
        if self.is_cancelled() {
            let _ = opts.terminate();
        }
        RunOptionsGuard { handle: self }
    }

    fn attach_checkout(
        &self,
        generation: u64,
        slot_retired: &Arc<AtomicBool>,
    ) -> CheckoutHandleGuard<'_> {
        self.lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active_slot = Some(ActiveSlotCheckout {
            generation,
            retired: Arc::clone(slot_retired),
        });
        CheckoutHandleGuard { handle: self }
    }

    fn attach_replenish(&self) -> ReplenishHandleGuard<'_> {
        self.lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replenishing = true;
        ReplenishHandleGuard { handle: self }
    }
}

struct RunOptionsGuard<'a> {
    handle: &'a InferCancelHandle,
}

impl Drop for RunOptionsGuard<'_> {
    fn drop(&mut self) {
        *self
            .handle
            .run_options
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }
}

struct CheckoutHandleGuard<'a> {
    handle: &'a InferCancelHandle,
}

impl Drop for CheckoutHandleGuard<'_> {
    fn drop(&mut self) {
        self.handle
            .lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active_slot = None;
    }
}

struct ReplenishHandleGuard<'a> {
    handle: &'a InferCancelHandle,
}

impl Drop for ReplenishHandleGuard<'_> {
    fn drop(&mut self) {
        self.handle
            .lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replenishing = false;
    }
}

/// Outcome of retiring a detached hung inference thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HungRetireOutcome {
    /// Thread already exited or is currently replenishing a session, so it is not hung and was not
    /// counted as detached.
    NotHung,
    /// Detached hung thread count exceeded [`MAX_DETACHED_HUNG_THREADS`]; learned analysis is
    /// latched unavailable until detached threads exit back within the cap.
    CapReached,
    /// Within [`MAX_DETACHED_HUNG_THREADS`]; at most the hung slot matching the current generation
    /// was retired for single-slot replenishment without rebuilding the rest of the pool.
    RetiredSlot,
}

/// Tracks a spawned learned-inference thread so if it is detached while hung and later finishes,
/// the detached hung thread count is decremented cleanly and the hung-cap latch releases once
/// detached threads drop back within [`MAX_DETACHED_HUNG_THREADS`].
pub(crate) struct InferThreadGuard {
    pool: Arc<LearnedInferencePool>,
    handle: Arc<InferCancelHandle>,
    throttle: Option<Arc<ThrottleControl>>,
}

impl Drop for InferThreadGuard {
    fn drop(&mut self) {
        let clear_throttle_reason = {
            let mut state = self
                .pool
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let was_detached = {
                let mut lifecycle = self
                    .handle
                    .lifecycle
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                lifecycle.exited = true;
                lifecycle.detached
            };
            if was_detached {
                state.detached_hung_threads = state.detached_hung_threads.saturating_sub(1);
                if state.detached_hung_threads <= MAX_DETACHED_HUNG_THREADS
                    && self.pool.hung_cap_reached.swap(false, Ordering::AcqRel)
                {
                    self.pool.session_ready.notify_all();
                    LearnedInferencePool::notify_test_slots(&self.pool);
                    tracing::info!(
                        detached_hung_threads = state.detached_hung_threads,
                        cap = MAX_DETACHED_HUNG_THREADS,
                        "detached hung inference thread exited; re-enabling learned analysis"
                    );
                    state.unavailable_until.is_none()
                } else {
                    false
                }
            } else {
                false
            }
        };
        if clear_throttle_reason && let Some(ctrl) = &self.throttle {
            ctrl.set_precise_unavailable(None);
        }
    }
}

#[cfg(test)]
type TestSessionBuilder =
    dyn Fn(&Path, &ModelManifest, usize, bool) -> Result<PoolSession> + Send + Sync;
/// Runs the GPU check for a model, stopping early when the shutdown flag is set.
type GpuProbeFn =
    dyn Fn(&Path, Option<&AtomicBool>) -> std::result::Result<(), ProbeFailure> + Send + Sync;
type GpuProbeSlot = Arc<Mutex<Option<std::result::Result<(), ProbeFailure>>>>;

enum PoolSession {
    Onnx(ModelSession),
    #[cfg(test)]
    Fake(Arc<TestInferCallback>),
    #[cfg(test)]
    FakeCancellable(Arc<TestCancellableInferCallback>),
    /// Reports itself as a GPU session.
    #[cfg(test)]
    FakeGpu(Arc<TestInferCallback>),
}

impl PoolSession {
    #[cfg(test)]
    fn fake_ok() -> Self {
        Self::Fake(Arc::new(|_, n| Ok(vec![0.0; n])))
    }

    fn is_gpu(&self) -> bool {
        match self {
            Self::Onnx(session) => session.provider.is_gpu(),
            #[cfg(test)]
            Self::Fake(_) | Self::FakeCancellable(_) => false,
            #[cfg(test)]
            Self::FakeGpu(_) => true,
        }
    }

    fn provider(&self) -> runtime::Provider {
        match self {
            Self::Onnx(session) => session.provider.clone(),
            #[cfg(test)]
            Self::Fake(_) | Self::FakeCancellable(_) | Self::FakeGpu(_) => runtime::Provider::Cpu,
        }
    }

    fn infer(
        &mut self,
        batch: &[f32],
        n: usize,
        cancel_handle: Option<&InferCancelHandle>,
    ) -> Result<Vec<f32>> {
        match self {
            Self::Onnx(session) => {
                if let Some(handle) = cancel_handle {
                    if handle.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    if let Ok(opts) = ort::session::RunOptions::new() {
                        let opts = Arc::new(opts);
                        let _guard = handle.attach_run_options(&opts);
                        let res = session.infer_with_options(batch, n, Some(&opts));
                        if handle.is_cancelled() && res.is_err() {
                            return Err(Error::Cancelled);
                        }
                        return res;
                    }
                }
                session.infer(batch, n)
            }
            #[cfg(test)]
            Self::Fake(cb) | Self::FakeGpu(cb) => cb(batch, n),
            #[cfg(test)]
            Self::FakeCancellable(cb) => {
                let fallback = InferCancelHandle::new();
                cb(batch, n, cancel_handle.unwrap_or(&fallback))
            }
        }
    }
}

struct SessionSlot {
    session: PoolSession,
    generation: u64,
}

#[derive(Default)]
enum CachedAvailableMem {
    #[default]
    Unset,
    Measured(Option<u64>),
}

/// Out-of-process GPU inference check state (`gpu_probe`).
#[derive(Default)]
enum GpuProbe {
    #[default]
    Unchecked,
    /// The check runs on its own thread and fills `slot`; sessions stay on the CPU meanwhile.
    Running {
        path: PathBuf,
        slot: GpuProbeSlot,
        retry_delay: Duration,
    },
    Done {
        path: PathBuf,
        result: std::result::Result<(), String>,
        /// Set for a check that never reached a verdict; the check runs again after it.
        retry: Option<(Instant, Duration)>,
    },
}

/// Retry schedule for a GPU check that never reached a verdict (timeout or failed start): the
/// last step repeats, so a GPU that comes back is picked up within ten minutes.
const PROBE_RETRY_SECS: [u64; 3] = [30, 120, 600];

fn next_probe_delay(previous: Option<(Instant, Duration)>) -> Duration {
    let next = previous.map_or(0, |(_, delay)| {
        PROBE_RETRY_SECS
            .iter()
            .position(|&secs| secs == delay.as_secs())
            .map_or(PROBE_RETRY_SECS.len() - 1, |i| {
                (i + 1).min(PROBE_RETRY_SECS.len() - 1)
            })
    });
    Duration::from_secs(PROBE_RETRY_SECS[next])
}

#[derive(Default)]
struct PoolState {
    // Timed-out native constructors may still own memory until they return.
    expired_builders: Vec<std::sync::Weak<()>>,
    resolved: Option<ResolvedManifest>,
    model_path: Option<PathBuf>,
    unavailable_until: Option<Instant>,
    /// Physical memory snapshot taken once per pool so session count never oscillates mid-run.
    cached_available_mem: CachedAvailableMem,
    session_shape: (usize, usize, bool),
    /// Out-of-process GPU check result for a model path (`gpu_probe`); a verdict (or a GPU
    /// failure during analysis) is kept for the process lifetime so a crashing GPU is probed
    /// once, not once per toggle.
    gpu_probe: GpuProbe,
    generation: u64,
    total_sessions: usize,
    pending_replenish: usize,
    replenishing: usize,
    rebuilding: bool,
    disabled: bool,
    detached_hung_threads: usize,
    idle_sessions: Vec<SessionSlot>,
    next_ticket: u64,
    waiters: VecDeque<u64>,
    audio_available: Option<bool>,
    cleaned_other_models: bool,
}

impl PoolState {
    fn record_gpu_fallback(&mut self, model: &Path, throttle: Option<&ThrottleControl>) {
        let reason = "GPU session unavailable after preflight; using CPU";
        tracing::warn!("{reason}");
        self.gpu_probe = GpuProbe::Done {
            path: model.to_owned(),
            result: Err(reason.into()),
            retry: None,
        };
        if let Some(ctrl) = throttle {
            ctrl.set_gpu_inference_fallback(Some(reason.into()));
        }
    }
}

#[cfg(test)]
#[derive(Default)]
struct CustomSlotState {
    in_flight: usize,
    generation: u64,
    next_ticket: u64,
    waiters: VecDeque<u64>,
}

#[cfg(test)]
#[derive(Default)]
struct TestHooks {
    replacement_timeout: Option<Duration>,
    custom_slots: Mutex<CustomSlotState>,
    custom_ready: Condvar,
    stall_timeout_override: Option<Duration>,
    session_builder: Option<Arc<TestSessionBuilder>>,
    session_count_override: Option<usize>,
    /// Replaces the out-of-process GPU check; unset means the check passes.
    gpu_probe: Option<Arc<GpuProbeFn>>,
    gpu_probe_calls: std::sync::atomic::AtomicUsize,
}

#[derive(Clone, Copy)]
struct ReplenishRequest<'a> {
    target_gen: u64,
    model_path: &'a Path,
    manifest: &'a ModelManifest,
    intra: usize,
    gpu: bool,
}

#[derive(Clone, Copy)]
enum ReplenishTarget<'a> {
    /// Push the newly built session into `idle_sessions` (`prepare`).
    PushIdle,
    /// Return the newly built session directly to the caller (`checkout_session`), or push into
    /// `idle_sessions` and return `Err(Error::Cancelled)` if cancelled before handoff.
    Checkout {
        cancelled: &'a dyn Fn() -> bool,
        cancel_handle: Option<&'a InferCancelHandle>,
    },
}

enum ReplenishOutcome {
    /// Session built and installed: `Some(slot)` for `Checkout`, `None` for `PushIdle`.
    Ready(Option<SessionSlot>),
    /// Pool state changed mid-build; built session was dropped outside the lock.
    Stale,
}

/// Shared learned-branch inference pool owned by `IndexingHandler` and shared with every
/// `IndexingWorker` in `Pipeline`.
pub struct LearnedInferencePool {
    limits: FrameQueueLimits,
    global_budget: Arc<GlobalFrameBudget>,
    backend: Backend,
    state: Mutex<PoolState>,
    session_ready: Condvar,
    hung_cap_reached: AtomicBool,
    #[cfg(test)]
    test_hooks: TestHooks,
    shutdown: Mutex<Option<Arc<AtomicBool>>>,
}

impl std::fmt::Debug for LearnedInferencePool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LearnedInferencePool")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl Default for LearnedInferencePool {
    fn default() -> Self {
        Self::new(FrameQueueLimits::default())
    }
}

impl LearnedInferencePool {
    /// Smaller batches reduce the working set when CPU sessions run concurrently.
    /// The DML experiment never changes CPU or custom-model batches.
    pub(crate) fn batch_size(&self, manifest: &model::ModelManifest) -> usize {
        self.batch_size_for_trial(
            manifest,
            cfg!(windows) && std::env::var_os("DUPESIFT_TRIAL_BATCH2").is_some(),
        )
    }

    fn batch_size_for_trial(&self, manifest: &model::ModelManifest, small: bool) -> usize {
        let (sessions, _, gpu) = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .session_shape;
        if ((sessions > 1 && !gpu) || (gpu && small))
            && manifest
                .onnx_sha256
                .eq_ignore_ascii_case(model::MODEL_SHA256)
        {
            2
        } else {
            BATCH_SIZE
        }
    }

    #[must_use]
    pub fn new(limits: FrameQueueLimits) -> Self {
        Self {
            global_budget: Arc::new(GlobalFrameBudget::new(limits.global_bytes)),
            limits,
            backend: Backend::Onnx,
            state: Mutex::new(PoolState::default()),
            session_ready: Condvar::new(),
            hung_cap_reached: AtomicBool::new(false),
            #[cfg(test)]
            test_hooks: TestHooks::default(),
            shutdown: Mutex::new(None),
        }
    }

    /// Creates a pool backed by a custom inference closure (for deterministic tests).
    #[cfg(test)]
    #[must_use]
    pub fn with_test_backend(
        manifest: ModelManifest,
        limits: FrameQueueLimits,
        infer: Arc<TestInferCallback>,
    ) -> Self {
        Self {
            global_budget: Arc::new(GlobalFrameBudget::new(limits.global_bytes)),
            limits,
            backend: Backend::Custom {
                manifest: Box::new(manifest),
                infer,
            },
            state: Mutex::new(PoolState::default()),
            session_ready: Condvar::new(),
            hung_cap_reached: AtomicBool::new(false),
            test_hooks: TestHooks::default(),
            shutdown: Mutex::new(None),
        }
    }

    /// Creates a pool backed by a custom inference closure that observes [`InferCancelHandle`].
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_cancellable_test_backend(
        manifest: ModelManifest,
        limits: FrameQueueLimits,
        infer: Arc<TestCancellableInferCallback>,
    ) -> Self {
        Self {
            global_budget: Arc::new(GlobalFrameBudget::new(limits.global_bytes)),
            limits,
            backend: Backend::CustomCancellable {
                manifest: Box::new(manifest),
                infer,
            },
            state: Mutex::new(PoolState::default()),
            session_ready: Condvar::new(),
            hung_cap_reached: AtomicBool::new(false),
            test_hooks: TestHooks::default(),
            shutdown: Mutex::new(None),
        }
    }

    /// Overrides the learned-branch stall timeout used by `split_decode` in tests.
    #[cfg(test)]
    #[must_use]
    pub fn with_test_stall_timeout(mut self, timeout: Duration) -> Self {
        self.test_hooks.stall_timeout_override = Some(timeout);
        self
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn test_stall_timeout(&self) -> Option<Duration> {
        self.test_hooks.stall_timeout_override
    }

    #[cfg(test)]
    pub(crate) fn with_test_replenishing_onnx_pool(
        manifest: ModelManifest,
        session_count: usize,
        builder: Arc<dyn Fn() -> Result<Arc<TestInferCallback>> + Send + Sync>,
    ) -> Self {
        let pool = Self {
            test_hooks: TestHooks {
                session_builder: Some(Arc::new(move |_, _, _, _| builder().map(PoolSession::Fake))),
                session_count_override: Some(session_count),
                ..TestHooks::default()
            },
            ..Self::default()
        };
        {
            let mut state = pool.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.resolved = Some(ResolvedManifest {
                manifest,
                dir: Some(PathBuf::from("/synthetic/models")),
            });
            state.model_path = Some(PathBuf::from("/synthetic/models/model.onnx"));
        }
        pool
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn detached_hung_thread_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .detached_hung_threads
    }

    /// Creates a pool that immediately reports model unavailability (for failure-isolation tests).
    #[cfg(test)]
    #[must_use]
    pub fn with_unavailable_backend(reason: impl Into<String>) -> Self {
        let limits = FrameQueueLimits::default();
        Self {
            global_budget: Arc::new(GlobalFrameBudget::new(limits.global_bytes)),
            limits,
            backend: Backend::AlwaysUnavailable(reason.into()),
            state: Mutex::new(PoolState::default()),
            session_ready: Condvar::new(),
            hung_cap_reached: AtomicBool::new(false),
            test_hooks: TestHooks::default(),
            shutdown: Mutex::new(None),
        }
    }

    #[cfg(test)]
    fn build_session_for(
        pool: &Self,
        model_path: &Path,
        manifest: &ModelManifest,
        intra: usize,
        gpu: bool,
    ) -> Result<PoolSession> {
        if let Some(builder) = &pool.test_hooks.session_builder {
            return builder(model_path, manifest, intra, gpu);
        }
        ModelSession::new_with_contract(model_path, manifest, intra, gpu).map(PoolSession::Onnx)
    }

    #[cfg(not(test))]
    fn build_session_for(
        _pool: &Self,
        model_path: &Path,
        manifest: &ModelManifest,
        intra: usize,
        gpu: bool,
    ) -> Result<PoolSession> {
        ModelSession::new_with_contract(model_path, manifest, intra, gpu).map(PoolSession::Onnx)
    }

    #[cfg(test)]
    fn gpu_probe_runner(pool: &Self) -> Arc<GpuProbeFn> {
        pool.test_hooks
            .gpu_probe_calls
            .fetch_add(1, Ordering::Relaxed);
        pool.test_hooks
            .gpu_probe
            .clone()
            .unwrap_or_else(|| Arc::new(|_: &Path, _: Option<&AtomicBool>| Ok(())))
    }

    #[cfg(not(test))]
    fn gpu_probe_runner(_pool: &Self) -> Arc<GpuProbeFn> {
        Arc::new(super::gpu_probe::probe)
    }

    /// Whether sessions may use the GPU: requested by `gpu_inference` and the out-of-process
    /// check passed for this model. The check runs on its own thread (stopped by the linked
    /// shutdown flag) while sessions stay on the CPU, so no file waits for it; the next call after
    /// it finishes switches to the GPU. Publishes the fallback reason to status.
    fn gpu_allowed(
        &self,
        state: &mut PoolState,
        throttle: Option<&ThrottleControl>,
        model_path: &Path,
    ) -> bool {
        let requested = throttle.is_some_and(ThrottleControl::gpu_inference);
        if !requested {
            if let Some(ctrl) = throttle {
                ctrl.set_gpu_inference_fallback(None);
            }
            return false;
        }
        if let GpuProbe::Running {
            path,
            slot,
            retry_delay,
        } = &state.gpu_probe
        {
            let Some(result) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() else {
                return false;
            };
            let path = path.clone();
            // The check thread already logged the verdict and published it to status.
            let retry = match &result {
                Ok(()) => None,
                Err(failure) => failure
                    .transient
                    .then(|| (Instant::now() + *retry_delay, *retry_delay)),
            };
            state.gpu_probe = GpuProbe::Done {
                path,
                result: result.map_err(|failure| failure.reason),
                retry,
            };
        }
        match &state.gpu_probe {
            GpuProbe::Done {
                path,
                result,
                retry,
            } if path == model_path && retry.is_none_or(|(at, _)| Instant::now() < at) => {
                if let Some(ctrl) = throttle {
                    ctrl.set_gpu_inference_fallback(result.as_ref().err().cloned());
                }
                return result.is_ok();
            }
            GpuProbe::Running { .. } => return false,
            GpuProbe::Unchecked | GpuProbe::Done { .. } => {}
        }
        self.start_gpu_probe(state, model_path, throttle);
        false
    }

    fn start_gpu_probe(
        &self,
        state: &mut PoolState,
        model_path: &Path,
        throttle: Option<&ThrottleControl>,
    ) {
        let probe = Self::gpu_probe_runner(self);
        let retry_delay = next_probe_delay(match &state.gpu_probe {
            GpuProbe::Done { path, retry, .. } if path == model_path => *retry,
            _ => None,
        });
        let shutdown = self
            .shutdown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let slot: GpuProbeSlot = Arc::default();
        let path = model_path.to_path_buf();
        // Status and log follow the verdict when the check ends, not at the next `prepare` (which
        // never comes while nothing is left to analyze); the pool adopts it at that next call.
        let fallback = throttle.map(ThrottleControl::gpu_inference_fallback_cell);
        let spawned = std::thread::Builder::new()
            .name("gpu-inference-check".into())
            .spawn({
                let slot = Arc::clone(&slot);
                let path = path.clone();
                move || {
                    let started = Instant::now();
                    let result = probe(&path, shutdown.as_deref());
                    let elapsed_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    match &result {
                        Ok(()) => tracing::info!(elapsed_ms, "GPU inference check passed"),
                        Err(failure) => tracing::warn!(
                            reason = %failure.reason,
                            transient = failure.transient,
                            elapsed_ms,
                            "GPU inference check failed; learned inference stays on the CPU"
                        ),
                    }
                    if let Some(cell) = fallback {
                        *cell.write().unwrap_or_else(PoisonError::into_inner) =
                            result.as_ref().err().map(|failure| failure.reason.clone());
                    }
                    *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
                }
            });
        state.gpu_probe = match spawned {
            Ok(_) => {
                tracing::info!(
                    "GPU inference check started; learned inference uses the CPU until it passes"
                );
                GpuProbe::Running {
                    path,
                    slot,
                    retry_delay,
                }
            }
            Err(error) => {
                let reason = format!("GPU check could not start: {error}");
                if let Some(ctrl) = throttle {
                    ctrl.set_gpu_inference_fallback(Some(reason.clone()));
                }
                GpuProbe::Done {
                    path,
                    result: Err(reason),
                    retry: Some((Instant::now() + retry_delay, retry_delay)),
                }
            }
        };
    }

    /// A GPU session failed after the check passed (driver reset, device removed). Records the
    /// failure as the check verdict for this process and drops the GPU sessions so the next
    /// `prepare` rebuilds CPU ones; unlike [`Self::mark_unavailable`], analysis is not paused.
    fn demote_gpu(&self, generation: u64, error: &Error, throttle: Option<&ThrottleControl>) {
        let released = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.generation != generation {
                return;
            }
            let Some(path) = state.model_path.clone() else {
                return;
            };
            let reason = format!(
                "GPU inference failed during analysis: {}",
                super::format_unavailable_reason(error, Some(&path))
            );
            if let Some(ctrl) = throttle {
                ctrl.set_gpu_inference_fallback(Some(reason.clone()));
            }
            let already_on_cpu = !state.session_shape.2;
            state.gpu_probe = GpuProbe::Done {
                path,
                result: Err(reason.clone()),
                retry: None,
            };
            if already_on_cpu {
                return;
            }
            tracing::warn!(%reason, "learned inference falls back to the CPU");
            let released = std::mem::take(&mut state.idle_sessions);
            state.total_sessions = 0;
            state.pending_replenish = 0;
            state.replenishing = 0;
            state.session_shape = (0, 0, false);
            state.generation = state.generation.wrapping_add(1);
            self.session_ready.notify_all();
            released
        };
        drop(released);
    }

    #[cfg(test)]
    fn test_session_plan_override(pool: &Self) -> Option<(usize, usize)> {
        pool.test_hooks
            .session_count_override
            .map(|count| (count.max(1), 1))
    }

    #[cfg(not(test))]
    fn test_session_plan_override(_pool: &Self) -> Option<(usize, usize)> {
        None
    }

    #[cfg(test)]
    fn on_hung_session_retired(pool: &Self, outcome: HungRetireOutcome, claimed_slot: Option<u64>) {
        let mut slots = pool
            .test_hooks
            .custom_slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if outcome == HungRetireOutcome::CapReached {
            slots.generation = slots.generation.wrapping_add(1);
            slots.in_flight = 0;
            pool.test_hooks.custom_ready.notify_all();
        } else if claimed_slot == Some(slots.generation) {
            slots.in_flight = slots.in_flight.saturating_sub(1);
            pool.test_hooks.custom_ready.notify_all();
        }
    }

    #[cfg(not(test))]
    fn on_hung_session_retired(
        _pool: &Self,
        _outcome: HungRetireOutcome,
        _claimed_slot: Option<u64>,
    ) {
    }

    #[cfg(test)]
    fn notify_test_slots(pool: &Self) {
        pool.test_hooks.custom_ready.notify_all();
    }

    #[cfg(not(test))]
    fn notify_test_slots(_pool: &Self) {}

    fn is_hung_cap_reached(&self) -> bool {
        self.hung_cap_reached.load(Ordering::Acquire)
    }

    /// Registers a spawned inference thread with the pool so detached hung threads are tracked
    /// accurately, decremented if they eventually finish, and release the hung-cap latch once
    /// live detached threads drop back within [`MAX_DETACHED_HUNG_THREADS`].
    pub(crate) fn track_infer_thread(
        self: &Arc<Self>,
        handle: Arc<InferCancelHandle>,
        throttle: Option<Arc<ThrottleControl>>,
    ) -> InferThreadGuard {
        InferThreadGuard {
            pool: Arc::clone(self),
            handle,
            throttle,
        }
    }

    #[must_use]
    pub fn limits(&self) -> FrameQueueLimits {
        self.limits
    }

    #[must_use]
    pub fn global_budget(&self) -> &Arc<GlobalFrameBudget> {
        &self.global_budget
    }

    #[must_use]
    pub fn new_file_queue(&self) -> FileFrameQueue {
        FileFrameQueue::new(self.limits.per_file_bytes, Arc::clone(&self.global_budget))
    }

    /// Returns whether Chromaprint audio extraction is available in `bins`, caching the probe once
    /// and mirroring it onto `throttle` when present.
    pub fn audio_available(
        &self,
        bins: &FfmpegBinaries,
        throttle: Option<&ThrottleControl>,
    ) -> bool {
        if let Some(ctrl) = throttle
            && ctrl.precise_audio_available()
        {
            return true;
        }
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(avail) = state.audio_available {
            return avail;
        }
        drop(state);
        let avail = match super::audio::chromaprint_available(bins) {
            Ok(true) => true,
            Ok(false) => false,
            Err(error) => {
                tracing::warn!(%error, "learned pipeline audio route availability check failed");
                false
            }
        };
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.audio_available = Some(avail);
        if let Some(ctrl) = throttle {
            ctrl.set_precise_audio_available(avail);
        }
        avail
    }

    /// Runs `invalidate_other_models` once per pool lifetime after resolving `model_id`.
    pub fn ensure_other_models_cleaned(
        &self,
        db: &mut dupesift_db::Database,
        model_id: &str,
        now: i64,
    ) {
        {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.cleaned_other_models {
                return;
            }
        }
        match super::invalidate_other_models(db, model_id, now) {
            Ok((removed_embeddings, removed_relations)) => {
                if removed_embeddings > 0 {
                    tracing::info!(
                        removed_embeddings,
                        removed_relations,
                        model_id,
                        "removed learned embeddings and stale relations of other models"
                    );
                }
                self.state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .cleaned_other_models = true;
            }
            Err(error) => {
                tracing::warn!(%error, "could not clean stale model embeddings; will retry");
            }
        }
    }

    /// Releases all idle ONNX sessions and marks the pool disabled so concurrent or subsequent
    /// [`Self::prepare`] calls return [`LearnedPrep::Unavailable`] instead of rebuilding sessions
    /// while learned analysis is off (or during shutdown). Call [`Self::enable_sessions`] when
    /// learned analysis is turned back on.
    pub fn release_sessions(&self) {
        let released = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.disabled = true;
            let released = std::mem::take(&mut state.idle_sessions);
            if !released.is_empty()
                || state.total_sessions > 0
                || state.pending_replenish > 0
                || state.replenishing > 0
                || state.rebuilding
            {
                state.total_sessions = 0;
                state.pending_replenish = 0;
                state.replenishing = 0;
                state.session_shape = (0, 0, false);
                state.generation = state.generation.wrapping_add(1);
            }
            self.session_ready.notify_all();
            released
        };
        drop(released);
    }

    /// Re-enables the pool after [`Self::release_sessions`] so subsequent [`Self::prepare`] calls
    /// can build and install sessions again (unless live detached hung threads still exceed
    /// [`MAX_DETACHED_HUNG_THREADS`]).
    pub fn enable_sessions(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut changed = false;
        if state.disabled {
            state.disabled = false;
            changed = true;
        }
        if self.is_hung_cap_reached() && state.detached_hung_threads <= MAX_DETACHED_HUNG_THREADS {
            self.hung_cap_reached.store(false, Ordering::Release);
            changed = true;
        }
        if changed {
            self.session_ready.notify_all();
            Self::notify_test_slots(self);
        }
    }

    /// Links the daemon's shared shutdown flag so waiters in session checkout or rebuild wake on
    /// shutdown.
    pub fn link_shutdown(&self, flag: Arc<AtomicBool>) {
        *self.shutdown.lock().unwrap_or_else(PoisonError::into_inner) = Some(flag);
    }

    fn shutdown_requested(&self) -> bool {
        self.shutdown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    }

    /// True while the pool is in a model/runtime unavailability cooldown or latched unavailable
    /// because the detached hung inference thread cap was reached.
    #[must_use]
    pub fn is_unavailable(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.is_hung_cap_reached()
            || (state.unavailable_until.is_some()
                && state
                    .expired_builders
                    .iter()
                    .any(|builder| builder.strong_count() != 0))
            || state
                .unavailable_until
                .is_some_and(|until| Instant::now() < until)
    }

    /// Computes the target `(sessions, intra_threads)` from the current throttle control and a
    /// stable available-memory snapshot.
    fn session_plan_for(
        &self,
        throttle: Option<&ThrottleControl>,
        available_mem: Option<u64>,
    ) -> (usize, usize) {
        if let Some(plan) = Self::test_session_plan_override(self) {
            return plan;
        }
        let cores = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        let budget = throttle.map_or(1, |t| {
            crate::cpu_throttle_worker_budget(
                t.level(),
                t.idle_workers_override(),
                cores,
                Activity::Idle,
            )
        });
        session_plan(
            budget,
            cores,
            available_mem,
            &eval::EvalOverrides::from_env(),
        )
    }

    /// Returns the cached physical-memory snapshot, sampling once per pool so session counts do
    /// not oscillate from file to file as OS page cache fluctuates.
    fn cached_available_mem_locked(state: &mut PoolState) -> Option<u64> {
        match state.cached_available_mem {
            CachedAvailableMem::Measured(bytes) => bytes,
            CachedAvailableMem::Unset => {
                let bytes = crate::metrics::available_physical_memory_bytes();
                state.cached_available_mem = CachedAvailableMem::Measured(bytes);
                bytes
            }
        }
    }

    /// Prepares model manifest and ONNX sessions sized by the current throttle. Returns
    /// `LearnedPrep::Unavailable` (and records the redacted reason on `throttle`) if the model or
    /// runtime cannot start, so pHash indexing continues without failing the file.
    ///
    /// At most one caller rebuilds sessions at a time; concurrent callers wait for the active
    /// rebuild rather than double-allocating ONNX sessions or exposing `total_sessions == 0`.
    pub fn prepare(&self, throttle: Option<&ThrottleControl>) -> LearnedPrep {
        match &self.backend {
            #[cfg(test)]
            Backend::Custom { manifest, .. } | Backend::CustomCancellable { manifest, .. } => {
                let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if self.shutdown_requested()
                    || state.disabled
                    || self.is_hung_cap_reached()
                    || state
                        .unavailable_until
                        .is_some_and(|until| Instant::now() < until)
                {
                    return LearnedPrep::Unavailable;
                }
                drop(state);
                if let Some(ctrl) = throttle {
                    ctrl.set_precise_model_id(manifest.model_id.clone());
                    ctrl.set_precise_unavailable(None);
                }
                return LearnedPrep::Ready(manifest.clone());
            }
            #[cfg(test)]
            Backend::AlwaysUnavailable(reason) => {
                let err = Error::Unsupported(reason.clone());
                self.mark_unavailable(&err, None, throttle);
                return LearnedPrep::Unavailable;
            }
            Backend::Onnx => {}
        }

        self.prepare_onnx_with(throttle, |model_path, manifest, intra, gpu| {
            Self::build_session_for(self, model_path, manifest, intra, gpu)
        })
    }

    #[allow(clippy::too_many_lines)]
    fn prepare_onnx_with<F>(
        &self,
        throttle: Option<&ThrottleControl>,
        mut build_session: F,
    ) -> LearnedPrep
    where
        F: FnMut(&Path, &ModelManifest, usize, bool) -> Result<PoolSession>,
    {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            state
                .expired_builders
                .retain(|builder| builder.strong_count() != 0);
            if state.unavailable_until.is_some() && !state.expired_builders.is_empty() {
                return LearnedPrep::Unavailable;
            }
            if self.shutdown_requested() || state.disabled || self.is_hung_cap_reached() {
                return LearnedPrep::Unavailable;
            }
            if let Some(until) = state.unavailable_until {
                if Instant::now() < until {
                    return LearnedPrep::Unavailable;
                }
                state.unavailable_until = None;
            }
            let resolved = match &state.resolved {
                Some(resolved) => resolved.clone(),
                None => match ModelManifest::resolve() {
                    Ok(resolved) => {
                        if let Some(ctrl) = throttle {
                            ctrl.set_precise_model_id(resolved.manifest.model_id.clone());
                        }
                        state.resolved = Some(resolved.clone());
                        resolved
                    }
                    Err(error) => {
                        tracing::warn!(%error, "learned analysis unavailable; retrying in 10 minutes");
                        drop(state);
                        self.mark_unavailable(&error, None, throttle);
                        return LearnedPrep::Unavailable;
                    }
                },
            };
            if state.model_path.is_none() {
                let prepared = model::model_path_for(&resolved)
                    .ok_or_else(|| {
                        Error::Unsupported(format!(
                            "precise scan model {} not found (models/ next to the server, or DUPESIFT_MODEL_DIR)",
                            resolved.manifest.onnx_file
                        ))
                    })
                    .and_then(|path| {
                        model::verify_model_sha256(&path, &resolved.manifest.onnx_sha256)
                            .map(|()| path)
                    })
                    .and_then(|path| runtime::init_runtime().map(|()| path));
                match prepared {
                    Ok(path) => state.model_path = Some(path),
                    Err(error) => {
                        tracing::warn!(%error, "learned analysis unavailable; retrying in 10 minutes");
                        drop(state);
                        self.mark_unavailable(&error, None, throttle);
                        return LearnedPrep::Unavailable;
                    }
                }
            }

            let probe_model = state.model_path.clone().expect("model prepared above");
            let gpu = self.gpu_allowed(&mut state, throttle, &probe_model);
            let available_mem = Self::cached_available_mem_locked(&mut state);
            let (sessions, intra) = self.session_plan_for(throttle, available_mem);
            let shape = (sessions, intra, gpu);

            // If another thread is already rebuilding sessions, wait for it instead of
            // double-allocating or clobbering its work.
            if state.rebuilding {
                let (next, _) = self
                    .session_ready
                    .wait_timeout(state, WAIT_POLL)
                    .unwrap_or_else(PoisonError::into_inner);
                state = next;
                continue;
            }

            if shape == state.session_shape
                && (state.total_sessions > 0
                    || state.pending_replenish > 0
                    || state.replenishing > 0)
            {
                if state.pending_replenish > 0 {
                    // Replenish one retired slot at a time without bumping `generation` or
                    // dropping sessions checked out / idle for concurrent files.
                    let target_gen = state.generation;
                    let model_path = state.model_path.clone().expect("model prepared above");
                    state.pending_replenish -= 1;
                    state.replenishing += 1;
                    drop(state);

                    let req = ReplenishRequest {
                        target_gen,
                        model_path: &model_path,
                        manifest: &resolved.manifest,
                        intra,
                        gpu,
                    };
                    match self.replenish_one_session(
                        req,
                        ReplenishTarget::PushIdle,
                        throttle,
                        || self.build_replacement(req),
                    ) {
                        Ok(ReplenishOutcome::Ready(_) | ReplenishOutcome::Stale) => {
                            state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                            continue;
                        }
                        Err(_) => return LearnedPrep::Unavailable,
                    }
                }
                state.unavailable_until = None;
                drop(state);
                if let Some(ctrl) = throttle {
                    ctrl.set_precise_unavailable(None);
                }
                return LearnedPrep::Ready(Box::new(resolved.manifest));
            }

            // Become the single rebuilder. Waiters in `checkout_session` and `prepare` observe
            // `rebuilding == true` and wait rather than spuriously returning `ModelUnavailable`.
            let model_path = state.model_path.clone().expect("model prepared above");
            let next_gen = state.generation.wrapping_add(1);
            let old_sessions = std::mem::take(&mut state.idle_sessions);
            state.total_sessions = 0;
            state.pending_replenish = 0;
            state.replenishing = 0;
            state.generation = next_gen;
            state.rebuilding = true;
            drop(state);
            // Drop old idle sessions outside the lock before allocating new ones to avoid
            // doubling session RAM.
            drop(old_sessions);

            let mut rebuild_guard = RebuildGuard {
                state: &self.state,
                session_ready: &self.session_ready,
                armed: true,
            };

            let mut built = Vec::with_capacity(sessions);
            let mut use_gpu = gpu;
            for _ in 0..sessions {
                match build_session(&model_path, &resolved.manifest, intra, use_gpu) {
                    Ok(session) => {
                        let on_gpu = session.is_gpu();
                        // A provider can disappear after the child check. Never mix
                        // a CPU fallback and later GPU retries in the same pool.
                        use_gpu = on_gpu;
                        built.push(SessionSlot {
                            session,
                            generation: next_gen,
                        });
                        if on_gpu {
                            break;
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "learned analysis session could not start; retrying in 10 minutes");
                        drop(built);
                        rebuild_guard.disarm();
                        self.mark_unavailable(&error, Some(&model_path), throttle);
                        return LearnedPrep::Unavailable;
                    }
                }
            }

            let built_len = built.len();
            let provider = built.first().map(|s| s.session.provider());
            let (installed, stale_built) = {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                rebuild_guard.disarm();
                state.rebuilding = false;
                if state.generation == next_gen
                    && !state.disabled
                    && !self.is_hung_cap_reached()
                    && state.unavailable_until.is_none()
                {
                    state.idle_sessions = built;
                    state.total_sessions = built_len;
                    state.pending_replenish = 0;
                    state.replenishing = 0;
                    state.session_shape = (sessions, intra, use_gpu);
                    if gpu && !use_gpu {
                        state.record_gpu_fallback(&model_path, throttle);
                    }
                    state.unavailable_until = None;
                    self.session_ready.notify_all();
                    tracing::info!(
                        model_id = %resolved.manifest.model_id,
                        sessions = built_len,
                        intra_threads = intra,
                        ?provider,
                        "unified indexer learned inference sessions ready"
                    );
                    (true, None)
                } else {
                    self.session_ready.notify_all();
                    (false, Some(built))
                }
            };
            drop(stale_built);

            if installed {
                if let Some(ctrl) = throttle {
                    ctrl.set_precise_unavailable(None);
                }
                return LearnedPrep::Ready(Box::new(resolved.manifest));
            }
            // Another thread invalidated this generation mid-build (e.g. learned turned off or
            // marked unavailable); re-check state from the top of the loop.
            state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Records a runtime/model unavailability error, drops idle sessions, and updates `throttle`.
    pub fn mark_unavailable(
        &self,
        error: &Error,
        model_path: Option<&Path>,
        throttle: Option<&ThrottleControl>,
    ) {
        self.mark_unavailable_if_current(None, error, model_path, throttle);
    }

    fn mark_unavailable_if_current(
        &self,
        generation: Option<u64>,
        error: &Error,
        model_path: Option<&Path>,
        throttle: Option<&ThrottleControl>,
    ) -> bool {
        let released = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if generation.is_some_and(|target| target != state.generation) {
                return false;
            }
            if let Some(ctrl) = throttle {
                ctrl.set_precise_unavailable(Some(super::format_unavailable_reason(
                    error,
                    model_path.or(state.model_path.as_deref()),
                )));
            }
            let released = std::mem::take(&mut state.idle_sessions);
            state.total_sessions = 0;
            state.pending_replenish = 0;
            state.replenishing = 0;
            state.rebuilding = false;
            state.session_shape = (0, 0, false);
            state.generation = state.generation.wrapping_add(1);
            state.unavailable_until = Some(Instant::now() + UNAVAILABLE_RETRY);
            self.session_ready.notify_all();
            released
        };
        drop(released);
        true
    }

    /// Runs one batch inference (`n` tensors in `batch`) by checking out a session from the pool.
    /// Cancellable while waiting for a free session. On `Error::Unsupported`, marks the pool and
    /// `throttle` unavailable so subsequent files skip learned extraction without failing pHash.
    pub fn infer_batch(
        &self,
        batch: &[f32],
        n: usize,
        throttle: Option<&ThrottleControl>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<f32>> {
        self.infer_batch_cancellable(batch, n, throttle, cancelled, None, None)
    }

    /// Like [`Self::infer_batch`], also wiring an [`InferCancelHandle`] to ONNX `RunOptions`
    /// so an in-flight inference call can be terminated on stall/cancel, and optionally recording
    /// session-checkout wait time into `session_wait_ns`.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn infer_batch_cancellable(
        &self,
        batch: &[f32],
        n: usize,
        throttle: Option<&ThrottleControl>,
        cancelled: &dyn Fn() -> bool,
        cancel_handle: Option<&InferCancelHandle>,
        session_wait_ns: Option<&AtomicU64>,
    ) -> Result<Vec<f32>> {
        if cancelled()
            || self.shutdown_requested()
            || cancel_handle.is_some_and(InferCancelHandle::is_cancelled)
        {
            return Err(Error::Cancelled);
        }
        match &self.backend {
            #[cfg(test)]
            Backend::Custom { infer, .. } => {
                let available_mem = {
                    let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    if state.disabled
                        || self.is_hung_cap_reached()
                        || state
                            .unavailable_until
                            .is_some_and(|until| Instant::now() < until)
                    {
                        return Err(Error::Unsupported(
                            "learned inference sessions unavailable".into(),
                        ));
                    }
                    Self::cached_available_mem_locked(&mut state)
                };
                let (max_sessions, _) = self.session_plan_for(throttle, available_mem);
                let wait_started = Instant::now();
                let _permit =
                    self.acquire_custom_slot(max_sessions.max(1), cancelled, cancel_handle)?;
                if let Some(acc) = session_wait_ns {
                    acc.fetch_add(
                        u64::try_from(wait_started.elapsed().as_nanos()).unwrap_or(u64::MAX),
                        Ordering::Relaxed,
                    );
                }
                let result = infer(batch, n);
                if let Err(error @ Error::Unsupported(_)) = &result {
                    self.mark_unavailable(error, None, throttle);
                }
                result
            }
            #[cfg(test)]
            Backend::CustomCancellable { infer, .. } => {
                let available_mem = {
                    let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    if state.disabled
                        || self.is_hung_cap_reached()
                        || state
                            .unavailable_until
                            .is_some_and(|until| Instant::now() < until)
                    {
                        return Err(Error::Unsupported(
                            "learned inference sessions unavailable".into(),
                        ));
                    }
                    Self::cached_available_mem_locked(&mut state)
                };
                let (max_sessions, _) = self.session_plan_for(throttle, available_mem);
                let wait_started = Instant::now();
                let _permit =
                    self.acquire_custom_slot(max_sessions.max(1), cancelled, cancel_handle)?;
                if let Some(acc) = session_wait_ns {
                    acc.fetch_add(
                        u64::try_from(wait_started.elapsed().as_nanos()).unwrap_or(u64::MAX),
                        Ordering::Relaxed,
                    );
                }
                let fallback = InferCancelHandle::new();
                let handle = cancel_handle.unwrap_or(&fallback);
                let result = infer(batch, n, handle);
                if let Err(error @ Error::Unsupported(_)) = &result {
                    self.mark_unavailable(error, None, throttle);
                }
                result
            }
            #[cfg(test)]
            Backend::AlwaysUnavailable(reason) => {
                let err = Error::Unsupported(reason.clone());
                self.mark_unavailable(&err, None, throttle);
                Err(err)
            }
            Backend::Onnx => {
                let wait_started = Instant::now();
                let slot = self.checkout_session(cancelled, cancel_handle, throttle)?;
                if let Some(acc) = session_wait_ns {
                    acc.fetch_add(
                        u64::try_from(wait_started.elapsed().as_nanos()).unwrap_or(u64::MAX),
                        Ordering::Relaxed,
                    );
                }
                let slot_retired = Arc::new(AtomicBool::new(false));
                let slot_gen = slot.generation;
                let handle_guard =
                    cancel_handle.map(|h| h.attach_checkout(slot_gen, &slot_retired));
                let mut guard = CheckedOutSession {
                    pool: self,
                    slot: Some(slot),
                    slot_retired,
                    handle_guard,
                    retire: false,
                };
                let session = &mut guard.slot.as_mut().expect("checked out slot").session;
                let on_gpu = session.is_gpu();
                let result = session.infer(batch, n, cancel_handle);
                match result {
                    Ok(out) => {
                        if cancel_handle.is_some_and(InferCancelHandle::is_cancelled) {
                            guard.retire = true;
                            Err(Error::Cancelled)
                        } else {
                            Ok(out)
                        }
                    }
                    Err(error) if on_gpu && !matches!(error, Error::Cancelled) => {
                        // Demote first (bumping generation) so the failed GPU slot is dropped
                        // rather than replenished, then redo this batch on a CPU session.
                        self.demote_gpu(slot_gen, &error, throttle);
                        guard.retire = true;
                        drop(guard);
                        if cancelled() || self.shutdown_requested() {
                            return Err(Error::Cancelled);
                        }
                        if !matches!(self.prepare(throttle), LearnedPrep::Ready(_)) {
                            return Err(error);
                        }
                        self.infer_batch_cancellable(
                            batch,
                            n,
                            throttle,
                            cancelled,
                            cancel_handle,
                            session_wait_ns,
                        )
                    }
                    Err(error @ Error::Unsupported(_)) => {
                        // Mark unavailable first (bumping generation) so waiting checkouts do not
                        // replenish a broken runtime before unavailability takes effect.
                        self.mark_unavailable(&error, None, throttle);
                        guard.retire = true;
                        drop(guard);
                        Err(error)
                    }
                    Err(Error::Cancelled) => {
                        // Retire a terminated session so no dirty EP state is reused.
                        guard.retire = true;
                        Err(Error::Cancelled)
                    }
                    Err(error) => Err(error),
                }
            }
        }
    }

    /// Accounts for a detached hung inference thread.
    ///
    /// Ignores threads that already exited or are currently replenishing a session
    /// ([`HungRetireOutcome::NotHung`]). Caps live detached hung threads at
    /// [`MAX_DETACHED_HUNG_THREADS`]: once `detached_hung_threads > MAX_DETACHED_HUNG_THREADS`,
    /// latches learned analysis unavailable (dropping idle sessions and refusing to build
    /// replacement sessions) until detached threads exit back within the cap. Within the cap,
    /// retires only the hung slot if it belongs to the current generation so concurrent files keep
    /// their sessions and only that single slot is replenished.
    pub(crate) fn retire_hung_session(
        &self,
        handle: &InferCancelHandle,
        throttle: Option<&ThrottleControl>,
    ) -> HungRetireOutcome {
        let (outcome, released, claimed_slot, detached_count) = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let mut lifecycle = handle
                .lifecycle
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if lifecycle.exited || lifecycle.replenishing {
                return HungRetireOutcome::NotHung;
            }
            if lifecycle.detached {
                return if self.is_hung_cap_reached() {
                    HungRetireOutcome::CapReached
                } else {
                    HungRetireOutcome::RetiredSlot
                };
            }
            lifecycle.detached = true;
            let claimed_slot = lifecycle.active_slot.as_ref().and_then(|active| {
                (!active.retired.swap(true, Ordering::AcqRel)).then_some(active.generation)
            });
            drop(lifecycle);

            state.detached_hung_threads = state.detached_hung_threads.saturating_add(1);
            let detached_count = state.detached_hung_threads;
            if detached_count > MAX_DETACHED_HUNG_THREADS {
                self.hung_cap_reached.store(true, Ordering::Release);
                let released = std::mem::take(&mut state.idle_sessions);
                state.total_sessions = 0;
                state.pending_replenish = 0;
                state.replenishing = 0;
                state.rebuilding = false;
                state.session_shape = (0, 0, false);
                state.generation = state.generation.wrapping_add(1);
                self.session_ready.notify_all();
                (
                    HungRetireOutcome::CapReached,
                    released,
                    claimed_slot,
                    detached_count,
                )
            } else {
                if claimed_slot == Some(state.generation)
                    && !state.disabled
                    && !state.rebuilding
                    && state.unavailable_until.is_none()
                    && state.total_sessions > 0
                {
                    state.total_sessions -= 1;
                    state.pending_replenish = state.pending_replenish.saturating_add(1);
                    self.session_ready.notify_all();
                }
                (
                    HungRetireOutcome::RetiredSlot,
                    Vec::new(),
                    claimed_slot,
                    detached_count,
                )
            }
        };
        drop(released);

        Self::on_hung_session_retired(self, outcome, claimed_slot);

        if outcome == HungRetireOutcome::CapReached {
            let reason = format!(
                "learned inference unavailable: {detached_count} detached hung inference threads exceeded cap ({MAX_DETACHED_HUNG_THREADS})"
            );
            tracing::warn!(
                detached_hung_threads = detached_count,
                cap = MAX_DETACHED_HUNG_THREADS,
                "{reason}"
            );
            if let Some(ctrl) = throttle {
                ctrl.set_precise_unavailable(Some(reason));
            }
        }
        outcome
    }

    #[cfg(test)]
    fn acquire_custom_slot<'a>(
        &'a self,
        max_sessions: usize,
        cancelled: &dyn Fn() -> bool,
        cancel_handle: Option<&'a InferCancelHandle>,
    ) -> Result<CustomSlotGuard<'a>> {
        let mut slots = self
            .test_hooks
            .custom_slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let ticket = slots.next_ticket;
        slots.next_ticket = slots.next_ticket.wrapping_add(1);
        slots.waiters.push_back(ticket);
        loop {
            if cancelled()
                || self.shutdown_requested()
                || cancel_handle.is_some_and(InferCancelHandle::is_cancelled)
            {
                slots.waiters.retain(|&t| t != ticket);
                self.test_hooks.custom_ready.notify_all();
                return Err(Error::Cancelled);
            }
            if self.hung_cap_reached.load(Ordering::Acquire) {
                slots.waiters.retain(|&t| t != ticket);
                self.test_hooks.custom_ready.notify_all();
                return Err(Error::Unsupported(
                    "learned inference sessions unavailable".into(),
                ));
            }
            if slots.in_flight < max_sessions && slots.waiters.front() == Some(&ticket) {
                slots.waiters.pop_front();
                slots.in_flight += 1;
                let generation = slots.generation;
                self.test_hooks.custom_ready.notify_all();
                let slot_retired = Arc::new(AtomicBool::new(false));
                let handle_guard =
                    cancel_handle.map(|h| h.attach_checkout(generation, &slot_retired));
                return Ok(CustomSlotGuard {
                    pool: self,
                    generation,
                    slot_retired,
                    handle_guard,
                });
            }
            let (next, _) = self
                .test_hooks
                .custom_ready
                .wait_timeout(slots, WAIT_POLL)
                .unwrap_or_else(PoisonError::into_inner);
            slots = next;
        }
    }

    /// ORT construction cannot be interrupted. A late builder owns only its inputs and
    /// result sender, so dropping the receiver prevents it from publishing a session.
    fn build_replacement(&self, req: ReplenishRequest<'_>) -> Result<PoolSession> {
        let timeout = REPLACEMENT_TIMEOUT;
        #[cfg(test)]
        let timeout = self.test_hooks.replacement_timeout.unwrap_or(timeout);
        #[cfg(test)]
        let factory = self.test_hooks.session_builder.clone();
        let path = req.model_path.to_owned();
        let manifest = req.manifest.clone();
        let (intra, gpu) = (req.intra.max(1), req.gpu);
        let lifetime = Arc::new(());
        let pending = Arc::downgrade(&lifetime);
        let (send, recv) = std::sync::mpsc::sync_channel(1);
        let deadline = Instant::now() + timeout;
        std::thread::Builder::new()
            .name("learned-session-build".into())
            .spawn(move || {
                let build = || {
                    #[cfg(test)]
                    if let Some(factory) = factory {
                        return factory(&path, &manifest, intra, gpu);
                    }
                    ModelSession::new_with_contract(&path, &manifest, intra, gpu)
                        .map(PoolSession::Onnx)
                };
                let _ = send.send(build());
                drop(lifetime);
            })
            .map_err(Error::Io)?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || self.shutdown_requested() {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if state.generation == req.target_gen {
                    state.expired_builders.push(pending);
                }
                return Err(Error::Unsupported(
                    "replacement session creation timed out or stopped".into(),
                ));
            }
            match recv.recv_timeout(remaining.min(WAIT_POLL)) {
                Ok(result) if Instant::now() < deadline => return result,
                Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(Error::Unsupported(
                        "replacement session builder exited".into(),
                    ));
                }
            }
        }
    }

    fn replenish_one_session<F>(
        &self,
        req: ReplenishRequest<'_>,
        target: ReplenishTarget<'_>,
        throttle: Option<&ThrottleControl>,
        build_session: F,
    ) -> Result<ReplenishOutcome>
    where
        F: FnOnce() -> Result<PoolSession>,
    {
        let _handle_guard = match target {
            ReplenishTarget::PushIdle => None,
            ReplenishTarget::Checkout { cancel_handle, .. } => {
                cancel_handle.map(InferCancelHandle::attach_replenish)
            }
        };
        let mut replenish_guard = ReplenishGuard {
            state: &self.state,
            session_ready: &self.session_ready,
            generation: req.target_gen,
            armed: true,
        };
        match build_session() {
            Ok(session) => {
                let (result, stale_session) = {
                    let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    replenish_guard.disarm();
                    if state.generation == req.target_gen
                        && !state.disabled
                        && !self.is_hung_cap_reached()
                        && state.unavailable_until.is_none()
                        && !state.rebuilding
                    {
                        state.replenishing = state.replenishing.saturating_sub(1);
                        if req.gpu && !session.is_gpu() {
                            state.session_shape.2 = false;
                            state.record_gpu_fallback(req.model_path, throttle);
                        }
                        state.total_sessions = state.total_sessions.saturating_add(1);
                        let slot = SessionSlot {
                            session,
                            generation: req.target_gen,
                        };
                        tracing::info!(
                            model_id = %req.manifest.model_id,
                            total_sessions = state.total_sessions,
                            "replenished retired learned inference session"
                        );
                        let res = match target {
                            ReplenishTarget::PushIdle => {
                                state.idle_sessions.push(slot);
                                Ok(ReplenishOutcome::Ready(None))
                            }
                            ReplenishTarget::Checkout {
                                cancelled,
                                cancel_handle,
                            } => {
                                if cancelled()
                                    || self.shutdown_requested()
                                    || cancel_handle.is_some_and(InferCancelHandle::is_cancelled)
                                {
                                    state.idle_sessions.push(slot);
                                    Err(Error::Cancelled)
                                } else {
                                    Ok(ReplenishOutcome::Ready(Some(slot)))
                                }
                            }
                        };
                        self.session_ready.notify_all();
                        (res, None)
                    } else {
                        if state.generation == req.target_gen {
                            state.replenishing = state.replenishing.saturating_sub(1);
                        }
                        self.session_ready.notify_all();
                        (Ok(ReplenishOutcome::Stale), Some(session))
                    }
                };
                drop(stale_session);
                result
            }
            Err(error) => {
                replenish_guard.disarm();
                if !self.mark_unavailable_if_current(
                    Some(req.target_gen),
                    &error,
                    Some(req.model_path),
                    throttle,
                ) {
                    return Ok(ReplenishOutcome::Stale);
                }
                tracing::warn!(
                    %error,
                    "learned analysis replacement session could not start; retrying in 10 minutes"
                );
                Err(error)
            }
        }
    }

    /// Checks out a session in strict FIFO order, waiting across transient `rebuilding` or
    /// single-slot retirement replenishment phases so concurrent files never receive spurious
    /// `ModelUnavailable` errors.
    fn checkout_session(
        &self,
        cancelled: &dyn Fn() -> bool,
        cancel_handle: Option<&InferCancelHandle>,
        throttle: Option<&ThrottleControl>,
    ) -> Result<SessionSlot> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut ticket = state.next_ticket;
        state.next_ticket = state.next_ticket.wrapping_add(1);
        state.waiters.push_back(ticket);
        loop {
            if cancelled()
                || self.shutdown_requested()
                || cancel_handle.is_some_and(InferCancelHandle::is_cancelled)
            {
                state.waiters.retain(|&t| t != ticket);
                self.session_ready.notify_all();
                return Err(Error::Cancelled);
            }
            if state.disabled
                || self.is_hung_cap_reached()
                || state
                    .unavailable_until
                    .is_some_and(|until| Instant::now() < until)
            {
                state.waiters.retain(|&t| t != ticket);
                self.session_ready.notify_all();
                return Err(Error::Unsupported(
                    "learned inference sessions unavailable".into(),
                ));
            }
            if !state.rebuilding && state.waiters.front() == Some(&ticket) {
                if let Some(slot) = state.idle_sessions.pop() {
                    state.waiters.pop_front();
                    self.session_ready.notify_all();
                    return Ok(slot);
                }
                if state.pending_replenish > 0
                    && let (Some(model_path), Some(resolved)) =
                        (state.model_path.clone(), state.resolved.clone())
                {
                    let target_gen = state.generation;
                    let (_, intra, gpu) = state.session_shape;
                    state.waiters.pop_front();
                    state.pending_replenish -= 1;
                    state.replenishing += 1;
                    self.session_ready.notify_all();
                    drop(state);

                    let req = ReplenishRequest {
                        target_gen,
                        model_path: &model_path,
                        manifest: &resolved.manifest,
                        intra,
                        gpu,
                    };
                    match self.replenish_one_session(
                        req,
                        ReplenishTarget::Checkout {
                            cancelled,
                            cancel_handle,
                        },
                        throttle,
                        || self.build_replacement(req),
                    )? {
                        ReplenishOutcome::Ready(Some(slot)) => return Ok(slot),
                        ReplenishOutcome::Ready(None) | ReplenishOutcome::Stale => {
                            state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                            ticket = state.next_ticket;
                            state.next_ticket = state.next_ticket.wrapping_add(1);
                            state.waiters.push_back(ticket);
                            continue;
                        }
                    }
                }
            }
            if !state.rebuilding
                && state.total_sessions == 0
                && state.pending_replenish == 0
                && state.replenishing == 0
            {
                state.waiters.retain(|&t| t != ticket);
                self.session_ready.notify_all();
                return Err(Error::Unsupported(
                    "learned inference sessions unavailable".into(),
                ));
            }
            let (next, _) = self
                .session_ready
                .wait_timeout(state, WAIT_POLL)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
        }
    }

    fn return_session(&self, slot: SessionSlot) {
        let stale = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if slot.generation == state.generation
                && !state.disabled
                && !self.is_hung_cap_reached()
                && state.unavailable_until.is_none()
            {
                state.idle_sessions.push(slot);
                self.session_ready.notify_all();
                None
            } else {
                Some(slot)
            }
        };
        drop(stale);
    }

    fn retire_session(&self, slot: SessionSlot) {
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if slot.generation == state.generation
                && !state.disabled
                && !self.is_hung_cap_reached()
                && state.unavailable_until.is_none()
                && !state.rebuilding
                && state.total_sessions > 0
            {
                state.total_sessions -= 1;
                state.pending_replenish = state.pending_replenish.saturating_add(1);
                self.session_ready.notify_all();
            }
        }
        drop(slot);
    }
}

struct CheckedOutSession<'a> {
    pool: &'a LearnedInferencePool,
    slot: Option<SessionSlot>,
    slot_retired: Arc<AtomicBool>,
    handle_guard: Option<CheckoutHandleGuard<'a>>,
    retire: bool,
}

impl Drop for CheckedOutSession<'_> {
    fn drop(&mut self) {
        let Some(slot) = self.slot.take() else {
            return;
        };
        drop(self.handle_guard.take());
        if self.slot_retired.swap(true, Ordering::AcqRel) {
            // Slot was already accounted for by `retire_hung_session`; drop without double-retiring
            // or returning it to `idle_sessions`.
            drop(slot);
            return;
        }
        if self.retire || std::thread::panicking() {
            self.pool.retire_session(slot);
        } else {
            self.pool.return_session(slot);
        }
    }
}

struct RebuildGuard<'a> {
    state: &'a Mutex<PoolState>,
    session_ready: &'a Condvar,
    armed: bool,
}

impl RebuildGuard<'_> {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RebuildGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.rebuilding = false;
            self.session_ready.notify_all();
        }
    }
}

struct ReplenishGuard<'a> {
    state: &'a Mutex<PoolState>,
    session_ready: &'a Condvar,
    generation: u64,
    armed: bool,
}

impl ReplenishGuard<'_> {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ReplenishGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.generation == self.generation {
                state.replenishing = state.replenishing.saturating_sub(1);
                state.pending_replenish = state.pending_replenish.saturating_add(1);
            }
            self.session_ready.notify_all();
        }
    }
}

#[cfg(test)]
struct CustomSlotGuard<'a> {
    pool: &'a LearnedInferencePool,
    generation: u64,
    slot_retired: Arc<AtomicBool>,
    handle_guard: Option<CheckoutHandleGuard<'a>>,
}

#[cfg(test)]
impl Drop for CustomSlotGuard<'_> {
    fn drop(&mut self) {
        drop(self.handle_guard.take());
        if self.slot_retired.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut slots = self
            .pool
            .test_hooks
            .custom_slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if slots.generation == self.generation {
            slots.in_flight = slots.in_flight.saturating_sub(1);
            self.pool.test_hooks.custom_ready.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn dml_small_batch_trial_preserves_cpu_and_custom_model_policy() {
        let pool = LearnedInferencePool::default();
        let mut manifest = model::ModelManifest::default_contract();
        for (shape, expected) in [
            ((1, 2, true), 2),
            ((3, 2, true), 2),
            ((1, 2, false), BATCH_SIZE),
            ((3, 2, false), 2),
        ] {
            pool.state.lock().unwrap().session_shape = shape;
            assert_eq!(pool.batch_size_for_trial(&manifest, true), expected);
        }
        manifest.onnx_sha256 = "a".repeat(64);
        pool.state.lock().unwrap().session_shape = (1, 2, true);
        assert_eq!(pool.batch_size_for_trial(&manifest, true), BATCH_SIZE);
    }

    #[test]
    fn small_batches_only_for_parallel_product_cpu_sessions() {
        let pool = LearnedInferencePool::default();
        let mut manifest = model::ModelManifest::default_contract();
        for (shape, expected) in [
            ((0, 0, false), BATCH_SIZE),
            ((1, 1, false), BATCH_SIZE),
            ((1, 2, false), BATCH_SIZE),
            ((3, 2, true), BATCH_SIZE),
            ((2, 2, false), 2),
            ((3, 2, false), 2),
        ] {
            pool.state.lock().unwrap().session_shape = shape;
            assert_eq!(pool.batch_size(&manifest), expected);
        }
        manifest.onnx_sha256 = "a".repeat(64);
        assert_eq!(pool.batch_size(&manifest), BATCH_SIZE);
    }

    #[test]
    fn per_file_cap_stalls_producer_until_consumer_pops() {
        let frame_bytes = 1024;
        let global = Arc::new(GlobalFrameBudget::new(10 * frame_bytes));
        let queue = Arc::new(FileFrameQueue::new(2 * frame_bytes, Arc::clone(&global)));

        assert_eq!(
            queue.push(vec![1u8; frame_bytes], &|| false),
            PushOutcome::Pushed
        );
        assert_eq!(
            queue.push(vec![2u8; frame_bytes], &|| false),
            PushOutcome::Pushed
        );
        assert_eq!(queue.peak_bytes(), 2 * frame_bytes);

        let pushed_third = Arc::new(AtomicBool::new(false));
        let q_prod = Arc::clone(&queue);
        let flag_prod = Arc::clone(&pushed_third);
        let producer = std::thread::spawn(move || {
            let outcome = q_prod.push(vec![3u8; frame_bytes], &|| false);
            flag_prod.store(true, Ordering::Release);
            outcome
        });

        // Give the producer time to block on the per-file cap.
        std::thread::sleep(Duration::from_millis(80));
        assert!(
            !pushed_third.load(Ordering::Acquire),
            "producer must stall when per-file cap is reached"
        );
        assert_eq!(queue.peak_bytes(), 2 * frame_bytes);

        let first = queue.pop(&|| false).expect("first frame");
        assert_eq!(first.pixels[0], 1);
        drop(first);

        assert_eq!(producer.join().unwrap(), PushOutcome::Pushed);
        assert!(pushed_third.load(Ordering::Acquire));
        assert!(
            queue.peak_bytes() <= 2 * frame_bytes,
            "per-file peak {} exceeded cap {}",
            queue.peak_bytes(),
            2 * frame_bytes
        );
    }

    #[test]
    fn global_cap_stalls_second_file_across_concurrent_queues() {
        let frame_bytes = 1024;
        let global = Arc::new(GlobalFrameBudget::new(3 * frame_bytes));
        let q1 = Arc::new(FileFrameQueue::new(4 * frame_bytes, Arc::clone(&global)));
        let q2 = Arc::new(FileFrameQueue::new(4 * frame_bytes, Arc::clone(&global)));

        // File 1 takes 2 frames, file 2 takes 1 -> global cap (3) is full while both files are
        // still below their per-file cap (4).
        assert_eq!(
            q1.push(vec![1; frame_bytes], &|| false),
            PushOutcome::Pushed
        );
        assert_eq!(
            q1.push(vec![2; frame_bytes], &|| false),
            PushOutcome::Pushed
        );
        assert_eq!(
            q2.push(vec![3; frame_bytes], &|| false),
            PushOutcome::Pushed
        );
        assert_eq!(global.used_bytes(), 3 * frame_bytes);

        let q2_done = Arc::new(AtomicBool::new(false));
        let q2_prod = Arc::clone(&q2);
        let q2_flag = Arc::clone(&q2_done);
        let producer = std::thread::spawn(move || {
            let res = q2_prod.push(vec![4; frame_bytes], &|| false);
            q2_flag.store(true, Ordering::Release);
            res
        });

        std::thread::sleep(Duration::from_millis(80));
        assert!(
            !q2_done.load(Ordering::Acquire),
            "second file must stall on shared global cap"
        );
        assert_eq!(global.peak_bytes(), 3 * frame_bytes);

        // Popping from file 1 frees global budget for file 2.
        let popped = q1.pop(&|| false).expect("file 1 frame");
        drop(popped);
        assert_eq!(producer.join().unwrap(), PushOutcome::Pushed);
        assert!(
            global.peak_bytes() <= 3 * frame_bytes,
            "global peak {} exceeded cap {}",
            global.peak_bytes(),
            3 * frame_bytes
        );
    }

    #[test]
    fn cancel_unblocks_stalled_producer_immediately() {
        let frame_bytes = 1024;
        let global = Arc::new(GlobalFrameBudget::new(frame_bytes));
        let queue = Arc::new(FileFrameQueue::new(frame_bytes, Arc::clone(&global)));
        assert_eq!(
            queue.push(vec![1; frame_bytes], &|| false),
            PushOutcome::Pushed
        );

        let cancelled = Arc::new(AtomicBool::new(false));
        let q_prod = Arc::clone(&queue);
        let c_prod = Arc::clone(&cancelled);
        let started = Instant::now();
        let producer = std::thread::spawn(move || {
            q_prod.push(vec![2; frame_bytes], &|| c_prod.load(Ordering::Acquire))
        });

        std::thread::sleep(Duration::from_millis(60));
        cancelled.store(true, Ordering::Release);
        assert_eq!(producer.join().unwrap(), PushOutcome::Cancelled);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "cancel took too long: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn unavailable_model_sets_throttle_reason_and_returns_unavailable() {
        let throttle = ThrottleControl::default();
        let pool = LearnedInferencePool::with_unavailable_backend("synthetic model missing");
        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Unavailable
        ));
        let reason = throttle
            .precise_unavailable_reason()
            .expect("unavailable reason must be recorded");
        assert!(reason.contains("synthetic model missing"), "got {reason}");
    }

    #[test]
    fn mid_inference_runtime_error_marks_throttle_unavailable() {
        let throttle = ThrottleControl::default();
        let manifest = ModelManifest::default_contract();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);
        let pool = LearnedInferencePool::with_test_backend(
            manifest.clone(),
            FrameQueueLimits::default(),
            Arc::new(move |_, _| {
                calls_ref.fetch_add(1, Ordering::Relaxed);
                Err(Error::Unsupported("synthetic runtime crash".into()))
            }),
        );
        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        assert!(throttle.precise_unavailable_reason().is_none());

        let batch = vec![0.0f32; manifest.input.tensor_floats()];
        let err = pool
            .infer_batch(&batch, 1, Some(&throttle), &|| false)
            .expect_err("runtime error must propagate");
        assert!(matches!(err, Error::Unsupported(_)));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let reason = throttle
            .precise_unavailable_reason()
            .expect("runtime error must mark learned phase unavailable");
        assert!(reason.contains("synthetic runtime crash"), "got {reason}");
    }

    #[test]
    fn push_stalled_on_global_budget_and_concurrent_close_consumer_never_deadlocks() {
        // Regression for ABBA deadlock between GlobalFrameBudget::acquire (global -> queue) and
        // FileFrameQueue::close_consumer (queue -> FrameBudgetPermit::drop -> global).
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let frame_bytes = 1024;
            for _ in 0..40 {
                let global = Arc::new(GlobalFrameBudget::new(2 * frame_bytes));
                let q_a = Arc::new(FileFrameQueue::new(4 * frame_bytes, Arc::clone(&global)));
                let q_b = Arc::new(FileFrameQueue::new(4 * frame_bytes, Arc::clone(&global)));

                // Fill global cap: 1 frame in q_a (so close_consumer must release its permit)
                // and 1 frame in q_b (so q_a's second push blocks in global.acquire).
                assert_eq!(
                    q_a.push(vec![1u8; frame_bytes], &|| false),
                    PushOutcome::Pushed
                );
                assert_eq!(
                    q_b.push(vec![2u8; frame_bytes], &|| false),
                    PushOutcome::Pushed
                );

                let q_a_prod = Arc::clone(&q_a);
                let producer =
                    std::thread::spawn(move || q_a_prod.push(vec![3u8; frame_bytes], &|| false));
                let q_a_cons = Arc::clone(&q_a);
                let closer = std::thread::spawn(move || {
                    std::thread::yield_now();
                    q_a_cons.close_consumer();
                });

                let outcome = producer.join().unwrap();
                closer.join().unwrap();
                assert_eq!(outcome, PushOutcome::ConsumerClosed);
                q_b.close_consumer();
                assert_eq!(global.used_bytes(), 0);
            }
            let _ = done_tx.send(());
        });

        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("push + concurrent close_consumer deadlocked");
    }

    #[test]
    fn close_consumer_wakes_pop_immediately_without_producer_eof() {
        let frame_bytes = 256;
        let global = Arc::new(GlobalFrameBudget::new(4 * frame_bytes));
        let queue = Arc::new(FileFrameQueue::new(4 * frame_bytes, global));
        let q_cons = Arc::clone(&queue);
        let started = Instant::now();
        let consumer = std::thread::spawn(move || q_cons.pop(&|| false));

        std::thread::sleep(Duration::from_millis(40));
        queue.close_consumer();
        assert!(consumer.join().unwrap().is_none());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "pop did not wake on close_consumer: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn checkout_waits_during_session_rebuild_instead_of_returning_unavailable() {
        // Regression for false ModelUnavailable while another thread is rebuilding sessions
        // (`total_sessions == 0`, `rebuilding == true`).
        let pool = Arc::new(LearnedInferencePool::default());
        {
            let mut state = pool.state.lock().unwrap();
            state.total_sessions = 0;
            state.rebuilding = true;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let p_wait = Arc::clone(&pool);
        let c_wait = Arc::clone(&cancel);
        let waiter = std::thread::spawn(move || {
            p_wait.checkout_session(&|| c_wait.load(Ordering::Acquire), None, None)
        });

        // Wait longer than WAIT_POLL so the waiter cycles through the rebuild wait at least once.
        std::thread::sleep(Duration::from_millis(80));
        assert!(
            !waiter.is_finished(),
            "checkout_session must wait while rebuilding == true instead of returning Unsupported"
        );

        // Cancel cleanly to finish without needing a real ONNX Runtime DLL.
        cancel.store(true, Ordering::Release);
        let res = waiter.join().unwrap();
        assert!(matches!(res, Err(Error::Cancelled)));

        // Once rebuilding finishes with 0 sessions (non-rebuilding), checkout returns Unsupported.
        {
            let mut state = pool.state.lock().unwrap();
            state.rebuilding = false;
            pool.session_ready.notify_all();
        }
        let err = pool.checkout_session(&|| false, None, None);
        assert!(matches!(err, Err(Error::Unsupported(_))));
    }

    #[test]
    fn available_memory_snapshot_is_cached_once_per_pool() {
        let pool = LearnedInferencePool::default();
        let first = {
            let mut state = pool.state.lock().unwrap();
            state.cached_available_mem = CachedAvailableMem::Measured(Some(4 * 1024 * 1024 * 1024));
            LearnedInferencePool::cached_available_mem_locked(&mut state)
        };
        let second = {
            let mut state = pool.state.lock().unwrap();
            LearnedInferencePool::cached_available_mem_locked(&mut state)
        };
        assert_eq!(first, Some(4 * 1024 * 1024 * 1024));
        assert_eq!(second, first);
    }

    #[test]
    fn custom_slot_checkout_is_strict_fifo_and_respects_linked_shutdown() {
        let pool = Arc::new(LearnedInferencePool::default());
        let first_guard = pool.acquire_custom_slot(1, &|| false, None).unwrap();

        let order = Arc::new(Mutex::new(Vec::<usize>::new()));
        let mut handles = Vec::new();
        for id in 1..=3 {
            let p = Arc::clone(&pool);
            let ord = Arc::clone(&order);
            handles.push(std::thread::spawn(move || {
                let _g = p.acquire_custom_slot(1, &|| false, None).unwrap();
                ord.lock().unwrap().push(id);
            }));
            // Wait until this waiter has enqueued its FIFO ticket before spawning the next.
            let deadline = Instant::now() + Duration::from_secs(2);
            while pool.test_hooks.custom_slots.lock().unwrap().waiters.len() < id {
                assert!(Instant::now() < deadline, "waiter {id} did not enqueue");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        drop(first_guard);
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), vec![1, 2, 3]);

        // Linked shutdown flag cancels waiters promptly.
        let shutdown = Arc::new(AtomicBool::new(false));
        pool.link_shutdown(Arc::clone(&shutdown));
        let held = pool.acquire_custom_slot(1, &|| false, None).unwrap();
        let p = Arc::clone(&pool);
        let waiter =
            std::thread::spawn(move || p.acquire_custom_slot(1, &|| false, None).map(|_| ()));
        std::thread::sleep(Duration::from_millis(40));
        shutdown.store(true, Ordering::Release);
        assert!(matches!(waiter.join().unwrap(), Err(Error::Cancelled)));
        drop(held);
    }

    #[test]
    fn release_sessions_during_rebuild_prevents_reinstall_until_reenabled() {
        let pool = Arc::new(LearnedInferencePool::default());
        {
            let mut state = pool.state.lock().unwrap();
            state.resolved = Some(ResolvedManifest {
                manifest: ModelManifest::default_contract(),
                dir: Some(PathBuf::from("/synthetic/models")),
            });
            state.model_path = Some(PathBuf::from("/synthetic/models/model.onnx"));
        }

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (released_tx, released_rx) = std::sync::mpsc::channel();
        let build_calls = Arc::new(AtomicUsize::new(0));
        let calls_rebuilder = Arc::clone(&build_calls);
        let pool_rebuilder = Arc::clone(&pool);
        let rebuilder = std::thread::spawn(move || {
            pool_rebuilder.prepare_onnx_with(None, |_, _, _, _| {
                let n = calls_rebuilder.fetch_add(1, Ordering::AcqRel) + 1;
                if n == 1 {
                    let _ = entered_tx.send(());
                    let _ = released_rx.recv_timeout(Duration::from_secs(5));
                }
                Ok(PoolSession::fake_ok())
            })
        });

        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("rebuilder entered session construction");
        pool.release_sessions();
        let _ = released_tx.send(());

        let prep = rebuilder.join().unwrap();
        assert!(
            matches!(prep, LearnedPrep::Unavailable),
            "release_sessions during rebuild must return Unavailable instead of rebuilding again"
        );
        assert_eq!(
            build_calls.load(Ordering::Acquire),
            1,
            "rebuilder must not loop and rebuild sessions after release_sessions"
        );
        {
            let state = pool.state.lock().unwrap();
            assert_eq!(state.total_sessions, 0);
            assert!(state.idle_sessions.is_empty());
            assert!(!state.rebuilding);
        }

        // Subsequent prepare while still disabled must stay Unavailable without building.
        let prep_disabled = pool.prepare_onnx_with(None, |_, _, _, _| {
            build_calls.fetch_add(1, Ordering::AcqRel);
            Ok(PoolSession::fake_ok())
        });
        assert!(matches!(prep_disabled, LearnedPrep::Unavailable));
        assert_eq!(build_calls.load(Ordering::Acquire), 1);

        // Re-enabling allows prepare to build and install sessions again.
        pool.enable_sessions();
        let prep_enabled = pool.prepare_onnx_with(None, |_, _, _, _| {
            build_calls.fetch_add(1, Ordering::AcqRel);
            Ok(PoolSession::fake_ok())
        });
        assert!(matches!(prep_enabled, LearnedPrep::Ready(_)));
        assert_eq!(build_calls.load(Ordering::Acquire), 2);
        {
            let state = pool.state.lock().unwrap();
            assert!(state.total_sessions >= 1);
            assert_eq!(state.idle_sessions.len(), state.total_sessions);
        }
    }

    #[test]
    fn decoder_toggle_reuses_sessions_and_inference_toggle_changes_provider() {
        let throttle = ThrottleControl::default();
        throttle.set_idle_workers(Some(1));
        let pool = LearnedInferencePool::default();
        install_synthetic_model(&pool);

        for gpu in [false, true] {
            throttle.set_gpu_inference(gpu);
            if gpu {
                // The first call only starts the GPU check and keeps the CPU sessions.
                let prep = pool.prepare_onnx_with(Some(&throttle), |_, _, _, _| {
                    panic!("starting the GPU check rebuilt inference sessions")
                });
                assert!(matches!(prep, LearnedPrep::Ready(_)));
                wait_for_gpu_probe(&pool);
            }
            let prep = pool.prepare_onnx_with(Some(&throttle), |_, _, _, requested| {
                assert_eq!(requested, gpu);
                Ok(if gpu {
                    PoolSession::FakeGpu(Arc::new(|_, n| Ok(vec![0.0; n])))
                } else {
                    PoolSession::fake_ok()
                })
            });
            assert!(matches!(prep, LearnedPrep::Ready(_)));
            assert_eq!(pool.state.lock().unwrap().session_shape.2, gpu);
            crate::thumbnails::set_hwaccel_enabled(!gpu);
            let reused = pool.prepare_onnx_with(Some(&throttle), |_, _, _, _| {
                panic!("changing hardware decode rebuilt inference sessions")
            });
            assert!(matches!(reused, LearnedPrep::Ready(_)));
        }
    }

    #[test]
    fn gpu_session_creation_fallback_keeps_the_pool_cpu_only() {
        let throttle = ThrottleControl::default();
        throttle.set_gpu_inference(true);
        let pool = LearnedInferencePool {
            test_hooks: TestHooks {
                session_count_override: Some(3),
                ..TestHooks::default()
            },
            ..LearnedInferencePool::default()
        };
        install_synthetic_model(&pool);
        let _ = pool.prepare_onnx_with(Some(&throttle), |_, _, _, _| Ok(PoolSession::fake_ok()));
        wait_for_gpu_probe(&pool);
        let mut requests = Vec::new();
        let prep = pool.prepare_onnx_with(Some(&throttle), |_, _, _, gpu| {
            requests.push(gpu);
            Ok(PoolSession::fake_ok())
        });
        assert!(matches!(prep, LearnedPrep::Ready(_)));
        assert_eq!(requests, [true, false, false]);
        assert!(!pool.state.lock().unwrap().session_shape.2);
        assert!(throttle.gpu_inference_fallback_reason().is_some());
        let _ =
            pool.prepare_onnx_with(Some(&throttle), |_, _, _, _| panic!("rebuilt CPU sessions"));
        throttle.set_gpu_inference(false);
        assert!(throttle.gpu_inference_fallback_reason().is_none());
    }

    #[test]
    fn failed_gpu_probe_keeps_cpu_sessions_and_reports_the_reason_once() {
        let throttle = ThrottleControl::default();
        throttle.set_idle_workers(Some(1));
        throttle.set_gpu_inference(true);
        let pool = LearnedInferencePool {
            test_hooks: TestHooks {
                gpu_probe: Some(Arc::new(|_: &Path, _: Option<&AtomicBool>| {
                    Err(ProbeFailure {
                        reason: "GPU check crashed (exit 0xC0000005)".into(),
                        transient: false,
                    })
                })),
                ..TestHooks::default()
            },
            ..LearnedInferencePool::default()
        };
        install_synthetic_model(&pool);

        for _ in 0..3 {
            let prep = pool.prepare_onnx_with(Some(&throttle), |_, _, _, requested| {
                assert!(!requested, "a failed GPU check must not build GPU sessions");
                Ok(PoolSession::fake_ok())
            });
            assert!(matches!(prep, LearnedPrep::Ready(_)));
            wait_for_gpu_probe(&pool);
        }
        assert_eq!(pool.test_hooks.gpu_probe_calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            throttle.gpu_inference_fallback_reason().as_deref(),
            Some("GPU check crashed (exit 0xC0000005)")
        );
        assert!(!pool.state.lock().unwrap().session_shape.2);

        throttle.set_gpu_inference(false);
        let prep = pool.prepare_onnx_with(Some(&throttle), |_, _, _, _| Ok(PoolSession::fake_ok()));
        assert!(matches!(prep, LearnedPrep::Ready(_)));
        assert!(throttle.gpu_inference_fallback_reason().is_none());
    }

    /// The verdict reaches status when the check ends, without another `prepare` (2026-12-23: with
    /// nothing left to analyze, a finished check stayed "running" for over ten minutes).
    #[test]
    fn gpu_check_verdict_reaches_status_without_another_prepare() {
        let throttle = ThrottleControl::default();
        throttle.set_idle_workers(Some(1));
        throttle.set_gpu_inference(true);
        let pool = LearnedInferencePool {
            test_hooks: TestHooks {
                gpu_probe: Some(Arc::new(|_: &Path, _: Option<&AtomicBool>| {
                    Err(ProbeFailure {
                        reason: "GPU check timed out after 120 s during GPU run".into(),
                        transient: true,
                    })
                })),
                ..TestHooks::default()
            },
            ..LearnedInferencePool::default()
        };
        install_synthetic_model(&pool);

        let prep = pool.prepare_onnx_with(Some(&throttle), |_, _, _, _| Ok(PoolSession::fake_ok()));
        assert!(matches!(prep, LearnedPrep::Ready(_)));
        wait_for_gpu_probe(&pool);
        assert_eq!(
            throttle.gpu_inference_fallback_reason().as_deref(),
            Some("GPU check timed out after 120 s during GPU run")
        );
    }

    fn install_synthetic_model(pool: &LearnedInferencePool) {
        let mut state = pool.state.lock().unwrap();
        state.resolved = Some(ResolvedManifest {
            manifest: ModelManifest::default_contract(),
            dir: Some(PathBuf::from("/synthetic/models")),
        });
        state.model_path = Some(PathBuf::from("/synthetic/models/model.onnx"));
    }

    /// Waits until a started GPU check has produced its result (not yet consumed by `prepare`).
    fn wait_for_gpu_probe(pool: &LearnedInferencePool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let pending = match &pool.state.lock().unwrap().gpu_probe {
                GpuProbe::Running { slot, .. } => slot.lock().unwrap().is_none(),
                _ => false,
            };
            if !pending {
                return;
            }
            assert!(Instant::now() < deadline, "GPU check did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn gpu_check_runs_off_the_worker_and_switches_to_gpu_after_it_passes() {
        let throttle = ThrottleControl::default();
        throttle.set_idle_workers(Some(1));
        throttle.set_gpu_inference(true);
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let pool = LearnedInferencePool {
            test_hooks: TestHooks {
                gpu_probe: Some(Arc::new(move |_: &Path, _: Option<&AtomicBool>| {
                    let _ = gate.lock().unwrap().recv();
                    Ok(())
                })),
                ..TestHooks::default()
            },
            ..LearnedInferencePool::default()
        };
        install_synthetic_model(&pool);

        // While the check is blocked, files proceed on CPU sessions without waiting.
        for _ in 0..2 {
            let prep = pool.prepare_onnx_with(Some(&throttle), |_, _, _, requested| {
                assert!(!requested, "GPU sessions built before the check passed");
                Ok(PoolSession::fake_ok())
            });
            assert!(matches!(prep, LearnedPrep::Ready(_)));
        }
        assert!(!pool.state.lock().unwrap().session_shape.2);
        assert!(throttle.gpu_inference_fallback_reason().is_none());

        release.send(()).unwrap();
        wait_for_gpu_probe(&pool);
        let prep = pool.prepare_onnx_with(Some(&throttle), |_, _, _, requested| {
            assert!(requested, "a passed GPU check must build GPU sessions");
            Ok(PoolSession::FakeGpu(Arc::new(|_, n| Ok(vec![0.0; n]))))
        });
        assert!(matches!(prep, LearnedPrep::Ready(_)));
        assert!(pool.state.lock().unwrap().session_shape.2);
        assert_eq!(pool.test_hooks.gpu_probe_calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn gpu_check_without_a_verdict_is_retried_after_the_cooldown() {
        for retry_passes in [true, false] {
            check_probe_retry(retry_passes);
        }
    }

    fn check_probe_retry(retry_passes: bool) {
        let throttle = ThrottleControl::default();
        throttle.set_idle_workers(Some(1));
        throttle.set_gpu_inference(true);
        let attempts = Arc::new(AtomicUsize::new(0));
        let pool = LearnedInferencePool {
            test_hooks: TestHooks {
                gpu_probe: Some(Arc::new({
                    let attempts = Arc::clone(&attempts);
                    move |_: &Path, _: Option<&AtomicBool>| {
                        if attempts.fetch_add(1, Ordering::Relaxed) == 0 || !retry_passes {
                            Err(ProbeFailure {
                                reason: "GPU check timed out after 120 s".into(),
                                transient: true,
                            })
                        } else {
                            Ok(())
                        }
                    }
                })),
                ..TestHooks::default()
            },
            ..LearnedInferencePool::default()
        };
        install_synthetic_model(&pool);
        let cpu = |_: &Path, _: &ModelManifest, _: usize, requested: bool| {
            assert!(!requested);
            Ok(PoolSession::fake_ok())
        };

        for _ in 0..3 {
            assert!(matches!(
                pool.prepare_onnx_with(Some(&throttle), cpu),
                LearnedPrep::Ready(_)
            ));
            wait_for_gpu_probe(&pool);
        }
        assert_eq!(pool.test_hooks.gpu_probe_calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            throttle.gpu_inference_fallback_reason().as_deref(),
            Some("GPU check timed out after 120 s")
        );

        // Cooldown elapsed: the check runs again and its pass switches sessions to the GPU.
        match &mut pool.state.lock().unwrap().gpu_probe {
            GpuProbe::Done {
                retry: Some((at, delay)),
                ..
            } => {
                assert_eq!(*delay, Duration::from_secs(30));
                *at = Instant::now();
            }
            _ => panic!("expected a finished GPU check"),
        }
        assert!(matches!(
            pool.prepare_onnx_with(Some(&throttle), cpu),
            LearnedPrep::Ready(_)
        ));
        wait_for_gpu_probe(&pool);
        let prep = pool.prepare_onnx_with(Some(&throttle), |_, _, _, requested| {
            assert_eq!(requested, retry_passes);
            Ok(PoolSession::FakeGpu(Arc::new(|_, n| Ok(vec![0.0; n]))))
        });
        assert!(matches!(prep, LearnedPrep::Ready(_)));
        assert_eq!(pool.test_hooks.gpu_probe_calls.load(Ordering::Relaxed), 2);
        assert_eq!(
            throttle.gpu_inference_fallback_reason().is_none(),
            retry_passes
        );
        let state = pool.state.lock().unwrap();
        let GpuProbe::Done { retry, .. } = &state.gpu_probe else {
            panic!("expected a finished retry");
        };
        assert_eq!(
            retry.map(|(_, delay)| delay.as_secs()),
            (!retry_passes).then_some(120)
        );
        assert_eq!(
            next_probe_delay(*retry).as_secs(),
            if retry_passes { 30 } else { 600 }
        );
        assert_eq!(
            next_probe_delay(Some((Instant::now(), Duration::from_secs(600)))).as_secs(),
            600
        );
    }

    #[test]
    fn gpu_check_receives_the_shutdown_flag() {
        let throttle = ThrottleControl::default();
        throttle.set_idle_workers(Some(1));
        throttle.set_gpu_inference(true);
        let pool = LearnedInferencePool {
            test_hooks: TestHooks {
                gpu_probe: Some(Arc::new(|_: &Path, shutdown: Option<&AtomicBool>| {
                    let flag = shutdown.expect("linked shutdown flag reaches the GPU check");
                    while !flag.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(ProbeFailure {
                        reason: "GPU check stopped for shutdown".into(),
                        transient: true,
                    })
                })),
                ..TestHooks::default()
            },
            ..LearnedInferencePool::default()
        };
        let shutdown = Arc::new(AtomicBool::new(false));
        pool.link_shutdown(Arc::clone(&shutdown));
        install_synthetic_model(&pool);

        let prep = pool.prepare_onnx_with(Some(&throttle), |_, _, _, _| Ok(PoolSession::fake_ok()));
        assert!(matches!(prep, LearnedPrep::Ready(_)));
        shutdown.store(true, Ordering::Release);
        wait_for_gpu_probe(&pool);
        match &pool.state.lock().unwrap().gpu_probe {
            GpuProbe::Running { slot, .. } => {
                let result = slot.lock().unwrap().clone().expect("check finished");
                assert!(result.is_err_and(|failure| failure.transient));
            }
            _ => panic!("expected the stopped check's result"),
        }
    }

    #[test]
    fn gpu_failure_during_analysis_falls_back_to_cpu_and_redoes_the_batch() {
        let throttle = ThrottleControl::default();
        throttle.set_idle_workers(Some(1));
        throttle.set_gpu_inference(true);
        let pool = LearnedInferencePool {
            test_hooks: TestHooks {
                session_builder: Some(Arc::new(|_, _, _, gpu| {
                    Ok(if gpu {
                        PoolSession::FakeGpu(Arc::new(|_, _| {
                            Err(Error::Decode(
                                "precise inference: device removed (0x887A0005)".into(),
                            ))
                        }))
                    } else {
                        PoolSession::Fake(Arc::new(|_, n| Ok(vec![1.0; n])))
                    })
                })),
                session_count_override: Some(1),
                ..TestHooks::default()
            },
            ..LearnedInferencePool::default()
        };
        install_synthetic_model(&pool);

        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        wait_for_gpu_probe(&pool);
        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        assert!(pool.state.lock().unwrap().session_shape.2);

        let out = pool
            .infer_batch(&[0.0; 4], 1, Some(&throttle), &|| false)
            .expect("the failed GPU batch is redone on the CPU");
        assert_eq!(out, vec![1.0]);
        assert!(!pool.state.lock().unwrap().session_shape.2);
        assert!(
            throttle
                .gpu_inference_fallback_reason()
                .is_some_and(|reason| reason.contains("GPU inference failed during analysis"))
        );
        assert!(
            !pool.is_unavailable(),
            "a GPU failure must not pause analysis"
        );

        // The failure is kept for the process: later files stay on the CPU without a new check.
        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        assert!(!pool.state.lock().unwrap().session_shape.2);
        assert_eq!(pool.test_hooks.gpu_probe_calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn expired_unavailable_cooldown_recovers_and_installs_sessions() {
        let throttle = ThrottleControl::default();
        throttle.set_idle_workers(Some(1));
        let pool = LearnedInferencePool::default();
        {
            let mut state = pool.state.lock().unwrap();
            state.resolved = Some(ResolvedManifest {
                manifest: ModelManifest::default_contract(),
                dir: Some(PathBuf::from("/synthetic/models")),
            });
            state.model_path = Some(PathBuf::from("/synthetic/models/model.onnx"));
        }

        // 1. Initial load failure puts the pool into unavailability cooldown.
        let first = pool.prepare_onnx_with(Some(&throttle), |_, _, _, _| {
            Err(Error::Unsupported("transient runtime load error".into()))
        });
        assert!(matches!(first, LearnedPrep::Unavailable));
        assert!(pool.is_unavailable());
        assert!(throttle.precise_unavailable_reason().is_some());

        // 2. Simulate cooldown expiry (unavailable_until is now in the past).
        {
            let mut state = pool.state.lock().unwrap();
            state.unavailable_until = Some(
                Instant::now()
                    .checked_sub(Duration::from_secs(1))
                    .unwrap_or_else(Instant::now),
            );
        }
        std::thread::sleep(Duration::from_millis(5));
        assert!(!pool.is_unavailable());

        // 3. Recovery build must install sessions on the first attempt instead of discarding them
        //    and looping forever because the expired `unavailable_until` was never cleared.
        let build_calls = AtomicUsize::new(0);
        let recovered = pool.prepare_onnx_with(Some(&throttle), |_, _, _, _| {
            let n = build_calls.fetch_add(1, Ordering::AcqRel) + 1;
            if n > 2 {
                return Err(Error::Unsupported("infinite recovery loop detected".into()));
            }
            Ok(PoolSession::fake_ok())
        });
        assert!(
            matches!(recovered, LearnedPrep::Ready(_)),
            "pool must recover after unavailability cooldown expires"
        );
        assert_eq!(
            build_calls.load(Ordering::Acquire),
            1,
            "recovery must install sessions on the first build without looping"
        );
        assert!(throttle.precise_unavailable_reason().is_none());
        let state = pool.state.lock().unwrap();
        assert!(state.unavailable_until.is_none());
        assert!(state.total_sessions >= 1);
    }

    #[test]
    fn panic_during_onnx_infer_retires_slot_so_next_file_gets_session() {
        let throttle = ThrottleControl::default();
        throttle.set_idle_workers(Some(1));
        let first = AtomicBool::new(true);
        let pool = seeded_onnx_pool(
            1,
            Arc::new(move |_, _, _, _| {
                if first.swap(false, Ordering::AcqRel) {
                    Ok(PoolSession::Fake(Arc::new(|_, _| {
                        panic!("synthetic onnx inference panic")
                    })))
                } else {
                    Ok(PoolSession::Fake(Arc::new(|_, n| Ok(vec![2.0; n]))))
                }
            }),
        );
        let prep = pool.prepare(Some(&throttle));
        assert!(matches!(prep, LearnedPrep::Ready(_)));

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = pool.infer_batch(&[0.0f32; 4], 1, Some(&throttle), &|| false);
        }));
        assert!(panicked.is_err(), "expected synthetic panic to unwind");

        {
            let state = pool.state.lock().unwrap();
            assert_eq!(
                state.total_sessions, 0,
                "panicked session slot must be retired instead of leaving total_sessions > 0 with 0 idle"
            );
        }

        // Next file prepares a replacement session and completes inference cleanly.
        let prep2 = pool.prepare(Some(&throttle));
        assert!(matches!(prep2, LearnedPrep::Ready(_)));
        let out = pool
            .infer_batch(&[0.0f32; 4], 1, Some(&throttle), &|| false)
            .expect("next file must obtain replacement session after panic");
        assert_eq!(out, vec![2.0f32]);
    }

    #[test]
    fn queue_budgets_by_capacity_not_len() {
        let global = Arc::new(GlobalFrameBudget::new(2048));
        let queue = Arc::new(FileFrameQueue::new(2048, Arc::clone(&global)));

        // Over-allocated Vec (like a swapped 4K gray buffer holding a small RGB frame).
        let mut oversized = Vec::with_capacity(8192);
        oversized.resize(1024, 7u8);
        assert_eq!(oversized.len(), 1024);
        assert!(oversized.capacity() >= 8192);
        let cap = oversized.capacity();

        assert_eq!(queue.push(oversized, &|| false), PushOutcome::Pushed);
        assert_eq!(
            global.used_bytes(),
            cap,
            "global budget must charge Vec capacity ({cap}), not len (1024)"
        );
        assert_eq!(
            queue.peak_bytes(),
            cap,
            "per-file queue must charge Vec capacity ({cap}), not len (1024)"
        );

        // Because capacity already exceeds the 2048-byte cap, a second push must stall.
        let q_prod = Arc::clone(&queue);
        let pushed_second = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&pushed_second);
        let producer = std::thread::spawn(move || {
            let res = q_prod.push(vec![1u8; 512], &|| false);
            flag.store(true, Ordering::Release);
            res
        });
        std::thread::sleep(Duration::from_millis(60));
        assert!(
            !pushed_second.load(Ordering::Acquire),
            "second push must stall when queued Vec capacity already exceeds budget"
        );

        let popped = queue.pop(&|| false).expect("first frame");
        drop(popped);
        assert_eq!(producer.join().unwrap(), PushOutcome::Pushed);
        assert_eq!(global.used_bytes(), 512);
    }

    fn seeded_onnx_pool(
        session_count: usize,
        builder: Arc<TestSessionBuilder>,
    ) -> Arc<LearnedInferencePool> {
        let pool = LearnedInferencePool {
            test_hooks: TestHooks {
                session_builder: Some(builder),
                session_count_override: Some(session_count),
                ..TestHooks::default()
            },
            ..Default::default()
        };
        {
            let mut state = pool.state.lock().unwrap();
            state.resolved = Some(ResolvedManifest {
                manifest: ModelManifest::default_contract(),
                dir: Some(PathBuf::from("/synthetic/models")),
            });
            state.model_path = Some(PathBuf::from("/synthetic/models/model.onnx"));
        }
        Arc::new(pool)
    }

    #[test]
    fn retire_in_one_session_pool_replenishes_without_model_unavailable() {
        let throttle = ThrottleControl::default();
        let build_calls = Arc::new(AtomicUsize::new(0));
        let (in_slot_tx, in_slot_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let in_slot_tx = Arc::new(Mutex::new(Some(in_slot_tx)));
        let release_rx = Arc::new(Mutex::new(release_rx));

        let builds_ref = Arc::clone(&build_calls);
        let pool = seeded_onnx_pool(
            1,
            Arc::new(move |_, _, _, _| {
                let id = builds_ref.fetch_add(1, Ordering::AcqRel) + 1;
                if id == 1 {
                    let tx = Arc::clone(&in_slot_tx);
                    let rx = Arc::clone(&release_rx);
                    Ok(PoolSession::Fake(Arc::new(move |_, _| {
                        if let Some(tx) = tx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let _ = rx.lock().unwrap().recv_timeout(Duration::from_secs(5));
                        Err(Error::Cancelled)
                    })))
                } else {
                    let val = f32::from(u8::try_from(id).expect("small test session id"));
                    Ok(PoolSession::Fake(Arc::new(move |_, n| Ok(vec![val; n]))))
                }
            }),
        );

        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        let gen_before = pool.state.lock().unwrap().generation;
        assert_eq!(build_calls.load(Ordering::Acquire), 1);

        // File 1 checks out the sole session and blocks inside inference.
        let p1 = Arc::clone(&pool);
        let t1 = std::thread::spawn(move || p1.infer_batch(&[0.0; 4], 1, None, &|| false));
        in_slot_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("file 1 entered inference");

        // File 2 concurrently waits in checkout_session on the same 1-session pool.
        let p2 = Arc::clone(&pool);
        let t2 = std::thread::spawn(move || p2.infer_batch(&[0.0; 4], 1, None, &|| false));
        let deadline = Instant::now() + Duration::from_secs(2);
        while pool.state.lock().unwrap().waiters.is_empty() {
            assert!(Instant::now() < deadline, "file 2 did not enqueue waiter");
            std::thread::sleep(Duration::from_millis(2));
        }

        // File 1 returns Cancelled -> retires session #1 (total_sessions drops 1 -> 0).
        // File 2 must replenish session #2 without getting Unsupported / ModelUnavailable.
        let _ = release_tx.send(());
        assert!(matches!(t1.join().unwrap(), Err(Error::Cancelled)));
        let out2 = t2
            .join()
            .unwrap()
            .expect("concurrent file must not receive ModelUnavailable when sole slot retires");
        assert_eq!(out2, vec![2.0]);
        assert_eq!(
            build_calls.load(Ordering::Acquire),
            2,
            "must build exactly 1 replacement session"
        );
        {
            let state = pool.state.lock().unwrap();
            assert_eq!(
                state.generation, gen_before,
                "single-slot retirement must keep generation unchanged"
            );
            assert_eq!(state.total_sessions, 1);
            assert_eq!(state.pending_replenish, 0);
            assert_eq!(state.idle_sessions.len(), 1);
        }
        // Subsequent prepare sees matching shape and does not rebuild.
        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        assert_eq!(build_calls.load(Ordering::Acquire), 2);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn retire_in_multi_session_pool_keeps_other_sessions_and_avoids_full_rebuild() {
        let throttle = ThrottleControl::default();
        let build_calls = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_cancel_tx, release_cancel_rx) = std::sync::mpsc::channel();
        let (release_others_tx, release_others_rx) = std::sync::mpsc::channel();
        let release_cancel_rx = Arc::new(Mutex::new(release_cancel_rx));
        let release_others_rx = Arc::new(Mutex::new(release_others_rx));

        let builds_ref = Arc::clone(&build_calls);
        let pool = seeded_onnx_pool(
            3,
            Arc::new(move |_, _, _, _| {
                let id = builds_ref.fetch_add(1, Ordering::AcqRel) + 1;
                let entered = entered_tx.clone();
                if id == 1 {
                    let rx = Arc::clone(&release_cancel_rx);
                    Ok(PoolSession::Fake(Arc::new(move |_, _| {
                        let _ = entered.send(id);
                        let _ = rx.lock().unwrap().recv_timeout(Duration::from_secs(5));
                        Err(Error::Cancelled)
                    })))
                } else if id <= 3 {
                    let rx = Arc::clone(&release_others_rx);
                    let val = f32::from(u8::try_from(id).expect("small test session id"));
                    Ok(PoolSession::Fake(Arc::new(move |_, n| {
                        let _ = entered.send(id);
                        let _ = rx.lock().unwrap().recv_timeout(Duration::from_secs(5));
                        Ok(vec![val; n])
                    })))
                } else {
                    let val = f32::from(u8::try_from(id).expect("small test session id"));
                    Ok(PoolSession::Fake(Arc::new(move |_, n| Ok(vec![val; n]))))
                }
            }),
        );

        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        assert_eq!(build_calls.load(Ordering::Acquire), 3);
        let gen_before = pool.state.lock().unwrap().generation;

        // 3 concurrent files occupy all 3 sessions.
        let mut workers = Vec::new();
        for _ in 0..3 {
            let p = Arc::clone(&pool);
            workers.push(std::thread::spawn(move || {
                p.infer_batch(&[0.0; 4], 1, None, &|| false)
            }));
        }
        for _ in 0..3 {
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("all 3 initial sessions entered inference");
        }

        // 4th file waits in checkout_session while all 3 sessions are busy.
        let p4 = Arc::clone(&pool);
        let w4 = std::thread::spawn(move || p4.infer_batch(&[0.0; 4], 1, None, &|| false));
        let deadline = Instant::now() + Duration::from_secs(2);
        while pool.state.lock().unwrap().waiters.is_empty() {
            assert!(Instant::now() < deadline, "file 4 did not enqueue waiter");
            std::thread::sleep(Duration::from_millis(2));
        }

        // Release slot #1 with Cancelled -> retires only slot #1; file 4 replenishes 1 slot
        // (session #4) while slots #2 and #3 are still running.
        let _ = release_cancel_tx.send(());
        let out4 = w4
            .join()
            .unwrap()
            .expect("file 4 must replenish retired slot without ModelUnavailable");
        assert_eq!(out4, vec![4.0]);
        assert_eq!(
            build_calls.load(Ordering::Acquire),
            4,
            "only the single retired slot should be built (3 initial + 1 replacement)"
        );

        // Release the other 2 concurrent files -> their sessions must return cleanly to the same
        // generation without being dropped.
        let _ = release_others_tx.send(());
        let _ = release_others_tx.send(());
        let mut cancelled = 0usize;
        let mut succeeded = 0usize;
        for w in workers {
            match w.join().unwrap() {
                Err(Error::Cancelled) => cancelled += 1,
                Ok(_) => succeeded += 1,
                Err(other) => panic!("unexpected error on concurrent file: {other:?}"),
            }
        }
        assert_eq!((cancelled, succeeded), (1, 2));

        // Next prepare must NOT trigger a full rebuild.
        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        assert_eq!(
            build_calls.load(Ordering::Acquire),
            4,
            "next prepare must not rebuild pool after single-slot replenishment"
        );
        let state = pool.state.lock().unwrap();
        assert_eq!(state.generation, gen_before);
        assert_eq!(state.total_sessions, 3);
        assert_eq!(state.pending_replenish, 0);
        assert_eq!(state.idle_sessions.len(), 3);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn hung_detach_cap_latches_beyond_cap_and_clears_when_detached_thread_exits() {
        let throttle = Arc::new(ThrottleControl::default());
        let build_calls = Arc::new(AtomicUsize::new(0));
        let (entered1_tx, entered1_rx) = std::sync::mpsc::channel();
        let (unblock1_tx, unblock1_rx) = std::sync::mpsc::channel();
        let (entered2_tx, entered2_rx) = std::sync::mpsc::channel();
        let (unblock2_tx, unblock2_rx) = std::sync::mpsc::channel();
        let entered1_tx = Arc::new(Mutex::new(Some(entered1_tx)));
        let unblock1_rx = Arc::new(Mutex::new(unblock1_rx));
        let entered2_tx = Arc::new(Mutex::new(Some(entered2_tx)));
        let unblock2_rx = Arc::new(Mutex::new(unblock2_rx));

        let builds_ref = Arc::clone(&build_calls);
        let pool = seeded_onnx_pool(
            1,
            Arc::new(move |_, _, _, _| {
                let id = builds_ref.fetch_add(1, Ordering::AcqRel) + 1;
                if id == 1 {
                    let tx = Arc::clone(&entered1_tx);
                    let rx = Arc::clone(&unblock1_rx);
                    Ok(PoolSession::FakeCancellable(Arc::new(
                        move |_, n, _handle| {
                            if let Some(tx) = tx.lock().unwrap().take() {
                                let _ = tx.send(());
                            }
                            let _ = rx.lock().unwrap().recv_timeout(Duration::from_secs(5));
                            Ok(vec![1.0; n])
                        },
                    )))
                } else if id == 2 {
                    let tx = Arc::clone(&entered2_tx);
                    let rx = Arc::clone(&unblock2_rx);
                    Ok(PoolSession::FakeCancellable(Arc::new(
                        move |_, n, _handle| {
                            if let Some(tx) = tx.lock().unwrap().take() {
                                let _ = tx.send(());
                            }
                            let _ = rx.lock().unwrap().recv_timeout(Duration::from_secs(5));
                            Ok(vec![2.0; n])
                        },
                    )))
                } else {
                    Ok(PoolSession::fake_ok())
                }
            }),
        );

        assert!(matches!(
            pool.prepare(Some(throttle.as_ref())),
            LearnedPrep::Ready(_)
        ));
        assert_eq!(build_calls.load(Ordering::Acquire), 1);

        // 1st hung thread (detached == 1 <= MAX_DETACHED_HUNG_THREADS): retires only its slot,
        // does NOT trip the cap or disable learned analysis.
        let handle1 = Arc::new(InferCancelHandle::new());
        let p_hung1 = Arc::clone(&pool);
        let h_hung1 = Arc::clone(&handle1);
        let guard1 = pool.track_infer_thread(Arc::clone(&handle1), Some(Arc::clone(&throttle)));
        let hung_thread1 = std::thread::spawn(move || {
            let _guard = guard1;
            p_hung1.infer_batch_cancellable(&[0.0; 4], 1, None, &|| false, Some(&h_hung1), None)
        });
        entered1_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("hung infer #1 entered");

        handle1.cancel();
        assert_eq!(
            pool.retire_hung_session(&handle1, Some(throttle.as_ref())),
            HungRetireOutcome::RetiredSlot
        );
        assert!(
            !pool.is_unavailable(),
            "single detached thread must not exceed MAX_DETACHED_HUNG_THREADS ({MAX_DETACHED_HUNG_THREADS})"
        );
        assert!(throttle.precise_unavailable_reason().is_none());

        // Prepare replenishes the single retired slot (build #2) so a 2nd thread can run.
        assert!(matches!(
            pool.prepare(Some(throttle.as_ref())),
            LearnedPrep::Ready(_)
        ));
        assert_eq!(build_calls.load(Ordering::Acquire), 2);

        // 2nd simultaneous hung thread (detached == 2 > MAX_DETACHED_HUNG_THREADS): trips cap.
        let handle2 = Arc::new(InferCancelHandle::new());
        let p_hung2 = Arc::clone(&pool);
        let h_hung2 = Arc::clone(&handle2);
        let guard2 = pool.track_infer_thread(Arc::clone(&handle2), Some(Arc::clone(&throttle)));
        let hung_thread2 = std::thread::spawn(move || {
            let _guard = guard2;
            p_hung2.infer_batch_cancellable(&[0.0; 4], 1, None, &|| false, Some(&h_hung2), None)
        });
        entered2_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("hung infer #2 entered");

        handle2.cancel();
        let outcome = pool.retire_hung_session(&handle2, Some(throttle.as_ref()));
        assert_eq!(outcome, HungRetireOutcome::CapReached);
        assert!(pool.is_unavailable());
        assert!(
            throttle
                .precise_unavailable_reason()
                .is_some_and(|r| r.contains("detached hung")),
            "throttle must record hung-cap unavailable reason"
        );
        assert!(
            matches!(
                pool.prepare(Some(throttle.as_ref())),
                LearnedPrep::Unavailable
            ),
            "prepare must stay Unavailable while live detached threads exceed cap"
        );
        assert_eq!(
            build_calls.load(Ordering::Acquire),
            2,
            "must NOT build replacement sessions while hung detach cap is exceeded"
        );
        assert!(matches!(
            pool.checkout_session(&|| false, None, Some(throttle.as_ref())),
            Err(Error::Unsupported(_))
        ));

        // Unblock detached thread #1: detached count drops 2 -> 1 (<= cap), releasing the latch
        // and clearing the throttle unavailable reason without needing enable_sessions().
        let _ = unblock1_tx.send(());
        let _ = hung_thread1.join();
        assert_eq!(pool.state.lock().unwrap().detached_hung_threads, 1);
        assert!(
            !pool.is_unavailable(),
            "latch must clear once live detached threads drop back within cap"
        );
        assert!(
            throttle.precise_unavailable_reason().is_none(),
            "throttle unavailable reason must clear when hung latch releases"
        );
        assert!(
            matches!(pool.prepare(Some(throttle.as_ref())), LearnedPrep::Ready(_)),
            "prepare must recover and rebuild sessions after latch releases"
        );
        assert_eq!(build_calls.load(Ordering::Acquire), 3);

        // Unblock detached thread #2 and verify count drops cleanly to 0.
        let _ = unblock2_tx.send(());
        let _ = hung_thread2.join();
        assert_eq!(pool.state.lock().unwrap().detached_hung_threads, 0);
        assert!(!pool.is_unavailable());
    }

    #[test]
    fn retire_hung_session_below_cap_replenishes_single_slot_without_double_retire() {
        let throttle = ThrottleControl::default();
        let build_calls = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (unblock_tx, unblock_rx) = std::sync::mpsc::channel();
        let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
        let unblock_rx = Arc::new(Mutex::new(unblock_rx));

        // Exercises the production RetiredSlot branch using default MAX_DETACHED_HUNG_THREADS (no
        // test cap override).
        let builds_ref = Arc::clone(&build_calls);
        let pool = seeded_onnx_pool(
            2,
            Arc::new(move |_, _, _, _| {
                let id = builds_ref.fetch_add(1, Ordering::AcqRel) + 1;
                if id == 1 {
                    let tx = Arc::clone(&entered_tx);
                    let rx = Arc::clone(&unblock_rx);
                    Ok(PoolSession::FakeCancellable(Arc::new(
                        move |_, n, _handle| {
                            if let Some(tx) = tx.lock().unwrap().take() {
                                let _ = tx.send(());
                            }
                            let _ = rx.lock().unwrap().recv_timeout(Duration::from_secs(5));
                            Ok(vec![1.0; n])
                        },
                    )))
                } else {
                    let val = f32::from(u8::try_from(id).expect("small test session id"));
                    Ok(PoolSession::Fake(Arc::new(move |_, n| Ok(vec![val; n]))))
                }
            }),
        );

        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        let gen_before = pool.state.lock().unwrap().generation;
        assert_eq!(build_calls.load(Ordering::Acquire), 2);

        // Pop slot #2 so slot #1 is checked out by the hung thread, then return slot #2.
        let slot2 = pool.checkout_session(&|| false, None, None).unwrap();
        let handle = Arc::new(InferCancelHandle::new());
        let p_hung = Arc::clone(&pool);
        let h_hung = Arc::clone(&handle);
        let thread_guard = pool.track_infer_thread(Arc::clone(&handle), None);
        let hung_thread = std::thread::spawn(move || {
            let _guard = thread_guard;
            p_hung.infer_batch_cancellable(&[0.0; 4], 1, None, &|| false, Some(&h_hung), None)
        });
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("hung infer entered slot #1");

        // Detach hung slot #1 (within production cap=1): retires ONLY slot #1, keeps generation
        // and slot #2.
        handle.cancel();
        assert_eq!(
            pool.retire_hung_session(&handle, Some(&throttle)),
            HungRetireOutcome::RetiredSlot
        );
        pool.return_session(slot2);
        {
            let state = pool.state.lock().unwrap();
            assert_eq!(state.generation, gen_before);
            assert_eq!(state.total_sessions, 1);
            assert_eq!(state.pending_replenish, 1);
            assert_eq!(state.idle_sessions.len(), 1);
        }

        // Next prepare replenishes ONLY the 1 retired slot (total builds = 3, not 4).
        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        assert_eq!(build_calls.load(Ordering::Acquire), 3);
        {
            let state = pool.state.lock().unwrap();
            assert_eq!(state.generation, gen_before);
            assert_eq!(state.total_sessions, 2);
            assert_eq!(state.idle_sessions.len(), 2);
        }

        // When the detached thread eventually exits, it must NOT double-decrement total_sessions
        // or return the detached slot into idle_sessions.
        let _ = unblock_tx.send(());
        let _ = hung_thread.join();
        let state = pool.state.lock().unwrap();
        assert_eq!(state.total_sessions, 2);
        assert_eq!(state.pending_replenish, 0);
        assert_eq!(state.idle_sessions.len(), 2);
        assert_eq!(state.detached_hung_threads, 0);
    }

    #[test]
    fn retire_hung_session_ignores_stale_generation_slot_after_shape_rebuild() {
        let throttle = ThrottleControl::default();
        let build_calls = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (unblock_tx, unblock_rx) = std::sync::mpsc::channel();
        let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
        let unblock_rx = Arc::new(Mutex::new(unblock_rx));

        let builds_ref = Arc::clone(&build_calls);
        let pool = seeded_onnx_pool(
            1,
            Arc::new(move |_, _, _, _| {
                let id = builds_ref.fetch_add(1, Ordering::AcqRel) + 1;
                if id == 1 {
                    let tx = Arc::clone(&entered_tx);
                    let rx = Arc::clone(&unblock_rx);
                    Ok(PoolSession::FakeCancellable(Arc::new(
                        move |_, n, _handle| {
                            if let Some(tx) = tx.lock().unwrap().take() {
                                let _ = tx.send(());
                            }
                            let _ = rx.lock().unwrap().recv_timeout(Duration::from_secs(5));
                            Ok(vec![1.0; n])
                        },
                    )))
                } else {
                    Ok(PoolSession::fake_ok())
                }
            }),
        );

        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        let gen1 = pool.state.lock().unwrap().generation;
        assert_eq!(build_calls.load(Ordering::Acquire), 1);

        // Thread checks out gen-1 slot and blocks in inference.
        let handle = Arc::new(InferCancelHandle::new());
        let p_hung = Arc::clone(&pool);
        let h_hung = Arc::clone(&handle);
        let thread_guard = pool.track_infer_thread(Arc::clone(&handle), None);
        let hung_thread = std::thread::spawn(move || {
            let _guard = thread_guard;
            p_hung.infer_batch_cancellable(&[0.0; 4], 1, None, &|| false, Some(&h_hung), None)
        });
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("hung infer entered gen-1 slot");

        // Trigger a shape rebuild to generation 2 while gen-1 slot is still checked out.
        {
            let mut state = pool.state.lock().unwrap();
            state.session_shape = (99, 99, false);
        }
        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        let gen2 = pool.state.lock().unwrap().generation;
        assert_ne!(gen2, gen1);
        assert_eq!(build_calls.load(Ordering::Acquire), 2);
        {
            let state = pool.state.lock().unwrap();
            assert_eq!(state.total_sessions, 1);
            assert_eq!(state.idle_sessions.len(), 1);
            assert_eq!(state.pending_replenish, 0);
        }

        // Retiring the old gen-1 hung slot must NOT decrement gen-2's total_sessions or add
        // pending_replenish (which would cause idle > total and build an extra session).
        handle.cancel();
        assert_eq!(
            pool.retire_hung_session(&handle, Some(&throttle)),
            HungRetireOutcome::RetiredSlot
        );
        {
            let state = pool.state.lock().unwrap();
            assert_eq!(state.generation, gen2);
            assert_eq!(
                state.total_sessions, 1,
                "stale gen-1 hung slot must not decrement gen-2 total_sessions"
            );
            assert_eq!(
                state.pending_replenish, 0,
                "stale gen-1 hung slot must not add gen-2 pending_replenish"
            );
            assert_eq!(state.idle_sessions.len(), 1);
        }

        // Subsequent prepare must NOT build an extra session.
        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        assert_eq!(build_calls.load(Ordering::Acquire), 2);

        let _ = unblock_tx.send(());
        let _ = hung_thread.join();
        let state = pool.state.lock().unwrap();
        assert_eq!(state.total_sessions, 1);
        assert_eq!(state.idle_sessions.len(), 1);
        assert_eq!(state.pending_replenish, 0);
        assert_eq!(state.detached_hung_threads, 0);
    }

    #[test]
    fn stale_replenish_failure_preserves_rebuilt_pool() {
        let pool = seeded_onnx_pool(1, Arc::new(|_, _, _, _| Ok(PoolSession::fake_ok())));
        let ctrl = ThrottleControl::default();
        let LearnedPrep::Ready(manifest) = pool.prepare(Some(&ctrl)) else {
            panic!("prepare failed")
        };
        let generation = pool.state.lock().unwrap().generation;
        let request = ReplenishRequest {
            target_gen: generation,
            model_path: Path::new("/synthetic/model.onnx"),
            manifest: &manifest,
            intra: 1,
            gpu: false,
        };
        let _ = pool.replenish_one_session(request, ReplenishTarget::PushIdle, Some(&ctrl), || {
            pool.state.lock().unwrap().session_shape = (99, 99, false);
            assert!(matches!(pool.prepare(Some(&ctrl)), LearnedPrep::Ready(_)));
            Err(Error::Unsupported("old factory failed".into()))
        });
        assert!(!pool.is_unavailable());
        assert!(ctrl.precise_unavailable_reason().is_none());
        assert_eq!(pool.state.lock().unwrap().idle_sessions.len(), 1);
    }

    #[test]
    fn replacement_creation_deadline_drops_late_session() {
        let builds = AtomicUsize::new(0);
        let (release, released) = std::sync::mpsc::channel();
        let released = Mutex::new(released);
        let mut pool = seeded_onnx_pool(
            1,
            Arc::new(move |_, _, _, _| {
                if builds.fetch_add(1, Ordering::AcqRel) == 0 {
                    return Ok(PoolSession::Fake(Arc::new(|_, _| Err(Error::Cancelled))));
                }
                let _ = released
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3));
                Ok(PoolSession::fake_ok())
            }),
        );
        Arc::get_mut(&mut pool)
            .unwrap()
            .test_hooks
            .replacement_timeout = Some(Duration::from_millis(150));
        assert!(matches!(pool.prepare(None), LearnedPrep::Ready(_)));
        assert!(matches!(
            pool.infer_batch(&[], 1, None, &|| false),
            Err(Error::Cancelled)
        ));
        let started = Instant::now();
        let result = pool.infer_batch(&[], 1, None, &|| false);
        let _ = release.send(());
        assert!(result.is_err(), "expired replacement was handed out");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(pool.state.lock().unwrap().idle_sessions.is_empty());
    }

    #[test]
    fn replenishing_thread_is_not_counted_as_hung_and_installs_session_on_cancel() {
        let throttle = ThrottleControl::default();
        let build_calls = Arc::new(AtomicUsize::new(0));
        let (replenish_entered_tx, replenish_entered_rx) = std::sync::mpsc::channel();
        let (replenish_release_tx, replenish_release_rx) = std::sync::mpsc::channel();
        let replenish_entered_tx = Arc::new(Mutex::new(Some(replenish_entered_tx)));
        let replenish_release_rx = Arc::new(Mutex::new(replenish_release_rx));

        let builds_ref = Arc::clone(&build_calls);
        let pool = seeded_onnx_pool(
            1,
            Arc::new(move |_, _, _, _| {
                let id = builds_ref.fetch_add(1, Ordering::AcqRel) + 1;
                if id == 1 {
                    Ok(PoolSession::Fake(Arc::new(|_, _| Err(Error::Cancelled))))
                } else {
                    if let Some(tx) = replenish_entered_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let _ = replenish_release_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5));
                    Ok(PoolSession::fake_ok())
                }
            }),
        );

        assert!(matches!(
            pool.prepare(Some(&throttle)),
            LearnedPrep::Ready(_)
        ));
        // Retire the sole slot so `pending_replenish == 1, total_sessions == 0`.
        assert!(matches!(
            pool.infer_batch(&[0.0; 4], 1, None, &|| false),
            Err(Error::Cancelled)
        ));

        // Next inference thread enters `checkout_session` and blocks inside replenishment.
        let handle = Arc::new(InferCancelHandle::new());
        let p_rep = Arc::clone(&pool);
        let h_rep = Arc::clone(&handle);
        let guard = pool.track_infer_thread(Arc::clone(&handle), None);
        let rep_thread = std::thread::spawn(move || {
            let _guard = guard;
            p_rep.infer_batch_cancellable(&[0.0; 4], 1, None, &|| false, Some(&h_rep), None)
        });
        replenish_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("thread entered session replenishment");

        assert!(
            handle.is_replenishing(),
            "handle must report replenishing while building a replacement session"
        );
        handle.cancel();
        assert_eq!(
            pool.retire_hung_session(&handle, Some(&throttle)),
            HungRetireOutcome::NotHung,
            "a thread replenishing a session must NEVER be counted as hung"
        );
        assert_eq!(pool.detached_hung_thread_count(), 0);
        assert!(!pool.is_unavailable());
        assert!(throttle.precise_unavailable_reason().is_none());

        // Release replenishment: cancelled thread must park the freshly built session in
        // `idle_sessions` and return Cancelled without running inference.
        let _ = replenish_release_tx.send(());
        assert!(matches!(rep_thread.join().unwrap(), Err(Error::Cancelled)));
        assert!(!handle.is_replenishing());
        let state = pool.state.lock().unwrap();
        assert_eq!(state.detached_hung_threads, 0);
        assert_eq!(state.total_sessions, 1);
        assert_eq!(state.idle_sessions.len(), 1);
        assert_eq!(state.pending_replenish, 0);
    }
}
