use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use dupesift_core::types::Blake3Hash;
use dupesift_ipc::CpuThrottle;
use dupesift_parser::cancel::Cancel;
use dupesift_parser::fallback::FfmpegBinaries;
use dupesift_thumb::{GrayView, ThumbnailCache, ThumbnailOptions, encode_thumbnail, to_data_uri};

use crate::cancel_registry::CancelRegistry;

/// Ceiling on how far thumbnail-decode concurrency auto-scales with core
/// count, so a many-core machine doesn't spawn an excessive number of
/// simultaneous ffmpeg processes just for preview generation.
const THUMB_BALANCED_CONCURRENCY_CEILING: usize = 4;
const THUMB_FULL_CONCURRENCY_CEILING: usize = 8;
const THUMB_CANCEL_POLL: Duration = Duration::from_millis(50);
/// Upper bound on same-video queued evidence timestamps decoded together in one multi-seek
/// FFmpeg process (matches P2-5 measured 2..=8 sweet spot while bounding per-batch memory/latency).
const MAX_EVIDENCE_BATCH_SIZE: usize = 8;

/// 썸네일 FFmpeg 동시 실행 수. 옵션의 성능 모드와 코어 수로만 정한다.
fn thumb_decode_concurrency_from(level: CpuThrottle, cores: usize) -> usize {
    let cores = cores.max(1);
    match level {
        CpuThrottle::Eco => 1,
        CpuThrottle::Balanced => cores.div_ceil(2).min(THUMB_BALANCED_CONCURRENCY_CEILING),
        CpuThrottle::Full => cores.min(THUMB_FULL_CONCURRENCY_CEILING),
    }
}

struct ThumbConcurrency {
    state: Mutex<usize>,
    cv: Condvar,
    /// Decodes a UI request is waiting for. Prewarm-only decodes do not take a permit while this
    /// is non-zero, so background prewarm never wins a freed permit over a visible thumbnail.
    /// Changed only under `state`.
    foreground_waiting: AtomicUsize,
    representative_waiting: AtomicUsize,
}

impl ThumbConcurrency {
    fn new() -> Self {
        Self {
            state: Mutex::new(0),
            cv: Condvar::new(),
            foreground_waiting: AtomicUsize::new(0),
            representative_waiting: AtomicUsize::new(0),
        }
    }

    #[cfg(test)]
    fn acquire_cancellable(
        &self,
        cap: impl Fn() -> usize,
        cancel: &AtomicBool,
    ) -> Option<ThumbPermit<'_>> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            if *guard < cap().max(1) {
                *guard += 1;
                return Some(ThumbPermit { sem: self });
            }
            (guard, _) = self
                .cv
                .wait_timeout(guard, THUMB_CANCEL_POLL)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn wake_waiters(&self) {
        self.cv.notify_all();
    }
}

struct ThumbPermit<'a> {
    sem: &'a ThumbConcurrency,
}

impl Drop for ThumbPermit<'_> {
    fn drop(&mut self) {
        let mut guard = self
            .sem
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *guard = guard.saturating_sub(1);
        // notify_all: a prewarm waiter that must yield would otherwise swallow the only wakeup.
        self.sem.cv.notify_all();
    }
}

pub const THUMB_DIR_ENV: &str = "DUPESIFT_THUMB_DIR";

fn requested_timestamp(
    frame: ThumbnailFrame,
    duration: Option<dupesift_core::types::VideoDuration>,
) -> dupesift_core::Result<u64> {
    if frame.purpose == ThumbnailPurpose::Representative && frame.timestamp_ms == 0 {
        duration
            .filter(|duration| duration.as_millis() > 0)
            .map(|duration| (duration.as_millis() / 10).min(5000))
            .ok_or_else(|| {
                dupesift_core::Error::Decode(
                    "thumbnail: representative duration is unavailable".into(),
                )
            })
    } else {
        Ok(frame.timestamp_ms)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbnailPurpose {
    Representative,
    Evidence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumbnailFrame {
    /// Exact evidence time, or the representative policy-time hint (0 means unresolved).
    pub timestamp_ms: u64,
    pub purpose: ThumbnailPurpose,
    /// Expected indexed source metadata, checked before publishing newly decoded bytes.
    /// It is deliberately excluded from the content-shared frame identity.
    pub source_revision: Option<(i64, i64)>,
}

impl ThumbnailFrame {
    #[must_use]
    pub fn for_request(timestamp_ms: Option<u64>, duration_ms: u64) -> Self {
        Self {
            timestamp_ms: timestamp_ms.unwrap_or_else(|| (duration_ms / 10).min(5000)),
            purpose: if timestamp_ms.is_some() {
                ThumbnailPurpose::Evidence
            } else {
                ThumbnailPurpose::Representative
            },
            source_revision: None,
        }
    }

    #[must_use]
    pub fn with_source_revision(mut self, size_bytes: i64, mtime_ns: i64) -> Self {
        self.source_revision = Some((size_bytes, mtime_ns));
        self
    }

    #[must_use]
    pub fn key(self, source: &Blake3Hash) -> Blake3Hash {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"dupesift-thumbnail-v3");
        hasher.update(source.as_bytes());
        hasher.update(&[u8::from(self.purpose == ThumbnailPurpose::Evidence)]);
        if self.purpose == ThumbnailPurpose::Evidence {
            hasher.update(&self.timestamp_ms.to_le_bytes());
        } else {
            // Unknown DB duration and known duration share the same content/policy identity.
            hasher.update(b"representative-capture-first-10pct-cap5000-v1");
        }
        Blake3Hash::from_bytes(*hasher.finalize().as_bytes())
    }

    fn cache_timestamp(self) -> u64 {
        if self.purpose == ThumbnailPurpose::Evidence {
            self.timestamp_ms
        } else {
            0
        }
    }
}

/// 썸네일 캐시 키. 같은 내용은 썸네일을 공유하도록 전체 해시를 먼저 쓴다. 전체 해시가 없으면
/// 빠른 해시·크기·수정 시각·경로로 정한다. 빠른 해시는 일부 구간만 읽고 완전 동일만 모드의 크기 유일
/// 파일은 해시가 없으므로, 수정 시각을 넣어 같은 크기로 내용이 바뀐 파일이 옛 썸네일을 내지 않게 한다.
/// 나중에 전체 해시가 생기면 키가 바뀌어 한 번 다시 만들 뿐 결과는 같다.
#[must_use]
pub fn thumbnail_key(
    path: &str,
    size_bytes: i64,
    mtime_ns: i64,
    content_hash: Option<&Blake3Hash>,
    quick_hash: Option<&Blake3Hash>,
) -> Blake3Hash {
    if let Some(hash) = content_hash {
        return *hash;
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"dupesift-thumb-path-v2");
    hasher.update(quick_hash.map_or(&[0u8; 32], |h| h.as_bytes()));
    hasher.update(&size_bytes.to_le_bytes());
    hasher.update(&mtime_ns.to_le_bytes());
    hasher.update(path.as_bytes());
    Blake3Hash::from_bytes(*hasher.finalize().as_bytes())
}

/// UI에 주는 썸네일 내용 버전. 키에서 파생하되 해시 원문을 노출하지 않는다. 파일 ID는 한 DB 안에서
/// 재사용되지 않고(AUTOINCREMENT), DB를 새로 만들어 ID가 겹쳐도 내용이 다르면 키가 달라진다.
#[must_use]
pub fn thumbnail_revision(key: &Blake3Hash, frame: ThumbnailFrame) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"dupesift-thumb-revision");
    hasher.update(frame.key(key).as_bytes());
    hasher.finalize().to_hex()[..16].to_owned()
}

#[cfg(not(test))]
static HWACCEL_ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// Unit tests run in parallel threads of one process. A process-wide flag let a settings test that
// turns it on mix GPU decode into an unrelated FFmpeg test (2026-12-11 test review), so in test
// builds each thread has its own flag. The tests that set it read it back on the same thread.
#[cfg(test)]
thread_local! {
    static HWACCEL_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 옵션 화면의 하드웨어 가속 설정. 시작 시와 작업 경계의 설정 적용에서만 바꾼다.
pub fn set_hwaccel_enabled(on: bool) {
    #[cfg(not(test))]
    HWACCEL_ENABLED.store(on, std::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    HWACCEL_ENABLED.with(|flag| flag.set(on));
}

/// FFmpeg fallback 디코드와 썸네일이 하드웨어 가속을 쓸지. 판정은 여기 한 곳에만 둔다.
/// 오래된 GPU 드라이버에서 시스템 정지가 의심됐고(tech-debt) GPU 디코드는 기기마다 출력이 달라
/// 기본은 꺼짐이고 옵션 화면의 토글로만 켠다.
#[must_use]
pub fn hwaccel_enabled() -> bool {
    #[cfg(not(test))]
    return HWACCEL_ENABLED.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    return HWACCEL_ENABLED.with(std::cell::Cell::get);
}

#[must_use]
pub fn cache_dir() -> PathBuf {
    if let Some(explicit) = std::env::var_os(THUMB_DIR_ENV) {
        PathBuf::from(explicit)
    } else {
        crate::settings::data_dir().join("thumbs")
    }
}

type TestDecodeHook = Arc<dyn Fn(&AtomicBool) -> dupesift_core::Result<Vec<u8>> + Send + Sync>;

#[cfg(test)]
type BatchDecodeHookResult = dupesift_core::Result<Vec<dupesift_core::Result<Vec<u8>>>>;

#[cfg(test)]
type TestBatchDecodeHook =
    Arc<dyn Fn(&[ThumbnailFrame], &AtomicBool) -> BatchDecodeHookResult + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct EvidenceBatchKey {
    path_key: String,
    source_revision: Option<(i64, i64)>,
}

struct PendingEvidenceEntry {
    batch_key: EvidenceBatchKey,
    request_key: Blake3Hash,
    hex: String,
    frame: ThumbnailFrame,
    slot: Arc<SingleFlightSlot>,
    claimed: AtomicBool,
}

#[derive(Default)]
struct PendingEvidenceQueue {
    entries: Mutex<Vec<Arc<PendingEvidenceEntry>>>,
}

struct EvidenceBatchItem {
    request_key: Blake3Hash,
    hex: String,
    frame: ThumbnailFrame,
    slot: Arc<SingleFlightSlot>,
    is_self: bool,
}

enum PermitWait<'a> {
    Acquired(ThumbPermit<'a>),
    ClaimedByBatch,
}

enum BatchLeaderOutcome {
    Finished(Option<Arc<Vec<u8>>>),
    BecameFollower,
}

type FileMetadataStamp = (u64, Option<i64>);
type BatchDecodePayload = (
    Option<FileMetadataStamp>,
    Option<FileMetadataStamp>,
    Vec<dupesift_core::Result<Vec<u8>>>,
);

#[derive(Clone, Copy, PartialEq, Eq)]
enum SingleFlightPhase {
    LeaderAssigned,
    NeedsLeader,
    Decoding,
    Done,
}

struct SingleFlightEntry {
    purpose: ThumbnailPurpose,
    waiter_tokens: Vec<Arc<AtomicBool>>,
    prewarm: bool,
    phase: SingleFlightPhase,
    /// Cached JPEG bytes shared with every waiter; callers build a data URI only when they need one.
    result: Option<Arc<Vec<u8>>>,
    cancel: Arc<AtomicBool>,
    /// Present only while an evidence decode holds a permit. A waiting representative raises it;
    /// the decode then yields its permit and re-queues instead of failing.
    preempt: Option<Arc<AtomicBool>>,
}

impl SingleFlightEntry {
    fn reap_cancelled_waiters(&mut self) -> usize {
        self.waiter_tokens
            .retain(|token| !token.load(Ordering::Acquire));
        self.waiter_tokens.len()
    }
}

#[derive(Default)]
struct SingleFlightMap {
    entries: Mutex<std::collections::HashMap<Blake3Hash, Arc<SingleFlightSlot>>>,
}

struct SingleFlightSlot {
    state: Mutex<SingleFlightEntry>,
    cv: Condvar,
}

pub struct ThumbnailProvider {
    cache: ThumbnailCache,
    ffmpeg: Option<FfmpegBinaries>,
    options: ThumbnailOptions,
    concurrency: ThumbConcurrency,
    throttle_control: Option<Arc<crate::throttle::ThrottleControl>>,
    inflight: CancelRegistry<()>,
    singleflight: SingleFlightMap,
    pending_evidence: PendingEvidenceQueue,
    test_decode_hook: Option<TestDecodeHook>,
    #[cfg(test)]
    test_batch_decode_hook: Option<TestBatchDecodeHook>,
}

// 설정 구조체(`ParallelWorkerConfig`)의 Debug 출력용. 내부 상태는 드러내지 않는다.
impl std::fmt::Debug for ThumbnailProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThumbnailProvider").finish_non_exhaustive()
    }
}

impl ThumbnailProvider {
    #[must_use]
    pub fn ffmpeg(&self) -> Option<&FfmpegBinaries> {
        self.ffmpeg.as_ref()
    }

    #[must_use]
    pub fn new(cache_root: PathBuf, ffmpeg: Option<FfmpegBinaries>) -> Self {
        if let Some(ref bins) = ffmpeg {
            tracing::info!(
                ffmpeg = %crate::redact::redact_fs_path(bins.ffmpeg()),
                cache_root = %crate::redact::redact_fs_path(&cache_root),
                "thumbnail provider initialized with ffmpeg decoder"
            );
        } else {
            tracing::warn!(
                cache_root = %crate::redact::redact_fs_path(&cache_root),
                "thumbnail provider initialized without ffmpeg (cache-only previews)"
            );
        }
        let cache = ThumbnailCache::new(cache_root);
        let cleanup = cache.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("thumbnail-v2-cleanup".into())
            .spawn(move || match cleanup.remove_legacy() {
                Ok(errors) => {
                    for error in errors {
                        tracing::warn!(%error, "legacy thumbnail cache entry cleanup failed");
                    }
                }
                Err(error) => tracing::warn!(%error, "legacy thumbnail cache cleanup failed"),
            })
        {
            tracing::warn!(%error, "legacy thumbnail cache cleanup failed");
        }
        Self {
            cache,
            ffmpeg,
            options: ThumbnailOptions::default(),
            concurrency: ThumbConcurrency::new(),
            throttle_control: None,
            inflight: CancelRegistry::default(),
            singleflight: SingleFlightMap::default(),
            pending_evidence: PendingEvidenceQueue::default(),
            test_decode_hook: None,
            #[cfg(test)]
            test_batch_decode_hook: None,
        }
    }
    #[must_use]
    pub fn with_throttle_control(
        mut self,
        throttle_control: Arc<crate::throttle::ThrottleControl>,
    ) -> Self {
        self.throttle_control = Some(throttle_control);
        self
    }

