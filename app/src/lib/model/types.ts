export type TrustLevel = "EXACT" | "VERY_LIKELY" | "POSSIBLE";

export interface FileEntry {

  fileId: number;

  path: string;

  sizeBytes: number;

  width: number;

  height: number;

  durationMs: number;

  bitrateBps: number;

  codec: string;

  container: string;

  thumbnailUrl: string | null;

  thumbnailRevision: string;
}

export type BestCopyReason =
  | "single_copy"
  | "likely_original"
  | "pixels"
  | "encoder"
  | "sharpness"
  | "dct"
  | "bpp"
  | "bitrate"
  | "size"
  | "id";

export interface ModeBestIds {
  archival: number | null;
  space_saving: number | null;
  max_quality: number | null;
  min_size: number | null;
  compatible: number | null;
  max_resolution: number | null;
}

export interface ModeBestReasons {
  archival: BestCopyReason | null;
  space_saving: BestCopyReason | null;
  max_quality: BestCopyReason | null;
  min_size: BestCopyReason | null;
  compatible: BestCopyReason | null;
  max_resolution: BestCopyReason | null;
}

export interface GroupBest {
  groupId: number;
  byMode: ModeBestIds;
  reasonByMode: ModeBestReasons;
}

export interface DuplicateGroup {

  groupId: number;

  trust: TrustLevel;

  bestFileId: number | null;

  bestByMode?: ModeBestIds;

  reasonByMode?: ModeBestReasons;

  members: FileEntry[];

  introOutro?: boolean;

  origin?: "phash" | "learned";
  learnedGrades?: LearnedPairGrade[];
}

export const TRUST_ORDER: readonly TrustLevel[] = [
  "EXACT",
  "VERY_LIKELY",
  "POSSIBLE",
];

export interface ClusterMember extends FileEntry {

  trust: TrustLevel;

  groupId: number;

  extraSimilarCount?: number;
}

export interface ContentCluster {

  clusterId: number;

  representativeTrust: TrustLevel;

  bestFileId: number | null;

  members: ClusterMember[];

  introOutro?: boolean;

  reviewStatus?: ReviewStatus;

  origin?: "phash" | "learned";
  learnedGrades?: LearnedPairGrade[];
  groupBest?: GroupBest[];
}

export type ReviewStatus = "UNREVIEWED" | "HOLD" | "DONE";

export type ReviewDecision = "not_duplicate" | "keep_both" | "hold";

export interface ReviewPairDecision {
  fileA: number;
  fileB: number;
  decision: ReviewDecision;
}

export interface FolderStat {

  rootPath: string;

  lastScanAt: number;

  filesSeen: number;

  bytesSeen: number;
}

export interface ProgressSnapshot {

  pending: number;

  running: number;

  done: number;

  failed: number;

  roots?: Array<{ root: string; pending: number; done: number; failed: number }>;

  cpuUsagePermille?: number;

  rssBytes?: number;

  throughputBytesPerSec?: number;

  pendingBytes?: number;

  currentFiles?: string[];

  partialPending?: number;

  partialRunning?: number;

  partialDone?: number;

  partialSkipped?: Record<string, number>;

  partialFailed?: number;

  folderScanning?: boolean;

  scanDiscovered?: number;

  groupsRevision?: number;

  runState?: RunState;

  runGeneration?: number;

  passDone?: number;

  passTotal?: number;

  passStartedAt?: number;

  lastPassFinishedAt?: number;

  lastPassProcessed?: number;

  lastPassFailed?: number;

  lastPassOutcome?: "none" | "completed" | "failed" | "cancelled";

  missingHolds?: number;

  precisePending?: number;

  preciseDone?: number;

  preciseFailed?: number;

  precisePhase?: PrecisePhase;

  preciseUnavailableReason?: string | null;

  gpuInferenceFallbackReason?: string | null;

  preciseLastPassFinishedAt?: number;

  precisePaused?: boolean;
}

export type PrecisePhase = "idle" | "extracting" | "verifying" | "unavailable";

export type LogLevel = "error" | "warn" | "info" | "debug" | "trace";
export type LogFilterLevel = LogLevel | "off";

export interface LogFilterStatus {
  defaultLevel: LogFilterLevel;
  envDefaultLevel: LogFilterLevel | null;
  hasOperatorDirectives: boolean;
}

export interface LearnedPairGrade {
  fileA: number;
  fileB: number;
  grade: "CONFIRMED" | "NEEDS_REVIEW";
}

export type ComparisonEvidenceKind = "scene_match" | "learned_alignment";

export type PictureMatchSource = "phash" | "learned" | "both";
export type AudioMatchStatus = "confirmed" | "mismatch" | "unavailable";
export type AlignmentContinuity = "continuous" | "fragmented" | "none";

export interface ComparisonSegment {
  leftStartMs: number;
  leftEndMs: number;
  rightStartMs: number;
  rightEndMs: number;
  matchedScenes: number;
  totalScenes: number;
  introOutro: boolean;
}

export interface ComparisonEvidenceSummary {
  pictureSource: PictureMatchSource;
  matchedScenes: number;
  totalScenes: number;
  audioStatus: AudioMatchStatus;
  audioSimilarityX1000?: number;
  continuity: AlignmentContinuity;
  maxGapMs: number;
  staticBackgroundCaution: boolean;
}

export interface ComparisonSceneSample {
  leftTimestampMs: number;
  rightTimestampMs: number;
  leftThumbnailRevision: string;
  rightThumbnailRevision: string;
}

