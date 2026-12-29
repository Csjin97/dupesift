import type { DeleteMode } from "../model/safe-delete";
import type { EngineStatus } from "../model/engine-status";
import type {
  BackupListState,
  CancelRestoreResult,
  ClipOverlap,
  ComparisonFramePair,
  ContentCluster,
  CrossGroupConflict,
  FailedTask,
  FolderStat,
  OperationArtifact,
  OperationArtifactCleanupResult,
  OperationArtifactPreview,
  ProgressSnapshot,
  MissingHold,
  MissingHoldAction,
  Redownload,
  RelocateFolderOutcome,
  RelocationSuggestion,
  RestorePreview,
  RestoreRequestResult,
  ReviewDecision,
  ReviewPairDecision,
  ReviewStatus,
  TrustLevel,
} from "../model/types";

export interface GroupPageQuery extends ClusterFilter {
  limit: number;
  offset: number;

  onView?: (view: ClusterView) => void;
}

export interface ClusterFilter {
  trust?: TrustLevel;

  review?: ReviewStatus;

  search?: string;

  sort?: ServerClusterSort;
}

export type ServerClusterSort =
  | "members"
  | "max_size"
  | "reclaimable"
  | "match_rate_desc"
  | "match_rate_asc";

export interface DeleteOutcome {

  ok: boolean;

  removedFileIds: number[];

  reclaimedBytes: number;

  detail: string;

  rejectCode: string | null;

  batchId?: number;
  code?: string | null;
  params?: Record<string, string>;
}

export interface DeleteBatchRequest {
  groupId: number;
  fileIds: readonly number[];
  confirmBest?: boolean;
}

export interface UndoOutcome {

  ok: boolean;

  groupId: number | null;

  restoredFileIds: number[];

  missingPaths: string[];

  code?: string | null;

  params?: Record<string, string>;

  detail: string;
}

export interface ClusterTabCounts {
  all: number;
  exact: number;
  veryLikely: number;
  possible: number;
  unreviewed: number;
  hold: number;
  done: number;
}

export interface ClusterView {
  token: string;
  revision: number;
  total: number;
}

export interface ClusterLocation extends ClusterView {
  review: ReviewStatus;
  index: number;
}

export type ClusterChanges =
  | { kind: "reset" }
  | { kind: "unchanged"; base: string }
  | (ClusterView & {
      kind: "delta";
      base: string;
      counts: ClusterTabCounts;
      removed: number[];
      upserts: { index: number; summary: ContentCluster }[];
    });

export interface DataSource {
  listMissingHolds(): Promise<MissingHold[]>;

  resolveMissingHold(dirKey: string, revision: number, action: MissingHoldAction): Promise<void>;

  listRedownloads(): Promise<Redownload[]>;

  countRedownloads(): Promise<number>;

  deleteRedownloaded(fileIds: readonly number[], permanent: boolean): Promise<DeleteOutcome>;

  keepRedownloads(fileIds: readonly number[]): Promise<{ files: number; token: string }>;
  undoKeepRedownloads(token: string): Promise<void>;
  engineStatus(): Promise<EngineStatus>;

  countClusters(trust?: TrustLevel, review?: ReviewStatus, search?: string): Promise<number>;

  clusterTabCounts(trust: TrustLevel | undefined, review: ReviewStatus): Promise<ClusterTabCounts>;

  listClusters(query: GroupPageQuery): Promise<ContentCluster[]>;

  clusterChanges(query: ClusterFilter, base: string, limit?: number): Promise<ClusterChanges>;

  clusterLocate(groupId: number, reviews: readonly ReviewStatus[]): Promise<ClusterLocation | null>;

  thumbnailUrl?(
    fileId: number,
    revision?: string,
    timestampMs?: number,
  ): string | null;

  fetchThumbnail(
    fileId: number,
    signal?: AbortSignal,
    revision?: string,
    timestampMs?: number,
  ): Promise<string | null>;

  comparisonEvidence(
    leftFileId: number,
    rightFileId: number,
    signal?: AbortSignal,
  ): Promise<ComparisonFramePair | null>;

  clusterReclaimableBytes(): Promise<number>;

  bulkDeleteFiles(
    requests: readonly DeleteBatchRequest[],
    mode: DeleteMode,
  ): Promise<DeleteOutcome[]>;

  progress(): Promise<ProgressSnapshot>;

  folderStats(): Promise<FolderStat[]>;

  partialOverlaps(groupIds: readonly number[], signal?: AbortSignal): Promise<ClipOverlap[]>;

  failedTasks(limit: number): Promise<FailedTask[]>;

  crossGroupConflicts(groupIds: readonly number[]): Promise<CrossGroupConflict[]>;

  operationArtifacts(): Promise<OperationArtifact[]>;

  previewOperationArtifactCleanup(artifactIds: readonly string[]): Promise<OperationArtifactPreview>;

  cleanupOperationArtifacts(previewToken: string): Promise<OperationArtifactCleanupResult>;

  undoLastDelete(expectedBatchId?: number): Promise<UndoOutcome>;

  undoDeleteBatches(batchIds: readonly number[]): Promise<UndoOutcome[]>;

  setReviewDecision(fileIds: readonly number[], decision: ReviewDecision): Promise<void>;

  clearReviewDecision(fileIds: readonly number[]): Promise<void>;

  bulkSetReviewDecision(groups: readonly (readonly number[])[], decision: ReviewDecision): Promise<void>;

  bulkClearReviewDecision(groups: readonly (readonly number[])[]): Promise<void>;

  reviewPairDecisions(groups: readonly (readonly number[])[]): Promise<ReviewPairDecision[]>;

  restoreReviewDecisions(
    groups: readonly (readonly number[])[],
    decisions: readonly ReviewPairDecision[],
  ): Promise<void>;

  clearLearnedEmbeddings(): Promise<number>;

  relocateFolder(
    oldPath: string,
    newPath: string,
    apply: boolean,
  ): Promise<RelocateFolderOutcome>;

  suggestRelocation(newPath: string): Promise<RelocationSuggestion>;

  listBackups(signal?: AbortSignal): Promise<BackupListState>;

  previewRestore(name: string, signal?: AbortSignal): Promise<RestorePreview>;

  requestRestore(
    name: string,
    acceptLostUndo?: boolean,
    signal?: AbortSignal,
  ): Promise<RestoreRequestResult>;

  cancelRestore(signal?: AbortSignal): Promise<CancelRestoreResult>;
}
