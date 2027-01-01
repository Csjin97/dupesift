use dupesift_core::types::{Blake3Hash, FileId, NormalizedPath, Resolution, VideoDuration};
use dupesift_core::{Error, Result};
use dupesift_db::Database;
use dupesift_db::repo::{
    AnalysisStateRepo, DuplicateGroupsRepo, FilePreviewRecord, FileRecord, FilesRepo, Fingerprint,
    FingerprintSignals, FingerprintSignalsRepo, FingerprintsRepo, LearnedEmbedding,
    LearnedEmbeddingsRepo, NewFile, PartialMihRepo, PartialSkipMarker, PeerHashUpdate,
    RegroupQueueRepo, ReviewDecisionsRepo, SourceVersion, SystemMetadataRepo, Task, TaskQueueRepo,
    TrustLevel,
};
use dupesift_fingerprint::format::FORMAT_VERSION;
#[cfg(test)]
use dupesift_fingerprint::format::encode_tier1_with_crops;
#[cfg(test)]
use dupesift_fingerprint::format::encode_tier2;
use dupesift_fingerprint::{
    BorderTracker, DEFAULT_BAR_LIMIT, FrameHashes, GrayFrame, Region, Tier1Builder, Tier2Builder,
    Tier2Fingerprint, TimedFrame, hash_file_cancellable_observed, region_views,
};
use dupesift_matcher::cluster::{Cluster, build_clusters, summarize_clusters};
use dupesift_matcher::exact::rebuild_exact_groups_incremental;
use dupesift_matcher::near::{LshParams, rebuild_near_duplicate_groups_incremental};
use dupesift_matcher::partial::AnchorParams;
use dupesift_matcher::partial::durable::{
    BlobSource, PartialClipIndex, clear_partial_clip_state, rebuild_partial_clip_groups_durable,
};
use dupesift_matcher::ranking::assign_best_copies_for_changes_with_mode;
use dupesift_matcher::whole::{WholeFileParams, rebuild_whole_file_groups_incremental};
use dupesift_parser::fallback::{
    DecodeConcurrency, FfmpegBinaries, decode_sparse_strided_with_streaming,
    probe_fallback_cancellable,
};
use dupesift_parser::{
    Cancel, VideoMetadata, decode::probe_and_decode_sparse_budgets_streaming_planned_with_hwaccel,
    decode_sparse_budgets_streaming_preprobed_with_hwaccel, full_grid_len,
};

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};

use crate::TaskHandler;
use crate::redact::{redact_fs_path, redact_path};
use crate::thumbnails::ThumbnailProvider;
use crate::watcher::{ChangeKind, ChangeTask, enqueue_changes};

mod concurrency;
pub use concurrency::*;
mod partial_build;
use partial_build::{PartialBuildOutcome, PartialBuilder, build_partial_fingerprint};
mod prewarm;
use decode::retry_native_decode_on_content_failure;
#[cfg(test)]
use decode::{probe_decode_fingerprint_streaming_once, retry_via_pure_ffmpeg_fallback};
use prewarm::{PrewarmInFlightGuard, prewarm_fan_out, select_prewarm_targets};
mod decode;
mod nut;
mod persist;
mod prepare;
pub(crate) mod split_decode;
use decode::{
    LearnedDecodeOutput, encode_tier2_observed, probe_decode_fingerprint_streaming,
    probe_decode_fingerprint_streaming_full, probe_decode_fingerprint_with_learned,
};
#[cfg(test)]
use decode::{finish_streaming_artifacts, isolate_decode_panic, panic_message};
#[cfg(test)]
use prewarm::{order_members_for_prewarm, prewarm_fan_out_workers};

fn ensure_file_unchanged(
    path: &std::path::Path,
    original: &std::fs::Metadata,
    cancel: Cancel<'_>,
) -> Result<()> {
    if cancel.fired() {
        return Err(Error::Cancelled);
    }
    let current = std::fs::metadata(path).map_err(Error::Io)?;
    if current.len() != original.len() || mtime_nanos(&current) != mtime_nanos(original) {
        return Err(Error::Busy(dupesift_core::BusyKind::FileChanged));
    }
    Ok(())
}

/// 분석 직렬화 키: (파일 크기, 빠른 해시). 빠른 해시가 없으면 준비 시점에 크기가 유일했던 파일이다.
pub(crate) type FlightKey = (i64, Option<Blake3Hash>);

pub const DEFAULT_DECODE_BUDGET: usize = 10000;

pub const DEFAULT_FALLBACK_DECODE_BUDGET: usize = 10000;

pub const DENSIFY_PRIORITY: i32 = -100;

/// 분류를 켠 뒤 기본 지문이 없는 기존 파일의 재분석. 사용자가 켜서 생긴 전경 작업이라 새 파일과 같은
/// 우선순위로 병렬 배정하고, 진행률(`priority >= 0`)에 보이며, 끝나면 전경 완료로 전체 매칭이 돈다.
/// partial 우선순위(-200)에 두면 partial gate가 찬 동안 배정에서 빠지고 진행률도 partial로 잘못 센다.
pub const BASE_BACKFILL_PRIORITY: i32 = 0;
/// Learned-only extraction backfill for files already covered by base visual analysis.
/// Above `PARTIAL_PRIORITY` so a saturated partial gate does not suppress these base-decode tasks.
pub const LEARNED_BACKFILL_PRIORITY: i32 = PARTIAL_PRIORITY + 1;

pub const PARTIAL_PRIORITY: i32 = -200;

pub const PARTIAL_CADENCE: usize = 8;

const PARTIAL_HEADROOM_K: usize = 2;

pub(crate) const PARTIAL_GATE_BUSY_REASON: &str =
    "partial-clip decode gate at capacity (concurrent partials in flight)";

const DEFAULT_GATE_HOLD_WARN_MS: u64 = 60_000;

fn gate_hold_is_excessive(held_ms: u64, warn_ms: u64) -> bool {
    held_ms > warn_ms
}

use dupesift_core::elapsed_ms;

pub const PARTIAL_MAX_DURATION_MS: u64 = 4 * 60 * 60 * 1000;

/// 이전 버전 DB에 남아 있을 수 있는 코덱 미지원 건너뜀 표시. 지금은 찍지 않고, 남아 있는 표시는 무시하고 다시 만든다.
pub(crate) const PARTIAL_SKIP_REASON_UNSUPPORTED_CODEC: &str = "unsupported-codec";

pub(crate) const PARTIAL_SKIP_REASON_DECODE_FAILED: &str = "decode-failed";

pub(crate) const PARTIAL_SKIP_REASON_DURATION_CAP: &str = "duration-cap";

pub(crate) const PARTIAL_SKIP_REASON_UNPROBEABLE: &str = "unprobeable";

pub(crate) const PARTIAL_SKIP_REASON_NO_SCENES: &str = "no-scenes";

pub(crate) const PARTIAL_SKIP_REASON_EXACT_FULL_DUP: &str = "exact-full-dup";

pub(crate) const PARTIAL_SKIP_REASON_RETRY_EXHAUSTED: &str = "retry-exhausted";

/// 남아 있어도 건너뛰지 않고 부분 지문을 다시 시도하는 표시. 부분 클립 backfill도 같은 기준을 쓴다.
pub(crate) const PARTIAL_SKIP_REASONS_TO_RETRY: [&str; 2] = [
    PARTIAL_SKIP_REASON_EXACT_FULL_DUP,
    PARTIAL_SKIP_REASON_UNSUPPORTED_CODEC,
];

fn partial_failure_skip_reason(err: &dupesift_core::Error) -> Option<&'static str> {
    match err {
        dupesift_core::Error::Decode(msg)
            if !msg.contains(dupesift_parser::fallback::TIMEOUT_TOKEN) =>
        {
            Some(PARTIAL_SKIP_REASON_DECODE_FAILED)
        }
        _ => None,
    }
}

fn partial_failure_skip_reason_after_retry(
    err: &dupesift_core::Error,
    retried: bool,
) -> Option<&'static str> {
    partial_failure_skip_reason(err).or({
        if retried && matches!(err, dupesift_core::Error::Parse(_)) {
            Some(PARTIAL_SKIP_REASON_DECODE_FAILED)
        } else {
            None
        }
    })
}

pub(crate) const PARTIAL_RETRY_BUDGET: i32 = 2;

fn partial_retry_budget_reason(
    db: &Database,
    task_kind: &str,
    path: &NormalizedPath,
) -> Result<Option<&'static str>> {
    let payload = ChangeTask {
        path: path.clone(),
        change: ChangeKind::PartialFingerprint,
        size_bytes: 0,
    }
    .to_payload()?;
    let failed_count =
        TaskQueueRepo::new(db.conn()).count_failed_by_payload(task_kind, &payload)?;
    Ok(if failed_count >= i64::from(PARTIAL_RETRY_BUDGET) {
        Some(PARTIAL_SKIP_REASON_RETRY_EXHAUSTED)
    } else {
        None
    })
}

// Cancelled은 와일드카드와 결과가 같지만, "취소는 재시도 사유가 아니다"를
// 명시적으로 남겨두기 위해 별도 분기를 유지한다.
#[allow(clippy::match_same_arms)]
fn base_retry_reason(err: &dupesift_core::Error) -> Option<&'static str> {
    match err {
        dupesift_core::Error::Cancelled => None,
        dupesift_core::Error::Parse(msg)
            if !msg.contains(dupesift_parser::fallback::FALLBACK_ATTEMPTED_TOKEN) =>
        {
            Some("parse-error")
        }
        dupesift_core::Error::Unsupported(msg)
            if !msg.contains(dupesift_parser::fallback::TIMEOUT_TOKEN)
                && !msg.contains(dupesift_parser::fallback::FALLBACK_ATTEMPTED_TOKEN) =>
        {
            Some("unsupported-mid-stream")
        }
        dupesift_core::Error::Decode(msg)
            if !msg.contains(dupesift_parser::fallback::TIMEOUT_TOKEN)
                && !msg.contains(dupesift_parser::fallback::FALLBACK_ATTEMPTED_TOKEN) =>
        {
            Some("decode-error")
        }
        _ => None,
    }
}

fn retry_partial_via_pure_ffmpeg_fallback(
    bins: &FfmpegBinaries,
    path: &std::path::Path,
    budget: usize,
    conc: &DecodeConcurrency,
    cancel: Cancel<'_>,
) -> Result<PartialBuildOutcome> {
    let meta = probe_fallback_cancellable(bins, path, cancel)?;
    let dur = meta
        .duration
        .map_or(0, dupesift_core::VideoDuration::as_millis);
    if dur == 0 || meta.resolution.is_empty() {
        return Ok(PartialBuildOutcome::Skipped(
            PARTIAL_SKIP_REASON_UNPROBEABLE,
        ));
    }
    let mut builder = PartialBuilder::default();
    decode_sparse_strided_with_streaming(
        bins,
        path,
        dur,
        meta.resolution.width,
        meta.resolution.height,
        budget,
        &meta.codec,
        meta.fps_x1000,
        meta.has_b_frames,
        meta.decode_surface(),
        conc,
        cancel,
        crate::thumbnails::hwaccel_enabled(),
        |frame| {
            if cancel.fired() {
                return Err(dupesift_core::Error::Cancelled);
            }
            builder.push(frame.timestamp_ms, frame.width, frame.height, &frame.pixels);
            Ok(())
        },
    )?;
    Ok(builder.finish()?.map_or(
        PartialBuildOutcome::Skipped(PARTIAL_SKIP_REASON_NO_SCENES),
        PartialBuildOutcome::Built,
    ))
}

const BUSY_OR_LOCKED_DISPLAY: &str = "resource busy or locked";

const DB_LOCKED_TOKEN: &str = "is locked";

