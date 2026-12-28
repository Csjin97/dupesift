#![forbid(unsafe_code)]
#![allow(missing_docs)]

pub mod protocol;

pub const DEFAULT_HTTP_PORT: u16 = 8080;

/// `DUPESIFT_API_TOKEN`, trimmed; unset or blank means no token. Shared by server and CLI.
#[must_use]
pub fn api_token_from_env() -> Option<String> {
    std::env::var("DUPESIFT_API_TOKEN")
        .ok()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
}

pub use protocol::{
    Action, ActionResult, AlignmentContinuity, AudioMatchStatus, BestCopyMode, BestCopyReason,
    ClipOverlap, ClusterLocation, ClusterMemberDetail, ClusterStats, ClusterSummary,
    ClusterTabCounts, ComparisonEvidenceKind, ComparisonEvidenceSummary, ComparisonFramePair,
    ComparisonFrameSide, ComparisonSceneSample, ComparisonSegment, CpuThrottle, CrossGroupConflict,
    DaemonSettings, DeleteRequest, DeleteResult, FailedTask, FileDetail, FolderMatchMode,
    FolderStat, GroupBest, GroupRole, HwaccelDevice, IpcError, IpcErrorKind, LearnedGrade,
    LearnedPairGrade, LinkKind, LogFilterLevel, LogFilterStatus, LogLevel, MAX_SAFE_TIMESTAMP_MS,
    MissingHold, MissingHoldAction, ModeBestIds, ModeBestReasons, ParamMap, PictureMatchSource,
    PrecisePhase, ProgressSnapshot, Redownload, Request, Response, RootProgress, TrustLevel,
    UndoResult, is_valid_timestamp_ms,
};

pub trait RequestHandler: Send + Sync + 'static {
    fn handle(&self, request: Request) -> Reply;
}

/// One response per request.
pub struct Reply(pub Response);

impl Reply {
    #[must_use]
    pub fn single(response: Response) -> Self {
        Self(response)
    }
}
