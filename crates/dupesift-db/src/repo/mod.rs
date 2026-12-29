mod analysis_state;
mod codec_sql;
mod daemon_settings;
mod delete_journal;
mod duplicate_groups;
mod files;
mod fingerprint_signals;
mod fingerprints;
mod learned_embeddings;
mod learned_relations;
mod missing_holds;
mod near_index;
mod partial_mih;
mod progress;
mod regroup_queue;
mod relocation;
mod reset;
mod review_decisions;
mod scan_checkpoint;
mod scan_state;
mod similarity_edges;
mod system_metadata;
mod task_queue;
mod u64_sql;
mod whole_index;

pub use analysis_state::{AnalysisStateRepo, MissingAnalysis};
pub use daemon_settings::DaemonSettingsRepo;
#[cfg(any(test, feature = "test-support"))]
pub use delete_journal::NewDeleteBatch;
pub use delete_journal::{
    BatchFileRole, DeleteBatch, DeleteBatchFile, DeleteBatchKind, DeleteBatchLinkKind,
    DeleteBatchMode, DeleteJournalRepo,
};
pub use duplicate_groups::{DuplicateGroup, DuplicateGroupsRepo, GroupMemberRecord, TrustLevel};
pub use files::{
    FilePreviewRecord, FileRecord, FilesRepo, KeptRedownload, NewFile, PeerHashUpdate,
    RedownloadRecord,
};
pub use fingerprint_signals::{FingerprintSignals, FingerprintSignalsRepo, PendingAudioFile};
pub use fingerprints::{Fingerprint, FingerprintsRepo, PartialSkipMarker};
pub use learned_embeddings::{
    LearnedEmbedding, LearnedEmbeddingCounts, LearnedEmbeddingMarker, LearnedEmbeddingsRepo,
    LearnedVectors, PendingEmbeddingFile, SourceVersion, decode_phashes, encode_phashes,
};
pub use learned_relations::{LearnedRelation, LearnedRelationsRepo, ReconcileOutcome};
pub use missing_holds::{HeldFiles, MissingHoldRecord, MissingHoldsRepo};
pub use near_index::{NearBandPosting, NearIndexRepo, NearQueryKey};
pub use partial_mih::{
    PARTIAL_COLD_CHECKPOINT_KEY, PARTIAL_INDEX_PARAMS_FP_KEY, PARTIAL_INDEX_RECONCILED_KEY,
    PartialMihRepo,
};
pub use progress::{ProgressRepo, ProgressTotals, RootProgressTotals};
pub use regroup_queue::RegroupQueueRepo;
pub use relocation::{RelocationOutcome, RelocationRefusal, RelocationRepo, rebase_storage};
pub use reset::ResetRepo;
pub use review_decisions::{
    ReviewDecision, ReviewDecisionsRepo, ReviewPair, StagingReviewDecision,
};
pub use scan_checkpoint::ScanCheckpointRepo;
pub use scan_state::{ScanStateEntry, ScanStateRepo};
pub use similarity_edges::{
    DirectPairRelation, PartialEdgeSpan, PossibleMatchRateRow, SimilarityEdge, SimilarityEdgesRepo,
};
pub use system_metadata::SystemMetadataRepo;
pub use task_queue::{NewTask, ReadyTaskCursor, Task, TaskQueueRepo, TaskState};
pub use whole_index::WholeIndexRepo;