    #[must_use]
    pub fn with_test_decode_hook(
        mut self,
        hook: impl Fn() -> dupesift_core::Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        self.test_decode_hook = Some(Arc::new(move |_| hook()));
        self
    }

    #[must_use]
    pub fn with_test_cancellable_decode_hook(
        mut self,
        hook: impl Fn(&AtomicBool) -> dupesift_core::Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        self.test_decode_hook = Some(Arc::new(hook));
        self
    }

    #[cfg(test)]
    #[must_use]
    fn with_test_batch_decode_hook(
        mut self,
        hook: impl Fn(&[ThumbnailFrame], &AtomicBool) -> BatchDecodeHookResult + Send + Sync + 'static,
    ) -> Self {
        self.test_batch_decode_hook = Some(Arc::new(hook));
        self
    }

    fn can_batch_evidence(&self, frame: ThumbnailFrame) -> bool {
        if frame.purpose != ThumbnailPurpose::Evidence {
            return false;
        }
        #[cfg(test)]
        if self.test_batch_decode_hook.is_some() {
            return true;
        }
        self.test_decode_hook.is_none() && self.ffmpeg.is_some()
    }

    fn allow_virtual_test_source(&self) -> bool {
        #[cfg(test)]
        if self.test_batch_decode_hook.is_some() {
            return true;
        }
        self.test_decode_hook.is_some()
    }

    #[must_use]
    pub(crate) fn worker_budget(&self) -> usize {
        let level = self
            .throttle_control
            .as_ref()
            .map_or(CpuThrottle::Balanced, |control| control.level());
        let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        thumb_decode_concurrency_from(level, cores)
    }