pub(crate) const QUARANTINE_ATTEMPT_THRESHOLD: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReindexFailureClass {
    TransientSuppressed,
    PermanentSurface,
}

fn reindex_failure_is_transient(last_error: &str) -> bool {
    last_error.contains(dupesift_parser::fallback::TIMEOUT_TOKEN)
        || last_error.contains(BASE_DECODE_GATE_BUSY_REASON)
        || last_error.contains(SEQ_READ_GATE_BUSY_REASON)
        || last_error.contains(PARTIAL_GATE_BUSY_REASON)
        || last_error.contains(BUSY_OR_LOCKED_DISPLAY)
        || last_error.contains(DB_LOCKED_TOKEN)
}

pub(crate) fn classify_reindex_failure(last_error: &str, attempts: i32) -> ReindexFailureClass {
    if reindex_failure_is_transient(last_error) {
        return ReindexFailureClass::TransientSuppressed;
    }
    if attempts >= QUARANTINE_ATTEMPT_THRESHOLD {
        ReindexFailureClass::PermanentSurface
    } else {
        ReindexFailureClass::TransientSuppressed
    }
}

pub(crate) struct PreparedIndex {
    backfill: Option<FileId>,
    pub(crate) path: NormalizedPath,
    /// 같은 크기 파일이 없으면 `None`이다(해시용 읽기를 하지 않는다).
    pub(crate) content_hash: Option<Blake3Hash>,
    quick_hash: Option<Blake3Hash>,
    meta: std::fs::Metadata,
    force: bool,
    hash_ms: u64,
    storage_key: crate::storage::StorageKey,
    volume_read: Option<BaseGateOwnedGuard>,
}

impl PreparedIndex {
    /// 분석 직렬화 키(파일 크기, 준비 단계의 빠른 해시).
    pub(crate) fn flight_key(&self) -> FlightKey {
        (
            i64::try_from(self.meta.len()).unwrap_or(i64::MAX),
            self.quick_hash,
        )
    }
}

pub(crate) enum LearnedIndexOutcome {
    Retry,
    Done {
        model_id: String,
        sample_count: u32,
        dims: u32,
        scale: f32,
        blob: Vec<u8>,
        reused: u32,
        phashes: Vec<u64>,
    },
    Failed {
        model_id: String,
        error: String,
    },
}

pub(crate) struct AnalyzedIndex {
    backfill: Option<FileId>,
    requirements: crate::AnalysisRequirements,
    path: NormalizedPath,
    meta: std::fs::Metadata,
    content_hash: Option<Blake3Hash>,
    quick_hash: Option<Blake3Hash>,
    visual: Option<VisualAnalysis>,
    captured_thumb: Option<CapturedThumbFrame>,
    audio_fingerprint: Option<Vec<u8>>,
    learned: Option<LearnedIndexOutcome>,
    _flight: InFlightGuard,
}

struct VisualAnalysis {
    metadata: VideoMetadata,
    artifacts: FingerprintArtifacts,
}

pub struct IndexingWorker {
    analysis_requirements: crate::AnalysisRequirements,
    db: Database,
    bins: FfmpegBinaries,
    budget: usize,
    fallback_budget: usize,
    task_kind: String,
    now: fn() -> i64,
    single_flight: Arc<SingleFlight>,
    decode_conc: Arc<DecodeConcurrency>,
    partial_clips_enabled: bool,
    partial_gate: Arc<PartialDecodeGate>,
    base_decode_gate: Arc<BaseDecodeGate>,
    seq_read_gate: Arc<BaseDecodeGate>,
    volume_read_gates: Arc<VolumeReadGates>,
    cancel_source: Option<Arc<crate::throttle::ThrottleControl>>,
    /// 반영이 끝난 파일의 썸네일을 저장할 곳. 핸들러가 정하고 파이프라인 작업자에게도 넘긴다.
    index_thumbnails: Option<Arc<ThumbnailProvider>>,
    /// 통합 파이프라인의 학습 추론 풀(프레임 큐 한도·ONNX 세션 공유).
    learned_pool: Arc<crate::precise::infer_pool::LearnedInferencePool>,
}

