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
  /** Request an anchor for this page without changing legacy array-only callers. */
  onView?: (view: ClusterView) => void;
}

export interface ClusterFilter {
  trust?: TrustLevel;

  review?: ReviewStatus;

  /** 경로 일부(대소문자 무시) 또는 묶음 ID. 아직 불러오지 않은 묶음까지 서버가 거른다. */
  search?: string;

  /** 서버가 전체 목록을 정렬한다. "reclaimable"은 서버의 최고 사본 기준 정리 가능 용량(탭 통계와 같은 값)이다. */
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
  /** Journal batch of this delete; pass it to `undoLastDelete` so only this delete is undone. */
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

  /** 화면이 본 revision과 서버 상태가 다르면 `MISSING_HOLD_STALE` 오류로 거부된다. */
  resolveMissingHold(dirKey: string, revision: number, action: MissingHoldAction): Promise<void>;

  listRedownloads(): Promise<Redownload[]>;

  countRedownloads(): Promise<number>;

  deleteRedownloaded(fileIds: readonly number[], permanent: boolean): Promise<DeleteOutcome>;

  /** 다시 나타난 영상을 유지한다. 더 새로운 삭제 기록이 같은 내용을 다시 찾을 때까지 목록에서 빠진다. */
  keepRedownloads(fileIds: readonly number[]): Promise<{ files: number; token: string }>;
  undoKeepRedownloads(token: string): Promise<void>;
  engineStatus(): Promise<EngineStatus>;

  countClusters(trust?: TrustLevel, review?: ReviewStatus, search?: string): Promise<number>;

  /** 현재 신뢰도·검토 탭 조합에 해당하는 7개 탭 배지 집계를 단일 RPC로 조회한다. */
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

  /** 업데이트가 남긴 복구 자료 목록. 정리 불가 항목도 이유와 함께 돌려준다. */
  operationArtifacts(): Promise<OperationArtifact[]>;

  /** 정리 미리보기. 받은 토큰은 한 번만, 만료 전까지만 쓸 수 있다. */
  previewOperationArtifactCleanup(artifactIds: readonly string[]): Promise<OperationArtifactPreview>;

  /** 사용자가 미리보기를 확인한 뒤에만 부른다. 자동 재시도하지 않는다. */
  cleanupOperationArtifacts(previewToken: string): Promise<OperationArtifactCleanupResult>;

  /**
   * Undo the newest delete. With `expectedBatchId` the server refuses
   * (`UNDO_BATCH_SUPERSEDED`) when a newer delete was made elsewhere.
   */
  undoLastDelete(expectedBatchId?: number): Promise<UndoOutcome>;

  /**
   * Undo multiple delete batches (array ends with the newest batch) in one RPC.
   * Results are returned in execution order (newest first), stopping after the
   * first result with `ok: false`.
   */
  undoDeleteBatches(batchIds: readonly number[]): Promise<UndoOutcome[]>;

  /** `fileIds` 사이의 모든 파일 쌍에 리뷰 판단을 저장한다. */
  setReviewDecision(fileIds: readonly number[], decision: ReviewDecision): Promise<void>;

  /** `fileIds` 사이의 모든 파일 쌍에서 리뷰 판단을 지운다. */
  clearReviewDecision(fileIds: readonly number[]): Promise<void>;

  /** 여러 묶음의 파일 쌍에 리뷰 판단을 단일 트랜잭션으로 일괄 저장한다. */
  bulkSetReviewDecision(groups: readonly (readonly number[])[], decision: ReviewDecision): Promise<void>;

  /** 여러 묶음의 파일 쌍에서 리뷰 판단을 단일 트랜잭션으로 일괄 해제한다. */
  bulkClearReviewDecision(groups: readonly (readonly number[])[]): Promise<void>;

  /** 각 묶음의 파일 사이에 지금 유효한 쌍 판단. 판단 전에 읽어 두면 되돌릴 수 있다. */
  reviewPairDecisions(groups: readonly (readonly number[])[]): Promise<ReviewPairDecision[]>;

  /** 각 묶음의 쌍 판단을 모두 지우고 `decisions`만 다시 쓴다(한 트랜잭션). */
  restoreReviewDecisions(
    groups: readonly (readonly number[])[],
    decisions: readonly ReviewPairDecision[],
  ): Promise<void>;

  /** 정밀 검사 신경망 임베딩 캐시를 삭제한다. 삭제된 레코드 수를 반환한다. */
  clearLearnedEmbeddings(): Promise<number>;

  /** 등록 폴더를 새 경로로 옮긴다(`apply: false`는 미리보기만 수행). */
  relocateFolder(
    oldPath: string,
    newPath: string,
    apply: boolean,
  ): Promise<RelocateFolderOutcome>;

  /** 새 폴더가 오프라인 상태인 기존 등록 폴더의 이동 사본인지 제안한다. */
  suggestRelocation(newPath: string): Promise<RelocationSuggestion>;

  /** 백업 폴더의 백업 목록, 예약된 복원, 마지막 복원 결과를 조회한다(부트스트랩 경로). */
  listBackups(signal?: AbortSignal): Promise<BackupListState>;

  /** 선택한 백업으로 복원할 때의 변경 사항을 미리 본다(부트스트랩 경로). */
  previewRestore(name: string, signal?: AbortSignal): Promise<RestorePreview>;

  /** 다음 시작 시 적용할 백업 복원을 예약한다(부트스트랩 경로). */
  requestRestore(
    name: string,
    acceptLostUndo?: boolean,
    signal?: AbortSignal,
  ): Promise<RestoreRequestResult>;

  /** 아직 시작되지 않은 복원 예약을 취소한다(부트스트랩 경로). */
  cancelRestore(signal?: AbortSignal): Promise<CancelRestoreResult>;
}