    #[cfg(test)]
    fn register_inflight(&self) -> InflightGuard<'_> {
        let token = self.inflight.register(());
        InflightGuard {
            provider: self,
            token,
        }
    }

    fn deregister_inflight(&self, token: &Arc<AtomicBool>) {
        self.inflight.deregister(token);
    }

    /// `StopAll`이 호출하는 진입점 — 지금 이 순간 진행 중인 썸네일 디코드만
    /// 취소한다. 새로 들어오는 요청에는 매번 새 토큰이 발급되므로, 정지 이후에도
    /// 그룹 목록을 탐색하며 썸네일을 보는 동작은 계속 정상 동작한다(전역 gate가
    /// 아니라 그 순간의 in-flight 스냅샷만 취소).
    pub fn cancel_inflight(&self) {
        self.inflight.cancel_all();
        self.concurrency.wake_waiters();
    }

    /// 캐시된 썸네일 JPEG을 디스크에서 모두 지운다. 인덱스 전체 초기화("완전
    /// 초기화")의 일부로, 지워진 `file_id`를 더 이상 가리키지 않는 조회는 그냥
    /// 새로 디코드되므로 안전하다.
    pub fn clear_cache(&self) -> dupesift_core::Result<()> {
        self.cache.clear_all()
    }

    /// 현재 해당 `key`의 single-flight에서 대기 중인 일반 요청(waiter) 수를 돌려준다.
    #[must_use]
    #[cfg(test)]
    pub fn singleflight_waiters(&self, key: &Blake3Hash) -> usize {
        let map = self
            .singleflight
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        map.get(key).map_or(0, |slot| {
            slot.state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .reap_cancelled_waiters()
        })
    }

    fn reap_slot_and_wake(&self, slot: &SingleFlightSlot) {
        let mut st = slot.state.lock().unwrap_or_else(PoisonError::into_inner);
        let remaining = st.reap_cancelled_waiters();
        if remaining == 0 && !st.prewarm {
            st.cancel.store(true, Ordering::Release);
            self.concurrency.wake_waiters();
        }
        drop(st);
        slot.cv.notify_all();
    }

    /// 외부(예: HTTP 연결 종료)에서 대기자 취소 토큰을 세운 직후 호출해
    /// 대기 중인 슬롯을 즉시 깨우고, 마지막 대기자였다면 디코드 취소까지 발동한다.
    #[cfg(test)]
    pub fn notify_waiter_cancelled(&self, key: &Blake3Hash) {
        let slot = self
            .singleflight
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned();
        if let Some(slot) = slot {
            self.reap_slot_and_wake(&slot);
        }
    }

    /// 키를 특정하지 못하는 요청 취소 시 모든 진행 중 single-flight 슬롯을 점검한다.
    pub fn notify_any_waiter_cancelled(&self) {
        let slots: Vec<Arc<SingleFlightSlot>> = self
            .singleflight
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for slot in slots {
            self.reap_slot_and_wake(&slot);
        }
    }

    #[must_use]
    pub fn data_uri(&self, path: &Path, key: &Blake3Hash, frame: ThumbnailFrame) -> Option<String> {
        self.jpeg_bytes_internal(path, key, frame, None, false)
            .map(|bytes| to_data_uri(&bytes))
    }

    /// 백그라운드 prewarm 전용 진입점.
    /// 일반 요청(`image_bytes_cancellable`)과 같은 single-flight 슬롯을 공유하되,
    /// `prewarm` 소유권을 따로 표시해 모든 UI 대기자가 취소되어도 prewarm이 살아 있으면
    /// 디코드 작업을 취소하지 않는다(반대로 `StopAll`·폴더 제거 시에는 함께 취소된다).
    #[must_use]
    pub fn prewarm_data_uri(
        &self,
        path: &Path,
        key: &Blake3Hash,
        frame: ThumbnailFrame,
    ) -> Option<String> {
        self.jpeg_bytes_internal(path, key, frame, None, true)
            .map(|bytes| to_data_uri(&bytes))
    }

    /// BND-01: HTTP 바이너리 엔드포인트를 위해 JPEG 이미지 바이트를 반환한다.
    pub fn image_bytes_cancellable(
        &self,
        path: &Path,
        key: &Blake3Hash,
        frame: ThumbnailFrame,
        waiter_cancel: Option<Arc<AtomicBool>>,
    ) -> Option<Vec<u8>> {
        let hex = frame.key(key).to_hex();
        if let Ok(Some(cached)) = self.cache.load_if_cached(&hex, frame.cache_timestamp()) {
            return Some(cached.bytes);
        }
        self.jpeg_bytes_internal(path, key, frame, waiter_cancel, false)
            .map(Arc::unwrap_or_clone)
    }

    /// Ensures the thumbnail JPEG is cached (decoding it once per key across concurrent callers)
    /// and returns its bytes.
    #[allow(clippy::too_many_lines)]
    fn jpeg_bytes_internal(
        &self,
        path: &Path,
        key: &Blake3Hash,
        frame: ThumbnailFrame,
        waiter_cancel: Option<Arc<AtomicBool>>,
        is_prewarm: bool,
    ) -> Option<Arc<Vec<u8>>> {
        if waiter_cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Acquire))
        {
            return None;
        }
        let _work = match &self.throttle_control {
            Some(control) => Some(control.work_barrier.enter()?),
            None => None,
        };
        let normalized_path = dupesift_core::NormalizedPath::new(path);
        if self
            .throttle_control
            .as_ref()
            .is_some_and(|control| control.is_path_removed(&normalized_path))
        {
            return None;
        }

        let request_key = frame.key(key);
        let key = &request_key;
        let hex = key.to_hex();
        // 디스크 캐시 히트면 single-flight나 디코드 permit 없이 즉시 반환한다.
        if let Ok(Some(cached)) = self.cache.load_if_cached(&hex, frame.cache_timestamp()) {
            return Some(Arc::new(cached.bytes));
        }

        let my_token = if is_prewarm {
            None
        } else {
            Some(waiter_cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false))))
        };

        let (slot, mut is_leader) = {
            let mut map = self
                .singleflight
                .entries
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(existing) = map.get(key).cloned() {
                {
                    let mut st = existing
                        .state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if is_prewarm {
                        st.prewarm = true;
                    } else if let Some(ref tok) = my_token {
                        st.waiter_tokens.push(Arc::clone(tok));
                    }
                }
                (existing, false)
            } else {
                let token = self.inflight.register(());
                let mut waiter_tokens = Vec::new();
                if let Some(ref tok) = my_token {
                    waiter_tokens.push(Arc::clone(tok));
                }
                let slot = Arc::new(SingleFlightSlot {
                    state: Mutex::new(SingleFlightEntry {
                        purpose: frame.purpose,
                        waiter_tokens,
                        prewarm: is_prewarm,
                        phase: SingleFlightPhase::LeaderAssigned,
                        result: None,
                        cancel: token,
                        preempt: None,
                    }),
                    cv: Condvar::new(),
                });
                map.insert(*key, Arc::clone(&slot));
                (slot, true)
            }
        };

        loop {
            if is_leader {
                // 리더가 디코드를 시작하기 전에 자신이 취소되었는지 확인한다.
                let decode_cancel = {
                    let mut st = slot.state.lock().unwrap_or_else(PoisonError::into_inner);
                    let remaining = st.reap_cancelled_waiters();
                    if my_token.as_ref().is_some_and(|c| c.load(Ordering::Acquire)) {
                        if remaining == 0 && !st.prewarm {
                            st.phase = SingleFlightPhase::Done;
                            st.result = None;
                            st.cancel.store(true, Ordering::Release);
                            self.concurrency.wake_waiters();
                            let token = Arc::clone(&st.cancel);
                            drop(st);
                            self.remove_singleflight_slot(key, &slot);
                            self.deregister_inflight(&token);
                            slot.cv.notify_all();
                            return None;
                        }
                        // 다른 대기자나 prewarm이 남아 있으면 리더십을 내려놓고 빠져나간다.
                        st.phase = SingleFlightPhase::NeedsLeader;
                        slot.cv.notify_all();
                        return None;
                    }
                    st.phase = SingleFlightPhase::Decoding;
                    Arc::clone(&st.cancel)
                };

                // 리더가 실제 디코드를 수행한다.
                // 리더 본인의 토큰이 취소되어도 다른 대기자나 prewarm이 남아 있으면
                // decode_cancel은 켜지지 않으므로 디코드는 계속 진행된다.
                // 디코드·인코드·캐시 저장 중 패닉도 실패로 바꿔 아래 정리(Done·슬롯 제거·대기자 깨우기)를
                // 반드시 거친다. 그러지 않으면 슬롯이 Decoding에 남아 같은 키의 요청이 모두 영구 대기한다.
                if self.can_batch_evidence(frame) {
                    match self.run_evidence_batch_leader(
                        path,
                        &normalized_path,
                        *key,
                        hex.clone(),
                        frame,
                        &slot,
                        my_token.as_ref(),
                        is_prewarm,
                    ) {
                        BatchLeaderOutcome::BecameFollower => {
                            is_leader = false;
                            continue;
                        }
                        BatchLeaderOutcome::Finished(uri) => {
                            if my_token.as_ref().is_some_and(|c| c.load(Ordering::Acquire)) {
                                return None;
                            }
                            return uri;
                        }
                    }
                }

                let generated = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.cache.load_or_store(&hex, frame.cache_timestamp(), || {
                        let before = file_metadata_stamp(path);
                        let bytes = self.decode_and_encode_with_token(
                            path,
                            &normalized_path,
                            frame,
                            &slot,
                            &decode_cancel,
                        )?;
                        let after = file_metadata_stamp(path);
                        if !source_metadata_matches(
                            before,
                            after,
                            frame.source_revision,
                            self.allow_virtual_test_source(),
                        ) {
                            return Err(dupesift_core::Error::Cancelled);
                        }
                        Ok(bytes)
                    })
                }))
                .unwrap_or_else(|_| {
                    Err(dupesift_core::Error::Decode(
                        "thumbnail generation panicked".into(),
                    ))
                });
                let uri = match generated {
                    Ok(cached) => Some(Arc::new(cached.bytes)),
                    Err(err) => {
                        tracing::warn!(
                            path = %crate::redact::redact_fs_path(path),
                            error = %err,
                            "failed to generate thumbnail for file"
                        );
                        None
                    }
                };

                self.finalize_slot(
                    key,
                    &slot,
                    uri.clone(),
                    Some((is_prewarm, my_token.as_ref())),
                );

                if my_token.as_ref().is_some_and(|c| c.load(Ordering::Acquire)) {
                    return None;
                }
                return uri;
            }

            // 팔로워 대기 루프
            let mut st = slot.state.lock().unwrap_or_else(PoisonError::into_inner);
            let remaining = st.reap_cancelled_waiters();
            if my_token.as_ref().is_some_and(|c| c.load(Ordering::Acquire)) {
                if remaining == 0 && !st.prewarm {
                    st.cancel.store(true, Ordering::Release);
                    self.concurrency.wake_waiters();
                    if st.phase == SingleFlightPhase::NeedsLeader {
                        st.phase = SingleFlightPhase::Done;
                        st.result = None;
                        let token = Arc::clone(&st.cancel);
                        drop(st);
                        self.remove_singleflight_slot(key, &slot);
                        self.deregister_inflight(&token);
                    }
                }
                slot.cv.notify_all();
                return None;
            }
            if st.phase == SingleFlightPhase::Done {
                if is_prewarm {
                    st.prewarm = false;
                } else if let Some(ref tok) = my_token {
                    st.waiter_tokens.retain(|t| !Arc::ptr_eq(t, tok));
                }
                return st.result.clone();
            }
            if st.phase == SingleFlightPhase::NeedsLeader {
                // 이전 리더가 디코드 시작 전에 취소하고 나간 경우 팔로워 1명만 원자적으로 리더를 이어받는다.
                st.phase = SingleFlightPhase::LeaderAssigned;
                is_leader = true;
                continue;
            }
            (st, _) = slot
                .cv
                .wait_timeout(st, THUMB_CANCEL_POLL)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn remove_singleflight_slot(&self, key: &Blake3Hash, slot: &Arc<SingleFlightSlot>) {
        let mut map = self
            .singleflight
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if map.get(key).is_some_and(|curr| Arc::ptr_eq(curr, slot)) {
            map.remove(key);
        }
    }

    fn finalize_slot(
        &self,
        key: &Blake3Hash,
        slot: &Arc<SingleFlightSlot>,
        uri: Option<Arc<Vec<u8>>>,
        owner_waiter: Option<(bool, Option<&Arc<AtomicBool>>)>,
    ) {
        let mut st = slot.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((is_prewarm, my_token)) = owner_waiter {
            if is_prewarm {
                st.prewarm = false;
            } else if let Some(tok) = my_token {
                st.waiter_tokens.retain(|t| !Arc::ptr_eq(t, tok));
            }
        }
        st.phase = SingleFlightPhase::Done;
        st.result = uri;
        let token = Arc::clone(&st.cancel);
        drop(st);
        self.remove_singleflight_slot(key, slot);
        self.deregister_inflight(&token);
        slot.cv.notify_all();
    }

    fn slot_is_cancelled(slot: &SingleFlightSlot) -> bool {
        let mut st = slot.state.lock().unwrap_or_else(PoisonError::into_inner);
        let remaining = st.reap_cancelled_waiters();
        if remaining == 0 && !st.prewarm {
            st.cancel.store(true, Ordering::Release);
        }
        st.cancel.load(Ordering::Acquire)
    }

    fn take_or_claim_pending(
        &self,
        self_entry: &Arc<PendingEvidenceEntry>,
        claim_peers: bool,
    ) -> Option<Vec<Arc<PendingEvidenceEntry>>> {
        let mut queue = self
            .pending_evidence
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self_entry.claimed.load(Ordering::Acquire) {
            return None;
        }
        queue.retain(|entry| !Arc::ptr_eq(entry, self_entry));
        let mut peers = Vec::new();
        if claim_peers {
            let mut remaining = Vec::with_capacity(queue.len());
            for entry in queue.drain(..) {
                if peers.len() + 1 < MAX_EVIDENCE_BATCH_SIZE
                    && entry.batch_key == self_entry.batch_key
                    && entry.request_key != self_entry.request_key
                    && !Self::slot_is_cancelled(&entry.slot)
                {
                    entry.claimed.store(true, Ordering::Release);
                    peers.push(entry);
                } else {
                    remaining.push(entry);
                }
            }
            *queue = remaining;
        }
        drop(queue);
        if !peers.is_empty() {
            self.concurrency.wake_waiters();
        }
        Some(peers)
    }

    fn claim_additional_pending(
        &self,
        batch_key: &EvidenceBatchKey,
        existing: &[EvidenceBatchItem],
    ) -> Vec<Arc<PendingEvidenceEntry>> {
        if existing.len() >= MAX_EVIDENCE_BATCH_SIZE {
            return Vec::new();
        }
        let mut queue = self
            .pending_evidence
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut peers = Vec::new();
        let mut remaining = Vec::with_capacity(queue.len());
        for entry in queue.drain(..) {
            let duplicate = existing
                .iter()
                .any(|item| item.request_key == entry.request_key);
            if existing.len() + peers.len() < MAX_EVIDENCE_BATCH_SIZE
                && entry.batch_key == *batch_key
                && !duplicate
                && !Self::slot_is_cancelled(&entry.slot)
            {
                entry.claimed.store(true, Ordering::Release);
                peers.push(entry);
            } else {
                remaining.push(entry);
            }
        }
        *queue = remaining;
        drop(queue);
        if !peers.is_empty() {
            self.concurrency.wake_waiters();
        }
        peers
    }

    /// Coordinates queue-only coalescing for cache-miss `Evidence` requests sharing the same
    /// `(path, source_revision)` without introducing any artificial wait window.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn run_evidence_batch_leader(
        &self,
        path: &Path,
        normalized_path: &dupesift_core::NormalizedPath,
        request_key: Blake3Hash,
        hex: String,
        frame: ThumbnailFrame,
        slot: &Arc<SingleFlightSlot>,
        my_token: Option<&Arc<AtomicBool>>,
        is_prewarm: bool,
    ) -> BatchLeaderOutcome {
        let batch_key = EvidenceBatchKey {
            path_key: normalized_path.compare_key(),
            source_revision: frame.source_revision,
        };
        let self_entry = Arc::new(PendingEvidenceEntry {
            batch_key: batch_key.clone(),
            request_key,
            hex: hex.clone(),
            frame,
            slot: Arc::clone(slot),
            claimed: AtomicBool::new(false),
        });
        self.pending_evidence
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Arc::clone(&self_entry));

        let decode_reg = self
            .throttle_control
            .as_ref()
            .map(|c| c.register_decode(normalized_path));
        let owner_waiter = Some((is_prewarm, my_token));
        let mut batch = vec![EvidenceBatchItem {
            request_key,
            hex,
            frame,
            slot: Arc::clone(slot),
            is_self: true,
        }];
        let mut pending_registered = true;

        loop {
            let permit = if pending_registered {
                let poll_cancel = || {
                    if Self::slot_is_cancelled(slot) {
                        self.concurrency.wake_waiters();
                    }
                    if self
                        .throttle_control
                        .as_ref()
                        .is_some_and(|c| c.is_path_removed(normalized_path))
                    {
                        slot.state
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .cancel
                            .store(true, Ordering::Release);
                        self.concurrency.wake_waiters();
                    }
                };
                let is_cancelled = || {
                    slot.state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .cancel
                        .load(Ordering::Acquire)
                        || decode_reg
                            .as_ref()
                            .is_some_and(|r| r.token().load(Ordering::Acquire))
                };
                let has_fg = || {
                    !slot
                        .state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .waiter_tokens
                        .is_empty()
                };
                match self.acquire_decode_permit_impl(
                    ThumbnailPurpose::Evidence,
                    Some(&self_entry.claimed),
                    &poll_cancel,
                    &is_cancelled,
                    &has_fg,
                ) {
                    Ok(PermitWait::ClaimedByBatch) => return BatchLeaderOutcome::BecameFollower,
                    Ok(PermitWait::Acquired(permit)) => {
                        pending_registered = false;
                        let Some(peers) = self.take_or_claim_pending(&self_entry, true) else {
                            drop(permit);
                            return BatchLeaderOutcome::BecameFollower;
                        };
                        for peer in peers {
                            batch.push(EvidenceBatchItem {
                                request_key: peer.request_key,
                                hex: peer.hex.clone(),
                                frame: peer.frame,
                                slot: Arc::clone(&peer.slot),
                                is_self: false,
                            });
                        }
                        permit
                    }
                    Err(_) => {
                        let Some(_) = self.take_or_claim_pending(&self_entry, false) else {
                            return BatchLeaderOutcome::BecameFollower;
                        };
                        self.finalize_slot(&request_key, slot, None, owner_waiter);
                        return BatchLeaderOutcome::Finished(None);
                    }
                }
            } else {
                // Re-queueing after representative preemption: drop any cancelled members first.
                let mut live = Vec::with_capacity(batch.len());
                for item in batch {
                    if Self::slot_is_cancelled(&item.slot) {
                        self.finalize_slot(
                            &item.request_key,
                            &item.slot,
                            None,
                            item.is_self.then_some((is_prewarm, my_token)),
                        );
                    } else {
                        live.push(item);
                    }
                }
                batch = live;
                let removed = decode_reg
                    .as_ref()
                    .is_some_and(|r| r.token().load(Ordering::Acquire))
                    || self
                        .throttle_control
                        .as_ref()
                        .is_some_and(|c| c.is_path_removed(normalized_path));
                if batch.is_empty() || removed {
                    for item in batch {
                        self.finalize_slot(
                            &item.request_key,
                            &item.slot,
                            None,
                            item.is_self.then_some((is_prewarm, my_token)),
                        );
                    }
                    return BatchLeaderOutcome::Finished(None);
                }

                let batch_ref = &batch;
                let poll_cancel = || {
                    let all_dead = batch_ref
                        .iter()
                        .all(|item| Self::slot_is_cancelled(&item.slot));
                    if all_dead
                        || self
                            .throttle_control
                            .as_ref()
                            .is_some_and(|c| c.is_path_removed(normalized_path))
                    {
                        self.concurrency.wake_waiters();
                    }
                };
                let is_cancelled = || {
                    decode_reg
                        .as_ref()
                        .is_some_and(|r| r.token().load(Ordering::Acquire))
                        || self
                            .throttle_control
                            .as_ref()
                            .is_some_and(|c| c.is_path_removed(normalized_path))
                        || batch_ref.iter().all(|item| {
                            item.slot
                                .state
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .cancel
                                .load(Ordering::Acquire)
                        })
                };
                let has_fg = || {
                    batch_ref.iter().any(|item| {
                        !item
                            .slot
                            .state
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .waiter_tokens
                            .is_empty()
                    })
                };
                match self.acquire_decode_permit_impl(
                    ThumbnailPurpose::Evidence,
                    None,
                    &poll_cancel,
                    &is_cancelled,
                    &has_fg,
                ) {
                    Ok(PermitWait::Acquired(permit)) => {
                        for peer in self.claim_additional_pending(&batch_key, &batch) {
                            batch.push(EvidenceBatchItem {
                                request_key: peer.request_key,
                                hex: peer.hex.clone(),
                                frame: peer.frame,
                                slot: Arc::clone(&peer.slot),
                                is_self: false,
                            });
                        }
                        permit
                    }
                    Ok(PermitWait::ClaimedByBatch) | Err(_) => {
                        for item in batch {
                            self.finalize_slot(
                                &item.request_key,
                                &item.slot,
                                None,
                                item.is_self.then_some((is_prewarm, my_token)),
                            );
                        }
                        return BatchLeaderOutcome::Finished(None);
                    }
                }
            };

            // Attach exactly one `preempt` flag per held permit (on `batch[0]`) so
            // `preempt_running_evidence` counts held permits 1:1.
            let preempt = Arc::new(AtomicBool::new(false));
            batch[0]
                .slot
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .preempt = Some(Arc::clone(&preempt));

            let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.decode_evidence_batch_with_permit(path, &batch, decode_reg.as_ref(), &preempt)
            }))
            .unwrap_or_else(|_| {
                Err(dupesift_core::Error::Decode(
                    "thumbnail batch generation panicked".into(),
                ))
            });

            batch[0]
                .slot
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .preempt = None;
            drop(permit);

            if decoded.is_err() && preempt.load(Ordering::Acquire) {
                let removed = decode_reg
                    .as_ref()
                    .is_some_and(|r| r.token().load(Ordering::Acquire))
                    || self
                        .throttle_control
                        .as_ref()
                        .is_some_and(|c| c.is_path_removed(normalized_path));
                let any_live = !removed
                    && batch
                        .iter()
                        .any(|item| !Self::slot_is_cancelled(&item.slot));
                if any_live {
                    tracing::debug!(
                        path = %crate::redact::redact_fs_path(path),
                        count = batch.len(),
                        "evidence thumbnail batch yielded its permit; re-queued"
                    );
                    continue;
                }
            }

            let mut self_uri = None;
            match decoded {
                Ok((before, after, item_results)) => {
                    let allow_virtual = self.allow_virtual_test_source();
                    for (item, item_res) in batch.into_iter().zip(item_results) {
                        let uri = match item_res {
                            Ok(bytes) => {
                                if source_metadata_matches(
                                    before,
                                    after,
                                    item.frame.source_revision,
                                    allow_virtual,
                                ) {
                                    match self.cache.load_or_store(
                                        &item.hex,
                                        item.frame.cache_timestamp(),
                                        || Ok(bytes),
                                    ) {
                                        Ok(cached) => Some(Arc::new(cached.bytes)),
                                        Err(err) => {
                                            tracing::warn!(
                                                path = %crate::redact::redact_fs_path(path),
                                                error = %err,
                                                "failed to cache evidence thumbnail"
                                            );
                                            None
                                        }
                                    }
                                } else {
                                    None
                                }
                            }
                            Err(err) => {
                                tracing::warn!(
                                    path = %crate::redact::redact_fs_path(path),
                                    error = %err,
                                    "failed to generate thumbnail for file"
                                );
                                None
                            }
                        };
                        if item.is_self {
                            self_uri.clone_from(&uri);
                        }
                        self.finalize_slot(
                            &item.request_key,
                            &item.slot,
                            uri,
                            item.is_self.then_some((is_prewarm, my_token)),
                        );
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        path = %crate::redact::redact_fs_path(path),
                        error = %err,
                        count = batch.len(),
                        "failed to generate evidence thumbnail batch"
                    );
                    for item in batch {
                        self.finalize_slot(
                            &item.request_key,
                            &item.slot,
                            None,
                            item.is_self.then_some((is_prewarm, my_token)),
                        );
                    }
                }
            }
            return BatchLeaderOutcome::Finished(self_uri);
        }
    }

    fn decode_evidence_batch_with_permit(
        &self,
        path: &Path,
        batch: &[EvidenceBatchItem],
        decode_reg: Option<&crate::throttle::DecodeRegistration<'_>>,
        preempt: &AtomicBool,
    ) -> dupesift_core::Result<BatchDecodePayload> {
        let slots: Vec<Arc<SingleFlightSlot>> =
            batch.iter().map(|item| Arc::clone(&item.slot)).collect();
        let removal = decode_reg.map(crate::throttle::DecodeRegistration::token);
        with_combined_cancel_batch(&slots, decode_reg, preempt, |combined| {
            let before = file_metadata_stamp(path);
            let results = self.decode_evidence_batch_frames(path, batch, combined, removal)?;
            let after = file_metadata_stamp(path);
            Ok((before, after, results))
        })
    }

    fn decode_evidence_batch_frames(
        &self,
        path: &Path,
        batch: &[EvidenceBatchItem],
        pause: &AtomicBool,
        removal: Option<&AtomicBool>,
    ) -> dupesift_core::Result<Vec<dupesift_core::Result<Vec<u8>>>> {
        #[cfg(test)]
        if let Some(hook) = &self.test_batch_decode_hook {
            let frames: Vec<ThumbnailFrame> = batch.iter().map(|item| item.frame).collect();
            return hook(&frames, pause);
        }

        if batch.len() == 1 {
            return match self.decode_frame(path, batch[0].frame, pause, removal) {
                Ok(bytes) => Ok(vec![Ok(bytes)]),
                Err(dupesift_core::Error::Cancelled) => Err(dupesift_core::Error::Cancelled),
                Err(err) => Ok(vec![Err(err)]),
            };
        }

        let cancel = Cancel {
            pause: Some(pause),
            removal,
            read_throttle: None,
        };
        if cancel.fired() {
            return Err(dupesift_core::Error::Cancelled);
        }
        let bins = self.ffmpeg.as_ref().ok_or_else(|| {
            dupesift_core::Error::Unsupported(
                "thumbnail: no ffmpeg backend available to decode a preview".to_owned(),
            )
        })?;

        let metadata = dupesift_parser::decode::probe_for_decode(bins, path, cancel)?;
        if cancel.fired() {
            return Err(dupesift_core::Error::Cancelled);
        }
        if metadata.resolution.width == 0 || metadata.resolution.height == 0 {
            return Err(dupesift_core::Error::Decode(format!(
                "thumbnail: probe reported empty resolution for {}",
                crate::redact::redact_fs_path(path)
            )));
        }

        let mut out: Vec<Option<dupesift_core::Result<Vec<u8>>>> =
            (0..batch.len()).map(|_| None).collect();
        let mut valid_indices = Vec::with_capacity(batch.len());
        let mut valid_timestamps = Vec::with_capacity(batch.len());
        for (idx, item) in batch.iter().enumerate() {
            let target_ts_ms = requested_timestamp(item.frame, metadata.duration)?;
            if metadata
                .duration
                .is_none_or(|duration| target_ts_ms >= duration.as_millis())
            {
                out[idx] = Some(Err(dupesift_core::Error::Decode(
                    "thumbnail: requested scene lies outside the video".to_owned(),
                )));
            } else {
                valid_indices.push(idx);
                valid_timestamps.push(target_ts_ms);
            }
        }

        if !valid_timestamps.is_empty() {
            let decoded_list = dupesift_parser::decode::decode_canonical_samples_at_cancel(
                bins,
                path,
                &metadata,
                crate::indexing::DEFAULT_FALLBACK_DECODE_BUDGET,
                &valid_timestamps,
                cancel,
            )?;
            for (idx, decoded_res) in valid_indices.into_iter().zip(decoded_list) {
                let encoded = decoded_res.and_then(|decoded| {
                    let frame = decoded.frame();
                    encode_thumbnail(
                        GrayView {
                            width: frame.width,
                            height: frame.height,
                            pixels: &frame.pixels,
                        },
                        self.options,
                    )
                });
                out[idx] = Some(encoded);
            }
        }

        Ok(out
            .into_iter()
            .map(|entry| {
                entry.unwrap_or_else(|| {
                    Err(dupesift_core::Error::Decode(
                        "thumbnail: missing batch decode outcome".to_owned(),
                    ))
                })
            })
            .collect())
    }

    pub fn store_decoded_frame(
        &self,
        key: &Blake3Hash,
        frame: ThumbnailFrame,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> dupesift_core::Result<()> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        let hex = frame.key(key).to_hex();
        self.cache
            .load_or_store(&hex, frame.cache_timestamp(), || {
                encode_thumbnail(
                    GrayView {
                        width,
                        height,
                        pixels,
                    },
                    self.options,
                )
            })?;
        Ok(())
    }

    fn decode_and_encode_with_token(
        &self,
        path: &Path,
        normalized_path: &dupesift_core::NormalizedPath,
        requested: ThumbnailFrame,
        slot: &Arc<SingleFlightSlot>,
        decode_cancel: &Arc<AtomicBool>,
    ) -> dupesift_core::Result<Vec<u8>> {
        let poll_cancel = || {
            let mut st = slot.state.lock().unwrap_or_else(PoisonError::into_inner);
            let remaining = st.reap_cancelled_waiters();
            if remaining == 0 && !st.prewarm {
                st.cancel.store(true, Ordering::Release);
                self.concurrency.wake_waiters();
            }
            drop(st);
            if self
                .throttle_control
                .as_ref()
                .is_some_and(|c| c.is_path_removed(normalized_path))
            {
                decode_cancel.store(true, Ordering::Release);
                self.concurrency.wake_waiters();
            }
        };

        let decode_reg = self
            .throttle_control
            .as_ref()
            .map(|c| c.register_decode(normalized_path));
        let cancelled = || {
            decode_cancel.load(Ordering::Relaxed)
                || decode_reg
                    .as_ref()
                    .is_some_and(|r| r.token().load(Ordering::Relaxed))
        };

        loop {
            // ThumbConcurrency permit 획득 대기 중에도 대기자 취소 및 제거된 폴더를 반영한다.
            let permit = self.acquire_decode_permit(requested, slot, &poll_cancel, &cancelled)?;
            poll_cancel();
            if cancelled() {
                return Err(dupesift_core::Error::Cancelled);
            }
            let preempt = Arc::new(AtomicBool::new(false));
            if requested.purpose == ThumbnailPurpose::Evidence {
                slot.state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .preempt = Some(Arc::clone(&preempt));
            }
            let result = self.decode_with_permit(
                path,
                requested,
                slot,
                decode_cancel,
                decode_reg.as_ref(),
                &preempt,
            );
            slot.state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .preempt = None;
            drop(permit);
            if result.is_err() && preempt.load(Ordering::Acquire) {
                poll_cancel();
                if !cancelled() {
                    // Yielded to a representative: queue for a permit again, behind representatives.
                    tracing::debug!(
                        path = %crate::redact::redact_fs_path(path),
                        "evidence thumbnail decode yielded its permit; re-queued"
                    );
                    continue;
                }
            }
            return result;
        }
    }

    /// Waits for a decode permit while honouring cancellation. Representatives go first: a waiting
    /// representative asks running evidence decodes to yield, and evidence takes a permit only
    /// while no representative waits. The total number of permits never exceeds the CPU cap.
    fn acquire_decode_permit(
        &self,
        requested: ThumbnailFrame,
        slot: &Arc<SingleFlightSlot>,
        poll_cancel: &dyn Fn(),
        cancelled: &dyn Fn() -> bool,
    ) -> dupesift_core::Result<ThumbPermit<'_>> {
        let has_fg = || {
            !slot
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .waiter_tokens
                .is_empty()
        };
        match self.acquire_decode_permit_impl(
            requested.purpose,
            None,
            poll_cancel,
            cancelled,
            &has_fg,
        )? {
            PermitWait::Acquired(permit) => Ok(permit),
            PermitWait::ClaimedByBatch => Err(dupesift_core::Error::Cancelled),
        }
    }

    fn acquire_decode_permit_impl(
        &self,
        purpose: ThumbnailPurpose,
        claimed: Option<&AtomicBool>,
        poll_cancel: &dyn Fn(),
        cancelled: &dyn Fn() -> bool,
        has_live_foreground_waiter: &dyn Fn() -> bool,
    ) -> dupesift_core::Result<PermitWait<'_>> {
        let mut guard = self
            .concurrency
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let foreground_waiting = &self.concurrency.foreground_waiting;
        let mut counted = false;
        let representative_waiting = &self.concurrency.representative_waiting;
        let mut counted_representative = false;
        loop {
            poll_cancel();
            let claimed_now = claimed.is_some_and(|flag| flag.load(Ordering::Acquire));
            let cancelled = cancelled();
            // A live UI waiter on this slot makes the decode foreground; prewarm alone does not.
            let foreground = !cancelled && !claimed_now && has_live_foreground_waiter();
            if foreground != counted {
                if foreground {
                    foreground_waiting.fetch_add(1, Ordering::Relaxed);
                } else {
                    foreground_waiting.fetch_sub(1, Ordering::Relaxed);
                }
                counted = foreground;
            }
            let representative = foreground && purpose == ThumbnailPurpose::Representative;
            if representative != counted_representative {
                if representative {
                    representative_waiting.fetch_add(1, Ordering::Relaxed);
                } else {
                    representative_waiting.fetch_sub(1, Ordering::Relaxed);
                }
                counted_representative = representative;
            }
            if claimed_now {
                return Ok(PermitWait::ClaimedByBatch);
            }
            if cancelled {
                return Err(dupesift_core::Error::Cancelled);
            }
            if representative && *guard >= self.worker_budget().max(1) {
                // Running evidence yields and re-queues; this request still waits for a released
                // permit, so the CPU cap holds.
                self.preempt_running_evidence();
            }
            if *guard < self.worker_budget().max(1)
                && (foreground || foreground_waiting.load(Ordering::Relaxed) == 0)
                && (purpose != ThumbnailPurpose::Evidence
                    || representative_waiting.load(Ordering::Relaxed) == 0)
            {
                if counted {
                    foreground_waiting.fetch_sub(1, Ordering::Relaxed);
                }
                if counted_representative {
                    representative_waiting.fetch_sub(1, Ordering::Relaxed);
                }
                *guard += 1;
                return Ok(PermitWait::Acquired(ThumbPermit {
                    sem: &self.concurrency,
                }));
            }
            (guard, _) = self
                .concurrency
                .cv
                .wait_timeout(guard, THUMB_CANCEL_POLL)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Asks permit-holding evidence decodes to yield, one per waiting representative. Queued
    /// evidence holds no permit and is left alone.
    fn preempt_running_evidence(&self) {
        let wanted = self
            .concurrency
            .representative_waiting
            .load(Ordering::Relaxed);
        let slots: Vec<_> = self
            .singleflight
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        let mut yielding = 0;
        let mut running = Vec::new();
        for other in slots {
            let state = other.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.purpose != ThumbnailPurpose::Evidence {
                continue;
            }
            if let Some(flag) = &state.preempt {
                if flag.load(Ordering::Acquire) {
                    yielding += 1;
                } else {
                    running.push(Arc::clone(flag));
                }
            }
        }
        for flag in running.into_iter().take(wanted.saturating_sub(yielding)) {
            flag.store(true, Ordering::Release);
        }
    }

    fn decode_with_permit(
        &self,
        path: &Path,
        requested: ThumbnailFrame,
        slot: &SingleFlightSlot,
        decode_cancel: &AtomicBool,
        decode_reg: Option<&crate::throttle::DecodeRegistration<'_>>,
        preempt: &AtomicBool,
    ) -> dupesift_core::Result<Vec<u8>> {
        if let Some(hook) = &self.test_decode_hook {
            return with_combined_cancel(slot, decode_cancel, decode_reg, preempt, hook.as_ref());
        }
        let removal = decode_reg.map(crate::throttle::DecodeRegistration::token);
        if requested.purpose == ThumbnailPurpose::Evidence {
            // Parser cancellation takes two flags; preemption is folded into the pause flag.
            return with_combined_cancel(
                slot,
                decode_cancel,
                decode_reg,
                preempt,
                &|combined: &AtomicBool| self.decode_frame(path, requested, combined, removal),
            );
        }
        self.decode_frame(path, requested, decode_cancel, removal)
    }

    #[allow(clippy::too_many_lines)]
    fn decode_frame(
        &self,
        path: &Path,
        requested: ThumbnailFrame,
        pause: &AtomicBool,
        removal: Option<&AtomicBool>,
    ) -> dupesift_core::Result<Vec<u8>> {
        // Thumbnails seek to a few frames; they are not paced by the disk rate.
        let cancel = Cancel {
            pause: Some(pause),
            removal,
            read_throttle: None,
        };
        if cancel.fired() {
            return Err(dupesift_core::Error::Cancelled);
        }
        let bins = self.ffmpeg.as_ref().ok_or_else(|| {
            dupesift_core::Error::Unsupported(
                "thumbnail: no ffmpeg backend available to decode a preview".to_owned(),
            )
        })?;

        let metadata = dupesift_parser::decode::probe_for_decode(bins, path, cancel)?;
        if cancel.fired() {
            return Err(dupesift_core::Error::Cancelled);
        }

        if metadata.resolution.width == 0 || metadata.resolution.height == 0 {
            return Err(dupesift_core::Error::Decode(format!(
                "thumbnail: probe reported empty resolution for {}",
                crate::redact::redact_fs_path(path)
            )));
        }

        let target_ts_ms = requested_timestamp(requested, metadata.duration)?;

        if requested.purpose == ThumbnailPurpose::Evidence {
            if metadata
                .duration
                .is_none_or(|duration| target_ts_ms >= duration.as_millis())
            {
                return Err(dupesift_core::Error::Decode(
                    "thumbnail: requested scene lies outside the video".to_owned(),
                ));
            }
            let decoded = dupesift_parser::decode::decode_canonical_sample_at_cancel(
                bins,
                path,
                &metadata,
                crate::indexing::DEFAULT_FALLBACK_DECODE_BUDGET,
                target_ts_ms,
                cancel,
            )?;
            let frame = decoded.frame();
            return encode_thumbnail(
                GrayView {
                    width: frame.width,
                    height: frame.height,
                    pixels: &frame.pixels,
                },
                self.options,
            );
        }

        let frame = dupesift_parser::fallback::decode_thumb_with_fallback(
            bins,
            path,
            target_ts_ms,
            metadata.resolution.width,
            metadata.resolution.height,
            hwaccel_enabled(),
            cancel,
        )?;

        encode_thumbnail(
            GrayView {
                width: frame.width,
                height: frame.height,
                pixels: &frame.pixels,
            },
            self.options,
        )
    }
}

