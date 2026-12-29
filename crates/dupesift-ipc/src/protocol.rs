use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const PROTOCOL_VERSION: u32 = 76;

pub const PRODUCT_ID: &str = "dupesift";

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

        review: Option<ReviewStatus>,
    },
    ClusterStats {
        trust: Option<TrustLevel>,
        review: Option<ReviewStatus>,
    },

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

    FolderStats,
    OperationArtifactList,
    OperationArtifactPreview {
        artifact_ids: Vec<String>,
    },
    ListRedownloads,

    CountRedownloads,

    ListHwaccelDevices,

    ListMissingHolds,

    ComparisonEvidence {
        left_file_id: i64,
        right_file_id: i64,
    },

    ReviewPairDecisions {
        groups: Vec<Vec<i64>>,
    },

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

        #[serde(default)]
        limit: Option<u32>,
    },

    ClusterLocate {
        group_id: i64,
        reviews: Vec<ReviewStatus>,
    },

    ClusterSearchStats {
        trust: Option<TrustLevel>,
        review: Option<ReviewStatus>,
        search: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClusterSort {

    Members,

    MaxSize,

    Reclaimable,

    MatchRateDesc,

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

    #[serde(default)]
    pub groups_revision: u64,
    #[serde(default)]
    pub run_state: RunState,
    #[serde(default)]
    pub run_generation: u64,

    #[serde(default)]
    pub pass_done: u64,
    #[serde(default)]
    pub pass_total: u64,

    #[serde(default)]
    pub pass_started_at: i64,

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

    #[serde(default)]
    pub missing_holds: u32,

    #[serde(default)]
    pub precise_pending: u64,
    #[serde(default)]
    pub precise_done: u64,
    #[serde(default)]
    pub precise_failed: u64,

    #[serde(default)]
    pub precise_phase: PrecisePhase,

    #[serde(default)]
    pub precise_unavailable_reason: Option<String>,

    #[serde(default)]
    pub precise_last_pass_finished_at: i64,

    #[serde(default)]
    pub precise_paused: bool,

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PassOutcome {
    #[default]
    None,
    Completed,
    Failed,
    Cancelled,
}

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

    pub thumbnail_revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FolderStat {
    pub root_path: String,
    pub last_scan_at: i64,
    pub files_seen: u64,
    pub bytes_seen: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BestCopyReason {

    SingleCopy,

    LikelyOriginal,

    Pixels,

    Encoder,

    Sharpness,

    Dct,

    Bpp,

    Bitrate,

    Size,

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum ReviewStatus {

    Unreviewed = 1,

    Hold = 2,

    Done = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum ReviewDecision {

    NotDuplicate = 1,

    KeepBoth = 2,

    Hold = 3,
}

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

    ResetAll,

    SetReviewDecision {
        file_ids: Vec<i64>,
        decision: ReviewDecision,
    },

    ClearReviewDecision {
        file_ids: Vec<i64>,
    },

    BulkSetReviewDecision {
        groups: Vec<Vec<i64>>,
        decision: ReviewDecision,
    },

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

    ResolveMissingHold {
        dir_key: String,
        revision: i64,
        action: MissingHoldAction,
    },
    ClearLearnedEmbeddings,
    SetPrecisePaused {
        paused: bool,
    },

    RestoreReviewDecisions {
        groups: Vec<Vec<i64>>,
        decisions: Vec<ReviewPairDecision>,
    },

    RelocateFolder {
        old: String,
        new: String,
        #[serde(default)]
        apply: bool,
    },

    SuggestRelocation {
        new: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingHoldAction {

    ConfirmRemoved,

    Keep,
}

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

    pub code: String,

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

    #[serde(default = "default_decode_file_budget_minutes")]
    pub decode_file_budget_minutes: u32,
    #[serde(default)]
    pub folder_match_mode: FolderMatchMode,

    #[serde(default)]
    pub hwaccel_device: Option<String>,

    #[serde(default)]
    pub learned_analysis_enabled: bool,

    #[serde(default)]
    pub log_level: Option<LogLevel>,
}

impl DaemonSettings {
    #[must_use]
    pub fn precise_scan_enabled(&self) -> bool {
        self.learned_analysis_enabled
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HwaccelDevice {

    pub id: String,
    pub label: String,
    pub available: bool,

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

const SETTINGS_BLOB_PREFIX: [u8; 5] = *b"DSET\x09";
const SETTINGS_BLOB_PREFIX_V5: [u8; 5] = *b"DSET\x05";
const SETTINGS_BLOB_PREFIX_V4: [u8; 5] = *b"DSET\x04";
const SETTINGS_BLOB_PREFIX_V2: [u8; 5] = *b"DSET\x02";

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

            blob.extend([0, 1, 0, 0, 1, 0, 0, 1, 1, u8::from(enabled)]);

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

    #[test]
    fn v2_blob_from_v0_3_upgrades_preserving_user_choices() {
        let mut blob = b"DSET\x02".to_vec();

        blob.extend([1, 2, b'/', b's', 0, 1, 1, b't', 1]);

        blob.extend([2, 2, 1, 3, 6]);

        blob.extend([1, 0, 1, 1, 9, 7]);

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

        assert_eq!(
            DaemonSettings::from_blob(&postcard::to_allocvec(&settings).unwrap()),
            None
        );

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

        old_blob.insert(6, 1);
        assert_eq!(DaemonSettings::from_blob(&old_blob), None);
    }
}
