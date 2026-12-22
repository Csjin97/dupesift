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