fn file_metadata_stamp(path: &Path) -> Option<FileMetadataStamp> {
    std::fs::metadata(path)
        .ok()
        .map(|meta| (meta.len(), dupesift_core::metadata_mtime_nanos(&meta)))
}

fn source_metadata_matches(
    before: Option<FileMetadataStamp>,
    after: Option<FileMetadataStamp>,
    source_revision: Option<(i64, i64)>,
    allow_virtual_test_source: bool,
) -> bool {
    if before != after {
        return false;
    }
    if allow_virtual_test_source && before.is_none() {
        return true;
    }
    source_revision.is_none_or(|(size, mtime)| {
        after.is_some_and(|(actual_size, actual_mtime)| {
            i64::try_from(actual_size).ok() == Some(size) && actual_mtime == Some(mtime)
        })
    })
}

/// Runs `decode` for a batch of evidence slots with one combined flag that fires only when
/// every slot in the batch is cancelled (all waiters cancelled or `StopAll`), the folder is
/// removed, or a waiting representative preempts the batch.
fn with_combined_cancel_batch<T>(
    slots: &[Arc<SingleFlightSlot>],
    decode_reg: Option<&crate::throttle::DecodeRegistration<'_>>,
    preempt: &AtomicBool,
    decode: impl FnOnce(&AtomicBool) -> dupesift_core::Result<T>,
) -> dupesift_core::Result<T> {
    let combined = AtomicBool::new(false);
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(Ordering::Acquire) {
                let mut all_cancelled = true;
                for slot in slots {
                    let mut st = slot.state.lock().unwrap_or_else(PoisonError::into_inner);
                    if st.reap_cancelled_waiters() == 0 && !st.prewarm {
                        st.cancel.store(true, Ordering::Release);
                    }
                    if !st.cancel.load(Ordering::Acquire) {
                        all_cancelled = false;
                    }
                }
                if all_cancelled
                    || decode_reg.is_some_and(|r| r.token().load(Ordering::Acquire))
                    || preempt.load(Ordering::Acquire)
                {
                    combined.store(true, Ordering::Release);
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let _done = DoneOnDrop(&done);
        decode(&combined)
    })
}