export interface ComparisonFrameSide {
  fileId: number;
  timestampMs: number;
  thumbnailRevision: string;
}

export interface ComparisonAlignment {
  leftEndMs: number;
  rightEndMs: number;
  matchedScenes: number;
  clipScenes: number;
}

export interface ComparisonFramePair {
  left: ComparisonFrameSide;
  right: ComparisonFrameSide;
  kind: ComparisonEvidenceKind;
  alignment?: ComparisonAlignment;
  segments: ComparisonSegment[];
  summary: ComparisonEvidenceSummary;
  differingScenes: ComparisonSceneSample[];
}

export interface DirectoryEntry {
  name: string;
  path: string;
  hasSubdirs: boolean;
}

export interface BrowseDirectoryResult {
  currentPath: string;
  parentPath: string | null;
  basePath: string;
  entries: DirectoryEntry[];
  exists: boolean;
  readable: boolean;
  error: string | null;
  code?: string | null;
  params?: Record<string, string>;
}

export type RunState = "idle" | "running" | "paused" | "stopping";

export interface FailedTask {

  taskId: number;

  path: string;

  reason: string;

  attempts: number;
}

export interface GroupRole {

  groupId: number;

  trust: TrustLevel;

  isBest: boolean;
}

export interface CrossGroupConflict {

  fileId: number;

  path: string;

  memberships: GroupRole[];
}

export type OperationArtifactKind = "backup" | "original_archive" | "unverified";

export interface OperationArtifact {
  artifactId: string;
  operationId: string | null;
  kind: OperationArtifactKind;
  sizeBytes: number;
  cleanupAllowed: boolean;
  blockedReason: string | null;
}

export interface OperationArtifactPreview {
  previewToken: string;
  expiresAtUnixMs: number;
  totalBytes: number;
  artifacts: OperationArtifact[];
}

export interface OperationArtifactCleanupResult {
  attemptId: string;
  status: "completed" | "partial" | "rejected";
  entries: Array<{
    artifactId: string;
    deletedFiles: number;
    remainingFiles: number;
    errorCode: string | null;
  }>;
}

export interface MissingHold {
  dirKey: string;
  dirPath: string;
  fileCount: number;
  revision: number;
  firstSeenAt: number;
  lastSeenAt: number;
  lastOnlineAt: number | null;
}

export type MissingHoldAction = "confirm_removed" | "keep";

export const RELOCATE_REFUSAL_CODES = [
  "RELOCATE_NOT_REGISTERED",
  "RELOCATE_NOT_ABSOLUTE",
  "RELOCATE_SOURCE_ONLINE",
  "RELOCATE_TARGET_UNREADABLE",
  "RELOCATE_OVERLAPS_REGISTERED",
  "RELOCATE_OVERLAPPING",
  "RELOCATE_TARGET_IN_USE",
  "RELOCATE_TASK_RUNNING",
  "RELOCATE_DELETE_PENDING",
  "RELOCATE_STAGING_CONFLICT",
] as const;

export type RelocateRefusalCode = (typeof RELOCATE_REFUSAL_CODES)[number];

export type RelocateFolderOutcome =
  | {
      accepted: true;
      applied: boolean;
      files: number;
      staging: number;
    }
  | {
      accepted: false;
      code: string | null;
    };

export type RelocationSuggestion =
  | {
      suggested: true;
      oldPath: string;
      matched: number;
      sampled: number;
    }
  | {
      suggested: false;
    };

export type BackupKind =
  | "after_delete"
  | "before_update"
  | "before_rebuild"
  | "before_restore";

export type RestoreRefusalCode =
  | "restore.backup_not_found"
  | "restore.backup_unreadable"
  | "restore.backup_changed"
  | "restore.pending_deletes"
  | "restore.undoable_deletes"
  | "restore.update_running";

export type RestoreOutcomeCode = RestoreRefusalCode | "restore.failed";

export interface BackupEntry {
  name: string;
  kind: BackupKind;
  createdAt: number;
  sizeBytes: number;
  schemaVersion: number | null;
  restorable: boolean;
}

export interface PendingRestore {
  name: string;
  requestedAt: number;
}

export interface RestoreOutcome {
  name: string;
  ok: boolean;
  code: RestoreOutcomeCode | null;
  reason: string | null;
  finishedAt: number;
  beforeRestore: string | null;
}

export interface BackupListState {
  backups: BackupEntry[];
  pendingRestore: PendingRestore | null;
  lastRestore: RestoreOutcome | null;
}

export interface BackupLibrarySummary {
  schemaVersion: number;
  files: number;
  decisions: number;
  folders: string[];
}

export interface RestoreRefusal {
  code: RestoreRefusalCode;
  params: Record<string, string>;
}

export interface RestorePreview {
  name: string;
  backup: BackupLibrarySummary;
  current: BackupLibrarySummary | null;
  foldersAdded: string[];
  foldersRemoved: string[];
  needsUpdate: boolean;
  undoableDeletes: number;
  refusal: RestoreRefusal | null;
}

export interface RestoreRequestResult extends RestorePreview {
  restartRequired: true;
}

export interface CancelRestoreResult {
  cancelled: boolean;
}

export interface Redownload {
  fileId: number;
  path: string;
  sizeBytes: number;
  deletedAt: number;
  deletedPath: string;
}

export interface ClipOverlap {

  clipFileId: number;

  sourceFileId: number;

  matchedScenes: number;

  clipScenes: number;

  startMs: number;

  endMs: number;

  clipStartMs: number;

  clipEndMs: number;

  introOutro?: boolean;
}
