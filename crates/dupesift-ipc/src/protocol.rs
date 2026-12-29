use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const PROTOCOL_VERSION: u32 = 76;

/// Product identifier in the handshake, so a client never talks to another program on the port.
pub const PRODUCT_ID: &str = "dupesift";

/// Maximum millisecond timestamp representable without precision loss in JavaScript (`2^53 - 1`).
pub const MAX_SAFE_TIMESTAMP_MS: u64 = (1u64 << 53) - 1;

#[must_use]
pub const fn is_valid_timestamp_ms(timestamp_ms: u64) -> bool {
    timestamp_ms <= MAX_SAFE_TIMESTAMP_MS
}

pub type ParamMap = BTreeMap<String, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationArtifactKind {
    Backup,
    OriginalArchive,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationArtifactSummary {
    pub artifact_id: String,
    pub operation_id: Option<String>,
    pub kind: OperationArtifactKind,
    pub size_bytes: u64,
    pub cleanup_allowed: bool,
    pub blocked_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationArtifactPreview {
    pub preview_token: String,
    pub expires_at_unix_ms: u64,
    pub total_bytes: u64,
    pub artifacts: Vec<OperationArtifactSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationArtifactCleanupStatus {
    Completed,
    Partial,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationArtifactCleanupEntry {
    pub artifact_id: String,
    pub deleted_files: u64,
    pub remaining_files: u64,
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationArtifactCleanupResult {
    pub attempt_id: String,
    pub status: OperationArtifactCleanupStatus,
    pub entries: Vec<OperationArtifactCleanupEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    Progress,
    Action(Action),
    PartialOverlaps {
        group_ids: Vec<i64>,
    },
    GetSettings,
    ClusterSummaries {
        trust: Option<TrustLevel>,
        limit: u32,
        offset: u32,
        /// 검토 상태로 거른다. 없으면 모두.
        review: Option<ReviewStatus>,
    },
    ClusterStats {
        trust: Option<TrustLevel>,
        review: Option<ReviewStatus>,
    },
    /// Aggregate counts for all trust tabs (at `review`) and review tabs (at `trust`) in one call.
    ClusterTabCounts {
        trust: Option<TrustLevel>,
        review: ReviewStatus,
    },
    FailedTasks {
        limit: u32,
    },
    CrossGroupConflicts {
        group_ids: Vec<i64>,
    },
    /// 감시 루트별 스캔 현황. `scan_state` 테이블만 읽으므로 폴더 수만큼의 행만 훑는다.
    FolderStats,
    OperationArtifactList,
    OperationArtifactPreview {
        artifact_ids: Vec<String>,
    },
    ListRedownloads,
    /// Number of entries `ListRedownloads` would return, for counters that need no rows.
    CountRedownloads,
    /// Hardware decode devices for the Options screen. Enumerated once per daemon process.
    ListHwaccelDevices,
    /// Empty-directory holds waiting for the user (`docs/design/missing-hold.md`).
    ListMissingHolds,
    /// Matched-frame comparison evidence for one direct pair of files.
    ComparisonEvidence {
        left_file_id: i64,
        right_file_id: i64,
    },
    /// Review decisions in force between the files of each group, read before a decision so the
    /// UI can put them back with `Action::RestoreReviewDecisions`.
    ReviewPairDecisions {
        groups: Vec<Vec<i64>>,
    },
    /// `ClusterSummaries` over the whole tab with a search and/or a sort applied before paging.
    /// `search` matches a member path (case-insensitive substring) or the exact cluster id.
    ClusterSearch {
        trust: Option<TrustLevel>,
        review: Option<ReviewStatus>,
        search: Option<String>,
        sort: Option<ClusterSort>,
        limit: u32,
        offset: u32,
    },
    ClusterPage {
        query: ClusterQuery,
        limit: u32,
        offset: u32,
    },
    ClusterChanges {
        query: ClusterQuery,
        base_token: String,
        /// Rows the client holds from the start of the list. With a limit the delta turns the
        /// first `limit` rows of the old result into the first `limit` rows of the new one;
        /// `total` stays the full count.
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Where `group_id` is in the default list (all trust levels, no search, default sort):
    /// the first of `reviews` whose results contain it, and its row index there.
    ClusterLocate {
        group_id: i64,
        reviews: Vec<ReviewStatus>,
    },
    /// `ClusterStats` of the clusters `ClusterSearch` with the same filters returns.
    ClusterSearchStats {
        trust: Option<TrustLevel>,
        review: Option<ReviewStatus>,
        search: Option<String>,
    },
}

/// Whole-list orders the server applies; ties keep the default order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClusterSort {
    /// Most members first.
    Members,
    /// Largest member file first.
    MaxSize,
    /// Most bytes freed by keeping only the best copy first (the same value as
    /// `ClusterStats::reclaimable_bytes`).
    Reclaimable,
    /// Highest clip match rate (`max(matched_scenes / clip_scenes)` across the cluster's
    /// clip overlaps) first; clusters without clip overlaps sort last; ties keep the default order.
    MatchRateDesc,
    /// Lowest clip match rate (`max(matched_scenes / clip_scenes)` across the cluster's
    /// clip overlaps) first; clusters without clip overlaps sort last; ties keep the default order.
    MatchRateAsc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Response {
    Progress(ProgressSnapshot),
    Action(ActionResult),
    Error(IpcError),
    Delete(DeleteResult),
    PartialOverlaps(Vec<ClipOverlap>),
    Settings {
        settings: DaemonSettings,
        log_filter: LogFilterStatus,
    },
    ClusterSummaries(Vec<ClusterSummary>),
    ClusterStats(ClusterStats),
    ClusterTabCounts(ClusterTabCounts),
    FailedTasks(Vec<FailedTask>),
    CrossGroupConflicts(Vec<CrossGroupConflict>),
    Undo(UndoResult),
    FolderStats(Vec<FolderStat>),
    OperationArtifactList(Vec<OperationArtifactSummary>),
    OperationArtifactPreview(OperationArtifactPreview),
    OperationArtifactCleanup(OperationArtifactCleanupResult),
    Redownloads(Vec<Redownload>),
    RedownloadsKept {
        files: u64,
        undo_token: String,
    },
    HwaccelDevices(Vec<HwaccelDevice>),
    MissingHolds(Vec<MissingHold>),
    LearnedEmbeddingsCleared(usize),
    PrecisePaused(bool),
    ComparisonEvidence(Option<ComparisonFramePair>),
    ReviewPairDecisions(Vec<ReviewPairDecision>),
    ClusterPage(ClusterPage),
    ClusterChanges(ClusterChanges),
    ClusterLocation(Option<ClusterLocation>),
    RedownloadCount(u64),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterLocation {
    pub review: ReviewStatus,
    pub index: u64,
    pub total: u64,
    pub view_token: String,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterQuery {
    pub trust: Option<TrustLevel>,
    pub review: ReviewStatus,
    pub search: Option<String>,
    pub sort: Option<ClusterSort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterPage {
    pub view_token: String,
    pub revision: u64,
    pub total: u64,
    pub items: Vec<ClusterSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterUpsert {
    pub index: u64,
    pub summary: ClusterSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClusterChanges {
    Reset,
    Unchanged {
        base_token: String,
    },
    Delta {
        base_token: String,
        next_token: String,
        revision: u64,
        total: u64,
        tab_counts: ClusterTabCounts,
        removed_ids: Vec<i64>,
        upserts: Vec<ClusterUpsert>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum TrustLevel {
    Exact = 1,
    VeryLikely = 2,
    Possible = 3,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProgressSnapshot {
    pub pending: u64,
    pub running: u64,
    pub done: u64,
    pub failed: u64,
    #[serde(default)]
    pub cpu_usage_permille: u32,
    #[serde(default)]
    pub rss_bytes: u64,
    #[serde(default)]
    pub throughput_bytes_per_sec: u64,
    #[serde(default)]
    pub pending_bytes: u64,
    #[serde(default)]
    pub current_files: Vec<String>,
    #[serde(default)]
    pub partial_pending: u64,
    #[serde(default)]
    pub partial_running: u64,
    #[serde(default)]
    pub partial_done: u64,
    #[serde(default)]
    pub partial_skipped: BTreeMap<String, u64>,
    #[serde(default)]
    pub partial_failed: u64,
    #[serde(default)]
    pub folder_scanning: bool,
    #[serde(default)]
    pub scan_discovered: u64,
    /// `duplicate_groups` 구성이 바뀔 수 있는 작업(재매칭 커밋·삭제·undo)마다 하나씩
    /// 올라가는 단조 증가 카운터. UI는 이 값이 안 바뀌었으면 클러스터 목록을
    /// 다시 받지 않고 건너뛸 수 있다.
    #[serde(default)]
    pub groups_revision: u64,
    #[serde(default)]
    pub run_state: RunState,
    #[serde(default)]
    pub run_generation: u64,
    /// 현재 검사 회차(폴더 걷기나 대기 작업이 있는 동안)의 처리 수와 전체 수. 라이브러리 누적인
    /// `done`과 달리 회차가 닫히면 0부터 다시 센다.
    #[serde(default)]
    pub pass_done: u64,
    #[serde(default)]
    pub pass_total: u64,
    /// 열린 회차의 시작 시각(unix 초). 0이면 열린 회차가 없다(변경 감시 대기).
    #[serde(default)]
    pub pass_started_at: i64,
    /// 마지막으로 닫힌 회차의 종료 시각(unix 초, 0이면 없음), 처리한 작업 수, 그중 실패 수
    /// (실패한 폴더 걷기 포함), 종료 방식.
    #[serde(default)]
    pub last_pass_finished_at: i64,
    #[serde(default)]
    pub last_pass_processed: u64,
    #[serde(default)]
    pub last_pass_failed: u64,
    #[serde(default)]
    pub last_pass_outcome: PassOutcome,
    #[serde(default)]
    pub roots: Vec<RootProgress>,
    /// Empty-directory holds waiting for the user (not dismissed at their current revision).
    #[serde(default)]
    pub missing_holds: u32,
    /// Precise scan extraction over indexed files for the current model: waiting, stored and
    /// failed. All zero while precise scan is off.
    #[serde(default)]
    pub precise_pending: u64,
    #[serde(default)]
    pub precise_done: u64,
    #[serde(default)]
    pub precise_failed: u64,
    /// Precise scan phase: idle, extracting, verifying or unavailable.
    #[serde(default)]
    pub precise_phase: PrecisePhase,
    /// Redacted runtime/model loading failure while precise scan is unavailable.
    #[serde(default)]
    pub precise_unavailable_reason: Option<String>,
    /// Finished timestamp (unix seconds) of the last completed precise scan pass; 0 if none yet.
    #[serde(default)]
    pub precise_last_pass_finished_at: i64,
    /// True when precise scan extraction/verification is paused independently of the main engine.
    #[serde(default)]
    pub precise_paused: bool,
    /// Redacted reason GPU inference was requested but learned inference runs on the CPU (the
    /// out-of-process GPU check failed). `None` when GPU inference is off or in use.
    #[serde(default)]
    pub gpu_inference_fallback_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrecisePhase {
    #[default]
    Idle,
    Extracting,
    Verifying,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootProgress {
    pub root: String,
    pub pending: u64,
    pub done: u64,
    pub failed: u64,
}

/// 검사 회차가 끝난 방식. `None`은 아직 끝난 회차가 없다는 뜻이다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PassOutcome {
    #[default]
    None,
    Completed,
    Failed,
    Cancelled,
}

/// 전역 백그라운드 작업(watcher·scan executor·인덱싱 워커·썸네일)의 생명주기 상태.
/// 데몬은 항상 `Idle`로 시작한다 — 설정에 `indexing_enabled`가 켜져 있어도
/// 사용자가 명시적으로 `StartAll`을 보내기 전에는 워커가 큐를 소비하지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    #[default]
    Idle,
    Running,
    Paused,
    Stopping,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDetail {
    pub file_id: i64,
    pub path: String,
    pub size_bytes: i64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_ms: Option<u64>,
    pub bitrate_bps: Option<i64>,
    pub codec: Option<String>,
    pub container: Option<String>,
    pub is_best: bool,
    pub thumbnail: Option<String>,
    /// 썸네일 내용 버전(서버가 만든 opaque hex). 같은 파일 ID라도 내용·라이브러리가 바뀌면 달라진다.
    pub thumbnail_revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FolderStat {
    pub root_path: String,
    pub last_scan_at: i64,
    pub files_seen: u64,
    pub bytes_seen: u64,
}

/// First criterion in `QualityScore` order (or archival original preference / single copy)
/// that separated the recommended best copy from the runner-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BestCopyReason {
    /// Only one active copy exists in the group.
    SingleCopy,
    /// Archival mode preferred a likely original over an upscaled/sharpened/recompressed copy.
    LikelyOriginal,
    /// Higher pixel count (resolution).
    Pixels,
    /// Higher encoder score (original tags, color description, or H.264+MP4 compatibility).
    Encoder,
    /// Higher Laplacian variance (sharpness).
    Sharpness,
    /// Higher DCT energy (spatial detail).
    Dct,
    /// Higher bits per pixel.
    Bpp,
    /// Higher raw or codec-efficiency-adjusted bitrate.
    Bitrate,
    /// Larger file size (or smaller file size in `MinSize` mode).
    Size,
    /// All quality criteria tied; smallest `file_id` won.
    Id,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ModeBestIds {
    pub archival: Option<i64>,
    pub space_saving: Option<i64>,
    pub max_quality: Option<i64>,
    pub min_size: Option<i64>,
    pub compatible: Option<i64>,
    pub max_resolution: Option<i64>,
}

impl ModeBestIds {
    #[must_use]
    pub const fn get(&self, mode: BestCopyMode) -> Option<i64> {
        match mode {
            BestCopyMode::Archival => self.archival,
            BestCopyMode::SpaceSaving => self.space_saving,
            BestCopyMode::MaxQuality => self.max_quality,
            BestCopyMode::MinSize => self.min_size,
            BestCopyMode::Compatible => self.compatible,
            BestCopyMode::MaxResolution => self.max_resolution,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ModeBestReasons {
    pub archival: Option<BestCopyReason>,
    pub space_saving: Option<BestCopyReason>,
    pub max_quality: Option<BestCopyReason>,
    pub min_size: Option<BestCopyReason>,
    pub compatible: Option<BestCopyReason>,
    pub max_resolution: Option<BestCopyReason>,
}

impl ModeBestReasons {
    #[must_use]
    pub const fn get(&self, mode: BestCopyMode) -> Option<BestCopyReason> {
        match mode {
            BestCopyMode::Archival => self.archival,
            BestCopyMode::SpaceSaving => self.space_saving,
            BestCopyMode::MaxQuality => self.max_quality,
            BestCopyMode::MinSize => self.min_size,
            BestCopyMode::Compatible => self.compatible,
            BestCopyMode::MaxResolution => self.max_resolution,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupBest {
    pub group_id: i64,
    pub by_mode: ModeBestIds,
    pub reason_by_mode: ModeBestReasons,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterSummary {
    pub cluster_id: i64,
    pub representative_trust: TrustLevel,
    pub best_file_id: Option<i64>,
    pub intro_outro: bool,
    pub members: Vec<ClusterMemberDetail>,
    pub review_status: ReviewStatus,
    #[serde(default)]
    pub origin: Option<String>,
    pub learned_grades: Vec<LearnedPairGrade>,
    pub group_best: Vec<GroupBest>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LearnedGrade {
    Confirmed,
    NeedsReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LearnedPairGrade {
    pub file_a: i64,
    pub file_b: i64,
    pub grade: LearnedGrade,
}

/// 묶음의 검토 상태. 구성원 사이 모든 파일 쌍의 판단에서 계산한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum ReviewStatus {
    /// 판단하지 않은 쌍이 있다.
    Unreviewed = 1,
    /// 보류한 쌍이 있다.
    Hold = 2,
    /// 모든 쌍을 판단했다.
    Done = 3,
}

/// 리뷰에서 파일 쌍에 내리는 판단.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum ReviewDecision {
    /// 중복이 아니다. 목록에서 이 쌍의 관계를 뺀다.
    NotDuplicate = 1,
    /// 중복이지만 둘 다 남긴다.
    KeepBoth = 2,
    /// 나중에 다시 본다.
    Hold = 3,
}

/// 파일 쌍 하나에 지금 유효한 판단. `file_a < file_b`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewPairDecision {
    pub file_a: i64,
    pub file_b: i64,
    pub decision: ReviewDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterMemberDetail {
    pub file: FileDetail,
    pub trust: TrustLevel,
    pub group_id: i64,
    /// Count of active, non-rejected direct near (`VERY_LIKELY`, `non_transitive = 0`) peer files
    /// matching this member that are not part of the same cluster (IPC v69).
    #[serde(default)]
    pub extra_similar_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClusterStats {
    pub cluster_count: u64,
    pub reclaimable_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClusterTabCounts {
    pub all: u64,
    pub exact: u64,
    pub very_likely: u64,
    pub possible: u64,
    pub unreviewed: u64,
    pub hold: u64,
    pub done: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedTask {
    pub task_id: i64,
    pub path: String,
    pub reason: String,
    pub attempts: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRole {
    pub group_id: i64,
    pub trust: TrustLevel,
    pub is_best: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossGroupConflict {
    pub file_id: i64,
    pub path: String,
    pub memberships: Vec<GroupRole>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Rescan {
        path: String,
    },
    MoveToTrash(DeleteRequest),
    DeletePermanent(DeleteRequest),
    SetSettings(Vec<SettingChange>),
    /// Undo the newest delete batch. With `expected_batch_id`, undo only when that batch is still
    /// the newest one, so a screen never restores a delete made elsewhere.
    UndoLastDelete {
        #[serde(default)]
        expected_batch_id: Option<i64>,
    },
    ForceRescan {
        path: String,
    },
    ExportDiagnostics {
        dest: String,
    },
    StartAll,
    PauseAll,
    StopAll,
    /// 완전 초기화: 등록 경로 전부 삭제 + 인덱스 DB 전체 삭제.
    ResetAll,
    /// `file_ids` 사이의 모든 파일 쌍에 리뷰 판단을 저장한다.
    SetReviewDecision {
        file_ids: Vec<i64>,
        decision: ReviewDecision,
    },
    /// `file_ids` 사이의 모든 파일 쌍에서 리뷰 판단을 지운다.
    ClearReviewDecision {
        file_ids: Vec<i64>,
    },
    /// 여러 묶음 각각의 파일 쌍에 리뷰 판단을 단일 트랜잭션으로 저장한다.
    BulkSetReviewDecision {
        groups: Vec<Vec<i64>>,
        decision: ReviewDecision,
    },
    /// 여러 묶음 각각의 파일 쌍에서 리뷰 판단을 단일 트랜잭션으로 지운다.
    BulkClearReviewDecision {
        groups: Vec<Vec<i64>>,
    },
    OperationArtifactCleanup {
        preview_token: String,
        confirmed: bool,
    },
    DeleteRedownloaded {
        file_ids: Vec<i64>,
        permanent: bool,
    },
    /// Keeps re-downloaded files: each leaves `ListRedownloads` until a newer delete batch lists
    /// it again. Ids not listed now are skipped. Replies `RedownloadsKept`.
    KeepRedownloads {
        file_ids: Vec<i64>,
    },
    UndoKeepRedownloads {
        undo_token: String,
    },
    ReplaceWithLink {
        request: DeleteRequest,
        kind: LinkKind,
    },
    /// Resolves one empty-directory hold. A changed revision, a missing hold or a refilled
    /// directory is rejected with `MISSING_HOLD_STALE` and changes nothing.
    ResolveMissingHold {
        dir_key: String,
        revision: i64,
        action: MissingHoldAction,
    },
    ClearLearnedEmbeddings,
    SetPrecisePaused {
        paused: bool,
    },
    /// 되돌리기: 각 묶음의 파일 쌍 판단을 모두 지우고 `decisions`(이전에 `ReviewPairDecisions`로 읽은
    /// 값)만 다시 쓴다. 한 트랜잭션이며, 묶음 밖 쌍이 끼거나 파일이 비활성이면 아무것도 바꾸지 않는다.
    RestoreReviewDecisions {
        groups: Vec<Vec<i64>>,
        decisions: Vec<ReviewPairDecision>,
    },
    /// Replaces registered folder `old` (offline) with `new`, the path it now lives at, keeping
    /// the index rows and so the review decisions. With `apply` false the change is checked and
    /// counted but not kept. Replies `Action` with code `RELOCATE_PREVIEW`, `RELOCATE_APPLIED`
    /// (params `files`, `staging`) or a `RELOCATE_*` refusal.
    RelocateFolder {
        old: String,
        new: String,
        #[serde(default)]
        apply: bool,
    },
    /// Asked before adding folder `new`: whether it looks like the moved copy of the one
    /// registered folder that is offline. Changes nothing. Replies `Action` with code
    /// `RELOCATE_SUGGESTED` (params `old`, `matched`, `sampled`) or `RELOCATE_NO_SUGGESTION`.
    SuggestRelocation {
        new: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingHoldAction {
    /// Treat the held files as removed (library records only; files on disk are not touched).
    ConfirmRemoved,
    /// Keep the files active and hide the hold until its file set changes.
    Keep,
}

/// A directory listed as empty while active files are recorded under it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingHold {
    pub dir_key: String,
    pub dir_path: String,
    pub file_count: u32,
    pub revision: i64,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    pub last_online_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    Hard,
    Symbolic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Redownload {
    pub file_id: i64,
    pub path: String,
    pub size_bytes: i64,
    pub deleted_at: i64,
    pub deleted_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteRequest {
    pub group_id: i64,
    pub file_ids: Vec<i64>,
    pub confirm_best: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteResult {
    pub ok: bool,
    pub removed_file_ids: Vec<i64>,
    pub reclaimed_bytes: u64,
    pub detail: String,
    /// Journal batch that recorded this delete; `None` when nothing was journaled.
    #[serde(default)]
    pub batch_id: Option<i64>,
    #[serde(default)]
    pub reject_code: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub params: ParamMap,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoResult {
    pub ok: bool,
    pub group_id: Option<i64>,
    pub restored_file_ids: Vec<i64>,
    pub missing_paths: Vec<String>,
    pub detail: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub params: ParamMap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipOverlap {
    pub clip_file_id: i64,
    pub source_file_id: i64,
    pub matched_scenes: u32,
    pub clip_scenes: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub clip_start_ms: u64,
    pub clip_end_ms: u64,
    pub intro_outro: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionResult {
    pub accepted: bool,
    pub detail: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub params: ParamMap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonEvidenceKind {
    SceneMatch,
    LearnedAlignment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignmentExtent {
    pub left_end_ms: u64,
    pub right_end_ms: u64,
    pub matched_scenes: usize,
    pub clip_scenes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonFrameSide {
    pub file_id: i64,
    pub timestamp_ms: u64,
    pub thumbnail_revision: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonSegment {
    pub left_start_ms: u64,
    pub left_end_ms: u64,
    pub right_start_ms: u64,
    pub right_end_ms: u64,
    pub matched_scenes: u32,
    pub total_scenes: u32,
    #[serde(default)]
    pub intro_outro: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureMatchSource {
    Phash,
    Learned,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioMatchStatus {
    Confirmed,
    Mismatch,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlignmentContinuity {
    Continuous,
    Fragmented,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonEvidenceSummary {
    pub picture_source: PictureMatchSource,
    pub matched_scenes: u32,
    pub total_scenes: u32,
    pub audio_status: AudioMatchStatus,
    #[serde(default)]
    pub audio_similarity_x1000: Option<u32>,
    pub continuity: AlignmentContinuity,
    pub max_gap_ms: u64,
    pub static_background_caution: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonSceneSample {
    pub left_timestamp_ms: u64,
    pub right_timestamp_ms: u64,
    pub left_thumbnail_revision: String,
    pub right_thumbnail_revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonFramePair {
    pub left: ComparisonFrameSide,
    pub right: ComparisonFrameSide,
    pub kind: ComparisonEvidenceKind,
    pub alignment: Option<AlignmentExtent>,
    #[serde(default)]
    pub segments: Vec<ComparisonSegment>,
    pub summary: ComparisonEvidenceSummary,
    #[serde(default)]
    pub differing_scenes: Vec<ComparisonSceneSample>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum LogLevel {
    Error = 1,
    Warn = 2,
    #[default]
    Info = 3,
    Debug = 4,
    Trace = 5,
}

/// Effective subscriber default, including an operator-supplied disabled filter.
/// Saved settings still use the five-valued `LogLevel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFilterLevel {
    Off,
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

impl From<LogLevel> for LogFilterLevel {
    fn from(level: LogLevel) -> Self {
        match level {
            LogLevel::Error => Self::Error,
            LogLevel::Warn => Self::Warn,
            LogLevel::Info => Self::Info,
            LogLevel::Debug => Self::Debug,
            LogLevel::Trace => Self::Trace,
        }
    }
}

/// Runtime log filter status reported with settings so the UI can distinguish a saved choice
/// from the currently active default level and indicate whether operator `RUST_LOG` directives
/// are preserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LogFilterStatus {
    pub default_level: LogFilterLevel,
    pub env_default_level: Option<LogFilterLevel>,
    pub has_operator_directives: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum IpcErrorKind {
    BadRequest = 1,
    NotFound = 2,
    Internal = 3,
    Unsupported = 4,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcError {
    pub kind: IpcErrorKind,
    /// Stable lowercase dot-notation code (`busy.*` is retryable). Clients translate it.
    pub code: String,
    /// English fallback text for logs and clients without a translation.
    pub message: String,
    pub params: ParamMap,
}

impl IpcError {
    pub fn new(kind: IpcErrorKind, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind,
            code: code.into(),
            message: message.into(),
            params: ParamMap::new(),
        }
    }

    /// Error from a core error: its stable code and its Display text.
    #[must_use]
    pub fn from_core(kind: IpcErrorKind, err: &dupesift_core::Error) -> Self {
        Self::new(kind, err.code(), err.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CpuThrottle {
    Full,
    #[default]
    Balanced,
    Eco,
}

pub use dupesift_core::types::BestCopyMode;

/// Only fields edited by the client are sent. Nullable values explicitly restore automatic mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingChange {
    AddFolders(Vec<String>),
    RemoveFolders(Vec<String>),
    AutoIndex(bool),
    ExcludeRules(Vec<String>),
    RunOnBoot(bool),
    CpuThrottle(CpuThrottle),
    BestCopyMode(BestCopyMode),
    IdleWorkerCount(Option<u32>),
    IndexingEnabled(bool),
    HwaccelDecode(bool),
    GpuInference(bool),
    DecodeFileBudgetMinutes(u32),
    FolderMatchMode(FolderMatchMode),
    HwaccelDevice(Option<String>),
    LearnedAnalysisEnabled(bool),
    LogLevel(Option<LogLevel>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct DaemonSettings {
    pub scan_folders: Vec<String>,
    pub auto_index: bool,
    pub exclude_rules: Vec<String>,
    pub run_on_boot: bool,
    pub cpu_throttle: CpuThrottle,
    pub best_copy_mode: BestCopyMode,
    pub idle_worker_count: Option<u32>,
    pub cpu_cores: u32,
    pub indexing_enabled: bool,
    pub hwaccel_decode: bool,
    pub gpu_inference: bool,
    /// 파일당 FFmpeg 실행 시간 상한(분). 넘으면 그 파일을 실패로 넘긴다.
    #[serde(default = "default_decode_file_budget_minutes")]
    pub decode_file_budget_minutes: u32,
    #[serde(default)]
    pub folder_match_mode: FolderMatchMode,
    /// Hardware decode device chosen in Options (D3D11 adapter index or DRM render node). `None` is
    /// automatic. `DUPESIFT_HWACCEL_DEVICE` overrides it.
    #[serde(default)]
    pub hwaccel_device: Option<String>,
    /// Learned visual + audio analysis inside the single scan pipeline. Off = standard pHash scan
    /// (exact + re-encoded + partial clips); on = single-pass split-noref learned embeddings plus
    /// post-indexing Level 1 / route L verification and grading.
    #[serde(default)]
    pub learned_analysis_enabled: bool,
    /// User-saved default log level. `None` means no UI choice was saved yet (follow `RUST_LOG`
    /// default directive or `Info`). `Some(level)` takes precedence over a `RUST_LOG` default
    /// directive on startup, while operator per-target/span/field directives are always kept.
    #[serde(default)]
    pub log_level: Option<LogLevel>,
}

impl DaemonSettings {
    #[must_use]
    pub fn precise_scan_enabled(&self) -> bool {
        self.learned_analysis_enabled
    }
}

/// A hardware decode device offered in the Options screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HwaccelDevice {
    /// Value stored in `DaemonSettings::hwaccel_device`.
    pub id: String,
    pub label: String,
    pub available: bool,
    /// Why an unavailable device cannot be used.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderMatchMode {
    #[default]
    All,
    AcrossRootsOnly,
}

fn default_decode_file_budget_minutes() -> u32 {
    dupesift_core::DEFAULT_DECODE_FILE_BUDGET_MINUTES
}

/// Persisted settings envelope: `DSET`, version byte 9, then postcard. Postcard is positional, so a
/// field or enum change needs a new version byte. The released versions are still read so user
/// settings survive the upgrade: 2 (v0.3.x), 4 (v0.4.0-v0.4.1) and 5 (v0.4.2-v0.4.3)
/// (`precise` -> learned analysis on; `fast`/`standard`/`thorough` -> off). Versions 3 and 6-8
/// were only written by development builds and are rejected like any unknown version. The old
/// single `hwaccel_enabled` becomes `hwaccel_decode` only; `gpu_inference` starts off because a
/// GPU provider can crash the server (opt-in, checked out of process before use). Any other
/// shape (no prefix, another version, trailing bytes) is rejected rather than guessed.
const SETTINGS_BLOB_PREFIX: [u8; 5] = *b"DSET\x09";
const SETTINGS_BLOB_PREFIX_V5: [u8; 5] = *b"DSET\x05";
const SETTINGS_BLOB_PREFIX_V4: [u8; 5] = *b"DSET\x04";
const SETTINGS_BLOB_PREFIX_V2: [u8; 5] = *b"DSET\x02";

/// Scan level enum used by DSET v4/v5 blobs. Only `Precise` enables learned analysis.
#[derive(Serialize, Deserialize)]
enum LegacyScanLevel {
    Fast,
    Standard,
    Thorough,
    Precise,
}

impl LegacyScanLevel {
    fn learned(self) -> bool {
        matches!(self, Self::Precise)
    }
}

/// Settings layout of blob version 5 (v0.4.2-v0.4.3).
#[allow(clippy::struct_excessive_bools)]
#[derive(Serialize, Deserialize)]
struct DaemonSettingsV5 {
    scan_folders: Vec<String>,
    auto_index: bool,
    exclude_rules: Vec<String>,
    run_on_boot: bool,
    cpu_throttle: CpuThrottle,
    best_copy_mode: BestCopyMode,
    idle_worker_count: Option<u32>,
    cpu_cores: u32,
    indexing_enabled: bool,
    hwaccel_enabled: bool,
    decode_file_budget_minutes: u32,
    folder_match_mode: FolderMatchMode,
    hwaccel_device: Option<String>,
    scan_level: LegacyScanLevel,
    log_level: Option<LogLevel>,
}

impl From<DaemonSettingsV5> for DaemonSettings {
    fn from(v5: DaemonSettingsV5) -> Self {
        Self {
            scan_folders: v5.scan_folders,
            auto_index: v5.auto_index,
            exclude_rules: v5.exclude_rules,
            run_on_boot: v5.run_on_boot,
            cpu_throttle: v5.cpu_throttle,
            best_copy_mode: v5.best_copy_mode,
            idle_worker_count: v5.idle_worker_count,
            cpu_cores: v5.cpu_cores,
            indexing_enabled: v5.indexing_enabled,
            hwaccel_decode: v5.hwaccel_enabled,
            gpu_inference: false,
            decode_file_budget_minutes: v5.decode_file_budget_minutes,
            folder_match_mode: v5.folder_match_mode,
            hwaccel_device: v5.hwaccel_device,
            learned_analysis_enabled: v5.scan_level.learned(),
            log_level: v5.log_level,
        }
    }
}

/// Settings layout of blob version 4 (v0.4.0-v0.4.1): `DaemonSettingsV5` without `log_level`.
#[allow(clippy::struct_excessive_bools)]
#[derive(Serialize, Deserialize)]
struct DaemonSettingsV4 {
    scan_folders: Vec<String>,
    auto_index: bool,
    exclude_rules: Vec<String>,
    run_on_boot: bool,
    cpu_throttle: CpuThrottle,
    best_copy_mode: BestCopyMode,
    idle_worker_count: Option<u32>,
    cpu_cores: u32,
    indexing_enabled: bool,
    hwaccel_enabled: bool,
    decode_file_budget_minutes: u32,
    folder_match_mode: FolderMatchMode,
    hwaccel_device: Option<String>,
    scan_level: LegacyScanLevel,
}

impl From<DaemonSettingsV4> for DaemonSettings {
    fn from(v4: DaemonSettingsV4) -> Self {
        Self {
            scan_folders: v4.scan_folders,
            auto_index: v4.auto_index,
            exclude_rules: v4.exclude_rules,
            run_on_boot: v4.run_on_boot,
            cpu_throttle: v4.cpu_throttle,
            best_copy_mode: v4.best_copy_mode,
            idle_worker_count: v4.idle_worker_count,
            cpu_cores: v4.cpu_cores,
            indexing_enabled: v4.indexing_enabled,
            hwaccel_decode: v4.hwaccel_enabled,
            gpu_inference: false,
            decode_file_budget_minutes: v4.decode_file_budget_minutes,
            folder_match_mode: v4.folder_match_mode,
            hwaccel_device: v4.hwaccel_device,
            learned_analysis_enabled: v4.scan_level.learned(),
            log_level: None,
        }
    }
}

/// Settings layout of blob version 2 (v0.3.x): `DaemonSettings` without `precise_scan_enabled`.
#[allow(clippy::struct_excessive_bools, dead_code)]
#[derive(Deserialize)]
struct DaemonSettingsV2 {
    scan_folders: Vec<String>,
    auto_index: bool,
    exclude_rules: Vec<String>,
    run_on_boot: bool,
    cpu_throttle: CpuThrottle,
    best_copy_mode: BestCopyMode,
    idle_worker_count: Option<u32>,
    cpu_cores: u32,
    partial_clips_enabled: bool,
    indexing_enabled: bool,
    audio_fingerprint_enabled: bool,
    hwaccel_enabled: bool,
    partial_max_distance: u32,
    decode_file_budget_minutes: u32,
    exact_duplicates_enabled: bool,
    reencoded_duplicates_enabled: bool,
    folder_match_mode: FolderMatchMode,
    hwaccel_device: Option<String>,
}

impl From<DaemonSettingsV2> for DaemonSettings {
    fn from(v2: DaemonSettingsV2) -> Self {
        Self {
            scan_folders: v2.scan_folders,
            auto_index: v2.auto_index,
            exclude_rules: v2.exclude_rules,
            run_on_boot: v2.run_on_boot,
            cpu_throttle: v2.cpu_throttle,
            best_copy_mode: v2.best_copy_mode,
            idle_worker_count: v2.idle_worker_count,
            cpu_cores: v2.cpu_cores,
            indexing_enabled: v2.indexing_enabled,
            hwaccel_decode: v2.hwaccel_enabled,
            gpu_inference: false,
            decode_file_budget_minutes: v2.decode_file_budget_minutes,
            folder_match_mode: v2.folder_match_mode,
            hwaccel_device: v2.hwaccel_device,
            learned_analysis_enabled: false,
            log_level: None,
        }
    }
}

impl DaemonSettings {
    pub fn to_blob(&self) -> Result<Vec<u8>, postcard::Error> {
        let mut out = SETTINGS_BLOB_PREFIX.to_vec();
        out.extend(postcard::to_allocvec(self)?);
        Ok(out)
    }

    #[must_use]
    pub fn from_blob(bytes: &[u8]) -> Option<Self> {
        if let Some(body) = bytes.strip_prefix(&SETTINGS_BLOB_PREFIX) {
            let (settings, rest) = postcard::take_from_bytes(body).ok()?;
            return rest.is_empty().then_some(settings);
        }
        if let Some(body) = bytes.strip_prefix(&SETTINGS_BLOB_PREFIX_V5) {
            let (settings, rest) = postcard::take_from_bytes::<DaemonSettingsV5>(body).ok()?;
            return rest.is_empty().then(|| settings.into());
        }
        if let Some(body) = bytes.strip_prefix(&SETTINGS_BLOB_PREFIX_V4) {
            let (settings, rest) = postcard::take_from_bytes::<DaemonSettingsV4>(body).ok()?;
            return rest.is_empty().then(|| settings.into());
        }
        let body = bytes.strip_prefix(&SETTINGS_BLOB_PREFIX_V2)?;
        let (settings, rest) = postcard::take_from_bytes::<DaemonSettingsV2>(body).ok()?;
        rest.is_empty().then(|| settings.into())
    }
}

impl Default for DaemonSettings {
    fn default() -> Self {
        Self {
            scan_folders: Vec::new(),
            auto_index: true,
            exclude_rules: vec![
                "$RECYCLE.BIN".to_owned(),
                "System Volume Information".to_owned(),
            ],
            run_on_boot: false,
            cpu_throttle: CpuThrottle::Balanced,
            best_copy_mode: BestCopyMode::Archival,
            idle_worker_count: None,
            cpu_cores: 1,
            indexing_enabled: true,
            hwaccel_decode: false,
            gpu_inference: false,
            decode_file_budget_minutes: default_decode_file_budget_minutes(),
            folder_match_mode: FolderMatchMode::All,
            hwaccel_device: None,
            learned_analysis_enabled: false,
            log_level: None,
        }
    }
}

#[cfg(test)]
mod settings_blob_tests {
    use super::*;

    #[test]
    fn v5_scan_levels_map_precise_to_on_and_others_to_off() {
        for (level, expected) in [
            (LegacyScanLevel::Fast, false),
            (LegacyScanLevel::Standard, false),
            (LegacyScanLevel::Thorough, false),
            (LegacyScanLevel::Precise, true),
        ] {
            let v5 = DaemonSettingsV5 {
                scan_folders: vec!["/synthetic/library".into()],
                auto_index: true,
                exclude_rules: vec!["tmp".into()],
                run_on_boot: false,
                cpu_throttle: CpuThrottle::Eco,
                best_copy_mode: BestCopyMode::Archival,
                idle_worker_count: Some(2),
                cpu_cores: 8,
                indexing_enabled: true,
                hwaccel_enabled: false,
                decode_file_budget_minutes: 11,
                folder_match_mode: FolderMatchMode::All,
                hwaccel_device: None,
                scan_level: level,
                log_level: Some(LogLevel::Debug),
            };
            let mut blob = b"DSET\x05".to_vec();
            blob.extend(postcard::to_allocvec(&v5).expect("encode v5"));
            let upgraded = DaemonSettings::from_blob(&blob).expect("upgrade v5");
            assert_eq!(upgraded.learned_analysis_enabled, expected);
            assert_eq!(upgraded.log_level, Some(LogLevel::Debug));
        }
    }

    #[test]
    fn v5_upgrade_preserves_acceleration_and_independent_learned_setting() {
        for enabled in [false, true] {
            let mut blob = b"DSET\x05".to_vec();
            // Empty folders/rules, auto index, balanced, archival, auto workers, 1 core.
            blob.extend([0, 1, 0, 0, 1, 0, 0, 1, 1, u8::from(enabled)]);
            // Decode budget, all folders, device "1", scan level Fast, no log override.
            blob.extend([5, 0, 1, 1, b'1', 0, 0]);
            let settings = DaemonSettings::from_blob(&blob).unwrap();
            assert_eq!(settings.hwaccel_decode, enabled);
            assert!(
                !settings.gpu_inference,
                "GPU inference is opt-in after the upgrade"
            );
            assert!(!settings.learned_analysis_enabled);
            assert_eq!(settings.hwaccel_device.as_deref(), Some("1"));
            let independent = DaemonSettings {
                gpu_inference: !enabled,
                ..settings
            };
            assert_eq!(
                DaemonSettings::from_blob(&independent.to_blob().unwrap()),
                Some(independent)
            );
        }
    }

    /// v0.3.x stored `DSET\x02`. Hand-written postcard bytes, so a reordered or retyped
    /// `DaemonSettingsV2` field breaks this instead of silently resetting a user's settings.
    #[test]
    fn v2_blob_from_v0_3_upgrades_preserving_user_choices() {
        let mut blob = b"DSET\x02".to_vec();
        // scan_folders ["/s"], auto_index off, exclude_rules ["t"], run_on_boot on.
        blob.extend([1, 2, b'/', b's', 0, 1, 1, b't', 1]);
        // Eco, MaxQuality, idle workers Some(3), 6 cores.
        blob.extend([2, 2, 1, 3, 6]);
        // partial clips on, indexing off, audio on, hwaccel on, partial distance 9, budget 7 min.
        blob.extend([1, 0, 1, 1, 9, 7]);
        // exact on, reencoded off, AcrossRootsOnly, device Some("1").
        blob.extend([1, 0, 1, 1, 1, b'1']);
        let settings = DaemonSettings::from_blob(&blob).expect("decode v2");
        assert_eq!(
            settings,
            DaemonSettings {
                scan_folders: vec!["/s".into()],
                auto_index: false,
                exclude_rules: vec!["t".into()],
                run_on_boot: true,
                cpu_throttle: CpuThrottle::Eco,
                best_copy_mode: BestCopyMode::MaxQuality,
                idle_worker_count: Some(3),
                cpu_cores: 6,
                indexing_enabled: false,
                hwaccel_decode: true,
                gpu_inference: false,
                decode_file_budget_minutes: 7,
                folder_match_mode: FolderMatchMode::AcrossRootsOnly,
                hwaccel_device: Some("1".into()),
                learned_analysis_enabled: false,
                log_level: None,
            }
        );
        let mut trailing = blob;
        trailing.push(0);
        assert_eq!(DaemonSettings::from_blob(&trailing), None);
    }

    #[test]
    fn settings_blob_round_trips_and_rejects_other_shapes() {
        let settings = DaemonSettings {
            scan_folders: vec!["/synthetic/library".into()],
            ..DaemonSettings::default()
        };
        let blob = settings.to_blob().unwrap();
        assert_eq!(&blob[..5], b"DSET\x09");
        assert_eq!(DaemonSettings::from_blob(&blob), Some(settings.clone()));
        // Raw postcard (no envelope), another version and trailing bytes are not guessed.
        assert_eq!(
            DaemonSettings::from_blob(&postcard::to_allocvec(&settings).unwrap()),
            None
        );
        // Version 1 and the development-only versions 3 and 6-8 are never interpreted.
        for version in [1, 3, 6, 7, 8] {
            let mut old_version = blob.clone();
            old_version[4] = version;
            assert_eq!(DaemonSettings::from_blob(&old_version), None);
        }
        let mut trailing = blob;
        trailing.push(0);
        assert_eq!(DaemonSettings::from_blob(&trailing), None);
    }

    #[test]
    fn settings_blob_round_trips_all_log_levels_and_upgrades_v4_preserving_all_fields() {
        for level in [
            None,
            Some(LogLevel::Error),
            Some(LogLevel::Warn),
            Some(LogLevel::Info),
            Some(LogLevel::Debug),
            Some(LogLevel::Trace),
        ] {
            let settings = DaemonSettings {
                scan_folders: vec!["/synthetic/media".into()],
                log_level: level,
                ..DaemonSettings::default()
            };
            let blob = settings.to_blob().expect("encode settings");
            assert_eq!(&blob[..5], b"DSET\x09");
            assert_eq!(DaemonSettings::from_blob(&blob), Some(settings));
        }

        // Golden DSET v4 blob produced by commit 545ae69 (`DaemonSettings::to_blob`) for:
        // scan_folders=["/synthetic/a","/synthetic/b"], auto_index=false,
        // exclude_rules=[".cache","tmp"], run_on_boot=true, cpu_throttle=Eco,
        // best_copy_mode=MaxQuality, idle_worker_count=Some(4), cpu_cores=16,
        // indexing_enabled=false, hwaccel_enabled=true, decode_file_budget_minutes=18,
        // folder_match_mode=AcrossRootsOnly, hwaccel_device=Some("2"), scan_level=Precise.
        let golden_v4_hex = concat!(
            "4453455404",
            "02",
            "0c2f73796e7468657469632f61",
            "0c2f73796e7468657469632f62",
            "00",
            "02",
            "062e6361636865",
            "03746d70",
            "01",
            "02",
            "02",
            "0104",
            "10",
            "00",
            "01",
            "12",
            "01",
            "010132",
            "03"
        );
        let mut v4_blob: Vec<u8> = (0..golden_v4_hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&golden_v4_hex[i..i + 2], 16).expect("valid hex"))
            .collect();
        let upgraded = DaemonSettings::from_blob(&v4_blob).expect("upgrade golden v4");
        assert_eq!(
            upgraded.scan_folders,
            vec!["/synthetic/a".to_owned(), "/synthetic/b".to_owned()]
        );
        assert!(!upgraded.auto_index);
        assert_eq!(
            upgraded.exclude_rules,
            vec![".cache".to_owned(), "tmp".to_owned()]
        );
        assert!(upgraded.run_on_boot);
        assert_eq!(upgraded.cpu_throttle, CpuThrottle::Eco);
        assert_eq!(upgraded.best_copy_mode, BestCopyMode::MaxQuality);
        assert_eq!(upgraded.idle_worker_count, Some(4));
        assert_eq!(upgraded.cpu_cores, 16);
        assert!(!upgraded.indexing_enabled);
        assert!(upgraded.hwaccel_decode);
        assert!(!upgraded.gpu_inference);
        assert_eq!(upgraded.decode_file_budget_minutes, 18);
        assert_eq!(upgraded.folder_match_mode, FolderMatchMode::AcrossRootsOnly);
        assert_eq!(upgraded.hwaccel_device.as_deref(), Some("2"));
        assert!(upgraded.learned_analysis_enabled);
        assert_eq!(upgraded.log_level, None);

        v4_blob.push(0xAA);
        assert_eq!(DaemonSettings::from_blob(&v4_blob), None);
    }

    #[test]
    fn learned_analysis_round_trips_and_defaults_off() {
        let enabled = DaemonSettings {
            learned_analysis_enabled: true,
            ..DaemonSettings::default()
        };
        assert_eq!(
            DaemonSettings::from_blob(&enabled.to_blob().unwrap()),
            Some(enabled)
        );
        assert!(!DaemonSettings::default().learned_analysis_enabled);
        assert!(!DaemonSettings::default().precise_scan_enabled());
    }

    #[test]
    fn settings_blob_rejects_removed_background_field_layout() {
        let mut old_blob = DaemonSettings::default().to_blob().unwrap();
        old_blob[4] = 1;
        // The empty scan_folders vector occupies one byte; v1 stored background_enabled next.
        old_blob.insert(6, 1);
        assert_eq!(DaemonSettings::from_blob(&old_blob), None);
    }
}