/// Runs `decode` with one flag that fires on waiter cancellation, `StopAll`, folder removal or
/// representative preemption. A watcher polls the sources and reaps cancelled waiters meanwhile.
fn with_combined_cancel(
    slot: &SingleFlightSlot,
    decode_cancel: &AtomicBool,
    decode_reg: Option<&crate::throttle::DecodeRegistration<'_>>,
    preempt: &AtomicBool,
    decode: &dyn Fn(&AtomicBool) -> dupesift_core::Result<Vec<u8>>,
) -> dupesift_core::Result<Vec<u8>> {
    let combined = AtomicBool::new(false);
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(Ordering::Acquire) {
                {
                    let mut st = slot.state.lock().unwrap_or_else(PoisonError::into_inner);
                    if st.reap_cancelled_waiters() == 0 && !st.prewarm {
                        st.cancel.store(true, Ordering::Release);
                    }
                }
                if decode_cancel.load(Ordering::Acquire)
                    || decode_reg.is_some_and(|r| r.token().load(Ordering::Acquire))
                    || preempt.load(Ordering::Acquire)
                {
                    combined.store(true, Ordering::Release);
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        // Stop the poller even when `decode` unwinds: the scope joins it before propagating the
        // panic, and a poller still waiting for `done` would keep the scope (and the caller) forever.
        let _done = DoneOnDrop(&done);
        decode(&combined)
    })
}

/// Sets the flag when dropped, including during unwinding.
struct DoneOnDrop<'a>(&'a AtomicBool);

impl Drop for DoneOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[cfg(test)]
struct InflightGuard<'a> {
    provider: &'a ThumbnailProvider,
    token: Arc<AtomicBool>,
}