impl IndexingWorker {
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: Database,
        bins: FfmpegBinaries,
        budget: usize,
        fallback_budget: usize,
        task_kind: String,
        now: fn() -> i64,
        single_flight: Arc<SingleFlight>,
    ) -> Self {
        crate::ffmpeg_power::register();
        Self {
            db,
            bins,
            budget,
            fallback_budget,
            task_kind,
            now,
            single_flight,
            analysis_requirements: crate::AnalysisRequirements::default(),
            decode_conc: Arc::new(DecodeConcurrency::serial()),
            partial_clips_enabled: false,
            partial_gate: Arc::new(PartialDecodeGate::new(1)),
            base_decode_gate: Arc::new(BaseDecodeGate::new(BASE_DECODE_CONCURRENCY)),
            seq_read_gate: Arc::new(BaseDecodeGate::new(seq_read_gate_capacity())),
            volume_read_gates: Arc::new(VolumeReadGates::new(seq_read_gate_capacity())),
            cancel_source: None,
            index_thumbnails: None,
            learned_pool: Arc::new(crate::precise::infer_pool::LearnedInferencePool::default()),
        }
    }

    pub(crate) fn set_learned_pool(
        &mut self,
        pool: Arc<crate::precise::infer_pool::LearnedInferencePool>,
    ) {
        self.learned_pool = pool;
    }

    pub(crate) fn set_analysis_requirements(&mut self, requirements: crate::AnalysisRequirements) {
        self.analysis_requirements = requirements;
        self.partial_clips_enabled = requirements.partial;
    }

    pub(crate) fn set_index_thumbnails(&mut self, provider: Option<Arc<ThumbnailProvider>>) {
        self.index_thumbnails = provider;
    }

    pub fn set_decode_concurrency(&mut self, c: Arc<DecodeConcurrency>) {
        self.decode_conc = c;
    }

    pub(crate) fn set_partial_clips_enabled(&mut self, enabled: bool) {
        self.partial_clips_enabled = enabled;
        self.analysis_requirements.partial = enabled;
    }

    pub(crate) fn set_partial_gate(&mut self, gate: Arc<PartialDecodeGate>) {
        self.partial_gate = gate;
    }

    pub(crate) fn set_cancel_source(&mut self, source: Arc<crate::throttle::ThrottleControl>) {
        self.cancel_source = Some(source);
    }

    pub(crate) fn set_base_decode_gate(&mut self, gate: Arc<BaseDecodeGate>) {
        self.base_decode_gate = gate;
    }

    pub(crate) fn set_seq_read_gate(&mut self, gate: Arc<BaseDecodeGate>) {
        self.seq_read_gate = gate;
    }

    pub(crate) fn set_volume_read_gates(&mut self, gates: Arc<VolumeReadGates>) {
        self.volume_read_gates = gates;
    }

    pub(crate) fn apply_config(&mut self, config: &crate::ParallelWorkerConfig) {
        self.budget = config.budget;
        self.fallback_budget = config.fallback_budget;
        self.partial_clips_enabled = config.partial_clips_enabled;
        self.analysis_requirements = config.analysis_requirements;
        self.task_kind.clone_from(&config.task_kind);
    }

    pub(crate) fn decode_ready(&self) -> bool {
        !self.analysis_requirements.visual() || self.base_decode_gate.has_capacity()
    }

    pub(crate) fn can_start_task(&self, task: &Task) -> bool {
        let Some(change) = task
            .payload
            .as_deref()
            .and_then(|payload| ChangeTask::from_payload(payload).ok())
        else {
            // 잘못된 payload도 기존 실패 처리 경로가 회수해야 한다.
            return true;
        };
        if !matches!(change.change, ChangeKind::Upsert | ChangeKind::ForceUpsert)
            || self
                .cancel_source
                .as_ref()
                .is_some_and(|control| control.is_path_removed(&change.path))
        {
            return true;
        }
        if !self.seq_read_gate.has_capacity() {
            return false;
        }
        let (key, gate) = self
            .volume_read_gates
            .gate_for(&change.path.to_native_path());
        // 예약은 아니므로 실행 직전의 try_acquire도 그대로 유지한다.
        if gate.has_capacity() {
            true
        } else {
            // 작업을 재등록하지 않았으므로 backoff 시간 없이 대기 수요만 기록한다.
            self.volume_read_gates.record_denial(&key, 0);
            false
        }
    }

    pub fn handle_change(&mut self, change: &ChangeTask, task_id: i64) -> Result<()> {
        let _file_span =
            tracing::info_span!("index_file", file = %redact_path(change.path.as_str())).entered();
        let result = match change.change {
            ChangeKind::Upsert => self.index_file(&change.path, false, task_id),
            ChangeKind::ForceUpsert => self.index_file(&change.path, true, task_id),
            ChangeKind::Remove => self.purge_file(&change.path),
            ChangeKind::Densify => self.densify_file(&change.path),
            ChangeKind::PartialFingerprint => self.partial_fingerprint_file(&change.path),
        };
        if let Err(err) = &result {
            if matches!(err, Error::Busy(_)) {
                tracing::debug!(
                    path = %redact_path(change.path.as_str()),
                    error = %err,
                    "indexing deferred: file is busy; will retry on backoff",
                );
            } else if matches!(err, Error::Cancelled) {
                tracing::debug!(
                    path = %redact_path(change.path.as_str()),
                    change = ?change.change,
                    "indexing paused; in-flight decode cancelled — task requeued",
                );
            } else {
                tracing::warn!(
                    path = %redact_path(change.path.as_str()),
                    change = ?change.change,
                    error = %err,
                    "indexing failed for file; recorded for later inspection",
                );
            }
        }
        result
    }

    fn index_file(&mut self, path: &NormalizedPath, force: bool, task_id: i64) -> Result<()> {
        if let Some(prepared) = self.prepare_index(path, force)?
            && let Some(analyzed) = self.analyze_index(prepared, task_id)?
        {
            self.persist_index(analyzed, task_id)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn analyze_index(
        &mut self,
        prepared: PreparedIndex,
        task_id: i64,
    ) -> Result<Option<AnalyzedIndex>> {
        if AnalysisStateRepo::new(self.db.conn()).generation()?
            != self.analysis_requirements.generation
        {
            return Err(Error::Cancelled);
        }
        let PreparedIndex {
            backfill,
            path,
            content_hash,
            quick_hash,
            meta,
            force,
            hash_ms,
            storage_key,
            volume_read,
        } = prepared;
        let path = &path;
        let native = path.to_native_path();
        let fs_path = native.as_path();
        let size_bytes = i64::try_from(meta.len()).unwrap_or(i64::MAX);
        let mtime_ns = mtime_nanos(&meta);
        let cancel_src = self.cancel_source.clone();
        let registration = cancel_src.as_deref().map(|ctrl| ctrl.register_decode(path));
        let cancel = crate::throttle::decode_cancel(cancel_src.as_deref(), registration.as_ref());
        let single_flight = Arc::clone(&self.single_flight);
        let flight_guard = single_flight
            .begin((size_bytes, quick_hash), || cancel.fired())
            .ok_or(Error::Cancelled)?;
        // 해시 계산 또는 같은 크기 작업 대기 중 바뀐 파일은 지문을 재사용하지 않는다.
        ensure_file_unchanged(fs_path, &meta, cancel)?;
        // flight는 빠른 해시가 같거나 없는 같은 크기 파일을 직렬화한다. 동시에 도는 같은 크기 파일은
        // 빠른 해시가 달라 이 파일과 EXACT일 수 없으므로, 여기서 본 peer 목록만으로 짝을 맞추면 된다.
        let mut content_hash = content_hash;
        let mut quick_hash = quick_hash;
        let peer_hashes = self.resolve_size_peers(
            path,
            fs_path,
            &meta,
            &mut content_hash,
            &mut quick_hash,
            cancel,
            volume_read.as_ref().map(|_| &storage_key),
        )?;

        let commit = single_flight
            .commit
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // peer 해시는 peer 파일에 대한 사실이라 이 파일의 분석 성패와 무관하다. 쌍둥이 조회가
        // 방금 해시를 얻은 peer를 찾도록 조회 전에 반영한다.
        if !peer_hashes.is_empty() {
            let now = (self.now)();
            self.db
                .transaction(|conn| apply_peer_hashes(conn, &peer_hashes, now))?;
        }
        if !self.analysis_requirements.visual() {
            ensure_file_unchanged(fs_path, &meta, cancel)?;
            if single_flight.shutdown_requested() {
                return Err(Error::Cancelled);
            }
            return Ok(Some(AnalyzedIndex {
                backfill: None,
                requirements: self.analysis_requirements,
                path: path.clone(),
                meta,
                content_hash,
                quick_hash,
                visual: None,
                captured_thumb: None,
                audio_fingerprint: None,
                learned: None,
                _flight: flight_guard,
            }));
        }
        let learned_enabled = self
            .cancel_source
            .as_ref()
            .is_some_and(|ctrl| ctrl.precise_scan_enabled() && !ctrl.is_precise_paused());
        // Select a complete donor before LIMIT 1. A failed lower-id twin may
        // have only a partial fingerprint and must not hide a completed copy.
        let twin_model = self
            .cancel_source
            .as_ref()
            .filter(|_| learned_enabled && content_hash.is_some() && !force)
            .map(|ctrl| ctrl.precise_model_id());
        let find_twin = |hash: &Blake3Hash| {
            let files = FilesRepo::new(self.db.conn());
            let lookup =
                |model| files.find_twin_by_hash(hash, path, u32::from(FORMAT_VERSION), model);
            // Copying a completed embedding needs no live inference session.
            match lookup(twin_model.as_deref())? {
                None if twin_model.is_some() && self.learned_pool.is_unavailable() => lookup(None),
                twin => Ok(twin),
            }
        };
        if !force
            && let Some(hash) = content_hash
            && let Some(twin) = find_twin(&hash)?
            && let Some(twin_fp) = FingerprintsRepo::new(self.db.conn()).get(twin.id)?
        {
            ensure_file_unchanged(fs_path, &meta, cancel)?;
            if !TaskQueueRepo::new(self.db.conn()).exists(task_id)? {
                return Err(Error::Cancelled);
            }
            return self
                .index_as_twin_copy(
                    path,
                    &twin,
                    &twin_fp,
                    (size_bytes, mtime_ns),
                    (hash, quick_hash),
                    twin_model.as_deref(),
                )
                .map(|()| None);
        }

        let reusable = if let Some(id) = backfill.filter(|_| learned_enabled) {
            self.reusable_base(id, path, size_bytes, mtime_ns, quick_hash, content_hash)?
        } else {
            None
        };
        drop(commit);
        let base_gate_arc = Arc::clone(&self.base_decode_gate);
        let gate_wait_start = std::time::Instant::now();
        // HDD를 한 줄로 디코드할 때(동시 디코드 슬롯 2 미만)는 장치 permit을 이 파일의 디코드가 끝날 때까지 유지한다.
        // 디코드 슬롯만 기다려 전체 해시와 컨테이너 파싱을 재등록마다 반복하지 않는다.
        let base_gate = base_gate_arc
            .acquire_cancellable(|| cancel.fired() || single_flight.shutdown_requested())
            .ok_or(Error::Cancelled)?;
        let base_gate_wait_ms = elapsed_ms(gate_wait_start);
        // 슬롯을 기다리는 동안 교체된 파일에 이전 해시·파싱 결과를 적용하지 않는다.
        ensure_file_unchanged(fs_path, &meta, cancel)?;
        tracing::trace!(stage = "index", "base-index fingerprint: decoding");
        let decode_start = std::time::Instant::now();
        dupesift_parser::fallback::record_decode_attempt();
        let decode_result = if learned_enabled {
            let audio_temp_parent = self
                .db
                .path()
                .and_then(|p| p.parent())
                .filter(|dir| !dir.as_os_str().is_empty());
            if let Some((file, need_audio)) = reusable
                && let Some((learned, audio_fingerprint)) = decode::try_precise_backfill(
                    &self.bins,
                    fs_path,
                    &file,
                    &self.decode_conc,
                    cancel,
                    &self.learned_pool,
                    self.cancel_source.as_ref(),
                    audio_temp_parent.filter(|_| need_audio),
                )?
            {
                drop(base_gate);
                self.volume_read_gates
                    .record_decode(&storage_key, elapsed_ms(decode_start), false);
                ensure_file_unchanged(fs_path, &meta, cancel)?;
                tracing::info!(target: "dupesift_profile", decode_ms = elapsed_ms(decode_start), "RGB-only precise backfill");
                return Ok(Some(AnalyzedIndex {
                    backfill: Some(file.id),
                    requirements: self.analysis_requirements,
                    path: path.clone(),
                    meta,
                    content_hash: file.content_hash,
                    quick_hash,
                    visual: None,
                    captured_thumb: None,
                    audio_fingerprint,
                    learned: Some(learned),
                    _flight: flight_guard,
                }));
            }
            probe_decode_fingerprint_with_learned(
                &self.bins,
                fs_path,
                self.fallback_budget,
                &self.decode_conc,
                cancel,
                self.partial_clips_enabled,
                &self.learned_pool,
                self.cancel_source.as_ref(),
                audio_temp_parent,
            )
        } else {
            probe_decode_fingerprint_streaming_full(
                &self.bins,
                fs_path,
                self.fallback_budget,
                &self.decode_conc,
                cancel,
                self.partial_clips_enabled,
            )
            .map(|(metadata, frame_count, artifacts, captured_thumb)| {
                LearnedDecodeOutput {
                    metadata,
                    frame_count,
                    artifacts,
                    captured_thumb,
                    learned: None,
                    audio_fingerprint: None,
                }
            })
        };
        let decode_ms = elapsed_ms(decode_start);
        drop(base_gate);
        let LearnedDecodeOutput {
            metadata,
            frame_count: decoded_frames,
            artifacts,
            captured_thumb,
            learned,
            audio_fingerprint,
        } = match decode_result {
            Ok(result) => {
                self.volume_read_gates
                    .record_decode(&storage_key, decode_ms, false);
                result
            }
            Err(error) => {
                if !matches!(error, Error::Cancelled) {
                    self.volume_read_gates
                        .record_decode(&storage_key, decode_ms, true);
                }
                return Err(error);
            }
        };
        tracing::debug!(
            stage = "index",
            codec = ?metadata.codec,
            container = %metadata.container.short_name(),
            width = metadata.resolution.width,
            height = metadata.resolution.height,
            decoded_frames,
            hash_ms,
            base_gate_wait_ms,
            decode_ms,
            learned_active = learned.is_some(),
            "file decoded and fingerprinted",
        );
        if tracing::enabled!(target: "dupesift_profile", tracing::Level::INFO) {
            tracing::info!(
                target: "dupesift_profile",
                codec = ?metadata.codec,
                size_bytes = meta.len(),
                width = metadata.resolution.width,
                height = metadata.resolution.height,
                decoded_frames,
                hash_ms,
                base_gate_wait_ms,
                decode_ms,
                learned_active = learned.is_some(),
                has_audio = audio_fingerprint.is_some(),
                "file index stage profile",
            );
        }

        ensure_file_unchanged(fs_path, &meta, cancel)?;
        Ok(Some(AnalyzedIndex {
            backfill: None,
            requirements: self.analysis_requirements,
            path: path.clone(),
            meta,
            content_hash,
            quick_hash,
            visual: Some(VisualAnalysis {
                metadata,
                artifacts,
            }),
            captured_thumb,
            audio_fingerprint,
            learned,
            _flight: flight_guard,
        }))
    }

    fn reusable_base(
        &self,
        id: FileId,
        path: &NormalizedPath,
        size: i64,
        mtime: i64,
        quick: Option<Blake3Hash>,
        full: Option<Blake3Hash>,
    ) -> Result<Option<(FileRecord, bool)>> {
        let conn = self.db.conn();
        let Some(file) = FilesRepo::new(conn).find_by_path(path)? else {
            return Ok(None);
        };
        if file.id != id
            || file.deleted_at.is_some()
            || file.size_bytes != size
            || file.mtime_ns != mtime
            || file.quick_hash != quick
            || full.is_some_and(|hash| file.content_hash != Some(hash))
            || file.laplacian_variance.is_none()
            || file.dct_energy.is_none()
            || !AnalysisStateRepo::new(conn).has_current_evidence(id)?
        {
            return Ok(None);
        }
        let repo = FingerprintsRepo::new(conn);
        let Some(fp) = repo.get(id)? else {
            return Ok(None);
        };
        if fp.format_version != u32::from(FORMAT_VERSION)
            || dupesift_fingerprint::format::decode_tier1(&fp.tier1_global).is_err()
            || fp
                .tier2_temporal
                .as_deref()
                .is_none_or(|blob| dupesift_fingerprint::format::decode_tier2(blob).is_err())
            || (self.partial_clips_enabled
                && repo.get_active_partial(id)?.as_deref().is_none_or(|blob| {
                    dupesift_fingerprint::format::decode_tier2(blob).is_err()
                        || dupesift_fingerprint::format::decode_motion(blob).is_err()
                }))
        {
            return Ok(None);
        }
        let Some(signals) = FingerprintSignalsRepo::new(conn).get(id)? else {
            return Ok(None);
        };
        Ok(Some((file, signals.audio_fingerprint.is_none())))
    }

    fn enqueue_partial_if_missing(&mut self, path: &NormalizedPath, file_id: FileId) -> Result<()> {
        if !self.partial_clips_enabled {
            return Ok(());
        }
        if FingerprintsRepo::new(self.db.conn()).has_active_partial(file_id)? {
            return Ok(());
        }
        enqueue_changes(
            &mut self.db,
            &[ChangeTask {
                path: path.clone(),
                change: ChangeKind::PartialFingerprint,
                size_bytes: 0,
            }],
            &self.task_kind,
            PARTIAL_PRIORITY,
            (self.now)(),
        )?;
        Ok(())
    }

    fn ensure_derived_current(&self, path: &NormalizedPath, original: &FileRecord) -> Result<()> {
        if AnalysisStateRepo::new(self.db.conn()).generation()?
            != self.analysis_requirements.generation
        {
            return Err(Error::Cancelled);
        }
        if self
            .cancel_source
            .as_ref()
            .is_some_and(|control| !control.indexing_enabled() || control.is_path_removed(path))
        {
            return Err(Error::Cancelled);
        }
        let meta = std::fs::metadata(path.to_native_path()).map_err(Error::Io)?;
        let current = FilesRepo::new(self.db.conn()).find_by_path(path)?;
        if i64::try_from(meta.len()).unwrap_or(i64::MAX) != original.size_bytes
            || mtime_nanos(&meta) != original.mtime_ns
            || current.is_none_or(|current| {
                current.deleted_at.is_some()
                    || current.id != original.id
                    || current.content_hash != original.content_hash
                    || current.size_bytes != original.size_bytes
                    || current.mtime_ns != original.mtime_ns
            })
        {
            return Err(Error::Busy(dupesift_core::BusyKind::FileChanged));
        }
        Ok(())
    }

    fn densify_file(&mut self, path: &NormalizedPath) -> Result<()> {
        if !self.analysis_requirements.visual() {
            return Ok(());
        }
        let native = path.to_native_path();
        let fs_path = native.as_path();
        let Some(existing) = FilesRepo::new(self.db.conn()).find_by_path(path)? else {
            return Ok(());
        };
        if existing.deleted_at.is_some() || !fs_path.exists() {
            return Ok(());
        }
        if is_file_locked(fs_path) {
            return Err(Error::Busy(dupesift_core::BusyKind::FileLocked(
                redact_path(path.as_str()),
            )));
        }

        let (_metadata, decoded_frames, artifacts) = {
            let registration = self
                .cancel_source
                .as_deref()
                .map(|ctrl| ctrl.register_decode(path));
            let cancel = crate::throttle::decode_cancel(
                self.cancel_source.as_deref(),
                registration.as_ref(),
            );
            probe_decode_fingerprint_streaming(
                &self.bins,
                fs_path,
                self.budget,
                &self.decode_conc,
                cancel,
            )?
        };
        let FingerprintArtifacts {
            partial_blob: _,
            tier1_blob,
            tier2_blob,
            edge_hash,
            center_crop_phash,
            laplacian_variance,
            dct_energy,
            bpp,
        } = artifacts;

        let flight = Arc::clone(&self.single_flight);
        let _commit = flight.commit.lock().unwrap_or_else(PoisonError::into_inner);
        self.ensure_derived_current(path, &existing)?;
        let now = (self.now)();
        self.db.transaction(|conn| {
            let files = FilesRepo::new(conn);
            let rows = match existing.content_hash.as_ref() {
                Some(hash) => files.list_active_by_hash(hash)?,
                None => vec![existing.clone()],
            };
            let fingerprints = FingerprintsRepo::new(conn);
            let signals = FingerprintSignalsRepo::new(conn);
            let regroup = RegroupQueueRepo::new(conn);
            for row in &rows {
                fingerprints.upsert(&Fingerprint {
                    file_id: row.id,
                    tier1_global: tier1_blob.clone(),
                    tier2_temporal: Some(tier2_blob.clone()),
                    format_version: u32::from(FORMAT_VERSION),
                    created_at: now,
                })?;
                // Same bytes (same full hash or the file itself): keep each row's audio sidecar.
                signals.upsert_visual(row.id, edge_hash, center_crop_phash)?;
                files.update_quality_stats(row.id, laplacian_variance, dct_energy, bpp)?;
                regroup.mark(row.id, now)?;
            }
            Ok(())
        })?;
        tracing::debug!(
            path = %redact_path(path.as_str()),
            frames = decoded_frames,
            "densify revisit complete",
        );
        Ok(())
    }

    fn partial_skip_hazard(&self, existing: &FileRecord, path: &NormalizedPath) -> Result<bool> {
        let fingerprints = FingerprintsRepo::new(self.db.conn());
        if let Some(marker) = fingerprints.get_partial_skip(existing.id)?
            && !PARTIAL_SKIP_REASONS_TO_RETRY.contains(&marker.reason.as_str())
            && marker.size_bytes == existing.size_bytes
            && marker.mtime_ns == existing.mtime_ns
        {
            tracing::debug!(
                path = %redact_path(path.as_str()),
                reason = marker.reason,
                "partial fingerprint skipped: valid skip marker",
            );
            return Ok(true);
        }
        Ok(false)
    }

    #[allow(clippy::too_many_lines)]
    fn partial_fingerprint_file(&mut self, path: &NormalizedPath) -> Result<()> {
        if !self.partial_clips_enabled {
            return Ok(());
        }
        if AnalysisStateRepo::new(self.db.conn()).generation()?
            != self.analysis_requirements.generation
        {
            return Err(Error::Cancelled);
        }
        let native = path.to_native_path();
        let fs_path = native.as_path();
        let flight = Arc::clone(&self.single_flight);
        let commit = flight.commit.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(existing) = FilesRepo::new(self.db.conn()).find_by_path(path)? else {
            return Ok(());
        };
        if existing.deleted_at.is_some() || !fs_path.exists() {
            return Ok(());
        }
        // 기본 지문·metadata가 없는 파일은 정상 Upsert 경로에서 보충한다.
        if FingerprintsRepo::new(self.db.conn())
            .get(existing.id)?
            .is_none()
        {
            return Ok(());
        }
        let old_partial = FingerprintsRepo::new(self.db.conn()).get_active_partial(existing.id)?;
        if old_partial.as_ref().is_some_and(|blob| {
            dupesift_fingerprint::format::peek_header(blob)
                .is_ok_and(|header| header.version >= FORMAT_VERSION)
        }) {
            return Ok(());
        }
        if is_file_locked(fs_path) {
            return Err(Error::Busy(dupesift_core::BusyKind::FileLocked(
                redact_path(path.as_str()),
            )));
        }

        if self.partial_skip_hazard(&existing, path)? {
            return Ok(());
        }

        // An old partial is retained evidence, not proof that a twin already has v4.
        if old_partial.is_none() && is_confirmed_full_dup(&self.db, existing.id)? {
            let repo = FingerprintsRepo::new(self.db.conn());
            let marker_rows = repo.set_partial_skip(
                existing.id,
                &PartialSkipMarker {
                    reason: PARTIAL_SKIP_REASON_EXACT_FULL_DUP.into(),
                    size_bytes: existing.size_bytes,
                    mtime_ns: existing.mtime_ns,
                },
            )?;
            tracing::debug!(
                path = %redact_path(path.as_str()),
                marker_rows,
                "partial skipped: exact dup member",
            );
            return Ok(());
        }

        if let Some(dur) = existing.duration
            && dur.as_millis() > PARTIAL_MAX_DURATION_MS
        {
            let repo = FingerprintsRepo::new(self.db.conn());
            let marker_rows = repo.set_partial_skip(
                existing.id,
                &PartialSkipMarker {
                    reason: PARTIAL_SKIP_REASON_DURATION_CAP.into(),
                    size_bytes: existing.size_bytes,
                    mtime_ns: existing.mtime_ns,
                },
            )?;
            tracing::debug!(
                path = %redact_path(path.as_str()),
                duration_ms = dur.as_millis(),
                cap_ms = PARTIAL_MAX_DURATION_MS,
                marker_rows,
                "partial skipped: duration exceeds cap",
            );
            return Ok(());
        }

        drop(commit);
        let Some(partial_gate) = self.partial_gate.try_acquire() else {
            let (in_use, capacity) = self.partial_gate.snapshot();
            tracing::debug!(
                stage = "partial_gate",
                gate_in_use = in_use,
                gate_capacity = capacity,
                "partial-decode gate at capacity; requeueing with backoff",
            );
            return Err(Error::Busy(dupesift_core::BusyKind::PartialDecodeGate));
        };
        let gate_held_start = std::time::Instant::now();
        tracing::trace!(path = %redact_path(path.as_str()), "partial-clip fingerprint: decoding");
        let (decode_result, retried) = {
            let registration = self
                .cancel_source
                .as_deref()
                .map(|ctrl| ctrl.register_decode(path));
            let cancel = crate::throttle::decode_cancel(
                self.cancel_source.as_deref(),
                registration.as_ref(),
            );
            let first = build_partial_fingerprint(
                &self.bins,
                fs_path,
                self.budget,
                &self.decode_conc,
                cancel,
            );
            match first {
                Ok(o) => (Ok(o), false),
                Err(e) => {
                    match retry_native_decode_on_content_failure("partial", &e, fs_path, || {
                        retry_partial_via_pure_ffmpeg_fallback(
                            &self.bins,
                            fs_path,
                            self.budget,
                            &self.decode_conc,
                            cancel,
                        )
                    }) {
                        Some(retried_result) => (retried_result, true),
                        None => (Err(e), false),
                    }
                }
            }
        };
        // 결과를 쓰기 전에 슬롯을 풀면 다른 사본이 아직 없는 partial을 다시 디코드할 수 있다.
        let _commit = flight.commit.lock().unwrap_or_else(PoisonError::into_inner);
        self.ensure_derived_current(path, &existing)?;
        let outcome = match decode_result {
            Ok(o) => o,
            Err(e) => {
                if matches!(e, Error::Cancelled) {
                    return Err(e);
                }
                let reason = match partial_failure_skip_reason_after_retry(&e, retried) {
                    Some(reason) => Some(reason),
                    None => partial_retry_budget_reason(&self.db, &self.task_kind, path)?,
                };
                if let Some(reason) = reason {
                    let repo = FingerprintsRepo::new(self.db.conn());
                    let marker = PartialSkipMarker {
                        reason: reason.into(),
                        size_bytes: existing.size_bytes,
                        mtime_ns: existing.mtime_ns,
                    };
                    let rows_updated = repo.set_partial_skip(existing.id, &marker)?;
                    tracing::debug!(
                        path = %redact_path(path.as_str()),
                        reason,
                        retried,
                        marker_rows = rows_updated,
                        "partial skipped: decode failure",
                    );
                    return Ok(());
                }
                return Err(e);
            }
        };
        let stored_bytes = match outcome {
            PartialBuildOutcome::Built(blob) => {
                let now = (self.now)();
                self.db.transaction(|conn| {
                    let files = FilesRepo::new(conn);
                    let rows = match existing.content_hash.as_ref() {
                        Some(hash) => files.list_active_by_hash(hash)?,
                        None => vec![existing.clone()],
                    };
                    let fingerprints = FingerprintsRepo::new(conn);
                    let regroup = RegroupQueueRepo::new(conn);
                    for row in &rows {
                        fingerprints.set_partial(row.id, &blob)?;
                        regroup.mark(row.id, now)?;
                    }
                    Ok(())
                })?;
                blob.len()
            }
            PartialBuildOutcome::Skipped(reason) => {
                let repo = FingerprintsRepo::new(self.db.conn());
                let marker_rows = repo.set_partial_skip(
                    existing.id,
                    &PartialSkipMarker {
                        reason: reason.into(),
                        size_bytes: existing.size_bytes,
                        mtime_ns: existing.mtime_ns,
                    },
                )?;
                tracing::debug!(
                    path = %redact_path(path.as_str()),
                    reason,
                    marker_rows,
                    "partial skipped: no matchable signal",
                );
                0
            }
        };
        let held_ms = elapsed_ms(gate_held_start);
        drop(partial_gate);
        let (in_use, capacity) = self.partial_gate.snapshot();
        let warn_ms = DEFAULT_GATE_HOLD_WARN_MS;
        if gate_hold_is_excessive(held_ms, warn_ms) {
            tracing::warn!(
                stage = "partial_gate",
                held_ms,
                hold_warn_ms = warn_ms,
                gate_in_use = in_use,
                gate_capacity = capacity,
                "partial gate slot held past threshold",
            );
        } else {
            tracing::debug!(
                stage = "partial_gate",
                held_ms,
                bytes = stored_bytes,
                "partial-clip fingerprint complete; gate slot released",
            );
        }
        Ok(())
    }

    fn index_as_twin_copy(
        &mut self,
        path: &NormalizedPath,
        twin: &FileRecord,
        twin_fp: &Fingerprint,
        (size_bytes, mtime_ns): (i64, i64),
        (content_hash, quick_hash): (Blake3Hash, Option<Blake3Hash>),
        twin_model: Option<&str>,
    ) -> Result<()> {
        let now = (self.now)();
        let mut new_file = NewFile {
            path: path.clone(),
            size_bytes,
            mtime_ns,
            inode: None,
            content_hash: Some(content_hash),
            codec: twin.codec.clone(),
            container: twin.container.clone(),
            duration: twin.duration,
            fps_x1000: twin.fps_x1000,
            bitrate_bps: twin.bitrate_bps,
            resolution: twin.resolution,
            first_seen_at: now,
            last_seen_at: now,
            laplacian_variance: twin.laplacian_variance,
            dct_energy: twin.dct_energy,
            bpp: twin.bpp,
            encoder_tags: twin.encoder_tags.clone(),
            quick_hash,
            quick_hash_version: quick_hash.map(|_| dupesift_fingerprint::QUICK_HASH_VERSION),
        };
        let tier1_blob = twin_fp.tier1_global.clone();
        let tier2_blob = twin_fp.tier2_temporal.clone();
        let format_version = twin_fp.format_version;
        let twin_signals = FingerprintSignalsRepo::new(self.db.conn()).get(twin.id)?;
        let twin_embedding = if let Some(model_id) = twin_model {
            LearnedEmbeddingsRepo::new(self.db.conn()).get(twin.id, model_id)?
        } else {
            None
        };
        let copied_embedding = twin_embedding.is_some();
        self.db.transaction(|conn| {
            let files = FilesRepo::new(conn);
            let file_id = match files.find_by_path(path)? {
                Some(existing) => {
                    Self::invalidate_changed_file(conn, &existing, &new_file, now)?;
                    new_file.first_seen_at = existing.first_seen_at;
                    files.update_metadata(existing.id, &new_file)?;
                    existing.id
                }
                None => files.insert(&new_file)?,
            };
            let fingerprints = FingerprintsRepo::new(conn);
            fingerprints.upsert(&Fingerprint {
                file_id,
                tier1_global: tier1_blob,
                tier2_temporal: tier2_blob,
                format_version,
                created_at: now,
            })?;
            if let Some(mut signals) = twin_signals.clone() {
                signals.file_id = file_id;
                FingerprintSignalsRepo::new(conn).upsert(&signals)?;
            }
            if let Some(mut embedding) = twin_embedding.clone() {
                embedding.file_id = file_id;
                embedding.content_hash = Some(content_hash.as_bytes().to_vec());
                LearnedEmbeddingsRepo::new(conn).store_done(
                    &embedding,
                    SourceVersion {
                        size_bytes,
                        mtime_ns,
                    },
                    now,
                )?;
            }
            fingerprints.set_partial_skip(
                file_id,
                &PartialSkipMarker {
                    reason: PARTIAL_SKIP_REASON_EXACT_FULL_DUP.into(),
                    size_bytes,
                    mtime_ns,
                },
            )?;
            RegroupQueueRepo::new(conn).mark(file_id, now)?;
            ReviewDecisionsRepo::new(conn).restore_staging_for_path(path, now)?;
            Ok(())
        })?;
        if copied_embedding && let Some(ctrl) = &self.cancel_source {
            ctrl.set_precise_pass_due(true);
        }
        Ok(())
    }

    /// 폴더를 제거한 뒤 다시 등록하면 제거 때 넣은 Remove 작업이 남는다. 파일이 디스크에 있고 지금
    /// 등록된 폴더 아래라면 그 작업은 오래된 것이라 인덱스를 지우지 않는다. 등록 여부는 메모리 표시가
    /// 아니라 저장된 설정으로 본다(재시작 뒤에도 같다). 원본 파일은 어느 경우에도 건드리지 않는다.
    fn is_stale_remove(&self, path: &NormalizedPath) -> bool {
        if !path.to_native_path().exists() {
            return false;
        }
        // 설정을 못 읽으면 등록 폴더를 알 수 없으므로 오래된 요청으로 보고 인덱스를 지우지 않는다.
        let Ok(settings) = crate::settings::try_load(&self.db) else {
            return true;
        };
        // 제외 규칙에 걸린 폴더의 파일은 디스크에 있어도 지우라는 요청이다(제외 규칙 변경).
        if crate::bridge::path_is_excluded(
            path.as_str(),
            &settings.scan_folders,
            &settings.exclude_rules,
        ) {
            return false;
        }
        settings.scan_folders.iter().any(|root| {
            crate::bridge::path_under_root(
                path.as_str(),
                NormalizedPath::from_storage(root.clone()).as_str(),
            )
        })
    }

    fn purge_file(&mut self, path: &NormalizedPath) -> Result<()> {
        if self.is_stale_remove(path) {
            tracing::debug!(
                path = %redact_path(path.as_str()),
                "skipped stale Remove: file still under registered folder",
            );
            return Ok(());
        }
        let flight = Arc::clone(&self.single_flight);
        let _commit = flight.commit.lock().unwrap_or_else(PoisonError::into_inner);
        let now = (self.now)();
        self.db.transaction(|conn| {
            let files = FilesRepo::new(conn);
            let doomed = files.list_active_under_root(path)?;
            let ids: Vec<FileId> = doomed.iter().map(|existing| existing.id).collect();
            for &id in &ids {
                files.mark_deleted(id, now)?;
            }
            // 정지·일시정지 중에는 매칭 패스 없이 정리되므로 여기서 갱신 번호를 올려야
            // 리뷰 화면이 지워진 폴더의 그룹을 계속 보여 주지 않는다.
            crate::bridge::remove_deleted_from_groups(conn, &ids, now)?;
            Ok(())
        })
    }
}

/// 같은 크기 peer를 읽지 못했을 때(잠김 등) 이 파일을 나중에 다시 시도하게 한다.
fn peer_read_error(peer: &NormalizedPath, error: Error) -> Error {
    if matches!(error, Error::Busy(_) | Error::Cancelled) {
        return error;
    }
    tracing::debug!(
        path = %redact_path(peer.as_str()),
        error = %error,
        "size peer unreadable; retrying later",
    );
    Error::Busy(dupesift_core::BusyKind::SizePeerUnreadable)
}

/// 같은 크기 peer에 계산한 해시를 반영하고, 전체 해시가 새로 생긴 peer는 EXACT 재계산에 표시한다.
fn apply_peer_hashes(
    conn: &rusqlite::Connection,
    peer_hashes: &[(NormalizedPath, PeerHashUpdate)],
    now: i64,
) -> Result<()> {
    let files = FilesRepo::new(conn);
    let regroup = RegroupQueueRepo::new(conn);
    for (path, update) in peer_hashes {
        if files.apply_peer_hash(update)? && update.content_hash.is_some() {
            regroup.mark(update.id, now)?;
            ReviewDecisionsRepo::new(conn).restore_staging_for_path(path, now)?;
        }
    }
    Ok(())
}

struct FingerprintArtifacts {
    partial_blob: Option<Vec<u8>>,
    tier1_blob: Vec<u8>,
    tier2_blob: Vec<u8>,
    edge_hash: u64,
    center_crop_phash: u64,
    laplacian_variance: Option<f64>,
    dct_energy: Option<f64>,
    bpp: Option<f64>,
}

struct CapturedThumbFrame {
    timestamp_ms: u64,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

const THUMB_CAPTURE_MIN_TS_MS: u64 = dupesift_core::SPARSE_GRID_INTERVAL_MS;

fn update_captured_thumb(
    captured: &mut Option<CapturedThumbFrame>,
    done: &mut bool,
    frame: &dupesift_parser::sparse::GrayscaleFrame,
) {
    if *done {
        return;
    }
    match captured {
        Some(previous) => {
            previous.timestamp_ms = frame.timestamp_ms;
            previous.width = frame.width;
            previous.height = frame.height;
            previous.pixels.clear();
            previous.pixels.extend_from_slice(&frame.pixels);
        }
        None => {
            *captured = Some(CapturedThumbFrame {
                timestamp_ms: frame.timestamp_ms,
                width: frame.width,
                height: frame.height,
                pixels: frame.pixels.clone(),
            });
        }
    }
    *done = frame.timestamp_ms >= THUMB_CAPTURE_MIN_TS_MS;
}

/// 반영이 끝난 파일의 인덱싱 시점 썸네일. commit 잠금을 놓은 뒤 저장한다.
type PendingThumb = (NormalizedPath, Blake3Hash, CapturedThumbFrame);

fn store_index_thumbnails(provider: &ThumbnailProvider, thumbs: Vec<PendingThumb>) {
    for (path, content_hash, frame) in thumbs {
        if let Err(err) = provider.store_decoded_frame(
            &content_hash,
            crate::thumbnails::ThumbnailFrame {
                timestamp_ms: frame.timestamp_ms,
                purpose: crate::thumbnails::ThumbnailPurpose::Representative,
                source_revision: None,
            },
            frame.width,
            frame.height,
            &frame.pixels,
        ) {
            tracing::debug!(
                path = %redact_path(path.as_str()),
                error = %err,
                "index-time thumbnail cache write failed",
            );
        }
    }
}

fn is_confirmed_full_dup(db: &Database, file_id: FileId) -> Result<bool> {
    AnalysisStateRepo::new(db.conn()).has_partial_twin(file_id)
}

const DEFAULT_DECODE_SLOW_MS: u64 = 1000;

const DEFAULT_OVERDECODE_FACTOR: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DecodeHealth {
    ms_per_frame: u64,
    slow: bool,
    over_decode: bool,
}

impl DecodeHealth {
    fn is_pathological(self) -> bool {
        self.slow || self.over_decode
    }
}

fn assess_decode(
    decoded_frames: usize,
    grid_points: usize,
    fold_ms: u64,
    slow_ms: u64,
    factor: usize,
) -> DecodeHealth {
    let ms_per_frame = if decoded_frames > 0 {
        fold_ms / decoded_frames as u64
    } else {
        0
    };
    DecodeHealth {
        ms_per_frame,
        slow: decoded_frames > 0 && ms_per_frame > slow_ms,
        over_decode: grid_points > 0 && decoded_frames > grid_points.saturating_mul(factor),
    }
}

const DEFAULT_REGROUP_MIN_FILES: usize = 16;

const DEFAULT_REGROUP_MIN_INTERVAL_SECS: i64 = 10;

const REGROUP_BURST_CHUNK: usize = 64;

/// 주기 매칭 간격은 직전 패스 비용의 이 배수 이상으로 벌린다. 매칭이 전체 시간의 약 20%를 넘지 않게 한다.
const PASS_COST_SPACING: i64 = 5;

#[derive(Clone, Copy)]
pub struct RebuildCadence {
    min_files: usize,
    min_interval_secs: i64,
    files_since: usize,
    last_rebuild_at: i64,
    /// 직전 전체 매칭 패스에 걸린 시간(초). 라이브러리가 커질수록 주기를 늘리는 데 쓴다.
    last_pass_secs: i64,
}

impl RebuildCadence {
    pub(crate) fn next_due_at(&self, additional: usize) -> Option<i64> {
        (self.files_since.saturating_add(additional) >= self.min_files).then(|| {
            self.last_rebuild_at.saturating_add(
                self.min_interval_secs
                    .max(self.last_pass_secs.saturating_mul(PASS_COST_SPACING)),
            )
        })
    }
    fn new(now: i64) -> Self {
        let min_files = DEFAULT_REGROUP_MIN_FILES;
        let min_interval_secs = DEFAULT_REGROUP_MIN_INTERVAL_SECS;
        Self {
            min_files,
            min_interval_secs,
            files_since: 0,
            last_rebuild_at: now,
            last_pass_secs: 0,
        }
    }

    fn record_indexed(&mut self, count: usize) {
        self.files_since = self.files_since.saturating_add(count);
    }

    fn should_rebuild(&self, now: i64) -> bool {
        self.next_due_at(0).is_some_and(|due| now >= due)
    }

    fn reset(&mut self, now: i64, pass_secs: i64) {
        self.files_since = 0;
        self.last_rebuild_at = now;
        self.last_pass_secs = pass_secs.max(0);
    }
}

pub struct IndexingHandler {
    worker: IndexingWorker,
    partial_index: PartialClipIndex,
    reset_generation: u64,
    rebuild_count: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    single_flight: Arc<SingleFlight>,
    decode_conc: Arc<DecodeConcurrency>,
    partial_gate: Arc<PartialDecodeGate>,
    base_decode_gate: Arc<BaseDecodeGate>,
    seq_read_gate: Arc<BaseDecodeGate>,
    volume_read_gates: Arc<VolumeReadGates>,
    cadence: RebuildCadence,
    last_indexed_at: Arc<Mutex<Option<std::time::Instant>>>,
    last_foreground_delta_high_water: usize,
    last_partial_delta_high_water: usize,
    /// 직전 전체 매칭 패스 때의 디코드 대체 경로 누적 수. 패스 요약에는 그 뒤 늘어난 수만 남긴다.
    decode_fallbacks_at_last_pass: dupesift_parser::fallback::DecodeFallbackCounts,
    /// 부분 클립이 꺼진 뒤 남은 부분 클립 상태를 이미 지웠는지. 켜고 끌 때마다 다시 지운다.
    partial_state_cleared: bool,
    /// 부분 클립 장면 거리 상한(설정값).
    partial_max_distance: u32,
    /// 매칭 작업 스냅샷의 추천본 모드. 매칭 중 저장된 새 모드는 작업 경계의 전체 재선정에서 쓴다.
    best_copy_mode: dupesift_core::types::BestCopyMode,
    /// 켜져 있으면 매칭 패스 동안 `single_flight.commit`을 잡아 인덱싱 반영과 세대 충돌을 막는다.
    matching_exclusive: bool,
    /// 재분석 후보가 더 없다고 확인한 분석 요구 전체 값. 같은 요구에서는 drain마다 전체 후보 조회를
    /// 반복하지 않는다. 세대 번호만 키로 쓰면 세대를 올리지 않는 partial 토글(`set_partial_clips_live`)을
    /// 놓치므로 요구 값 전체를 비교한다. 파일을 처리하면 비운다.
    base_backfill_settled: Option<crate::AnalysisRequirements>,
    thumbnails: Option<Arc<ThumbnailProvider>>,
    prewarm_in_flight: Arc<std::sync::atomic::AtomicBool>,
    learned_pool: Arc<crate::precise::infer_pool::LearnedInferencePool>,
    learned_stage: crate::precise::post_stage::LearnedPostStage,
    /// 테스트: 학습 후단 진입 시점에 호출된다(그때 잡혀 있는 잠금 확인용).
    #[cfg(test)]
    post_stage_probe: Option<Box<dyn Fn() + Send>>,
}

impl IndexingHandler {
    #[must_use]
    pub fn new(db: Database, bins: FfmpegBinaries, now: fn() -> i64) -> Self {
        let single_flight = Arc::new(SingleFlight::default());
        let decode_conc = Arc::new(DecodeConcurrency::new(1));
        let partial_gate = Arc::new(PartialDecodeGate::new(1));
        let base_decode_gate = Arc::new(BaseDecodeGate::new(BASE_DECODE_CONCURRENCY));
        let seq_read_gate = Arc::new(BaseDecodeGate::new(seq_read_gate_capacity()));
        let volume_read_gates = Arc::new(VolumeReadGates::new(seq_read_gate_capacity()));
        let learned_pool = Arc::new(crate::precise::infer_pool::LearnedInferencePool::default());
        let mut worker = IndexingWorker::new(
            db,
            bins,
            DEFAULT_DECODE_BUDGET,
            DEFAULT_FALLBACK_DECODE_BUDGET,
            "scan".to_owned(),
            now,
            Arc::clone(&single_flight),
        );
        worker.set_decode_concurrency(Arc::clone(&decode_conc));
        worker.set_partial_gate(Arc::clone(&partial_gate));
        worker.set_base_decode_gate(Arc::clone(&base_decode_gate));
        worker.set_seq_read_gate(Arc::clone(&seq_read_gate));
        worker.set_volume_read_gates(Arc::clone(&volume_read_gates));
        worker.set_learned_pool(Arc::clone(&learned_pool));
        Self {
            worker,
            partial_index: PartialClipIndex::new(AnchorParams::default()),
            reset_generation: 0,
            rebuild_count: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            single_flight,
            decode_conc,
            partial_gate,
            base_decode_gate,
            seq_read_gate,
            volume_read_gates,
            cadence: RebuildCadence::new(now()),
            last_indexed_at: Arc::default(),
            last_foreground_delta_high_water: 0,
            last_partial_delta_high_water: 0,
            decode_fallbacks_at_last_pass:
                dupesift_parser::fallback::DecodeFallbackCounts::snapshot(),
            partial_state_cleared: false,
            partial_max_distance: dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE,
            best_copy_mode: dupesift_core::types::BestCopyMode::default(),
            matching_exclusive: false,
            base_backfill_settled: None,
            thumbnails: None,
            prewarm_in_flight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            learned_pool,
            learned_stage: crate::precise::post_stage::LearnedPostStage::new(),
            #[cfg(test)]
            post_stage_probe: None,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub fn with_learned_pool(
        mut self,
        pool: Arc<crate::precise::infer_pool::LearnedInferencePool>,
    ) -> Self {
        self.worker.set_learned_pool(Arc::clone(&pool));
        self.learned_pool = pool;
        self
    }

    #[must_use]
    pub fn with_thumbnails(mut self, provider: Arc<ThumbnailProvider>) -> Self {
        self.worker
            .set_index_thumbnails(Some(Arc::clone(&provider)));
        self.thumbnails = Some(provider);
        self
    }

    pub fn observe_gates(&self, observer: &DecodeGateObserver) {
        observer.publish(
            Arc::clone(&self.decode_conc),
            Arc::clone(&self.base_decode_gate),
            Arc::clone(&self.partial_gate),
            Arc::clone(&self.seq_read_gate),
        );
    }

    #[must_use]
    pub fn with_budget(mut self, budget: usize) -> Self {
        self.worker.budget = budget.max(1);
        self
    }

    #[must_use]
    pub fn with_fallback_budget(mut self, fallback_budget: usize) -> Self {
        self.worker.fallback_budget = fallback_budget.max(1);
        self
    }

    #[must_use]
    pub fn with_partial_clips(mut self, enabled: bool) -> Self {
        self.worker.set_partial_clips_enabled(enabled);
        self.configure_partial_index(enabled);
        self
    }

    fn configure_partial_index(&mut self, enabled: bool) {
        self.partial_index = if enabled {
            PartialClipIndex::new_with_source(
                dupesift_matcher::partial::partial_clip_params_with(self.partial_max_distance),
                BlobSource::Partial,
            )
        } else {
            PartialClipIndex::new(AnchorParams::default())
        };
    }

    fn refresh_reset_generation(&mut self) {
        let generation = self
            .worker
            .cancel_source
            .as_ref()
            .map_or(0, |control| control.work_barrier.generation());
        if generation != self.reset_generation {
            self.configure_partial_index(self.worker.partial_clips_enabled);
            self.cadence.reset((self.worker.now)(), 0);
            self.last_foreground_delta_high_water = 0;
            self.last_partial_delta_high_water = 0;
            self.learned_stage.reset();
            self.reset_generation = generation;
        }
    }

    #[must_use]
    pub fn with_task_kind(mut self, task_kind: impl Into<String>) -> Self {
        self.worker.task_kind = task_kind.into();
        self
    }

    #[must_use]
    pub fn rebuild_count(&self) -> usize {
        self.rebuild_count
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn queue_drained(&self) -> Result<bool> {
        let repo = TaskQueueRepo::new(self.worker.db.conn());
        Ok(repo.count_ready_foreground_by_kind(&self.worker.task_kind, (self.worker.now)())? == 0)
    }

    fn foreground_drained_for_partial_phase(&self) -> Result<bool> {
        let repo = TaskQueueRepo::new(self.worker.db.conn());
        // Running files count too: dropping to the partial-phase headroom while the last foreground
        // files still decode cut a cold HDD run's tail to one decoder (2026-12-03).
        Ok(repo.count_unfinished_min_priority(PARTIAL_PRIORITY + 1)? == 0)
    }

    fn rebuild_matches(&mut self) -> Result<()> {
        self.rebuild_matches_with_drain(true)
    }

    fn rebuild_matches_with_drain(&mut self, fully_drained: bool) -> Result<()> {
        if fully_drained {
            self.catch_up_audio();
        }
        self.rebuild_phash_matches()?;
        self.run_learned_post_stage(fully_drained);
        Ok(())
    }

    /// pHash 매칭 패스(스냅샷 안 계산·기록)만 한다. 학습 후단은 호출자가 이어서 돌린다.
    fn rebuild_phash_matches(&mut self) -> Result<()> {
        self.worker.db.begin_matching_snapshot()?;
        let result = self.rebuild_matches_inner();
        self.worker.db.end_matching_snapshot();
        if result.is_err() {
            self.configure_partial_index(self.worker.partial_clips_enabled);
        }
        result
    }

    fn catch_up_audio(&mut self) {
        let Some(control) = self.worker.cancel_source.as_deref() else {
            return;
        };
        if let Err(error) = self.learned_stage.catch_up_audio(
            self.worker.db.path(),
            &self.worker.bins,
            &self.learned_pool,
            control,
            &|| self.single_flight.shutdown_requested(),
        ) {
            tracing::warn!(%error, "audio catch-up failed before pHash matching");
        }
    }

    fn run_learned_post_stage(&mut self, fully_drained: bool) {
        #[cfg(test)]
        if let Some(probe) = &self.post_stage_probe {
            probe();
        }
        let Some(control) = self.worker.cancel_source.as_deref() else {
            return;
        };
        if !control.precise_scan_enabled() {
            return;
        }
        let db_path = self.worker.db.path().map(std::path::Path::to_path_buf);
        let shutdown = || self.single_flight.shutdown_requested();
        if let Err(error) = self.learned_stage.run_if_due(
            db_path.as_deref(),
            control,
            &shutdown,
            self.worker.now,
            fully_drained,
        ) {
            tracing::warn!(%error, "post-indexing learned stage failed");
        }
    }

    fn rebuild_matches_inner(&mut self) -> Result<()> {
        let rebuild_started = std::time::Instant::now();
        if let Some(at) = self
            .last_indexed_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            tracing::info!(
                last_file_to_match_start_ms =
                    u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX),
                "full match start delay"
            );
        }
        let now = (self.worker.now)();
        let snapshot = RegroupQueueRepo::new(self.worker.db.conn()).snapshot()?;
        let changed = snapshot.keys().copied().collect();
        self.rebuild_near_exact(now, &changed)?;
        let whole_started = std::time::Instant::now();
        self.rebuild_whole_file(&changed)?;
        let whole_ms = whole_started.elapsed().as_millis();
        let partial_started = std::time::Instant::now();
        self.rebuild_partial(now, &changed)?;
        let partial_ms = partial_started.elapsed().as_millis();
        let ranking_started = std::time::Instant::now();
        let ranking = assign_best_copies_for_changes_with_mode(
            &mut self.worker.db,
            now,
            &changed,
            self.best_copy_mode,
        )?;
        let ranking_ms = ranking_started.elapsed().as_millis();
        self.worker.db.transaction(|conn| {
            RegroupQueueRepo::new(conn).acknowledge(&snapshot)?;
            // 이 패스에서 실제로 그룹 구성이 바뀌었는지는 따지지 않고 매번 올린다 —
            // 규모 있는 재매칭 경로 전부(add_member/remove_member/best 재선정 등)를
            // 감시하는 대신, "완료된 재매칭 패스마다 최소 1회"로 보수적으로 잡는다.
            SystemMetadataRepo::new(conn).bump_groups_revision()?;
            if self.worker.partial_clips_enabled {
                PartialMihRepo::new(conn).mark_results_current()?;
            }
            Ok(())
        })?;
        self.last_foreground_delta_high_water = 0;
        self.last_partial_delta_high_water = 0;
        self.cadence.reset(
            now,
            i64::try_from(rebuild_started.elapsed().as_secs()).unwrap_or(i64::MAX),
        );
        self.log_instrumentation();
        tracing::info!(
            changed_files = changed.len(),
            whole_ms,
            partial_ms,
            ranking_ms,
            ranking_updated = ranking.groups_updated,
            ranking_unchanged = ranking.groups_unchanged,
            total_ms = rebuild_started.elapsed().as_millis(),
            "match pass timings",
        );
        let fallbacks_now = dupesift_parser::fallback::DecodeFallbackCounts::snapshot();
        let fallbacks = fallbacks_now.since(self.decode_fallbacks_at_last_pass);
        self.decode_fallbacks_at_last_pass = fallbacks_now;
        tracing::info!(
            files_decoded = fallbacks.attempts,
            surface_retry = fallbacks.surface_retry,
            hardware_to_software = fallbacks.hardware_to_software,
            hardware_to_software_partway = fallbacks.hardware_to_software_partway,
            timestamp_grid = fallbacks.timestamp_grid,
            split_to_standard = fallbacks.split_to_standard,
            native_to_ffmpeg = fallbacks.native_to_ffmpeg,
            "decode fallbacks since the last match pass",
        );
        self.maybe_prewarm_thumbnails();
        let _ = self.worker.db.conn().execute_batch("PRAGMA optimize;");
        Ok(())
    }

    fn maybe_prewarm_thumbnails(&self) {
        if !self.worker.analysis_requirements.visual() {
            return;
        }
        let Some(thumbnails) = self.thumbnails.clone() else {
            return;
        };
        if self
            .prewarm_in_flight
            .swap(true, std::sync::atomic::Ordering::Acquire)
        {
            tracing::debug!("thumbnail prewarm skipped: previous pass active");
            return;
        }
        let guard = PrewarmInFlightGuard {
            flag: Arc::clone(&self.prewarm_in_flight),
        };
        let targets = match select_prewarm_targets(&self.worker.db) {
            Ok(t) => t,
            Err(err) => {
                tracing::debug!(error = %err, "thumbnail prewarm skipped: candidate query failed");
                return;
            }
        };
        if targets.is_empty() {
            return;
        }
        let count = targets.len();
        // 스레드를 만들기 전에 소유권을 잡아 초기화가 대기 중인 prewarm도 회수한다.
        let work = if let Some(control) = &self.worker.cancel_source {
            let Some(lease) = control.work_barrier.enter() else {
                return;
            };
            Some(lease)
        } else {
            None
        };
        std::thread::spawn(move || {
            let _work = work;
            let _guard = guard;
            prewarm_fan_out(&thumbnails, &targets);
            tracing::debug!(count, "thumbnail prewarm: pass complete");
        });
    }

    fn rebuild_near_exact(&mut self, now: i64, changed: &BTreeSet<FileId>) -> Result<()> {
        self.rebuild_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let exact_started = std::time::Instant::now();
        let exact = if self.worker.analysis_requirements.exact {
            rebuild_exact_groups_incremental(&mut self.worker.db, now, changed)?
        } else {
            DuplicateGroupsRepo::new(self.worker.db.conn()).delete_by_trust(TrustLevel::Exact)?;
            dupesift_matcher::exact::RebuildOutcome::default()
        };
        if !self.worker.analysis_requirements.reencoded {
            DuplicateGroupsRepo::new(self.worker.db.conn())
                .delete_transitive_by_trust(TrustLevel::VeryLikely)?;
            return Ok(());
        }
        let exact_ms = exact_started.elapsed().as_millis();
        let near_started = std::time::Instant::now();
        let near = rebuild_near_duplicate_groups_incremental(
            &mut self.worker.db,
            LshParams::default(),
            now,
            changed,
        )?;
        tracing::info!(
            changed_files = changed.len(),
            exact_ms,
            exact_groups_created = exact.groups_created,
            exact_members_added = exact.members_added,
            near_ms = near_started.elapsed().as_millis(),
            near_groups_created = near.groups_created,
            near_groups_cleared = near.groups_cleared,
            near_candidate_pairs = near.candidate_pairs_examined,
            "exact/near match timings",
        );
        Ok(())
    }

    fn rebuild_partial(&mut self, now: i64, changed: &BTreeSet<FileId>) -> Result<bool> {
        if !self.worker.partial_clips_enabled {
            // 꺼져 있으면 부분 클립 매칭을 하지 않는다. 켜져 있을 때 남긴 결과는 한 번만 지운다.
            if self.partial_state_cleared {
                return Ok(false);
            }
            let cleared = clear_partial_clip_state(&mut self.worker.db)?;
            self.partial_state_cleared = true;
            return Ok(cleared > 0);
        }
        // Leave a fresh index unbootstrapped. The first real delta still needs to
        // restore the previous matches and rediscover suppressed credit pairs.
        if changed.is_empty()
            && self.partial_index.provenance_reconciled(&self.worker.db)?
            && PartialMihRepo::new(self.worker.db.conn()).results_current()?
        {
            return Ok(false);
        }
        let outcome = rebuild_partial_clip_groups_durable(
            &mut self.partial_index,
            &mut self.worker.db,
            now,
            changed,
        )?;
        tracing::info!(
            groups_created = outcome.groups_created,
            skipped_short = outcome.skipped_short,
            dropped_below_coverage = outcome.dropped_below_coverage,
            dropped_single_vote = outcome.dropped_single_vote,
            "partial rebuild outcome",
        );
        Ok(outcome.groups_created > 0)
    }

    fn rebuild_whole_file(&mut self, changed: &BTreeSet<FileId>) -> Result<bool> {
        if !self.worker.analysis_requirements.reencoded {
            return DuplicateGroupsRepo::new(self.worker.db.conn())
                .delete_non_transitive_by_trust(TrustLevel::VeryLikely)
                .map(|count| count > 0);
        }
        let now = (self.worker.now)();
        let outcome = rebuild_whole_file_groups_incremental(
            &mut self.worker.db,
            WholeFileParams::default(),
            now,
            changed,
        )?;
        Ok(outcome.groups_created > 0 || outcome.groups_cleared > 0)
    }

    fn rebuild_near_exact_foreground(&mut self) -> Result<()> {
        self.worker.db.begin_matching_snapshot()?;
        let result = self.rebuild_near_exact_foreground_inner();
        self.worker.db.end_matching_snapshot();
        if result.is_err() {
            self.configure_partial_index(self.worker.partial_clips_enabled);
        }
        result
    }

    fn rebuild_near_exact_foreground_inner(&mut self) -> Result<()> {
        let now = (self.worker.now)();
        let changed = RegroupQueueRepo::new(self.worker.db.conn()).load()?;
        if changed.is_empty() {
            return Ok(());
        }
        self.rebuild_near_exact(now, &changed)?;
        assign_best_copies_for_changes_with_mode(
            &mut self.worker.db,
            now,
            &changed,
            self.best_copy_mode,
        )?;
        self.log_instrumentation();
        Ok(())
    }

    fn rebuild_partial_foreground(&mut self) -> Result<()> {
        self.worker.db.begin_matching_snapshot()?;
        let result = self.rebuild_partial_foreground_inner();
        self.worker.db.end_matching_snapshot();
        if result.is_err() {
            self.configure_partial_index(self.worker.partial_clips_enabled);
        }
        result
    }

    fn rebuild_partial_foreground_inner(&mut self) -> Result<()> {
        let now = (self.worker.now)();
        let changed = RegroupQueueRepo::new(self.worker.db.conn()).load()?;
        if changed.is_empty() {
            return Ok(());
        }
        let partial_mutated = self.rebuild_partial(now, &changed)?;
        if partial_mutated {
            assign_best_copies_for_changes_with_mode(
                &mut self.worker.db,
                now,
                &changed,
                self.best_copy_mode,
            )?;
        }
        self.log_instrumentation();
        Ok(())
    }

    fn backfill_partial_on_drain(&mut self) -> Result<()> {
        // 정리·형식 갱신은 다음에 큐가 빌 때 다시 할 수 있으므로, 실패해도(DB 잠금 등) 재매칭을 막지 않는다.
        // 끝난 작업 행은 다시 읽지 않으므로 큐가 빌 때 지운다(누적되면 DB와 큐 조회가 커진다).
        match TaskQueueRepo::new(self.worker.db.conn()).purge_done_except_priority(PARTIAL_PRIORITY)
        {
            Ok(0) => {}
            Ok(purged) => tracing::debug!(purged, "purged finished task rows"),
            Err(error) => tracing::warn!(%error, "could not purge finished task rows"),
        }
        let requirements = self.worker.analysis_requirements;
        if self.base_backfill_settled == Some(requirements) {
            return Ok(());
        }
        if let Some(control) = &self.worker.cancel_source {
            control.request_analysis_backfill();
            self.base_backfill_settled = Some(requirements);
        } else {
            let queued = crate::watcher::enqueue_analysis_backfill(
                &mut self.worker.db,
                &self.worker.task_kind,
                (self.worker.now)(),
                requirements,
            )?;
            if queued == 0 {
                self.base_backfill_settled = Some(requirements);
            }
        }
        if self.base_backfill_settled == Some(requirements) {
            tracing::debug!("analysis backfill deferred to bounded coordinator feeder");
        }
        Ok(())
    }

    fn log_instrumentation(&self) {
        // 묶음 요약은 진단용이다. 전체 묶음을 다시 만들므로(라이브러리 크기에 비례) 패스마다 하지 않고
        // DEBUG일 때만 계산한다.
        if !tracing::enabled!(tracing::Level::DEBUG) {
            return;
        }
        match build_clusters(&self.worker.db) {
            Ok(clusters) => {
                let report = summarize_clusters(&clusters);
                tracing::debug!(
                    clusters = report.clusters,
                    members = report.members_total,
                    exact = report.exact_clusters,
                    very_likely = report.very_likely_clusters,
                    possible = report.possible_clusters,
                    largest = report.largest_cluster,
                    cross_trust = report.cross_trust_clusters,
                    multi_group = report.multi_group_clusters,
                    "cluster FP-watch snapshot",
                );
            }
            Err(err) => tracing::warn!(
                error = %err,
                "cluster FP-watch snapshot skipped: could not project clusters",
            ),
        }
    }
}

impl TaskHandler for IndexingHandler {
    fn record_indexed_completion(&mut self, at: std::time::Instant) {
        *self
            .last_indexed_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(at);
    }
    fn matching_cadence(&self) -> Option<RebuildCadence> {
        Some(self.cadence)
    }
    fn preload_partial_page(&mut self) -> Result<bool> {
        if !self.worker.partial_clips_enabled
            || !self.foreground_drained_for_partial_phase()?
            || !RegroupQueueRepo::new(self.worker.db.conn()).is_empty()?
        {
            return Ok(false);
        }
        self.partial_index.preload_page(&self.worker.db)
    }

    fn matching_handler(&self) -> Result<Option<Box<dyn TaskHandler + Send>>> {
        let (Some(config), Some(control)) = (
            self.as_parallel_worker(),
            self.worker.cancel_source.as_ref(),
        ) else {
            return Ok(None);
        };
        let mut handler = Self::new(
            dupesift_db::open_runtime(&config.db_path, dupesift_db::ConnectionRole::Match)?,
            config.bins.clone(),
            config.now,
        );
        handler.worker = crate::pipeline::make_worker(
            &config,
            Arc::clone(control),
            dupesift_db::ConnectionRole::Match,
        )?;
        handler.single_flight = Arc::clone(&self.single_flight);
        handler.decode_conc = Arc::clone(&self.decode_conc);
        handler.partial_gate = Arc::clone(&self.partial_gate);
        handler.base_decode_gate = Arc::clone(&self.base_decode_gate);
        handler.seq_read_gate = Arc::clone(&self.seq_read_gate);
        handler.volume_read_gates = Arc::clone(&self.volume_read_gates);
        handler.rebuild_count = Arc::clone(&self.rebuild_count);
        handler.last_indexed_at = Arc::clone(&self.last_indexed_at);
        handler.thumbnails.clone_from(&self.thumbnails);
        handler.prewarm_in_flight = Arc::clone(&self.prewarm_in_flight);
        handler.learned_pool = Arc::clone(&self.learned_pool);
        handler.partial_max_distance = self.partial_max_distance;
        handler.configure_partial_index(config.partial_clips_enabled);
        Ok(Some(Box::new(handler)))
    }

    fn handle(&mut self, task: &Task) -> Result<()> {
        self.refresh_reset_generation();
        let payload = task.payload.as_deref().ok_or_else(|| {
            Error::Unsupported(format!("indexing task {} has no change payload", task.id))
        })?;
        let change = ChangeTask::from_payload(payload)?;

        self.worker.handle_change(&change, task.id)?;
        self.cadence.record_indexed(1);

        if self.queue_drained()? || self.cadence.should_rebuild((self.worker.now)()) {
            self.rebuild_matches()?;
        } else {
            let delta_rows = RegroupQueueRepo::new(self.worker.db.conn()).len()?;
            let delta_len = usize::try_from(delta_rows).unwrap_or(usize::MAX);
            if delta_len > self.last_partial_delta_high_water {
                self.rebuild_partial_foreground()?;
                self.last_partial_delta_high_water = delta_len;
            }
        }
        Ok(())
    }

    fn burst_chunk_size(&self) -> Option<usize> {
        Some(REGROUP_BURST_CHUNK)
    }

    fn after_burst_chunk(&mut self, processed: usize, drained: bool) -> Result<()> {
        self.after_match_request(processed, drained, drained)
    }

    fn after_match_request(
        &mut self,
        processed: usize,
        foreground_drained: bool,
        fully_drained: bool,
    ) -> Result<()> {
        // 낙관적 재시도가 계속 실패한 패스는 인덱싱 반영을 잠시 막고 끝까지 계산한다.
        // 매칭 경로는 commit 잠금을 다시 잡지 않으므로 교착이 없다.
        // 오디오 보충은 스냅샷 전에, 정밀 검증은 스냅샷 후에 실행해 둘 다 commit 잠금 밖에 둔다.
        if fully_drained {
            self.catch_up_audio();
        }
        let flight = Arc::clone(&self.single_flight);
        let commit = self
            .matching_exclusive
            .then(|| flight.commit.lock().unwrap_or_else(PoisonError::into_inner));
        self.refresh_reset_generation();
        self.cadence.record_indexed(processed);
        self.learned_stage.record_processed(processed);
        if processed > 0 {
            // 처리한 파일이 있으면 사본 증거·표식이 바뀌었을 수 있어 다음 drain에서 후보를 다시 본다.
            self.base_backfill_settled = None;
        }
        if fully_drained {
            self.single_flight.forget_sizes();
            self.backfill_partial_on_drain()?;
        }
        if foreground_drained || fully_drained || self.cadence.should_rebuild((self.worker.now)()) {
            let rebuilt = self.rebuild_phash_matches();
            drop(commit);
            rebuilt?;
            self.run_learned_post_stage(fully_drained);
        } else if self.queue_drained()? {
            let delta_rows = RegroupQueueRepo::new(self.worker.db.conn()).len()?;
            let delta_len = usize::try_from(delta_rows).unwrap_or(usize::MAX);
            if delta_len > self.last_foreground_delta_high_water {
                self.rebuild_near_exact_foreground()?;
                self.last_foreground_delta_high_water = delta_len;
            }
            if delta_len > self.last_partial_delta_high_water {
                self.rebuild_partial_foreground()?;
                self.last_partial_delta_high_water = delta_len;
            }
        }
        Ok(())
    }

    fn set_analysis_requirements(&mut self, requirements: crate::AnalysisRequirements) {
        self.set_partial_clips_live(requirements.partial);
        self.worker.set_analysis_requirements(requirements);
        self.base_backfill_settled = None;
    }

    fn set_matching_exclusive(&mut self, exclusive: bool) {
        self.matching_exclusive = exclusive;
    }

    /// 거리 상한이 바뀌면 새 파라미터로 인덱스를 만든다. 파라미터 지문이 달라 다음 매칭에서
    /// 부분 클립 인덱스와 그룹을 처음부터 다시 만든다.
    fn set_partial_max_distance_live(&mut self, max_distance: u32) {
        if max_distance == self.partial_max_distance {
            return;
        }
        self.partial_max_distance = max_distance;
        if self.worker.partial_clips_enabled {
            self.configure_partial_index(true);
            self.partial_state_cleared = false;
        }
    }

    fn set_best_copy_mode_live(&mut self, mode: dupesift_core::types::BestCopyMode) {
        self.best_copy_mode = mode;
    }

    fn set_partial_clips_live(&mut self, enabled: bool) {
        if enabled != self.worker.partial_clips_enabled {
            self.configure_partial_index(enabled);
            self.partial_state_cleared = false;
        }
        self.worker.set_partial_clips_enabled(enabled);
    }

    fn set_hdd_decode_slots(&mut self, slots: usize) {
        self.volume_read_gates
            .hdd_decode_slots
            .store(slots, Ordering::Relaxed);
    }

    fn set_decode_budget(&mut self, budget: usize) {
        let foreground_drained = self.foreground_drained_for_partial_phase().unwrap_or(false);
        let partial_headroom = PARTIAL_HEADROOM_K;
        let hdd_decode_slots = self
            .volume_read_gates
            .hdd_decode_slots
            .load(Ordering::Relaxed);
        let ffmpeg_slots = if hdd_decode_slots > 0 {
            hdd_decode_slots
        } else {
            ffmpeg_decode_slots(budget)
        };
        let decode_capacity = if foreground_drained {
            ffmpeg_slots.saturating_sub(partial_headroom).max(1)
        } else {
            ffmpeg_slots
        };
        if foreground_drained {
            tracing::debug!(
                stage = "partial_phase_headroom",
                budget,
                partial_headroom,
                decode_capacity,
                "foreground drained; reserving decode headroom for partial phase",
            );
        }
        self.decode_conc.set_capacity(decode_capacity);
        self.partial_gate
            .set_capacity(budget.saturating_sub(1).max(1));
        self.base_decode_gate.set_capacity(
            budget
                .max(hdd_decode_slots)
                .clamp(1, BASE_DECODE_CONCURRENCY),
        );
        self.seq_read_gate
            .set_capacity(seq_read_cap_for_budget(budget));
        // Concurrent HDD decodes read straight from the disk; whole-file hashing stays one stream per HDD.
        self.volume_read_gates.set_ceiling(if hdd_decode_slots > 0 {
            1
        } else {
            seq_read_cap_for_budget(budget)
        });
        if std::env::var_os("DUPESIFT_RESOURCE_LOG").is_some() {
            let (dc_in, dc_cap) = self.decode_conc.snapshot();
            let (bg_in, bg_cap) = self.base_decode_gate.snapshot();
            tracing::info!(
                stage = "gates",
                decode_conc_in_use = dc_in,
                decode_conc_cap = dc_cap,
                base_gate_in_use = bg_in,
                base_gate_cap = bg_cap,
                "gate utilisation snapshot",
            );
        }
    }

    fn set_scan_roots(&mut self, roots: &[String]) {
        self.volume_read_gates.set_scan_roots(roots);
    }

    fn link_shutdown(&mut self, flag: Arc<std::sync::atomic::AtomicBool>) {
        self.learned_pool.link_shutdown(Arc::clone(&flag));
        self.single_flight.link_shutdown(flag);
    }

    fn link_cancel_source(&mut self, control: Arc<crate::throttle::ThrottleControl>) {
        self.worker.set_cancel_source(control);
    }

    fn release_learned_sessions(&mut self) {
        self.learned_pool.release_sessions();
    }

    fn enable_learned_sessions(&mut self) {
        self.learned_pool.enable_sessions();
    }

    fn as_parallel_worker(&self) -> Option<crate::ParallelWorkerConfig> {
        let db_path = self.worker.db.path()?.to_path_buf();
        Some(crate::ParallelWorkerConfig {
            db_path,
            bins: self.worker.bins.clone(),
            budget: self.worker.budget,
            fallback_budget: self.worker.fallback_budget,
            task_kind: self.worker.task_kind.clone(),
            now: self.worker.now,
            single_flight: Arc::clone(&self.single_flight),
            partial_clips_enabled: self.worker.partial_clips_enabled,
            analysis_requirements: self.worker.analysis_requirements,
            decode_concurrency: Arc::clone(&self.decode_conc),
            partial_gate: Arc::clone(&self.partial_gate),
            base_decode_gate: Arc::clone(&self.base_decode_gate),
            seq_read_gate: Arc::clone(&self.seq_read_gate),
            volume_read_gates: Arc::clone(&self.volume_read_gates),
            thumbnails: self.thumbnails.clone(),
            learned_pool: Arc::clone(&self.learned_pool),
        })
    }

    fn trailing_rebuild(&mut self) -> Result<()> {
        self.single_flight.forget_sizes();
        self.backfill_partial_on_drain()?;
        self.rebuild_matches()
    }
}

/// CPU 스레드 예산으로 동시에 띄울 FFmpeg 디코드 프로세스 수. 프로세스 하나가 여러 스레드를 쓰므로
/// 그만큼 나눈다. 나누지 않으면 균형(코어의 절반)에서도 FFmpeg 스레드가 코어 수만큼 돈다.
fn ffmpeg_decode_slots(budget: usize) -> usize {
    budget
        .div_ceil(dupesift_parser::fallback::FFMPEG_VIDEO_DECODE_THREADS)
        .max(1)
}

pub(crate) fn mtime_nanos(meta: &std::fs::Metadata) -> i64 {
    dupesift_core::metadata_mtime_nanos(meta).unwrap_or(0)
}

fn is_file_locked(path: &std::path::Path) -> bool {
    match std::fs::OpenOptions::new().read(true).open(path) {
        Ok(_) => false,
        Err(err) => {
            #[cfg(target_os = "windows")]
            {
                if let Some(32) = err.raw_os_error() {
                    return true;
                }
            }
            err.kind() == std::io::ErrorKind::PermissionDenied
        }
    }
}

/// Test FFmpeg, or `None` so the test can skip. With `DUPESIFT_REQUIRE_FFMPEG` (the runner sets it on
/// stages that need FFmpeg) a missing bundle fails here, once for every caller, instead of skipping.
#[cfg(test)]
pub(crate) fn find_test_ffmpeg_binaries() -> Option<FfmpegBinaries> {
    let found = locate_test_ffmpeg_binaries();
    assert!(
        found.is_some() || std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none(),
        "DUPESIFT_REQUIRE_FFMPEG is set but FFmpeg was not found"
    );
    found
}

#[cfg(test)]
fn locate_test_ffmpeg_binaries() -> Option<FfmpegBinaries> {
    use std::path::Path;
    let explicit_override = std::env::var_os("DUPESIFT_FFMPEG_DIR").is_some();
    if explicit_override {
        return FfmpegBinaries::resolve().ok();
    }

    let platform = if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("windows-x86_64")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("linux-x86_64")
    } else {
        None
    };
    if let Some(platform) = platform {
        let vendor_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("vendor")
            .join("ffmpeg")
            .join(platform);
        let bins = FfmpegBinaries::from_dir(&vendor_dir);
        if bins.ffmpeg().is_file() && bins.ffprobe().is_file() {
            return Some(bins);
        }
    }

    FfmpegBinaries::resolve().ok()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod exact_only_tests;

#[cfg(test)]
mod learned_tests;

#[cfg(test)]
mod decode_parity_tests;