#[cfg(test)]
impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        self.provider.deregister_inflight(&self.token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thumbnail_rejects_a_source_already_changed_since_the_db_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.mp4");
        std::fs::write(&path, b"old").unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        let frame = ThumbnailFrame::for_request(None, 60_000)
            .with_source_revision(3, dupesift_core::metadata_mtime_nanos(&meta).unwrap());
        std::fs::write(&path, b"changed source").unwrap();
        let provider = ThumbnailProvider::new(dir.path().join("cache"), None)
            .with_test_decode_hook(|| Ok(vec![1, 2, 3]));
        let key = Blake3Hash::from_bytes([83; 32]);
        assert!(provider.data_uri(&path, &key, frame).is_none());
        assert!(
            provider
                .cache
                .load_if_cached(&frame.key(&key).to_hex(), 0)
                .unwrap()
                .is_none()
        );
    }
    /// 리더가 디코드 중 패닉해도 single-flight 슬롯을 정리해 같은 키의 다음 요청이 새로 만든다.
    /// 예전에는 패닉이 그대로 전파되고 슬롯이 Decoding에 남아 이후 요청이 영구 대기했다.
    #[test]
    fn thumbnail_leader_panic_releases_the_single_flight_slot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.mp4");
        std::fs::write(&path, b"source").unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hook_calls = Arc::clone(&calls);
        let provider = ThumbnailProvider::new(dir.path().join("cache"), None)
            .with_test_decode_hook(move || {
                assert!(
                    hook_calls.fetch_add(1, Ordering::Relaxed) > 0,
                    "synthetic decoder panic"
                );
                Ok(vec![1, 2, 3])
            });
        let key = Blake3Hash::from_bytes([84; 32]);
        let frame = ThumbnailFrame::for_request(None, 60_000);
        let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            provider.data_uri(&path, &key, frame)
        }));
        assert!(matches!(first, Ok(None)), "the panic must become a miss");
        assert!(
            provider
                .singleflight
                .entries
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty(),
            "the leader slot must be removed"
        );
        assert!(provider.data_uri(&path, &key, frame).is_some());
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn thumbnail_unknown_duration_never_selects_zero_as_a_fallback() {
        use dupesift_core::types::VideoDuration;
        let frame = ThumbnailFrame::for_request(None, 0);
        assert!(requested_timestamp(frame, None).is_err());
        assert!(requested_timestamp(frame, Some(VideoDuration::from_millis(0))).is_err());
        assert_eq!(
            requested_timestamp(frame, Some(VideoDuration::from_millis(6000))).unwrap(),
            600
        );
        assert_eq!(
            requested_timestamp(ThumbnailFrame::for_request(Some(0), 0), None).unwrap(),
            0
        );
    }

    #[test]
    fn thumbnail_probe_is_cancelled_by_waiter_stop_and_removed_root() {
        // Same lookup as the other FFmpeg unit tests: the pinned vendor bundle, then the override.
        let bins = crate::indexing::find_test_ffmpeg_binaries().expect("pinned FFmpeg is required");
        for mode in 0..3 {
            let dir = tempfile::tempdir().unwrap();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let url = format!(
                "http://127.0.0.1:{}/synthetic.ts",
                listener.local_addr().unwrap().port()
            );
            let (entered_tx, entered_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            let server = std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                loop {
                    if let Ok((stream, _)) = listener.accept() {
                        let _ = entered_tx.send(());
                        let _ = release_rx.recv_timeout(Duration::from_secs(5));
                        drop(stream);
                        break;
                    }
                    if std::time::Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            let throttle = Arc::new(crate::throttle::ThrottleControl::default());
            let provider = Arc::new(
                ThumbnailProvider::new(dir.path().join("cache"), Some(bins.clone()))
                    .with_throttle_control(Arc::clone(&throttle)),
            );
            let token = Arc::new(AtomicBool::new(false));
            let worker_provider = Arc::clone(&provider);
            let worker_token = Arc::clone(&token);
            let path = PathBuf::from(&url);
            let (finished_tx, finished_rx) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                let result = worker_provider.image_bytes_cancellable(
                    &path,
                    &Blake3Hash::from_bytes([82; 32]),
                    ThumbnailFrame::for_request(None, 0),
                    Some(worker_token),
                );
                let _ = finished_tx.send(result);
            });
            let entered = entered_rx.recv_timeout(Duration::from_secs(5)).is_ok();
            match mode {
                0 => {
                    token.store(true, Ordering::Release);
                    provider.notify_any_waiter_cancelled();
                }
                1 => provider.cancel_inflight(),
                _ => throttle.mark_roots_removed(&[dupesift_core::NormalizedPath::new(&url)]),
            }
            let result = finished_rx.recv_timeout(Duration::from_secs(2));
            let _ = release_tx.send(());
            server.join().unwrap();
            worker.join().unwrap();
            assert!(
                entered,
                "mode {mode}: ffprobe must actually enter the stalled probe"
            );
            assert!(
                matches!(result, Ok(None)),
                "mode {mode}: cancelled probe must stop before its peer releases data"
            );
        }
    }
    #[test]
    fn representative_thumbnail_preempts_evidence_without_exceeding_eco_cap() {
        let dir = tempfile::tempdir().unwrap();
        let throttle = Arc::new(crate::throttle::ThrottleControl::default());
        throttle.set_level(CpuThrottle::Eco);
        let calls = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let count = Arc::clone(&calls);
        let running = Arc::clone(&active);
        let max_running = Arc::clone(&peak);
        let provider = Arc::new(
            ThumbnailProvider::new(dir.path().join("cache"), None)
                .with_throttle_control(throttle)
                .with_test_cancellable_decode_hook(move |cancel| {
                    let current = running.fetch_add(1, Ordering::SeqCst) + 1;
                    max_running.fetch_max(current, Ordering::SeqCst);
                    let first = count.fetch_add(1, Ordering::SeqCst) == 0;
                    if first {
                        started_tx.send(()).unwrap();
                        let deadline = std::time::Instant::now() + Duration::from_secs(2);
                        while !cancel.load(Ordering::Acquire)
                            && std::time::Instant::now() < deadline
                        {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                    }
                    running.fetch_sub(1, Ordering::SeqCst);
                    if first {
                        Err(dupesift_core::Error::Cancelled)
                    } else {
                        Ok(vec![1, 2, 3])
                    }
                }),
        );
        let evidence = Arc::clone(&provider);
        let key = Blake3Hash::from_bytes([78; 32]);
        let worker = std::thread::spawn(move || {
            evidence.data_uri(
                Path::new("/synthetic/evidence.mp4"),
                &key,
                ThumbnailFrame::for_request(Some(30_000), 60_000),
            )
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let start = std::time::Instant::now();
        let representative = provider.data_uri(
            Path::new("/synthetic/representative.mp4"),
            &Blake3Hash::from_bytes([79; 32]),
            ThumbnailFrame::for_request(None, 60_000),
        );
        let elapsed = start.elapsed();
        assert!(
            worker.join().unwrap().is_some(),
            "a preempted evidence decode is re-queued and completes; preemption is never a failure"
        );
        assert!(representative.is_some());
        assert!(
            elapsed < Duration::from_millis(500),
            "representative waited {elapsed:?}"
        );
        assert_eq!(peak.load(Ordering::SeqCst), 1);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "evidence, representative, evidence retry"
        );
    }

    #[test]
    fn queued_evidence_without_a_permit_is_not_cancelled_by_representative_preemption() {
        let dir = tempfile::tempdir().unwrap();
        let throttle = Arc::new(crate::throttle::ThrottleControl::default());
        throttle.set_level(CpuThrottle::Eco);
        let calls = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        let count = Arc::clone(&calls);
        let provider = Arc::new(
            ThumbnailProvider::new(dir.path().join("cache"), None)
                .with_throttle_control(throttle)
                .with_test_cancellable_decode_hook(move |_| {
                    if count.fetch_add(1, Ordering::SeqCst) == 0 {
                        started_tx.send(()).unwrap();
                        release_rx.lock().unwrap().recv().unwrap();
                    }
                    Ok(vec![1, 2, 3])
                }),
        );
        // The first representative holds the only Eco permit.
        let first = Arc::clone(&provider);
        let holder = std::thread::spawn(move || {
            first.data_uri(
                Path::new("/synthetic/first.mp4"),
                &Blake3Hash::from_bytes([90; 32]),
                ThumbnailFrame::for_request(None, 60_000),
            )
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // Evidence queues behind it without a permit.
        let evidence_key = Blake3Hash::from_bytes([91; 32]);
        let evidence_frame = ThumbnailFrame::for_request(Some(30_000), 60_000);
        let queued = Arc::clone(&provider);
        let evidence = std::thread::spawn(move || {
            queued.data_uri(
                Path::new("/synthetic/evidence.mp4"),
                &evidence_key,
                evidence_frame,
            )
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let phase = provider
                .singleflight
                .entries
                .lock()
                .unwrap()
                .get(&evidence_frame.key(&evidence_key))
                .map(|slot| slot.state.lock().unwrap().phase);
            if phase == Some(SingleFlightPhase::Decoding) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "evidence never queued"
            );
            std::thread::yield_now();
        }
        // A second representative waits for the permit and runs the preemption check.
        let second = Arc::clone(&provider);
        let representative = std::thread::spawn(move || {
            second.data_uri(
                Path::new("/synthetic/second.mp4"),
                &Blake3Hash::from_bytes([92; 32]),
                ThumbnailFrame::for_request(None, 60_000),
            )
        });
        while provider
            .concurrency
            .representative_waiting
            .load(Ordering::Relaxed)
            == 0
        {
            assert!(
                std::time::Instant::now() < deadline,
                "representative never waited"
            );
            std::thread::yield_now();
        }
        // Holding the permit-state lock proves the waiting iteration (and its preemption) finished.
        drop(provider.concurrency.state.lock().unwrap());
        release_tx.send(()).unwrap();
        assert!(holder.join().unwrap().is_some());
        assert!(representative.join().unwrap().is_some());
        assert!(
            evidence.join().unwrap().is_some(),
            "queued evidence holding no permit must keep waiting, not fail"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }
    #[test]
    fn thumbnail_discards_decode_when_source_changes_before_cache_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.mp4");
        std::fs::write(&path, b"old").unwrap();
        let mutate = path.clone();
        let provider = ThumbnailProvider::new(dir.path().join("cache"), None)
            .with_test_decode_hook(move || {
                std::fs::write(&mutate, b"changed source").unwrap();
                Ok(vec![0xff, 0xd8, 0xff, 42])
            });
        let key = Blake3Hash::from_bytes([77; 32]);
        let frame = ThumbnailFrame::for_request(Some(3000), 90_000);
        assert!(provider.data_uri(&path, &key, frame).is_none());
        assert!(
            provider
                .cache
                .load_if_cached(&frame.key(&key).to_hex(), 3000)
                .unwrap()
                .is_none()
        );
    }
    const TEST_FRAME: ThumbnailFrame = ThumbnailFrame {
        timestamp_ms: 0,
        purpose: ThumbnailPurpose::Representative,
        source_revision: None,
    };

    #[test]
    fn thumbnail_key_prefers_content_then_quick_size_mtime_path() {
        let full = Blake3Hash::from_bytes([1; 32]);
        let quick = Blake3Hash::from_bytes([2; 32]);
        assert_eq!(
            thumbnail_key("/a.mp4", 10, 1, Some(&full), Some(&quick)),
            full
        );
        assert_eq!(
            thumbnail_key("/a.mp4", 10, 1, Some(&full), None),
            thumbnail_key("/b.mp4", 99, 7, Some(&full), None),
            "전체 해시가 같으면 경로·크기·시각과 무관하게 썸네일을 공유한다"
        );
        let by_quick = thumbnail_key("/a.mp4", 10, 1, None, Some(&quick));
        assert_ne!(by_quick, thumbnail_key("/a.mp4", 10, 2, None, Some(&quick)));
        let by_path = thumbnail_key("/a.mp4", 10, 1, None, None);
        assert_ne!(by_path, thumbnail_key("/b.mp4", 10, 1, None, None));
        assert_ne!(
            by_path,
            thumbnail_key("/a.mp4", 11, 1, None, None),
            "크기가 바뀌면 다른 썸네일"
        );
        assert_ne!(
            by_path,
            thumbnail_key("/a.mp4", 10, 2, None, None),
            "같은 크기라도 내용이 바뀌어 수정 시각이 바뀌면 다른 썸네일(해시 없는 동일만 모드)"
        );
    }

    #[test]
    fn thumbnail_revision_is_stable_short_and_hides_the_key() {
        let key = Blake3Hash::from_bytes([3; 32]);
        let revision = thumbnail_revision(&key, TEST_FRAME);
        assert_eq!(revision, thumbnail_revision(&key, TEST_FRAME));
        assert_eq!(
            revision,
            thumbnail_revision(&key, ThumbnailFrame::for_request(None, 60_000)),
            "a representative revision must not depend on whether duration has been probed"
        );
        assert_ne!(
            revision,
            thumbnail_revision(&key, ThumbnailFrame::for_request(Some(0), 0))
        );
        assert_eq!(revision.len(), 16);
        assert!(!key.to_hex().contains(&revision));
        assert_ne!(
            revision,
            thumbnail_revision(&Blake3Hash::from_bytes([4; 32]), TEST_FRAME)
        );
    }
    use std::sync::atomic::Ordering;

    #[test]
    fn cancel_inflight_fires_only_the_currently_registered_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let provider = ThumbnailProvider::new(dir.path().join("thumbs"), None);
        let guard_a = provider.register_inflight();
        let guard_b = provider.register_inflight();
        assert!(!guard_a.token.load(Ordering::Relaxed));
        assert!(!guard_b.token.load(Ordering::Relaxed));

        provider.cancel_inflight();
        assert!(
            guard_a.token.load(Ordering::Relaxed),
            "in-flight decode at the moment of stop must observe cancellation"
        );
        assert!(guard_b.token.load(Ordering::Relaxed));

        drop(guard_a);
        drop(guard_b);
        let guard_c = provider.register_inflight();
        assert!(
            !guard_c.token.load(Ordering::Relaxed),
            "a request registered after cancel_inflight must get a fresh, unfired token \
             — StopAll cancels the in-flight snapshot, not a persistent gate"
        );
    }

    #[test]
    fn dropped_guard_deregisters_so_a_later_cancel_does_not_touch_it() {
        let dir = tempfile::tempdir().unwrap();
        let provider = ThumbnailProvider::new(dir.path().join("thumbs"), None);
        let guard = provider.register_inflight();
        let token = Arc::clone(&guard.token);
        drop(guard);
        provider.cancel_inflight();
        assert!(
            !token.load(Ordering::Relaxed),
            "a completed request's token must be deregistered and untouched by later cancels"
        );
        assert!(
            provider.inflight.is_empty(),
            "deregistration must actually remove the entry, not just leave it inert"
        );
    }

    #[test]
    fn sw_thumb_decode_args_have_no_hwaccel() {
        let args =
            dupesift_parser::fallback::thumb_decode_args(0, std::path::Path::new("/x.mp4"), false);
        let rendered: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            !rendered.iter().any(|a| a == "-hwaccel"),
            "SW thumb decode args must not contain -hwaccel: {rendered:?}"
        );
    }

    #[test]
    fn thumb_decode_concurrency_default_tracks_the_resource_profile() {
        assert_eq!(thumb_decode_concurrency_from(CpuThrottle::Eco, 32), 1);
        assert_eq!(
            thumb_decode_concurrency_from(CpuThrottle::Balanced, 32),
            THUMB_BALANCED_CONCURRENCY_CEILING
        );
        assert_eq!(
            thumb_decode_concurrency_from(CpuThrottle::Full, 32),
            THUMB_FULL_CONCURRENCY_CEILING
        );
        assert_eq!(thumb_decode_concurrency_from(CpuThrottle::Balanced, 2), 1);
        assert_eq!(thumb_decode_concurrency_from(CpuThrottle::Full, 2), 2);
    }

    #[test]
    fn thumb_concurrency_caps_simultaneous_permits() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        let cap = 3usize;
        let sem = Arc::new(ThumbConcurrency::new());
        let observed_max = Arc::new(AtomicUsize::new(0));
        let in_flight = Arc::new(AtomicUsize::new(0));

        std::thread::scope(|s| {
            for _ in 0..8 {
                let sem = Arc::clone(&sem);
                let observed_max = Arc::clone(&observed_max);
                let in_flight = Arc::clone(&in_flight);
                s.spawn(move || {
                    let cancel = AtomicBool::new(false);
                    let _permit = sem
                        .acquire_cancellable(|| cap, &cancel)
                        .expect("uncancelled permit");
                    let current = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    let mut prev = observed_max.load(Ordering::Relaxed);
                    while current > prev {
                        match observed_max.compare_exchange(
                            prev,
                            current,
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        ) {
                            Ok(_) => break,
                            Err(actual) => prev = actual,
                        }
                    }
                    std::thread::sleep(Duration::from_millis(5));
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });

        let max = observed_max.load(Ordering::Relaxed);
        assert!(
            max <= cap,
            "observed {max} concurrent thumbnail-decode permits > cap {cap}"
        );
        assert!(max >= 1, "no permits were ever observed in flight");
    }

    #[test]
    fn cancelled_waiter_never_acquires_after_a_slot_opens() {
        use std::sync::mpsc;

        let sem = Arc::new(ThumbConcurrency::new());
        let blocker_cancel = AtomicBool::new(false);
        let blocker = sem
            .acquire_cancellable(|| 1, &blocker_cancel)
            .expect("first permit");
        let cancel = Arc::new(AtomicBool::new(false));
        let (started_tx, started_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();

        let waiter_sem = Arc::clone(&sem);
        let waiter_cancel = Arc::clone(&cancel);
        let waiter = std::thread::spawn(move || {
            started_tx.send(()).expect("signal waiter start");
            let acquired = waiter_sem
                .acquire_cancellable(|| 1, waiter_cancel.as_ref())
                .is_some();
            result_tx.send(acquired).expect("send acquire result");
        });

        started_rx.recv().expect("waiter started");
        cancel.store(true, Ordering::Relaxed);
        sem.wake_waiters();
        drop(blocker);

        assert!(
            !result_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("cancelled waiter must return promptly"),
            "a request cancelled while waiting must not consume a newly opened slot"
        );
        waiter.join().expect("waiter thread");
    }

    #[test]
    fn hw_thumb_decode_args_use_shared_hwaccel_args() {
        let args =
            dupesift_parser::fallback::thumb_decode_args(0, std::path::Path::new("/x.mp4"), true);
        let rendered: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let Some(expected) = dupesift_parser::fallback::hwaccel_input_args() else {
            assert!(
                !rendered.iter().any(|a| a == "-hwaccel"),
                "no hardware path, so no -hwaccel: {rendered:?}"
            );
            return;
        };
        let hw_pos = rendered
            .windows(expected.len())
            .position(|w| w == expected.as_slice())
            .expect("HW thumb args must carry the shared hwaccel args");
        let i_pos = rendered.iter().position(|a| a == "-i").expect("-i");
        assert!(hw_pos < i_pos, "-hwaccel must precede -i");
    }

    #[test]
    fn timestamp_and_purpose_have_independent_singleflights_and_cache_entries() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&calls);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        let provider = Arc::new(
            ThumbnailProvider::new(dir.path().to_owned(), None).with_test_decode_hook(move || {
                let n = count.fetch_add(1, Ordering::SeqCst);
                entered_tx.send(()).unwrap();
                release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
                Ok(vec![u8::try_from(n).unwrap()])
            }),
        );
        let key = Blake3Hash::from_bytes([45; 32]);
        let frames = [
            TEST_FRAME,
            ThumbnailFrame::for_request(Some(0), 0),
            ThumbnailFrame::for_request(Some(7000), 0),
        ];
        let handles: Vec<_> = frames
            .into_iter()
            .map(|frame| {
                let provider = Arc::clone(&provider);
                std::thread::spawn(move || {
                    provider.data_uri(Path::new("/synthetic/frames.mp4"), &key, frame)
                })
            })
            .collect();
        // Release each decode as it enters: the permit cap follows the core count (2 on a 4-core
        // CI runner), so the three flights need not run at once. A shared flight would decode
        // fewer than three times.
        let mut entered = 0;
        while entered < 3 && entered_rx.recv_timeout(Duration::from_secs(5)).is_ok() {
            entered += 1;
            release_tx.send(()).unwrap();
        }
        let results: Vec<_> = handles
            .into_iter()
            .map(|h| h.join().unwrap().unwrap())
            .collect();
        assert_eq!(
            entered, 3,
            "different frame identities must not share a flight"
        );
        for (frame, result) in frames.into_iter().zip(&results) {
            assert_eq!(
                provider
                    .data_uri(Path::new("/synthetic/frames.mp4"), &key, frame)
                    .as_ref(),
                Some(result)
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            results
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            3
        );
    }

    #[test]
    fn evidence_decode_failure_is_not_cached_and_can_retry() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&calls);
        let provider =
            ThumbnailProvider::new(dir.path().to_owned(), None).with_test_decode_hook(move || {
                if count.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err(dupesift_core::Error::Decode("synthetic timeout".to_owned()))
                } else {
                    Ok(vec![1, 2, 3])
                }
            });
        let key = Blake3Hash::from_bytes([46; 32]);
        let frame = ThumbnailFrame::for_request(Some(7000), 0);
        assert!(
            provider
                .data_uri(Path::new("/synthetic/retry.mp4"), &key, frame)
                .is_none()
        );
        assert!(
            provider
                .data_uri(Path::new("/synthetic/retry.mp4"), &key, frame)
                .is_some()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn duplicate_thumbnail_decode_is_shared() {
        let dir = tempfile::tempdir().unwrap();
        let decode_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));

        let calls_for_hook = Arc::clone(&decode_calls);
        let provider = Arc::new(
            ThumbnailProvider::new(dir.path().to_path_buf(), None).with_test_decode_hook(
                move || {
                    calls_for_hook.fetch_add(1, Ordering::SeqCst);
                    let _ = entered_tx.send(());
                    let _ = release_rx.lock().unwrap().recv();
                    Ok(vec![0xFF, 0xD8, 0xFF, 0xD9])
                },
            ),
        );

        let key = Blake3Hash::from_bytes([0x42; 32]);
        let cancel_a = Arc::new(AtomicBool::new(false));
        let cancel_b = Arc::new(AtomicBool::new(false));

        let p1 = Arc::clone(&provider);
        let c1 = Arc::clone(&cancel_a);
        let t1 = std::thread::spawn(move || {
            p1.image_bytes_cancellable(Path::new("same.mp4"), &key, TEST_FRAME, Some(c1))
        });

        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first request started decode");

        let p2 = Arc::clone(&provider);
        let c2 = Arc::clone(&cancel_b);
        let t2 = std::thread::spawn(move || {
            p2.image_bytes_cancellable(Path::new("same.mp4"), &key, TEST_FRAME, Some(c2))
        });

        // 두 번째 요청이 single-flight 대기에 합류할 시간을 준다.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while provider.singleflight_waiters(&TEST_FRAME.key(&key)) < 2 {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }

        // 한 대기자(c1)가 취소되어도 다른 대기자(c2)가 남아 있으므로 디코드가 취소되지 않아야 한다.
        cancel_a.store(true, Ordering::Release);
        provider.notify_waiter_cancelled(&TEST_FRAME.key(&key));

        release_tx.send(()).unwrap();
        let res1 = t1.join().unwrap();
        let res2 = t2.join().unwrap();

        assert!(res1.is_none(), "취소한 대기자는 None을 받는다");
        assert!(
            res2.is_some_and(|bytes| bytes.starts_with(&[0xFF, 0xD8])),
            "남은 대기자는 공유 디코드 결과를 받아야 한다"
        );
        assert_eq!(
            decode_calls.load(Ordering::SeqCst),
            1,
            "동시 캐시 미스는 single-flight로 1회만 디코드해야 한다"
        );
    }

    #[test]
    fn cancelled_waiter_releases_thumbnail_capacity() {
        let dir = tempfile::tempdir().unwrap();
        let decode_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));

        let throttle = Arc::new(crate::throttle::ThrottleControl::default());
        throttle.set_level(CpuThrottle::Eco); // worker_budget() == 1

        let calls_for_hook = Arc::clone(&decode_calls);
        let provider = Arc::new(
            ThumbnailProvider::new(dir.path().to_path_buf(), None)
                .with_throttle_control(throttle)
                .with_test_decode_hook(move || {
                    calls_for_hook.fetch_add(1, Ordering::SeqCst);
                    let _ = entered_tx.send(());
                    let _ = release_rx.lock().unwrap().recv();
                    Ok(vec![0xFF, 0xD8, 0xFF, 0xD9])
                }),
        );

        let key1 = Blake3Hash::from_bytes([1; 32]);
        let key2 = Blake3Hash::from_bytes([2; 32]);

        let p1 = Arc::clone(&provider);
        let t1 = std::thread::spawn(move || p1.data_uri(Path::new("one.mp4"), &key1, TEST_FRAME));
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first decode holds the single permit");

        // 두 번째 파일은 첫 번째 디코드가 permit을 잡고 있어 대기한다.
        let cancel2 = Arc::new(AtomicBool::new(false));
        let p2 = Arc::clone(&provider);
        let c2 = Arc::clone(&cancel2);
        let t2 = std::thread::spawn(move || {
            p2.image_bytes_cancellable(Path::new("two.mp4"), &key2, TEST_FRAME, Some(c2))
        });

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while provider.singleflight_waiters(&TEST_FRAME.key(&key2)) < 1 {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }

        // 유일한 대기자가 사라지면 대기 중 작업은 즉시 취소되어 슬롯이 열려도 디코드를 시작하지 않는다.
        cancel2.store(true, Ordering::Release);
        provider.notify_waiter_cancelled(&TEST_FRAME.key(&key2));
        let res2 = t2.join().unwrap();
        assert!(res2.is_none());

        release_tx.send(()).unwrap();
        let res1 = t1.join().unwrap();
        assert!(res1.is_some());
        assert_eq!(
            decode_calls.load(Ordering::SeqCst),
            1,
            "대기 중 취소된 요청은 슬롯이 열려도 디코드를 실행하지 않아야 한다"
        );
    }

    #[test]
    fn ui_request_takes_a_freed_permit_before_a_waiting_prewarm() {
        let dir = tempfile::tempdir().unwrap();
        let order = Arc::new(Mutex::new(Vec::<String>::new()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));

        let throttle = Arc::new(crate::throttle::ThrottleControl::default());
        throttle.set_level(CpuThrottle::Eco); // worker_budget() == 1

        let order_for_hook = Arc::clone(&order);
        let provider = Arc::new(
            ThumbnailProvider::new(dir.path().to_path_buf(), None)
                .with_throttle_control(throttle)
                .with_test_decode_hook(move || {
                    let name = std::thread::current().name().unwrap_or("").to_owned();
                    order_for_hook.lock().unwrap().push(name);
                    let _ = entered_tx.send(());
                    let _ = release_rx.lock().unwrap().recv();
                    Ok(vec![0xFF, 0xD8, 0xFF, 0xD9])
                }),
        );
        let spawn = |name: &str, f: Box<dyn FnOnce() -> Option<String> + Send>| {
            std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(f)
                .unwrap()
        };

        let p = Arc::clone(&provider);
        let holder = spawn(
            "ui-holder",
            Box::new(move || {
                p.data_uri(
                    Path::new("one.mp4"),
                    &Blake3Hash::from_bytes([1; 32]),
                    TEST_FRAME,
                )
            }),
        );
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let p = Arc::clone(&provider);
        let prewarm = spawn(
            "prewarm",
            Box::new(move || {
                p.prewarm_data_uri(
                    Path::new("two.mp4"),
                    &Blake3Hash::from_bytes([2; 32]),
                    TEST_FRAME,
                )
            }),
        );
        // Let prewarm reach the permit wait first.
        std::thread::sleep(Duration::from_millis(100));

        let p = Arc::clone(&provider);
        let ui = spawn(
            "ui",
            Box::new(move || {
                p.data_uri(
                    Path::new("three.mp4"),
                    &Blake3Hash::from_bytes([3; 32]),
                    TEST_FRAME,
                )
            }),
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while provider
            .concurrency
            .foreground_waiting
            .load(Ordering::Relaxed)
            < 1
        {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }

        for _ in 0..3 {
            release_tx.send(()).unwrap();
        }
        assert!(holder.join().unwrap().is_some());
        assert!(ui.join().unwrap().is_some());
        assert!(prewarm.join().unwrap().is_some());
        assert_eq!(*order.lock().unwrap(), ["ui-holder", "ui", "prewarm"]);
    }

    #[test]
    fn simultaneous_cold_requests_have_one_leader() {
        const THREADS: usize = 16;
        const ROUNDS: usize = 500;

        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_for_hook = Arc::clone(&calls);
        let provider = Arc::new(
            ThumbnailProvider::new(dir.path().to_path_buf(), None).with_test_decode_hook(
                move || {
                    calls_for_hook.fetch_add(1, Ordering::SeqCst);
                    Ok(vec![0xFF, 0xD8, 0xFF, 0xD9])
                },
            ),
        );
        let barrier = Arc::new(std::sync::Barrier::new(THREADS));

        std::thread::scope(|s| {
            for _ in 0..THREADS {
                let provider = Arc::clone(&provider);
                let barrier = Arc::clone(&barrier);
                s.spawn(move || {
                    for round in 0..ROUNDS {
                        let mut bytes = [0u8; 32];
                        bytes[..8].copy_from_slice(&(round as u64).to_le_bytes());
                        let key = Blake3Hash::from_bytes(bytes);
                        barrier.wait();
                        let res =
                            provider.data_uri(Path::new("/synthetic/race.mp4"), &key, TEST_FRAME);
                        assert!(res.is_some());
                    }
                });
            }
        });

        assert_eq!(
            calls.load(Ordering::SeqCst),
            ROUNDS,
            "키당 1개 리더만 디코드해야 한다"
        );
    }

    #[test]
    fn completed_flight_releases_cancel_token() {
        let dir = tempfile::tempdir().unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let provider = Arc::new(
            ThumbnailProvider::new(dir.path().to_path_buf(), None).with_test_decode_hook(
                move || {
                    entered_tx.send(()).unwrap();
                    release_rx.lock().unwrap().recv().unwrap();
                    Ok(vec![0xFF, 0xD8, 0xFF, 0xD9])
                },
            ),
        );
        let key = Blake3Hash::from_bytes([9; 32]);
        let p = Arc::clone(&provider);
        let handle = std::thread::spawn(move || {
            p.data_uri(Path::new("/synthetic/leak.mp4"), &key, TEST_FRAME)
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let weak = {
            let map = provider.singleflight.entries.lock().unwrap();
            let slot = map
                .get(&TEST_FRAME.key(&key))
                .expect("slot must exist while decoding");
            let state = slot.state.lock().unwrap();
            Arc::downgrade(&state.cancel)
        };

        release_tx.send(()).unwrap();
        assert!(handle.join().unwrap().is_some());
        assert!(provider.singleflight.entries.lock().unwrap().is_empty());
        assert!(provider.inflight.is_empty());
        drop(provider);
        assert!(
            weak.upgrade().is_none(),
            "완료된 single-flight의 cancel 토큰 Arc가 누출되지 않아야 한다"
        );
    }

    fn wait_until(timeout: Duration, cond: impl Fn() -> bool, msg: &str) {
        let deadline = std::time::Instant::now() + timeout;
        while !cond() {
            assert!(std::time::Instant::now() < deadline, "{msg}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn render_clip_and_pick_evidence_timestamps(
        bins: &FfmpegBinaries,
        dir: &Path,
    ) -> (PathBuf, [u64; 4]) {
        let clip = dupesift_synth::render_source(
            bins,
            dir,
            "batch_parity",
            "testsrc",
            8_000,
            320,
            180,
            24,
            24,
        )
        .expect("render synthetic clip");
        let meta = dupesift_parser::decode::probe_for_decode(
            bins,
            &clip,
            dupesift_parser::cancel::Cancel::default(),
        )
        .unwrap();
        let mut samples = Vec::new();
        dupesift_parser::decode::decode_sparse_budgets_streaming_preprobed_with_hwaccel(
            bins,
            &clip,
            &meta,
            crate::indexing::DEFAULT_FALLBACK_DECODE_BUDGET,
            &dupesift_parser::fallback::DecodeConcurrency::new(1),
            dupesift_parser::cancel::Cancel::default(),
            false,
            |frame| {
                samples.push(frame.timestamp_ms);
                Ok(())
            },
        )
        .unwrap();
        samples.sort_unstable();
        samples.dedup();
        let near_start = samples.iter().copied().find(|&ms| ms <= 2_000).unwrap();
        let deep: Vec<u64> = samples
            .iter()
            .copied()
            .filter(|&ms| ms > 2_000)
            .take(3)
            .collect();
        assert_eq!(deep.len(), 3, "need 3 canonical samples > 2s: {samples:?}");
        (clip, [near_start, deep[0], deep[1], deep[2]])
    }

    #[test]
    fn evidence_batch_matches_single_frame_jpegs_and_caches_individually() {
        let bins = crate::indexing::find_test_ffmpeg_binaries().expect("pinned FFmpeg is required");
        let dir = tempfile::tempdir().unwrap();
        let (clip, valid_ts) = render_clip_and_pick_evidence_timestamps(&bins, dir.path());

        let key = Blake3Hash::from_bytes([101; 32]);
        let single_provider = ThumbnailProvider::new(dir.path().join("single"), Some(bins.clone()));
        let expected: Vec<Vec<u8>> = valid_ts
            .iter()
            .map(|&ts| {
                single_provider
                    .image_bytes_cancellable(
                        &clip,
                        &key,
                        ThumbnailFrame::for_request(Some(ts), 0),
                        None,
                    )
                    .expect("single-frame evidence decode")
            })
            .collect();

        let throttle = Arc::new(crate::throttle::ThrottleControl::default());
        throttle.set_level(CpuThrottle::Eco);
        let batch_provider = Arc::new(
            ThumbnailProvider::new(dir.path().join("batch"), Some(bins))
                .with_throttle_control(throttle),
        );
        // Hold the sole Eco permit so all 5 evidence requests queue together before batch claiming.
        let hold_cancel = AtomicBool::new(false);
        let permit = batch_provider
            .concurrency
            .acquire_cancellable(|| 1, &hold_cancel)
            .expect("hold permit");

        let all_ts = [valid_ts[0], valid_ts[1], valid_ts[2], valid_ts[3], 999_000];
        let handles: Vec<_> = all_ts
            .into_iter()
            .map(|ts| {
                let p = Arc::clone(&batch_provider);
                let clip_path = clip.clone();
                std::thread::spawn(move || {
                    p.image_bytes_cancellable(
                        &clip_path,
                        &key,
                        ThumbnailFrame::for_request(Some(ts), 0),
                        None,
                    )
                })
            })
            .collect();

        wait_until(
            Duration::from_secs(5),
            || {
                batch_provider
                    .pending_evidence
                    .entries
                    .lock()
                    .unwrap()
                    .len()
                    == 5
            },
            "all 5 evidence requests must queue while permit is held",
        );
        drop(permit);

        let actual: Vec<Option<Vec<u8>>> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        for (idx, (&ts, exp)) in valid_ts.iter().zip(&expected).enumerate() {
            assert_eq!(
                actual[idx].as_ref(),
                Some(exp),
                "batched JPEG mismatch for ts={ts}"
            );
            let cached = batch_provider
                .cache
                .load_if_cached(
                    &ThumbnailFrame::for_request(Some(ts), 0).key(&key).to_hex(),
                    ts,
                )
                .unwrap();
            assert_eq!(cached.map(|c| c.bytes), Some(exp.clone()));
        }
        assert!(
            actual[4].is_none(),
            "out-of-range timestamp must return None"
        );
        assert!(
            batch_provider
                .singleflight
                .entries
                .lock()
                .unwrap()
                .is_empty()
        );
        assert!(
            batch_provider
                .pending_evidence
                .entries
                .lock()
                .unwrap()
                .is_empty()
        );
        assert!(batch_provider.inflight.is_empty());
    }

    #[test]
    fn evidence_batch_coalesces_matching_requests_and_isolates_revisions() {
        let dir = tempfile::tempdir().unwrap();
        let throttle = Arc::new(crate::throttle::ThrottleControl::default());
        throttle.set_level(CpuThrottle::Eco);
        let batch_sizes = Arc::new(Mutex::new(Vec::<usize>::new()));
        let sizes_for_hook = Arc::clone(&batch_sizes);
        let provider = Arc::new(
            ThumbnailProvider::new(dir.path().join("cache"), None)
                .with_throttle_control(throttle)
                .with_test_batch_decode_hook(move |frames, _| {
                    sizes_for_hook.lock().unwrap().push(frames.len());
                    Ok(frames
                        .iter()
                        .map(|f| Ok(f.timestamp_ms.to_le_bytes().to_vec()))
                        .collect())
                }),
        );
        let hold_cancel = AtomicBool::new(false);
        let permit = provider
            .concurrency
            .acquire_cancellable(|| 1, &hold_cancel)
            .expect("hold permit");

        let specs = [
            ("/synthetic/same.mp4", 10u8, 3_000u64, Some((100, 1))),
            ("/synthetic/same.mp4", 10u8, 6_000u64, Some((100, 1))),
            ("/synthetic/same.mp4", 10u8, 9_000u64, Some((100, 1))),
            ("/synthetic/same.mp4", 11u8, 12_000u64, Some((100, 2))),
            ("/synthetic/other.mp4", 12u8, 15_000u64, Some((100, 1))),
        ];
        let handles: Vec<_> = specs
            .into_iter()
            .map(|(path_str, key_byte, ts, rev)| {
                let p = Arc::clone(&provider);
                std::thread::spawn(move || {
                    let mut frame = ThumbnailFrame::for_request(Some(ts), 60_000);
                    frame.source_revision = rev;
                    p.image_bytes_cancellable(
                        Path::new(path_str),
                        &Blake3Hash::from_bytes([key_byte; 32]),
                        frame,
                        None,
                    )
                })
            })
            .collect();

        wait_until(
            Duration::from_secs(5),
            || provider.pending_evidence.entries.lock().unwrap().len() == 5,
            "all 5 requests must queue",
        );
        drop(permit);

        for (handle, (_, _, ts, _)) in handles.into_iter().zip(specs) {
            assert_eq!(handle.join().unwrap(), Some(ts.to_le_bytes().to_vec()));
        }
        let mut recorded = batch_sizes.lock().unwrap().clone();
        recorded.sort_unstable();
        assert_eq!(
            recorded,
            vec![1, 1, 3],
            "only matching (path, source_revision) requests must coalesce"
        );
    }

    #[test]
    fn representative_preempts_evidence_batch_and_requeues_all_members() {
        let dir = tempfile::tempdir().unwrap();
        let throttle = Arc::new(crate::throttle::ThrottleControl::default());
        throttle.set_level(CpuThrottle::Eco);
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let batch_calls = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let active_rep = Arc::clone(&active);
        let peak_rep = Arc::clone(&peak);
        let active_batch = Arc::clone(&active);
        let peak_batch = Arc::clone(&peak);
        let calls_batch = Arc::clone(&batch_calls);

        let provider = Arc::new(
            ThumbnailProvider::new(dir.path().join("cache"), None)
                .with_throttle_control(throttle)
                .with_test_cancellable_decode_hook(move |_| {
                    let cur = active_rep.fetch_add(1, Ordering::SeqCst) + 1;
                    peak_rep.fetch_max(cur, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(10));
                    active_rep.fetch_sub(1, Ordering::SeqCst);
                    Ok(vec![0xAA, 0xBB])
                })
                .with_test_batch_decode_hook(move |frames, cancel| {
                    let cur = active_batch.fetch_add(1, Ordering::SeqCst) + 1;
                    peak_batch.fetch_max(cur, Ordering::SeqCst);
                    let first = calls_batch.fetch_add(1, Ordering::SeqCst) == 0;
                    if first {
                        assert_eq!(frames.len(), 3);
                        entered_tx.send(()).unwrap();
                        let deadline = std::time::Instant::now() + Duration::from_secs(2);
                        while !cancel.load(Ordering::Acquire)
                            && std::time::Instant::now() < deadline
                        {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                    }
                    active_batch.fetch_sub(1, Ordering::SeqCst);
                    if first {
                        Err(dupesift_core::Error::Cancelled)
                    } else {
                        Ok(frames
                            .iter()
                            .map(|f| Ok(f.timestamp_ms.to_le_bytes().to_vec()))
                            .collect())
                    }
                }),
        );

        let hold_cancel = AtomicBool::new(false);
        let permit = provider
            .concurrency
            .acquire_cancellable(|| 1, &hold_cancel)
            .expect("hold permit");
        let key = Blake3Hash::from_bytes([102; 32]);
        let ts_list = [3_000u64, 6_000, 9_000];
        let workers: Vec<_> = ts_list
            .into_iter()
            .map(|ts| {
                let p = Arc::clone(&provider);
                std::thread::spawn(move || {
                    p.image_bytes_cancellable(
                        Path::new("/synthetic/preempt_batch.mp4"),
                        &key,
                        ThumbnailFrame::for_request(Some(ts), 60_000),
                        None,
                    )
                })
            })
            .collect();
        wait_until(
            Duration::from_secs(5),
            || provider.pending_evidence.entries.lock().unwrap().len() == 3,
            "all 3 evidence requests must queue",
        );
        drop(permit);

        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let start = std::time::Instant::now();
        let rep = provider.image_bytes_cancellable(
            Path::new("/synthetic/rep.mp4"),
            &Blake3Hash::from_bytes([103; 32]),
            ThumbnailFrame::for_request(None, 60_000),
            None,
        );
        let elapsed = start.elapsed();

        assert_eq!(rep, Some(vec![0xAA, 0xBB]));
        assert!(elapsed < Duration::from_millis(500), "waited {elapsed:?}");
        for (worker, ts) in workers.into_iter().zip(ts_list) {
            assert_eq!(worker.join().unwrap(), Some(ts.to_le_bytes().to_vec()));
        }
        assert_eq!(peak.load(Ordering::SeqCst), 1);
        assert_eq!(batch_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn partial_waiter_cancel_keeps_evidence_batch_alive() {
        let dir = tempfile::tempdir().unwrap();
        let throttle = Arc::new(crate::throttle::ThrottleControl::default());
        throttle.set_level(CpuThrottle::Eco);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let observed_cancel = Arc::new(AtomicBool::new(false));
        let observed_hook = Arc::clone(&observed_cancel);
        let release_hook = Arc::clone(&release_rx);

        let provider = Arc::new(
            ThumbnailProvider::new(dir.path().join("partial"), None)
                .with_throttle_control(throttle)
                .with_test_batch_decode_hook(move |frames, cancel| {
                    entered_tx.send(frames.len()).unwrap();
                    release_hook
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap();
                    observed_hook.store(cancel.load(Ordering::Acquire), Ordering::Release);
                    Ok(frames
                        .iter()
                        .map(|f| Ok(f.timestamp_ms.to_le_bytes().to_vec()))
                        .collect())
                }),
        );
        let hold_cancel = AtomicBool::new(false);
        let permit = provider
            .concurrency
            .acquire_cancellable(|| 1, &hold_cancel)
            .expect("hold permit");
        let key = Blake3Hash::from_bytes([104; 32]);
        let tokens = [
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        ];
        let ts_list = [3_000u64, 6_000, 9_000];
        let workers: Vec<_> = ts_list
            .into_iter()
            .zip(tokens.iter())
            .map(|(ts, tok)| {
                let p = Arc::clone(&provider);
                let c = Arc::clone(tok);
                std::thread::spawn(move || {
                    p.image_bytes_cancellable(
                        Path::new("/synthetic/partial_cancel.mp4"),
                        &key,
                        ThumbnailFrame::for_request(Some(ts), 60_000),
                        Some(c),
                    )
                })
            })
            .collect();
        wait_until(
            Duration::from_secs(5),
            || provider.pending_evidence.entries.lock().unwrap().len() == 3,
            "all 3 must queue",
        );
        drop(permit);
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 3);

        // Cancel only the middle waiter; batch must stay alive for the other two.
        tokens[1].store(true, Ordering::Release);
        provider.notify_any_waiter_cancelled();
        std::thread::sleep(Duration::from_millis(30));
        release_tx.send(()).unwrap();

        let results: Vec<_> = workers.into_iter().map(|h| h.join().unwrap()).collect();
        assert!(!observed_cancel.load(Ordering::Acquire));
        assert_eq!(results[0], Some(3_000u64.to_le_bytes().to_vec()));
        assert_eq!(results[1], None);
        assert_eq!(results[2], Some(9_000u64.to_le_bytes().to_vec()));
    }

    #[test]
    fn full_cancel_stop_all_and_removed_root_abort_evidence_batch() {
        let dir = tempfile::tempdir().unwrap();
        // Full cancellation modes: all waiters cancelled, StopAll, and folder removal.
        for mode in 0..3 {
            let throttle = Arc::new(crate::throttle::ThrottleControl::default());
            throttle.set_level(CpuThrottle::Eco);
            let (tx, rx) = std::sync::mpsc::channel();
            let p = Arc::new(
                ThumbnailProvider::new(dir.path().join(format!("full_{mode}")), None)
                    .with_throttle_control(Arc::clone(&throttle))
                    .with_test_batch_decode_hook(move |frames, cancel| {
                        tx.send(frames.len()).unwrap();
                        let deadline = std::time::Instant::now() + Duration::from_secs(3);
                        while !cancel.load(Ordering::Acquire)
                            && std::time::Instant::now() < deadline
                        {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        if cancel.load(Ordering::Acquire) {
                            Err(dupesift_core::Error::Cancelled)
                        } else {
                            Ok(frames.iter().map(|_| Ok(vec![1])).collect())
                        }
                    }),
            );
            let hold = p
                .concurrency
                .acquire_cancellable(|| 1, &AtomicBool::new(false))
                .expect("hold");
            let c1 = Arc::new(AtomicBool::new(false));
            let c2 = Arc::new(AtomicBool::new(false));
            let path = PathBuf::from(format!("/synthetic/full_{mode}.mp4"));
            let w1 = {
                let p = Arc::clone(&p);
                let c = Arc::clone(&c1);
                let path = path.clone();
                std::thread::spawn(move || {
                    p.image_bytes_cancellable(
                        &path,
                        &Blake3Hash::from_bytes([105; 32]),
                        ThumbnailFrame::for_request(Some(3_000), 60_000),
                        Some(c),
                    )
                })
            };
            let w2 = {
                let p = Arc::clone(&p);
                let c = Arc::clone(&c2);
                let path = path.clone();
                std::thread::spawn(move || {
                    p.image_bytes_cancellable(
                        &path,
                        &Blake3Hash::from_bytes([105; 32]),
                        ThumbnailFrame::for_request(Some(6_000), 60_000),
                        Some(c),
                    )
                })
            };
            wait_until(
                Duration::from_secs(5),
                || p.pending_evidence.entries.lock().unwrap().len() == 2,
                "both must queue",
            );
            drop(hold);
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), 2);
            match mode {
                0 => {
                    c1.store(true, Ordering::Release);
                    c2.store(true, Ordering::Release);
                    p.notify_any_waiter_cancelled();
                }
                1 => p.cancel_inflight(),
                _ => throttle.mark_roots_removed(&[dupesift_core::NormalizedPath::new(&path)]),
            }
            assert!(w1.join().unwrap().is_none(), "mode {mode}");
            assert!(w2.join().unwrap().is_none(), "mode {mode}");
            assert!(p.singleflight.entries.lock().unwrap().is_empty());
            assert!(p.pending_evidence.entries.lock().unwrap().is_empty());
            assert!(p.inflight.is_empty());
        }
    }

    #[test]
    fn evidence_batch_isolates_per_frame_errors_without_caching_failure() {
        let dir = tempfile::tempdir().unwrap();
        let throttle = Arc::new(crate::throttle::ThrottleControl::default());
        throttle.set_level(CpuThrottle::Eco);
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_hook = Arc::clone(&calls);
        let provider = Arc::new(
            ThumbnailProvider::new(dir.path().join("err_cache"), None)
                .with_throttle_control(throttle)
                .with_test_batch_decode_hook(move |frames, _| {
                    let first = calls_hook.fetch_add(1, Ordering::SeqCst) == 0;
                    Ok(frames
                        .iter()
                        .map(|f| {
                            if first && f.timestamp_ms == 6_000 {
                                Err(dupesift_core::Error::Decode("synthetic frame miss".into()))
                            } else {
                                Ok(f.timestamp_ms.to_le_bytes().to_vec())
                            }
                        })
                        .collect())
                }),
        );
        let hold = provider
            .concurrency
            .acquire_cancellable(|| 1, &AtomicBool::new(false))
            .expect("hold");
        let key = Blake3Hash::from_bytes([106; 32]);
        let ts_list = [3_000u64, 6_000, 9_000];
        let handles: Vec<_> = ts_list
            .into_iter()
            .map(|ts| {
                let p = Arc::clone(&provider);
                std::thread::spawn(move || {
                    p.image_bytes_cancellable(
                        Path::new("/synthetic/err_batch.mp4"),
                        &key,
                        ThumbnailFrame::for_request(Some(ts), 60_000),
                        None,
                    )
                })
            })
            .collect();
        wait_until(
            Duration::from_secs(5),
            || provider.pending_evidence.entries.lock().unwrap().len() == 3,
            "all 3 must queue",
        );
        drop(hold);
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(results[0], Some(3_000u64.to_le_bytes().to_vec()));
        assert_eq!(results[1], None);
        assert_eq!(results[2], Some(9_000u64.to_le_bytes().to_vec()));
        // Failed frame must not be cached and must succeed on retry.
        assert_eq!(
            provider.image_bytes_cancellable(
                Path::new("/synthetic/err_batch.mp4"),
                &key,
                ThumbnailFrame::for_request(Some(6_000), 60_000),
                None,
            ),
            Some(6_000u64.to_le_bytes().to_vec())
        );
    }

    #[test]
    fn evidence_batch_rejects_frames_when_source_changes_mid_decode() {
        let dir = tempfile::tempdir().unwrap();
        // Source modified mid-batch: no frame may be cached or returned.
        let src = dir.path().join("mutating.mp4");
        std::fs::write(&src, b"before").unwrap();
        let src_hook = src.clone();
        let throttle2 = Arc::new(crate::throttle::ThrottleControl::default());
        throttle2.set_level(CpuThrottle::Eco);
        let provider2 = Arc::new(
            ThumbnailProvider::new(dir.path().join("mut_cache"), None)
                .with_throttle_control(throttle2)
                .with_test_batch_decode_hook(move |frames, _| {
                    std::fs::write(&src_hook, b"after_longer").unwrap();
                    Ok(frames.iter().map(|_| Ok(vec![0xff, 0xd8, 0xff])).collect())
                }),
        );
        let hold2 = provider2
            .concurrency
            .acquire_cancellable(|| 1, &AtomicBool::new(false))
            .expect("hold2");
        let h1 = {
            let p = Arc::clone(&provider2);
            let s = src.clone();
            std::thread::spawn(move || {
                p.image_bytes_cancellable(
                    &s,
                    &Blake3Hash::from_bytes([107; 32]),
                    ThumbnailFrame::for_request(Some(3_000), 60_000),
                    None,
                )
            })
        };
        let h2 = {
            let p = Arc::clone(&provider2);
            let s = src.clone();
            std::thread::spawn(move || {
                p.image_bytes_cancellable(
                    &s,
                    &Blake3Hash::from_bytes([107; 32]),
                    ThumbnailFrame::for_request(Some(6_000), 60_000),
                    None,
                )
            })
        };
        wait_until(
            Duration::from_secs(5),
            || provider2.pending_evidence.entries.lock().unwrap().len() == 2,
            "both mutating requests must queue",
        );
        drop(hold2);
        assert!(h1.join().unwrap().is_none());
        assert!(h2.join().unwrap().is_none());
        for ts in [3_000u64, 6_000] {
            assert!(
                provider2
                    .cache
                    .load_if_cached(
                        &ThumbnailFrame::for_request(Some(ts), 60_000)
                            .key(&Blake3Hash::from_bytes([107; 32]))
                            .to_hex(),
                        ts
                    )
                    .unwrap()
                    .is_none()
            );
        }
    }
}
