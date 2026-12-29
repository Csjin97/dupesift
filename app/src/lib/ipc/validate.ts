

import type { EngineStatus } from "../model/engine-status";

/** Product identifier the server sends in `ping_daemon`; anything else is another program. */
export const PRODUCT_ID = "dupesift";

export const WIRE_TRUST_LEVELS = ["Exact", "VeryLikely", "Possible"] as const;
export type WireTrustLevel = (typeof WIRE_TRUST_LEVELS)[number];

export const WIRE_REVIEW_STATUSES = ["Unreviewed", "Hold", "Done"] as const;
export type WireReviewStatus = (typeof WIRE_REVIEW_STATUSES)[number];

export const WIRE_BEST_COPY_REASONS = [
  "single_copy",
  "likely_original",
  "pixels",
  "encoder",
  "sharpness",
  "dct",
  "bpp",
  "bitrate",
  "size",
  "id",
] as const;
export type WireBestCopyReason = (typeof WIRE_BEST_COPY_REASONS)[number];

export interface WireModeBestIds {
  archival: number | null;
  space_saving: number | null;
  max_quality: number | null;
  min_size: number | null;
  compatible: number | null;
  max_resolution: number | null;
}

export interface WireModeBestReasons {
  archival: WireBestCopyReason | null;
  space_saving: WireBestCopyReason | null;
  max_quality: WireBestCopyReason | null;
  min_size: WireBestCopyReason | null;
  compatible: WireBestCopyReason | null;
  max_resolution: WireBestCopyReason | null;
}

export interface WireGroupBest {
  group_id: number;
  by_mode: WireModeBestIds;
  reason_by_mode: WireModeBestReasons;
}

export interface WireLearnedPairGrade {
  file_a: number;
  file_b: number;
  grade: "CONFIRMED" | "NEEDS_REVIEW";
}

export interface WireComparisonAlignment {
  left_end_ms: number;
  right_end_ms: number;
  matched_scenes: number;
  clip_scenes: number;
}

export function validateEngineStatus(raw: unknown): EngineStatus {
  const cmd = "engine_status";
  const o = expectObject(cmd, "(root)", raw);
  const state = o.state;
  if (state !== "starting" && state !== "running" && state !== "degraded" && state !== "shutting_down" && state !== "failed") {
    throw new IpcValidationError(cmd, "state", state);
  }
  return {
    state,
    message: expectStringOrNull(cmd, "message", o.message),
    ffmpeg_available: expectBoolean(cmd, "ffmpeg_available", o.ffmpeg_available),
    db_accessible: expectBoolean(cmd, "db_accessible", o.db_accessible),
    matching: o.matching === undefined ? false : expectBoolean(cmd, "matching", o.matching),
  };
}

export class IpcValidationError extends Error {
  constructor(
    public readonly command: string,
    public readonly field: string,
    public readonly received: unknown,
  ) {
    super(
      `IPC '${command}' validation failed: field '${field}' unexpected ` +
        `(received: ${JSON.stringify(received)})`,
    );
    this.name = "IpcValidationError";
  }
}


function expectNumber(cmd: string, field: string, v: unknown): number {
  if (typeof v !== "number") throw new IpcValidationError(cmd, field, v);
  return v;
}

function expectNumberOptional(
  cmd: string,
  field: string,
  v: unknown,
): number | undefined {
  if (v === undefined) return undefined;
  if (typeof v !== "number") throw new IpcValidationError(cmd, field, v);
  return v;
}

function expectNumberOrNull(
  cmd: string,
  field: string,
  v: unknown,
): number | null {
  if (v !== null && typeof v !== "number")
    throw new IpcValidationError(cmd, field, v);
  return v as number | null;
}

function expectNumberOrNullOptional(
  cmd: string,
  field: string,
  v: unknown,
): number | null | undefined {
  if (v === undefined) return undefined;
  return expectNumberOrNull(cmd, field, v);
}

function expectSafeIntegerOrNullOptional(
  cmd: string,
  field: string,
  v: unknown,
): number | null | undefined {
  if (v === undefined || v === null) return v;
  if (typeof v !== "number" || !Number.isSafeInteger(v)) {
    throw new IpcValidationError(cmd, field, v);
  }
  return v;
}

function expectBoolean(cmd: string, field: string, v: unknown): boolean {
  if (typeof v !== "boolean") throw new IpcValidationError(cmd, field, v);
  return v;
}

function expectBooleanOptional(
  cmd: string,
  field: string,
  v: unknown,
): boolean | undefined {
  if (v === undefined) return undefined;
  if (typeof v !== "boolean") throw new IpcValidationError(cmd, field, v);
  return v;
}

function expectString(cmd: string, field: string, v: unknown): string {
  if (typeof v !== "string") throw new IpcValidationError(cmd, field, v);
  return v;
}

const FOLDER_MATCH_MODES = ["all", "across_roots_only"] as const;

function expectFolderMatchMode(cmd: string, v: unknown): (typeof FOLDER_MATCH_MODES)[number] {
  return expectOneOf(cmd, "folder_match_mode", v, FOLDER_MATCH_MODES);
}

function expectStringOrNull(
  cmd: string,
  field: string,
  v: unknown,
): string | null {
  if (v !== null && typeof v !== "string")
    throw new IpcValidationError(cmd, field, v);
  return v as string | null;
}

function expectArray(cmd: string, field: string, v: unknown): unknown[] {
  if (!Array.isArray(v)) throw new IpcValidationError(cmd, field, v);
  return v;
}

function expectStringArray(
  cmd: string,
  field: string,
  v: unknown,
): string[] {
  const arr = expectArray(cmd, field, v);
  arr.forEach((item, i) => {
    if (typeof item !== "string")
      throw new IpcValidationError(cmd, `${field}[${i}]`, item);
  });
  return arr as string[];
}

function expectObject(
  cmd: string,
  field: string,
  v: unknown,
): Record<string, unknown> {
  if (typeof v !== "object" || v === null || Array.isArray(v))
    throw new IpcValidationError(cmd, field, v);
  return v as Record<string, unknown>;
}

const RUN_STATES = ["idle", "running", "paused", "stopping"] as const;
export type RunState = (typeof RUN_STATES)[number];

function expectRunStateOptional(
  cmd: string,
  field: string,
  v: unknown,
): RunState | undefined {
  return v === undefined ? undefined : expectOneOf(cmd, field, v, RUN_STATES);
}

const PASS_OUTCOMES = ["none", "completed", "failed", "cancelled"] as const;
export type PassOutcome = (typeof PASS_OUTCOMES)[number];

function expectPassOutcomeOptional(
  cmd: string,
  field: string,
  v: unknown,
): PassOutcome | undefined {
  return v === undefined ? undefined : expectOneOf(cmd, field, v, PASS_OUTCOMES);
}

const PRECISE_PHASES = ["idle", "extracting", "verifying", "unavailable"] as const;
export type WirePrecisePhase = (typeof PRECISE_PHASES)[number];

function expectPrecisePhaseOptional(
  cmd: string,
  field: string,
  v: unknown,
): WirePrecisePhase | undefined {
  return v === undefined ? undefined : expectOneOf(cmd, field, v, PRECISE_PHASES);
}

const LOG_LEVELS = ["error", "warn", "info", "debug", "trace"] as const;
export type WireLogLevel = (typeof LOG_LEVELS)[number];

function expectLogLevel(cmd: string, field: string, v: unknown): WireLogLevel {
  return expectOneOf(cmd, field, v, LOG_LEVELS);
}

function expectLogLevelOrNull(
  cmd: string,
  field: string,
  v: unknown,
): WireLogLevel | null {
  if (v === null) return null;
  return expectLogLevel(cmd, field, v);
}

function expectLogLevelOrNullOptional(
  cmd: string,
  field: string,
  v: unknown,
): WireLogLevel | null | undefined {
  if (v === undefined) return undefined;
  return expectLogLevelOrNull(cmd, field, v);
}

function expectTimestampMs(cmd: string, field: string, v: unknown): number {
  if (typeof v !== "number" || !Number.isSafeInteger(v) || v < 0) {
    throw new IpcValidationError(cmd, field, v);
  }
  return v;
}

function expectNumberRecordOptional(
  cmd: string,
  field: string,
  v: unknown,
): Record<string, number> | undefined {
  if (v === undefined) return undefined;
  const o = expectObject(cmd, field, v);
  const out: Record<string, number> = {};
  for (const [key, value] of Object.entries(o)) {
    out[key] = expectNumber(cmd, `${field}.${key}`, value);
  }
  return out;
}



export interface WireProgressSnapshot {
  pending: number;
  running: number;
  done: number;
  failed: number;
  cpu_usage_permille?: number;
  rss_bytes?: number;
  throughput_bytes_per_sec?: number;
  pending_bytes?: number;
  current_files?: string[];
  partial_pending?: number;
  partial_running?: number;
  partial_done?: number;
  partial_skipped?: Record<string, number>;
  partial_failed?: number;
  roots?: Array<{ root: string; pending: number; done: number; failed: number }>;
  folder_scanning?: boolean;
  scan_discovered?: number;
  groups_revision?: number;
  run_state?: RunState;
  run_generation?: number;
  pass_done?: number;
  pass_total?: number;
  pass_started_at?: number;
  last_pass_finished_at?: number;
  last_pass_processed?: number;
  last_pass_failed?: number;
  last_pass_outcome?: PassOutcome;
  missing_holds?: number;
  precise_pending?: number;
  precise_done?: number;
  precise_failed?: number;
  precise_phase?: WirePrecisePhase;
  precise_unavailable_reason?: string | null;
  gpu_inference_fallback_reason?: string | null;
  precise_last_pass_finished_at?: number;
  precise_paused?: boolean;
}

export function validateProgressSnapshot(
  cmd: string,
  raw: unknown,
): WireProgressSnapshot {
  const o = expectObject(cmd, "(root)", raw);
  return {
    pending: expectNumber(cmd, "pending", o.pending),
    running: expectNumber(cmd, "running", o.running),
    done: expectNumber(cmd, "done", o.done),
    failed: expectNumber(cmd, "failed", o.failed),
    cpu_usage_permille: expectNumberOptional(
      cmd,
      "cpu_usage_permille",
      o.cpu_usage_permille,
    ),
    rss_bytes: expectNumberOptional(cmd, "rss_bytes", o.rss_bytes),
    throughput_bytes_per_sec: expectNumberOptional(
      cmd,
      "throughput_bytes_per_sec",
      o.throughput_bytes_per_sec,
    ),
    pending_bytes: expectNumberOptional(cmd, "pending_bytes", o.pending_bytes),
    current_files:
      o.current_files === undefined
        ? undefined
        : expectStringArray(cmd, "current_files", o.current_files),
    partial_pending: expectNumberOptional(
      cmd,
      "partial_pending",
      o.partial_pending,
    ),
    partial_running: expectNumberOptional(
      cmd,
      "partial_running",
      o.partial_running,
    ),
    partial_done: expectNumberOptional(cmd, "partial_done", o.partial_done),
    partial_skipped: expectNumberRecordOptional(
      cmd,
      "partial_skipped",
      o.partial_skipped,
    ),
    partial_failed: expectNumberOptional(cmd, "partial_failed", o.partial_failed),
    roots:
      o.roots === undefined
        ? undefined
        : expectArray(cmd, "roots", o.roots).map((item, i) => {
            const root = expectObject(cmd, `roots[${i}]`, item);
            return {
              root: expectString(cmd, `roots[${i}].root`, root.root),
              pending: expectNumber(cmd, `roots[${i}].pending`, root.pending),
              done: expectNumber(cmd, `roots[${i}].done`, root.done),
              failed: expectNumber(cmd, `roots[${i}].failed`, root.failed),
            };
          }),
    folder_scanning: expectBooleanOptional(
      cmd,
      "folder_scanning",
      o.folder_scanning,
    ),
    scan_discovered: expectNumberOptional(
      cmd,
      "scan_discovered",
      o.scan_discovered,
    ),
    groups_revision: expectNumberOptional(
      cmd,
      "groups_revision",
      o.groups_revision,
    ),
    run_state: expectRunStateOptional(cmd, "run_state", o.run_state),
    run_generation: expectNumberOptional(
      cmd,
      "run_generation",
      o.run_generation,
    ),
    pass_done: expectNumberOptional(cmd, "pass_done", o.pass_done),
    pass_total: expectNumberOptional(cmd, "pass_total", o.pass_total),
    pass_started_at: expectNumberOptional(cmd, "pass_started_at", o.pass_started_at),
    last_pass_finished_at: expectNumberOptional(
      cmd,
      "last_pass_finished_at",
      o.last_pass_finished_at,
    ),
    last_pass_processed: expectNumberOptional(
      cmd,
      "last_pass_processed",
      o.last_pass_processed,
    ),
    last_pass_failed: expectNumberOptional(cmd, "last_pass_failed", o.last_pass_failed),
    last_pass_outcome: expectPassOutcomeOptional(
      cmd,
      "last_pass_outcome",
      o.last_pass_outcome,
    ),
    missing_holds: expectNumberOptional(cmd, "missing_holds", o.missing_holds),
    precise_pending: expectNumberOptional(cmd, "precise_pending", o.precise_pending),
    precise_done: expectNumberOptional(cmd, "precise_done", o.precise_done),
    precise_failed: expectNumberOptional(cmd, "precise_failed", o.precise_failed),
    precise_phase: expectPrecisePhaseOptional(
      cmd,
      "precise_phase",
      o.precise_phase,
    ),
    precise_unavailable_reason:
      o.precise_unavailable_reason === undefined
        ? undefined
        : expectStringOrNull(
            cmd,
            "precise_unavailable_reason",
            o.precise_unavailable_reason,
          ),
    gpu_inference_fallback_reason:
      o.gpu_inference_fallback_reason === undefined
        ? undefined
        : expectStringOrNull(
            cmd,
            "gpu_inference_fallback_reason",
            o.gpu_inference_fallback_reason,
          ),
    precise_last_pass_finished_at: expectNumberOptional(
      cmd,
      "precise_last_pass_finished_at",
      o.precise_last_pass_finished_at,
    ),
    precise_paused: expectBooleanOptional(
      cmd,
      "precise_paused",
      o.precise_paused,
    ),
  };
}

export interface WireFolderStat {
  root_path: string;
  last_scan_at: number;
  files_seen: number;
  bytes_seen: number;
}

export function validateFolderStatArray(
  cmd: string,
  raw: unknown,
): WireFolderStat[] {
  const arr = expectArray(cmd, "(root)", raw);
  return arr.map((item, i) => {
    const o = expectObject(cmd, `[${i}]`, item);
    return {
      root_path: expectString(cmd, `[${i}].root_path`, o.root_path),
      last_scan_at: expectNumber(cmd, `[${i}].last_scan_at`, o.last_scan_at),
      files_seen: expectNumber(cmd, `[${i}].files_seen`, o.files_seen),
      bytes_seen: expectNumber(cmd, `[${i}].bytes_seen`, o.bytes_seen),
    };
  });
}

export function validateLearnedEmbeddingsCleared(cmd: string, raw: unknown): number {
  const n = expectNumber(cmd, "(root)", raw);
  if (!Number.isInteger(n) || n < 0) throw new IpcValidationError(cmd, "(root)", raw);
  return n;
}

export function validatePrecisePaused(cmd: string, raw: unknown): boolean {
  return expectBoolean(cmd, "(root)", raw);
}

export interface WirePing {
  /** `null` for a bare number: a dupesift server older than the product handshake. */
  product: string | null;
  protocolVersion: number;
}

function expectProtocolVersion(cmd: string, field: string, raw: unknown): number {
  const n = expectNumber(cmd, field, raw);
  if (!Number.isSafeInteger(n) || n < 0) {
    throw new IpcValidationError(cmd, field, raw);
  }
  return n;
}

/**
 * `ping_daemon` body `{ product, protocol_version }`. A bare number is an older dupesift server
 * (still reported, so the gate blocks it as a version mismatch); another product's version is not
 * read, so whatever it sends is blocked rather than treated as an offline daemon.
 */
export function validatePingVersion(cmd: string, raw: unknown): WirePing {
  if (typeof raw === "number") {
    return { product: null, protocolVersion: expectProtocolVersion(cmd, "(root)", raw) };
  }
  const o = expectObject(cmd, "(root)", raw);
  const product = expectString(cmd, "product", o.product);
  if (product !== PRODUCT_ID) {
    return { product, protocolVersion: 0 };
  }
  return { product, protocolVersion: expectProtocolVersion(cmd, "protocol_version", o.protocol_version) };
}

export function validateStringResponse(cmd: string, raw: unknown): string {
  return expectString(cmd, "(root)", raw);
}

export function validateNullResponse(cmd: string, raw: unknown): null {
  if (raw !== null) {
    throw new IpcValidationError(cmd, "(root)", raw);
  }
  return null;
}

export interface WireShutdownResponse {
  status: string;
}

export function validateShutdownResponse(
  cmd: string,
  raw: unknown,
): WireShutdownResponse {
  const o = expectObject(cmd, "(root)", raw);
  return {
    status: expectString(cmd, "status", o.status),
  };
}

export interface WireErrorBody {
  code?: string;
  params?: Record<string, string>;
  error?: string;
  detail?: string;
}

export function parseWireErrorBody(raw: unknown): WireErrorBody {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    return {};
  }
  const o = raw as Record<string, unknown>;
  const out: WireErrorBody = {};
  if (typeof o.code === "string") {
    out.code = o.code;
  }
  if (typeof o.error === "string") {
    out.error = o.error;
  }
  if (typeof o.detail === "string") {
    out.detail = o.detail;
  }
  if (typeof o.params === "object" && o.params !== null && !Array.isArray(o.params)) {
    const validParams: Record<string, string> = {};
    for (const [key, value] of Object.entries(o.params as Record<string, unknown>)) {
      if (typeof value === "string") {
        validParams[key] = value;
      }
    }
    out.params = validParams;
  }
  return out;
}

const BOOTSTRAP_PHASES = [
  "inspecting",
  "awaiting_update_decision",
  "applying_update",
  "running",
  "update_failed",
  "update_decision_recovery_required",
] as const;
const BOOTSTRAP_CHOICES = ["migrate", "rebuild"] as const;

export type WireBootstrapPhase = (typeof BOOTSTRAP_PHASES)[number];
export type WireBootstrapChoice = (typeof BOOTSTRAP_CHOICES)[number];

export interface WireBootstrapState {
  phase: WireBootstrapPhase;
  plan_id: string | null;
  operation_id: string | null;
  allowed_choices: WireBootstrapChoice[];
  retry_available: boolean;
  message?: string | null;
  code?: string | null;
  params?: Record<string, string>;
  /** The database this server started with; `source: "env"` means `DUPESIFT_DB` decides it. */
  db_location?: WireDbLocation;
}

const DB_PATH_SOURCES = ["env", "saved", "default"] as const;

export interface WireDbLocation {
  path: string;
  source: (typeof DB_PATH_SOURCES)[number];
}

/** Result of `/api/bootstrap/db-location/{inspect,select}`. */
export interface WireDbLocationResult {
  path: string;
  code: string;
  params: Record<string, string>;
  selectable: boolean;
  restart_required?: boolean;
}

export function validateDbLocationResult(cmd: string, raw: unknown): WireDbLocationResult {
  const o = expectObject(cmd, "(root)", raw);
  return {
    path: expectString(cmd, "path", o.path),
    code: expectString(cmd, "code", o.code),
    params: parseParamMap(cmd, "params", o.params),
    selectable: expectBoolean(cmd, "selectable", o.selectable),
    restart_required:
      o.restart_required === undefined
        ? undefined
        : expectBoolean(cmd, "restart_required", o.restart_required),
  };
}

export const WIRE_BACKUP_KINDS = [
  "after_delete",
  "before_update",
  "before_rebuild",
  "before_restore",
] as const;
export type WireBackupKind = (typeof WIRE_BACKUP_KINDS)[number];

export const WIRE_RESTORE_REFUSAL_CODES = [
  "restore.backup_not_found",
  "restore.backup_unreadable",
  "restore.backup_changed",
  "restore.pending_deletes",
  "restore.undoable_deletes",
  "restore.update_running",
] as const;
export type WireRestoreRefusalCode = (typeof WIRE_RESTORE_REFUSAL_CODES)[number];

export const WIRE_RESTORE_OUTCOME_CODES = [
  ...WIRE_RESTORE_REFUSAL_CODES,
  "restore.failed",
] as const;
export type WireRestoreOutcomeCode = (typeof WIRE_RESTORE_OUTCOME_CODES)[number];

export interface WireBackupEntry {
  name: string;
  kind: WireBackupKind;
  created_at: number;
  size_bytes: number;
  schema_version: number | null;
  restorable: boolean;
}

export interface WirePendingRestore {
  name: string;
  requested_at: number;
}

export interface WireRestoreOutcome {
  name: string;
  ok: boolean;
  code: WireRestoreOutcomeCode | null;
  reason: string | null;
  finished_at: number;
  before_restore: string | null;
}

export interface WireBackupList {
  backups: WireBackupEntry[];
  pending_restore: WirePendingRestore | null;
  last_restore: WireRestoreOutcome | null;
}

export interface WireLibrarySummary {
  schema_version: number;
  files: number;
  decisions: number;
  folders: string[];
}

export interface WireRestoreRefusal {
  code: WireRestoreRefusalCode;
  params: Record<string, string>;
}

export interface WireRestorePreview {
  name: string;
  backup: WireLibrarySummary;
  current: WireLibrarySummary | null;
  folders_added: string[];
  folders_removed: string[];
  needs_update: boolean;
  undoable_deletes: number;
  refusal: WireRestoreRefusal | null;
}

export interface WireRestoreRequestResult extends WireRestorePreview {
  restart_required: true;
}

export interface WireCancelRestoreResult {
  cancelled: boolean;
}

export type WireRelocationSuggestion =
  | {
      code: "RELOCATE_SUGGESTED";
      old: string;
      matched: number;
      sampled: number;
    }
  | {
      code: "RELOCATE_NO_SUGGESTION";
    };

function validateLibrarySummary(
  cmd: string,
  field: string,
  raw: unknown,
): WireLibrarySummary {
  const o = expectObject(cmd, field, raw);
  return {
    schema_version: expectNonNegativeSafeInt(cmd, `${field}.schema_version`, o.schema_version),
    files: expectNonNegativeSafeInt(cmd, `${field}.files`, o.files),
    decisions: expectNonNegativeSafeInt(cmd, `${field}.decisions`, o.decisions),
    folders: expectStringArray(cmd, `${field}.folders`, o.folders),
  };
}

export function validateBackupList(cmd: string, raw: unknown): WireBackupList {
  const o = expectObject(cmd, "(root)", raw);
  const backups = expectArray(cmd, "backups", o.backups).map((item, i) => {
    const e = expectObject(cmd, `backups[${i}]`, item);
    const name = expectString(cmd, `backups[${i}].name`, e.name);
    if (name.length === 0) throw new IpcValidationError(cmd, `backups[${i}].name`, e.name);
    return {
      name,
      kind: expectOneOf(cmd, `backups[${i}].kind`, e.kind, WIRE_BACKUP_KINDS),
      created_at: expectNonNegativeSafeInt(cmd, `backups[${i}].created_at`, e.created_at),
      size_bytes: expectNonNegativeSafeInt(cmd, `backups[${i}].size_bytes`, e.size_bytes),
      schema_version:
        e.schema_version === null
          ? null
          : expectNonNegativeSafeInt(cmd, `backups[${i}].schema_version`, e.schema_version),
      restorable: expectBoolean(cmd, `backups[${i}].restorable`, e.restorable),
    };
  });

  let pending_restore: WirePendingRestore | null;
  if (o.pending_restore === null) {
    pending_restore = null;
  } else {
    const p = expectObject(cmd, "pending_restore", o.pending_restore);
    const name = expectString(cmd, "pending_restore.name", p.name);
    if (name.length === 0) throw new IpcValidationError(cmd, "pending_restore.name", p.name);
    pending_restore = {
      name,
      requested_at: expectNonNegativeSafeInt(cmd, "pending_restore.requested_at", p.requested_at),
    };
  }

  let last_restore: WireRestoreOutcome | null;
  if (o.last_restore === null) {
    last_restore = null;
  } else {
    const l = expectObject(cmd, "last_restore", o.last_restore);
    const code =
      l.code === undefined || l.code === null
        ? null
        : expectOneOf(cmd, "last_restore.code", l.code, WIRE_RESTORE_OUTCOME_CODES);
    const reason =
      l.reason === undefined ? null : expectStringOrNull(cmd, "last_restore.reason", l.reason);
    const before_restore =
      l.before_restore === undefined
        ? null
        : expectStringOrNull(cmd, "last_restore.before_restore", l.before_restore);
    last_restore = {
      name: expectString(cmd, "last_restore.name", l.name),
      ok: expectBoolean(cmd, "last_restore.ok", l.ok),
      code,
      reason,
      finished_at: expectNonNegativeSafeInt(cmd, "last_restore.finished_at", l.finished_at),
      before_restore,
    };
  }

  return { backups, pending_restore, last_restore };
}

export function validateRestorePreview(cmd: string, raw: unknown): WireRestorePreview {
  const o = expectObject(cmd, "(root)", raw);
  const name = expectString(cmd, "name", o.name);
  if (name.length === 0) throw new IpcValidationError(cmd, "name", o.name);
  let refusal: WireRestoreRefusal | null;
  if (o.refusal === null) {
    refusal = null;
  } else {
    const r = expectObject(cmd, "refusal", o.refusal);
    refusal = {
      code: expectOneOf(cmd, "refusal.code", r.code, WIRE_RESTORE_REFUSAL_CODES),
      params: parseParamMap(cmd, "refusal.params", r.params),
    };
  }
  return {
    name,
    backup: validateLibrarySummary(cmd, "backup", o.backup),
    current: o.current === null ? null : validateLibrarySummary(cmd, "current", o.current),
    folders_added: expectStringArray(cmd, "folders_added", o.folders_added),
    folders_removed: expectStringArray(cmd, "folders_removed", o.folders_removed),
    needs_update: expectBoolean(cmd, "needs_update", o.needs_update),
    undoable_deletes: expectNonNegativeSafeInt(cmd, "undoable_deletes", o.undoable_deletes),
    refusal,
  };
}

export function validateRestoreRequestResult(
  cmd: string,
  raw: unknown,
): WireRestoreRequestResult {
  const o = expectObject(cmd, "(root)", raw);
  const preview = validateRestorePreview(cmd, raw);
  if (o.restart_required !== true) {
    throw new IpcValidationError(cmd, "restart_required", o.restart_required);
  }
  return { ...preview, restart_required: true };
}

export function validateCancelRestoreResult(
  cmd: string,
  raw: unknown,
): WireCancelRestoreResult {
  const o = expectObject(cmd, "(root)", raw);
  return {
    cancelled: expectBoolean(cmd, "cancelled", o.cancelled),
  };
}

function parseNonNegativeDecimalParam(
  cmd: string,
  field: string,
  raw: string | undefined,
): number {
  if (typeof raw !== "string" || !/^\d+$/.test(raw)) {
    throw new IpcValidationError(cmd, field, raw);
  }
  const n = Number(raw);
  if (!Number.isSafeInteger(n) || n < 0) {
    throw new IpcValidationError(cmd, field, raw);
  }
  return n;
}

export function validateRelocationSuggestion(
  cmd: string,
  raw: unknown,
): WireRelocationSuggestion {
  const wire = validateActionResult(cmd, raw);
  if (!wire.accepted) {
    throw new IpcValidationError(cmd, "accepted", wire.accepted);
  }
  if (wire.code === "RELOCATE_NO_SUGGESTION") {
    return { code: "RELOCATE_NO_SUGGESTION" };
  }
  if (wire.code === "RELOCATE_SUGGESTED") {
    const old = expectString(cmd, "params.old", wire.params.old);
    if (old.trim().length === 0) {
      throw new IpcValidationError(cmd, "params.old", wire.params.old);
    }
    const matched = parseNonNegativeDecimalParam(cmd, "params.matched", wire.params.matched);
    const sampled = parseNonNegativeDecimalParam(cmd, "params.sampled", wire.params.sampled);
    if (sampled < 1 || matched > sampled) {
      throw new IpcValidationError(cmd, "params.sampled", wire.params.sampled);
    }
    return { code: "RELOCATE_SUGGESTED", old, matched, sampled };
  }
  throw new IpcValidationError(cmd, "code", wire.code);
}

export function validateBootstrapState(cmd: string, raw: unknown): WireBootstrapState {
  const o = expectObject(cmd, "(root)", raw);
  const choices = expectArray(cmd, "allowed_choices", o.allowed_choices).map((choice, i) =>
    expectOneOf(cmd, `allowed_choices[${i}]`, choice, BOOTSTRAP_CHOICES),
  );
  const location =
    o.db_location === undefined ? undefined : expectObject(cmd, "db_location", o.db_location);
  return {
    db_location: location && {
      path: expectString(cmd, "db_location.path", location.path),
      source: expectOneOf(cmd, "db_location.source", location.source, DB_PATH_SOURCES),
    },
    phase: expectOneOf(cmd, "phase", o.phase, BOOTSTRAP_PHASES),
    plan_id: expectStringOrNull(cmd, "plan_id", o.plan_id),
    operation_id: expectStringOrNull(cmd, "operation_id", o.operation_id),
    allowed_choices: choices,
    retry_available: expectBoolean(cmd, "retry_available", o.retry_available),
    message: o.message === undefined ? undefined : expectStringOrNull(cmd, "message", o.message),
    code: o.code === undefined ? undefined : expectStringOrNull(cmd, "code", o.code),
    params: o.params === undefined ? undefined : parseParamMap(cmd, "params", o.params),
  };
}

export interface WireClusterStats {
  cluster_count: number;
  reclaimable_bytes: number;
}

export function validateClusterStats(
  cmd: string,
  raw: unknown,
): WireClusterStats {
  const o = expectObject(cmd, "(root)", raw);
  return {
    cluster_count: expectNumber(cmd, "cluster_count", o.cluster_count),
    reclaimable_bytes: expectNumber(
      cmd,
      "reclaimable_bytes",
      o.reclaimable_bytes,
    ),
  };
}

export interface WireClusterTabCounts {
  all: number;
  exact: number;
  very_likely: number;
  possible: number;
  unreviewed: number;
  hold: number;
  done: number;
}

export function validateClusterTabCounts(
  cmd: string,
  raw: unknown,
): WireClusterTabCounts {
  const o = expectObject(cmd, "(root)", raw);
  return {
    all: expectNumber(cmd, "all", o.all),
    exact: expectNumber(cmd, "exact", o.exact),
    very_likely: expectNumber(cmd, "very_likely", o.very_likely),
    possible: expectNumber(cmd, "possible", o.possible),
    unreviewed: expectNumber(cmd, "unreviewed", o.unreviewed),
    hold: expectNumber(cmd, "hold", o.hold),
    done: expectNumber(cmd, "done", o.done),
  };
}



export interface WireFileDetail {
  file_id: number;
  path: string;
  size_bytes: number;
  width: number | null;
  height: number | null;
  duration_ms: number | null;
  bitrate_bps: number | null;
  codec: string | null;
  container: string | null;
  is_best: boolean;
  thumbnail: string | null;
  thumbnail_revision: string;
}

function validateFileDetail(
  cmd: string,
  prefix: string,
  raw: unknown,
): WireFileDetail {
  const o = expectObject(cmd, prefix, raw);
  return {
    file_id: expectNumber(cmd, `${prefix}.file_id`, o.file_id),
    path: expectString(cmd, `${prefix}.path`, o.path),
    size_bytes: expectNumber(cmd, `${prefix}.size_bytes`, o.size_bytes),
    width: expectNumberOrNull(cmd, `${prefix}.width`, o.width),
    height: expectNumberOrNull(cmd, `${prefix}.height`, o.height),
    duration_ms: expectNumberOrNull(cmd, `${prefix}.duration_ms`, o.duration_ms),
    bitrate_bps: expectNumberOrNull(
      cmd,
      `${prefix}.bitrate_bps`,
      o.bitrate_bps,
    ),
    codec: expectStringOrNull(cmd, `${prefix}.codec`, o.codec),
    container: expectStringOrNull(cmd, `${prefix}.container`, o.container),
    is_best: expectBoolean(cmd, `${prefix}.is_best`, o.is_best),
    thumbnail: expectStringOrNull(cmd, `${prefix}.thumbnail`, o.thumbnail),
    thumbnail_revision:
      typeof o.thumbnail_revision === "string" ? o.thumbnail_revision : "",
  };
}

export interface WireClusterSummary {
  cluster_id: number;
  representative_trust: WireTrustLevel;
  best_file_id: number | null;
  intro_outro: boolean;
  members: WireClusterMemberDetail[];
  review_status: WireReviewStatus;
  origin?: "phash" | "learned";
  learned_grades: WireLearnedPairGrade[];
  group_best: WireGroupBest[];
}

function expectPositiveSafeIntegerOrNull(
  cmd: string,
  field: string,
  v: unknown,
): number | null {
  if (v === null) return null;
  if (typeof v !== "number" || !Number.isSafeInteger(v) || v <= 0) {
    throw new IpcValidationError(cmd, field, v);
  }
  return v;
}

function expectReasonOrNull(
  cmd: string,
  field: string,
  v: unknown,
): WireBestCopyReason | null {
  if (v === null) return null;
  return expectOneOf(cmd, field, v, WIRE_BEST_COPY_REASONS);
}

function validateGroupBestArray(
  cmd: string,
  prefix: string,
  raw: unknown,
): WireGroupBest[] {
  const arr = expectArray(cmd, prefix, raw);
  return arr.map((item, idx) => {
    const itemPrefix = `${prefix}[${idx}]`;
    const g = expectObject(cmd, itemPrefix, item);
    const byModeRaw = expectObject(cmd, `${itemPrefix}.by_mode`, g.by_mode);
    const reasonRaw = expectObject(cmd, `${itemPrefix}.reason_by_mode`, g.reason_by_mode);
    return {
      group_id: expectNumber(cmd, `${itemPrefix}.group_id`, g.group_id),
      by_mode: {
        archival: expectPositiveSafeIntegerOrNull(cmd, `${itemPrefix}.by_mode.archival`, byModeRaw.archival),
        space_saving: expectPositiveSafeIntegerOrNull(cmd, `${itemPrefix}.by_mode.space_saving`, byModeRaw.space_saving),
        max_quality: expectPositiveSafeIntegerOrNull(cmd, `${itemPrefix}.by_mode.max_quality`, byModeRaw.max_quality),
        min_size: expectPositiveSafeIntegerOrNull(cmd, `${itemPrefix}.by_mode.min_size`, byModeRaw.min_size),
        compatible: expectPositiveSafeIntegerOrNull(cmd, `${itemPrefix}.by_mode.compatible`, byModeRaw.compatible),
        max_resolution: expectPositiveSafeIntegerOrNull(cmd, `${itemPrefix}.by_mode.max_resolution`, byModeRaw.max_resolution),
      },
      reason_by_mode: {
        archival: expectReasonOrNull(cmd, `${itemPrefix}.reason_by_mode.archival`, reasonRaw.archival),
        space_saving: expectReasonOrNull(cmd, `${itemPrefix}.reason_by_mode.space_saving`, reasonRaw.space_saving),
        max_quality: expectReasonOrNull(cmd, `${itemPrefix}.reason_by_mode.max_quality`, reasonRaw.max_quality),
        min_size: expectReasonOrNull(cmd, `${itemPrefix}.reason_by_mode.min_size`, reasonRaw.min_size),
        compatible: expectReasonOrNull(cmd, `${itemPrefix}.reason_by_mode.compatible`, reasonRaw.compatible),
        max_resolution: expectReasonOrNull(cmd, `${itemPrefix}.reason_by_mode.max_resolution`, reasonRaw.max_resolution),
      },
    };
  });
}

function clusterInteger(cmd: string, field: string, value: unknown, min = 0): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < min) {
    throw new IpcValidationError(cmd, field, value);
  }
  return value;
}

function viewToken(cmd: string, field: string, value: unknown): string {
  const token = expectString(cmd, field, value);
  if (!/^[a-f0-9]{64}$/.test(token)) throw new IpcValidationError(cmd, field, value);
  return token;
}

export function validateClusterPage(raw: unknown) {
  const cmd = "list_clusters";
  const o = expectObject(cmd, "(root)", raw);
  return {
    token: viewToken(cmd, "view_token", o.view_token),
    revision: clusterInteger(cmd, "revision", o.revision),
    total: clusterInteger(cmd, "total", o.total),
    items: validateClusterSummaryArray(cmd, o.items),
  };
}

export type WireLowerReviewStatus = "unreviewed" | "hold" | "done";

const WIRE_LOWER_REVIEW_STATUSES: readonly WireLowerReviewStatus[] = [
  "unreviewed",
  "hold",
  "done",
];

export interface WireClusterLocation {
  review: WireLowerReviewStatus;
  index: number;
  total: number;
  token: string;
  revision: number;
}

export function validateClusterLocation(raw: unknown): WireClusterLocation | null {
  if (raw === null) return null;
  const cmd = "cluster_locate";
  const o = expectObject(cmd, "(root)", raw);
  const review = expectOneOf(cmd, "review", o.review, WIRE_LOWER_REVIEW_STATUSES);
  const index = clusterInteger(cmd, "index", o.index);
  const total = clusterInteger(cmd, "total", o.total);
  if (index >= total) throw new IpcValidationError(cmd, "index", index);
  return {
    review,
    index,
    total,
    token: viewToken(cmd, "view_token", o.view_token),
    revision: clusterInteger(cmd, "revision", o.revision),
  };
}

export function validateClusterChanges(raw: unknown) {
  const cmd = "cluster_changes";
  const o = expectObject(cmd, "(root)", raw);
  if (o.kind === "reset") {
    if (o.reason !== "no_compatible_delta") throw new IpcValidationError(cmd, "reason", o.reason);
    return { kind: "reset" } as const;
  }
  const base = viewToken(cmd, "base_token", o.base_token);
  if (o.kind === "unchanged") return { kind: "unchanged", base } as const;
  if (o.kind !== "delta") throw new IpcValidationError(cmd, "kind", o.kind);
  const counts = validateClusterTabCounts(cmd, o.tab_counts);
  for (const [key, value] of Object.entries(counts)) clusterInteger(cmd, key, value);
  return {
    kind: "delta" as const,
    base,
    token: viewToken(cmd, "next_token", o.next_token),
    revision: clusterInteger(cmd, "revision", o.revision),
    total: clusterInteger(cmd, "total", o.total),
    counts,
    removed: expectArray(cmd, "removed_ids", o.removed_ids).map((id) =>
      clusterInteger(cmd, "removed_ids", id, 1)),
    upserts: expectArray(cmd, "upserts", o.upserts).map((item) => {
      const row = expectObject(cmd, "upserts[]", item);
      const summary = validateClusterSummaryArray(cmd, [row.summary])[0];
      if (!summary || !summary.members.length) throw new IpcValidationError(cmd, "summary", row.summary);
      clusterInteger(cmd, "cluster_id", summary.cluster_id, 1);
      return { index: clusterInteger(cmd, "index", row.index), summary };
    }),
  };
}

export function validateClusterSummaryArray(
  cmd: string,
  raw: unknown,
): WireClusterSummary[] {
  const arr = expectArray(cmd, "(root)", raw);
  return arr.map((item, i) => {
    const o = expectObject(cmd, `[${i}]`, item);
    return {
      cluster_id: expectNumber(cmd, `[${i}].cluster_id`, o.cluster_id),
      representative_trust: expectOneOf(
        cmd,
        `[${i}].representative_trust`,
        o.representative_trust,
        WIRE_TRUST_LEVELS,
      ),
      best_file_id: expectNumberOrNull(
        cmd,
        `[${i}].best_file_id`,
        o.best_file_id,
      ),
      intro_outro: expectBoolean(cmd, `[${i}].intro_outro`, o.intro_outro),
      members: validateClusterMemberDetailArray(
        cmd,
        expectArray(cmd, `[${i}].members`, o.members),
      ),
      review_status: expectOneOf(
        cmd,
        `[${i}].review_status`,
        o.review_status,
        WIRE_REVIEW_STATUSES,
      ),
      learned_grades: expectArray(cmd, "learned_grades", o.learned_grades).map((rawPair) => {
        const pair = expectObject(cmd, "learned_grades[]", rawPair);
        const a = expectNumber(cmd, "file_a", pair.file_a);
        const b = expectNumber(cmd, "file_b", pair.file_b);
        if (!Number.isSafeInteger(a) || !Number.isSafeInteger(b) || a <= 0 || b <= a) {
          throw new IpcValidationError(cmd, "learned_grades", pair);
        }
        return { file_a: a, file_b: b, grade: expectOneOf(cmd, "grade", pair.grade, ["CONFIRMED", "NEEDS_REVIEW"] as const) };
      }),
      group_best: validateGroupBestArray(cmd, `[${i}].group_best`, o.group_best),
      origin:
        o.origin === undefined || o.origin === null
          ? undefined
          : expectOneOf(cmd, `[${i}].origin`, o.origin, ["phash", "learned"] as const),
    };
  });
}

export interface WireClusterMemberDetail {
  file: WireFileDetail;
  trust: WireTrustLevel;
  group_id: number;
  extra_similar_count: number;
}

export function validateClusterMemberDetailArray(
  cmd: string,
  raw: unknown,
): WireClusterMemberDetail[] {
  const arr = expectArray(cmd, "(root)", raw);
  return arr.map((item, i) => {
    const o = expectObject(cmd, `[${i}]`, item);
    const extraSimilarCount = expectNumber(
      cmd,
      `[${i}].extra_similar_count`,
      o.extra_similar_count,
    );
    if (!Number.isSafeInteger(extraSimilarCount) || extraSimilarCount < 0) {
      throw new IpcValidationError(
        cmd,
        `[${i}].extra_similar_count`,
        o.extra_similar_count,
      );
    }
    return {
      file: validateFileDetail(cmd, `[${i}].file`, o.file),
      trust: expectOneOf(cmd, `[${i}].trust`, o.trust, WIRE_TRUST_LEVELS),
      group_id: expectNumber(cmd, `[${i}].group_id`, o.group_id),
      extra_similar_count: extraSimilarCount,
    };
  });
}

export interface WireDeleteResult {
  ok: boolean;
  removed_file_ids: number[];
  reclaimed_bytes: number;
  detail: string;
  /** Journal batch of this delete (v68); pass it back to `undo_last_delete`. */
  batch_id: number | null;
  reject_code: string | null;
  code: string | null;
  params: Record<string, string>;
}

export function validateKept(raw: unknown) {
  const cmd = "keep_redownloads";
  const o = expectObject(cmd, "(root)", raw);
  const files = expectNumber(cmd, "files", o.files);
  if (!Number.isSafeInteger(files) || files < 0) throw new IpcValidationError(cmd, "files", files);
  return { files, token: viewToken(cmd, "undo_token", o.undo_token) };
}

export interface WireRedownload {
  file_id: number;
  path: string;
  size_bytes: number;
  deleted_at: number;
  deleted_path: string;
}

export function validateRedownloadCount(cmd: string, raw: unknown): number {
  return clusterInteger(cmd, "(root)", raw);
}

export function validateRedownloads(cmd: string, raw: unknown): WireRedownload[] {
  return expectArray(cmd, "(root)", raw).map((item, i) => {
    const o = expectObject(cmd, `[${i}]`, item);
    return {
      file_id: expectNumber(cmd, `[${i}].file_id`, o.file_id),
      path: expectString(cmd, `[${i}].path`, o.path),
      size_bytes: expectNumber(cmd, `[${i}].size_bytes`, o.size_bytes),
      deleted_at: expectNumber(cmd, `[${i}].deleted_at`, o.deleted_at),
      deleted_path: expectString(cmd, `[${i}].deleted_path`, o.deleted_path),
    };
  });
}

export interface WireMissingHold {
  dir_key: string;
  dir_path: string;
  file_count: number;
  revision: number;
  first_seen_at: number;
  last_seen_at: number;
  last_online_at: number | null;
}

export function validateMissingHolds(cmd: string, raw: unknown): WireMissingHold[] {
  return expectArray(cmd, "(root)", raw).map((item, i) => {
    const o = expectObject(cmd, `[${i}]`, item);
    return {
      dir_key: expectString(cmd, `[${i}].dir_key`, o.dir_key),
      dir_path: expectString(cmd, `[${i}].dir_path`, o.dir_path),
      file_count: expectNumber(cmd, `[${i}].file_count`, o.file_count),
      revision: expectNumber(cmd, `[${i}].revision`, o.revision),
      first_seen_at: expectNumber(cmd, `[${i}].first_seen_at`, o.first_seen_at),
      last_seen_at: expectNumber(cmd, `[${i}].last_seen_at`, o.last_seen_at),
      last_online_at: expectNumberOrNull(cmd, `[${i}].last_online_at`, o.last_online_at),
    };
  });
}

function parseParamMap(cmd: string, field: string, raw: unknown): Record<string, string> {
  if (raw === undefined || raw === null) {
    return {};
  }
  const obj = expectObject(cmd, field, raw);
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(obj)) {
    out[k] = expectString(cmd, `${field}.${k}`, v);
  }
  return out;
}

export function validateDeleteResult(
  cmd: string,
  raw: unknown,
): WireDeleteResult {
  const o = expectObject(cmd, "(root)", raw);
  const ids = expectArray(cmd, "removed_file_ids", o.removed_file_ids);
  ids.forEach((id, i) => expectNumber(cmd, `removed_file_ids[${i}]`, id));
  return {
    ok: expectBoolean(cmd, "ok", o.ok),
    removed_file_ids: ids as number[],
    reclaimed_bytes: expectNumber(cmd, "reclaimed_bytes", o.reclaimed_bytes),
    detail: expectString(cmd, "detail", o.detail),
    batch_id: expectSafeIntegerOrNullOptional(cmd, "batch_id", o.batch_id) ?? null,
    reject_code:
      o.reject_code === undefined
        ? null
        : expectStringOrNull(cmd, "reject_code", o.reject_code),
    code:
      o.code === undefined
        ? null
        : expectStringOrNull(cmd, "code", o.code),
    params: parseParamMap(cmd, "params", o.params),
  };
}

export function validateDeleteResultArray(
  cmd: string,
  raw: unknown,
): WireDeleteResult[] {
  return expectArray(cmd, "(root)", raw).map((item, i) =>
    validateDeleteResult(`${cmd}[${i}]`, item),
  );
}

export interface WireUndoResult {
  ok: boolean;
  group_id: number | null;
  restored_file_ids: number[];
  missing_paths: string[];
  code: string | null;
  params: Record<string, string>;
  detail: string;
}

export interface WireDirectoryEntry {
  name: string;
  path: string;
  has_subdirs: boolean;
}

export interface WireBrowseDirectoryResult {
  current_path: string;
  parent_path: string | null;
  base_path: string;
  entries: WireDirectoryEntry[];
  exists: boolean;
  readable: boolean;
  error: string | null;
  code: string | null;
  params: Record<string, string>;
}

export function validateBrowseDirectory(cmd: string, raw: unknown): WireBrowseDirectoryResult {
  const o = expectObject(cmd, "(root)", raw);
  const entries = expectArray(cmd, "entries", o.entries).map((entry, i) => {
    const e = expectObject(cmd, `entries[${i}]`, entry);
    return {
      name: expectString(cmd, `entries[${i}].name`, e.name),
      path: expectString(cmd, `entries[${i}].path`, e.path),
      has_subdirs: expectBoolean(cmd, `entries[${i}].has_subdirs`, e.has_subdirs),
    };
  });
  return {
    current_path: expectString(cmd, "current_path", o.current_path),
    parent_path: expectStringOrNull(cmd, "parent_path", o.parent_path),
    base_path: expectString(cmd, "base_path", o.base_path),
    entries,
    exists: expectBoolean(cmd, "exists", o.exists),
    readable: expectBoolean(cmd, "readable", o.readable),
    error: o.error === undefined ? null : expectStringOrNull(cmd, "error", o.error),
    code: o.code === undefined ? null : expectStringOrNull(cmd, "code", o.code),
    params: parseParamMap(cmd, "params", o.params),
  };
}

export function validateUndoResult(cmd: string, raw: unknown): WireUndoResult {
  const o = expectObject(cmd, "(root)", raw);
  const restoredIds = expectArray(
    cmd,
    "restored_file_ids",
    o.restored_file_ids,
  );
  restoredIds.forEach((id, i) =>
    expectNumber(cmd, `restored_file_ids[${i}]`, id),
  );
  return {
    ok: expectBoolean(cmd, "ok", o.ok),
    group_id: expectNumberOrNull(cmd, "group_id", o.group_id),
    restored_file_ids: restoredIds as number[],
    missing_paths: expectStringArray(cmd, "missing_paths", o.missing_paths),
    code:
      o.code === undefined
        ? null
        : expectStringOrNull(cmd, "code", o.code),
    params: parseParamMap(cmd, "params", o.params),
    detail: expectString(cmd, "detail", o.detail),
  };
}

export function validateUndoResultArray(
  cmd: string,
  raw: unknown,
): WireUndoResult[] {
  return expectArray(cmd, "(root)", raw).map((item, i) =>
    validateUndoResult(`${cmd}[${i}]`, item),
  );
}

export interface WireActionResult {
  accepted: boolean;
  detail: string;
  code: string | null;
  params: Record<string, string>;
}

export function validateActionResult(cmd: string, raw: unknown): WireActionResult {
  const o = expectObject(cmd, "(root)", raw);
  return {
    accepted: expectBoolean(cmd, "accepted", o.accepted),
    detail: expectString(cmd, "detail", o.detail),
    code:
      o.code === undefined
        ? null
        : expectStringOrNull(cmd, "code", o.code),
    params: parseParamMap(cmd, "params", o.params),
  };
}

export function validateActionResultArray(
  cmd: string,
  raw: unknown,
): WireActionResult[] {
  return expectArray(cmd, "(root)", raw).map((item, i) =>
    validateActionResult(`${cmd}[${i}]`, item),
  );
}

export interface WireClipOverlap {
  clip_file_id: number;
  source_file_id: number;
  matched_scenes: number;
  clip_scenes: number;
  start_ms: number;
  end_ms: number;
  clip_start_ms: number;
  clip_end_ms: number;
  intro_outro: boolean;
}

export function validateClipOverlapArray(
  cmd: string,
  raw: unknown,
): WireClipOverlap[] {
  const arr = expectArray(cmd, "(root)", raw);
  return arr.map((item, i) => {
    const o = expectObject(cmd, `[${i}]`, item);
    return {
      clip_file_id: expectNumber(cmd, `[${i}].clip_file_id`, o.clip_file_id),
      source_file_id: expectNumber(
        cmd,
        `[${i}].source_file_id`,
        o.source_file_id,
      ),
      matched_scenes: expectNumber(
        cmd,
        `[${i}].matched_scenes`,
        o.matched_scenes,
      ),
      clip_scenes: expectNumber(cmd, `[${i}].clip_scenes`, o.clip_scenes),
      start_ms: expectNumber(cmd, `[${i}].start_ms`, o.start_ms),
      end_ms: expectNumber(cmd, `[${i}].end_ms`, o.end_ms),
      clip_start_ms: expectNumber(cmd, `[${i}].clip_start_ms`, o.clip_start_ms),
      clip_end_ms: expectNumber(cmd, `[${i}].clip_end_ms`, o.clip_end_ms),
      intro_outro: expectBoolean(cmd, `[${i}].intro_outro`, o.intro_outro),
    };
  });
}

const ARTIFACT_KINDS = ["backup", "original_archive", "unverified"] as const;
const CLEANUP_STATUSES = ["completed", "partial", "rejected"] as const;

function expectOneOf<T extends string>(
  cmd: string,
  field: string,
  v: unknown,
  allowed: readonly T[],
): T {
  if (typeof v !== "string" || !(allowed as readonly string[]).includes(v))
    throw new IpcValidationError(cmd, field, v);
  return v as T;
}

export interface WireOperationArtifact {
  artifact_id: string;
  operation_id: string | null;
  kind: (typeof ARTIFACT_KINDS)[number];
  size_bytes: number;
  cleanup_allowed: boolean;
  blocked_reason: string | null;
}

function validateOperationArtifact(
  cmd: string,
  at: string,
  item: unknown,
): WireOperationArtifact {
  const o = expectObject(cmd, at, item);
  return {
    artifact_id: expectString(cmd, `${at}.artifact_id`, o.artifact_id),
    operation_id: expectStringOrNull(cmd, `${at}.operation_id`, o.operation_id),
    kind: expectOneOf(cmd, `${at}.kind`, o.kind, ARTIFACT_KINDS),
    size_bytes: expectNumber(cmd, `${at}.size_bytes`, o.size_bytes),
    cleanup_allowed: expectBoolean(cmd, `${at}.cleanup_allowed`, o.cleanup_allowed),
    blocked_reason: expectStringOrNull(cmd, `${at}.blocked_reason`, o.blocked_reason),
  };
}

export function validateOperationArtifactArray(
  cmd: string,
  raw: unknown,
): WireOperationArtifact[] {
  return expectArray(cmd, "(root)", raw).map((item, i) =>
    validateOperationArtifact(cmd, `[${i}]`, item),
  );
}

export interface WireOperationArtifactPreview {
  preview_token: string;
  expires_at_unix_ms: number;
  total_bytes: number;
  artifacts: WireOperationArtifact[];
}

export function validateOperationArtifactPreview(
  cmd: string,
  raw: unknown,
): WireOperationArtifactPreview {
  const o = expectObject(cmd, "(root)", raw);
  return {
    preview_token: expectString(cmd, "preview_token", o.preview_token),
    expires_at_unix_ms: expectNumber(cmd, "expires_at_unix_ms", o.expires_at_unix_ms),
    total_bytes: expectNumber(cmd, "total_bytes", o.total_bytes),
    artifacts: expectArray(cmd, "artifacts", o.artifacts).map((item, i) =>
      validateOperationArtifact(cmd, `artifacts[${i}]`, item),
    ),
  };
}

export interface WireOperationArtifactCleanupResult {
  attempt_id: string;
  status: (typeof CLEANUP_STATUSES)[number];
  entries: Array<{
    artifact_id: string;
    deleted_files: number;
    remaining_files: number;
    error_code: string | null;
  }>;
}

export function validateOperationArtifactCleanupResult(
  cmd: string,
  raw: unknown,
): WireOperationArtifactCleanupResult {
  const o = expectObject(cmd, "(root)", raw);
  return {
    attempt_id: expectString(cmd, "attempt_id", o.attempt_id),
    status: expectOneOf(cmd, "status", o.status, CLEANUP_STATUSES),
    entries: expectArray(cmd, "entries", o.entries).map((item, i) => {
      const e = expectObject(cmd, `entries[${i}]`, item);
      return {
        artifact_id: expectString(cmd, `entries[${i}].artifact_id`, e.artifact_id),
        deleted_files: expectNumber(cmd, `entries[${i}].deleted_files`, e.deleted_files),
        remaining_files: expectNumber(cmd, `entries[${i}].remaining_files`, e.remaining_files),
        error_code: expectStringOrNull(cmd, `entries[${i}].error_code`, e.error_code),
      };
    }),
  };
}

export interface WireFailedTask {
  task_id: number;
  path: string;
  reason: string;
  attempts: number;
}

export function validateFailedTaskArray(
  cmd: string,
  raw: unknown,
): WireFailedTask[] {
  const arr = expectArray(cmd, "(root)", raw);
  return arr.map((item, i) => {
    const o = expectObject(cmd, `[${i}]`, item);
    return {
      task_id: expectNumber(cmd, `[${i}].task_id`, o.task_id),
      path: expectString(cmd, `[${i}].path`, o.path),
      reason: expectString(cmd, `[${i}].reason`, o.reason),
      attempts: expectNumber(cmd, `[${i}].attempts`, o.attempts),
    };
  });
}

export interface WireCrossGroupConflict {
  file_id: number;
  path: string;
  memberships: Array<{
    group_id: number;
    trust: WireTrustLevel;
    is_best: boolean;
  }>;
}

/** Rust `ReviewDecision`의 와이어 이름(serde 기본 변형 이름). */
export const WIRE_REVIEW_DECISIONS = ["NotDuplicate", "KeepBoth", "Hold"] as const;
export type WireReviewDecision = (typeof WIRE_REVIEW_DECISIONS)[number];

export interface WireReviewPairDecision {
  file_a: number;
  file_b: number;
  decision: WireReviewDecision;
}

export function validateReviewPairDecisionArray(
  cmd: string,
  raw: unknown,
): WireReviewPairDecision[] {
  return expectArray(cmd, "(root)", raw).map((item, i) => {
    const o = expectObject(cmd, `[${i}]`, item);
    return {
      file_a: expectNumber(cmd, `[${i}].file_a`, o.file_a),
      file_b: expectNumber(cmd, `[${i}].file_b`, o.file_b),
      decision: expectOneOf(cmd, `[${i}].decision`, o.decision, WIRE_REVIEW_DECISIONS),
    };
  });
}

export function validateCrossGroupConflictArray(
  cmd: string,
  raw: unknown,
): WireCrossGroupConflict[] {
  const arr = expectArray(cmd, "(root)", raw);
  return arr.map((item, i) => {
    const o = expectObject(cmd, `[${i}]`, item);
    const memberships = expectArray(
      cmd,
      `[${i}].memberships`,
      o.memberships,
    ).map((m, j) => {
      const mo = expectObject(cmd, `[${i}].memberships[${j}]`, m);
      return {
        group_id: expectNumber(
          cmd,
          `[${i}].memberships[${j}].group_id`,
          mo.group_id,
        ),
        trust: expectOneOf(
          cmd,
          `[${i}].memberships[${j}].trust`,
          mo.trust,
          WIRE_TRUST_LEVELS,
        ),
        is_best: expectBoolean(
          cmd,
          `[${i}].memberships[${j}].is_best`,
          mo.is_best,
        ),
      };
    });
    return {
      file_id: expectNumber(cmd, `[${i}].file_id`, o.file_id),
      path: expectString(cmd, `[${i}].path`, o.path),
      memberships,
    };
  });
}

export interface WireLogFilterStatus {
  default_level: WireLogLevel | "off";
  env_default_level: WireLogLevel | "off" | null;
  has_operator_directives: boolean;
}

function validateLogFilterStatus(
  cmd: string,
  field: string,
  raw: unknown,
): WireLogFilterStatus {
  const o = expectObject(cmd, field, raw);
  return {
    default_level: o.default_level === "off" ? "off" : expectLogLevel(cmd, `${field}.default_level`, o.default_level),
    env_default_level: o.env_default_level === "off" ? "off" : expectLogLevelOrNull(
      cmd,
      `${field}.env_default_level`,
      o.env_default_level,
    ),
    has_operator_directives: expectBoolean(
      cmd,
      `${field}.has_operator_directives`,
      o.has_operator_directives,
    ),
  };
}

const COMPARISON_EVIDENCE_KINDS = ["scene_match", "learned_alignment"] as const;
export type WireComparisonEvidenceKind = (typeof COMPARISON_EVIDENCE_KINDS)[number];

const PICTURE_MATCH_SOURCES = ["phash", "learned", "both"] as const;
export type WirePictureMatchSource = (typeof PICTURE_MATCH_SOURCES)[number];

const AUDIO_MATCH_STATUSES = ["confirmed", "mismatch", "unavailable"] as const;
export type WireAudioMatchStatus = (typeof AUDIO_MATCH_STATUSES)[number];

const ALIGNMENT_CONTINUITIES = ["continuous", "fragmented", "none"] as const;
export type WireAlignmentContinuity = (typeof ALIGNMENT_CONTINUITIES)[number];

const MAX_COMPARISON_SEGMENTS = 200;
const MAX_DIFFERING_SCENES = 3;

export interface WireComparisonSegment {
  left_start_ms: number;
  left_end_ms: number;
  right_start_ms: number;
  right_end_ms: number;
  matched_scenes: number;
  total_scenes: number;
  intro_outro: boolean;
}

export interface WireComparisonEvidenceSummary {
  picture_source: WirePictureMatchSource;
  matched_scenes: number;
  total_scenes: number;
  audio_status: WireAudioMatchStatus;
  audio_similarity_x1000?: number | null;
  continuity: WireAlignmentContinuity;
  max_gap_ms: number;
  static_background_caution: boolean;
}

export interface WireComparisonSceneSample {
  left_timestamp_ms: number;
  right_timestamp_ms: number;
  left_thumbnail_revision: string;
  right_thumbnail_revision: string;
}

export interface WireComparisonFrameSide {
  file_id: number;
  timestamp_ms: number;
  thumbnail_revision: string;
}

export interface WireComparisonFramePair {
  left: WireComparisonFrameSide;
  right: WireComparisonFrameSide;
  kind: WireComparisonEvidenceKind;
  alignment?: WireComparisonAlignment;
  segments: WireComparisonSegment[];
  summary: WireComparisonEvidenceSummary;
  differing_scenes: WireComparisonSceneSample[];
}

function expectNonNegativeSafeInt(cmd: string, field: string, v: unknown): number {
  const n = expectNumber(cmd, field, v);
  if (!Number.isSafeInteger(n) || n < 0) {
    throw new IpcValidationError(cmd, field, v);
  }
  return n;
}

function validateComparisonSegment(
  cmd: string,
  field: string,
  raw: unknown,
): WireComparisonSegment {
  const o = expectObject(cmd, field, raw);
  const left_start_ms = expectTimestampMs(cmd, `${field}.left_start_ms`, o.left_start_ms);
  const left_end_ms = expectTimestampMs(cmd, `${field}.left_end_ms`, o.left_end_ms);
  const right_start_ms = expectTimestampMs(cmd, `${field}.right_start_ms`, o.right_start_ms);
  const right_end_ms = expectTimestampMs(cmd, `${field}.right_end_ms`, o.right_end_ms);
  const matched_scenes = expectNonNegativeSafeInt(cmd, `${field}.matched_scenes`, o.matched_scenes);
  const total_scenes = expectNonNegativeSafeInt(cmd, `${field}.total_scenes`, o.total_scenes);
  const intro_outro =
    o.intro_outro === undefined ? false : expectBoolean(cmd, `${field}.intro_outro`, o.intro_outro);
  if (
    left_end_ms < left_start_ms ||
    right_end_ms < right_start_ms ||
    total_scenes < matched_scenes
  ) {
    throw new IpcValidationError(cmd, field, o);
  }
  return {
    left_start_ms,
    left_end_ms,
    right_start_ms,
    right_end_ms,
    matched_scenes,
    total_scenes,
    intro_outro,
  };
}

function validateComparisonSummary(
  cmd: string,
  raw: unknown,
): WireComparisonEvidenceSummary {
  const o = expectObject(cmd, "summary", raw);
  const picture_source = expectOneOf(cmd, "summary.picture_source", o.picture_source, PICTURE_MATCH_SOURCES);
  const matched_scenes = expectNonNegativeSafeInt(cmd, "summary.matched_scenes", o.matched_scenes);
  const total_scenes = expectNonNegativeSafeInt(cmd, "summary.total_scenes", o.total_scenes);
  if (total_scenes < matched_scenes) {
    throw new IpcValidationError(cmd, "summary.total_scenes", total_scenes);
  }
  const audio_status = expectOneOf(cmd, "summary.audio_status", o.audio_status, AUDIO_MATCH_STATUSES);
  let audio_similarity_x1000: number | null | undefined;
  if (o.audio_similarity_x1000 !== undefined && o.audio_similarity_x1000 !== null) {
    const sim = expectNonNegativeSafeInt(cmd, "summary.audio_similarity_x1000", o.audio_similarity_x1000);
    if (sim > 1000) {
      throw new IpcValidationError(cmd, "summary.audio_similarity_x1000", sim);
    }
    audio_similarity_x1000 = sim;
  } else if (o.audio_similarity_x1000 === null) {
    audio_similarity_x1000 = null;
  }
  const continuity = expectOneOf(cmd, "summary.continuity", o.continuity, ALIGNMENT_CONTINUITIES);
  const max_gap_ms = expectTimestampMs(cmd, "summary.max_gap_ms", o.max_gap_ms);
  const static_background_caution = expectBoolean(
    cmd,
    "summary.static_background_caution",
    o.static_background_caution,
  );
  return {
    picture_source,
    matched_scenes,
    total_scenes,
    audio_status,
    ...(audio_similarity_x1000 !== undefined ? { audio_similarity_x1000 } : {}),
    continuity,
    max_gap_ms,
    static_background_caution,
  };
}

function validateComparisonSceneSample(
  cmd: string,
  field: string,
  raw: unknown,
): WireComparisonSceneSample {
  const o = expectObject(cmd, field, raw);
  return {
    left_timestamp_ms: expectTimestampMs(cmd, `${field}.left_timestamp_ms`, o.left_timestamp_ms),
    right_timestamp_ms: expectTimestampMs(cmd, `${field}.right_timestamp_ms`, o.right_timestamp_ms),
    left_thumbnail_revision: expectString(cmd, `${field}.left_thumbnail_revision`, o.left_thumbnail_revision),
    right_thumbnail_revision: expectString(cmd, `${field}.right_thumbnail_revision`, o.right_thumbnail_revision),
  };
}

function validateComparisonFrameSide(
  cmd: string,
  field: string,
  raw: unknown,
): WireComparisonFrameSide {
  const o = expectObject(cmd, field, raw);
  const fileId = expectNumber(cmd, `${field}.file_id`, o.file_id);
  if (!Number.isSafeInteger(fileId) || fileId <= 0) throw new IpcValidationError(cmd, `${field}.file_id`, fileId);
  return {
    file_id: fileId,
    timestamp_ms: expectTimestampMs(cmd, `${field}.timestamp_ms`, o.timestamp_ms),
    thumbnail_revision: expectString(
      cmd,
      `${field}.thumbnail_revision`,
      o.thumbnail_revision,
    ),
  };
}

export function validateComparisonEvidence(
  cmd: string,
  raw: unknown,
  requested?: readonly [number, number],
): WireComparisonFramePair | null {
  if (raw === null) return null;
  const o = expectObject(cmd, "(root)", raw);
  const left = validateComparisonFrameSide(cmd, "left", o.left);
  const right = validateComparisonFrameSide(cmd, "right", o.right);
  if (left.file_id === right.file_id || (requested && (left.file_id !== requested[0] || right.file_id !== requested[1]))) {
    throw new IpcValidationError(cmd, "pair", [left.file_id, right.file_id]);
  }
  const kind = expectOneOf(cmd, "kind", o.kind, COMPARISON_EVIDENCE_KINDS);
  const rawSegments = expectArray(cmd, "segments", o.segments);
  if (rawSegments.length > MAX_COMPARISON_SEGMENTS) {
    throw new IpcValidationError(cmd, "segments", rawSegments.length);
  }
  const segments = rawSegments.map((seg, i) =>
    validateComparisonSegment(cmd, `segments[${i}]`, seg),
  );
  const summary = validateComparisonSummary(cmd, o.summary);
  const rawDiffering = expectArray(cmd, "differing_scenes", o.differing_scenes);
  if (rawDiffering.length > MAX_DIFFERING_SCENES) {
    throw new IpcValidationError(cmd, "differing_scenes", rawDiffering.length);
  }
  const differing_scenes = rawDiffering.map((sample, i) =>
    validateComparisonSceneSample(cmd, `differing_scenes[${i}]`, sample),
  );

  if (kind === "learned_alignment") {
    const extent = expectObject(cmd, "alignment", o.alignment);
    const left_end_ms = expectTimestampMs(cmd, "left_end_ms", extent.left_end_ms);
    const right_end_ms = expectTimestampMs(cmd, "right_end_ms", extent.right_end_ms);
    const matched_scenes = expectNumber(cmd, "matched_scenes", extent.matched_scenes);
    const clip_scenes = expectNumber(cmd, "clip_scenes", extent.clip_scenes);
    if (left_end_ms < left.timestamp_ms || right_end_ms < right.timestamp_ms ||
        !Number.isSafeInteger(matched_scenes) || !Number.isSafeInteger(clip_scenes) ||
        matched_scenes <= 0 || clip_scenes < matched_scenes) {
      throw new IpcValidationError(cmd, "alignment", extent);
    }
    return {
      left,
      right,
      kind,
      alignment: { left_end_ms, right_end_ms, matched_scenes, clip_scenes },
      segments,
      summary,
      differing_scenes,
    };
  }
  if (o.alignment != null) throw new IpcValidationError(cmd, "alignment", o.alignment);
  return {
    left,
    right,
    kind,
    segments,
    summary,
    differing_scenes,
  };
}

export interface WireSettings {
  scan_folders: string[];
  auto_index: boolean;
  exclude_rules: string[];
  run_on_boot: boolean;
  cpu_throttle: string;
  best_copy_mode: string;
  idle_worker_count?: number | null;
  cpu_cores?: number;
  indexing_enabled?: boolean;
  hwaccel_decode?: boolean;
  gpu_inference?: boolean;
  decode_file_budget_minutes?: number;
  folder_match_mode?: "all" | "across_roots_only";
  /** D3D11 adapter index or DRM render node; null/absent is automatic. */
  hwaccel_device?: string | null;
  /** Learned visual + audio analysis toggle (replaces scan_level in IPC v60). */
  learned_analysis_enabled?: boolean;
  /** Saved user log level; null/absent means follow RUST_LOG default or info. */
  log_level?: WireLogLevel | null;
  /** Runtime log filter state reported by the server (read-only, required in IPC v55). */
  log_filter: WireLogFilterStatus;
}

export type WireSettingsPatch = Partial<Omit<WireSettings, "scan_folders" | "cpu_cores" | "log_filter">> & {
  add_folders?: string[];
  remove_folders?: string[];
};

export interface WireHwaccelDevice {
  id: string;
  label: string;
  available: boolean;
  reason: string | null;
}

export function validateHwaccelDevices(cmd: string, raw: unknown): WireHwaccelDevice[] {
  return expectArray(cmd, "(root)", raw).map((item, i) => {
    const o = expectObject(cmd, `[${i}]`, item);
    return {
      id: expectString(cmd, `[${i}].id`, o.id),
      label: expectString(cmd, `[${i}].label`, o.label),
      available: expectBoolean(cmd, `[${i}].available`, o.available),
      reason: expectStringOrNull(cmd, `[${i}].reason`, o.reason ?? null),
    };
  });
}

export function validateWireSettings(
  cmd: string,
  raw: unknown,
): WireSettings {
  const o = expectObject(cmd, "(root)", raw);
  return {
    scan_folders: expectStringArray(cmd, "scan_folders", o.scan_folders),
    auto_index: expectBoolean(cmd, "auto_index", o.auto_index),
    exclude_rules: expectStringArray(cmd, "exclude_rules", o.exclude_rules),
    run_on_boot: expectBoolean(cmd, "run_on_boot", o.run_on_boot),
    cpu_throttle: expectString(cmd, "cpu_throttle", o.cpu_throttle),
    best_copy_mode: expectString(cmd, "best_copy_mode", o.best_copy_mode),
    idle_worker_count: expectNumberOrNullOptional(
      cmd,
      "idle_worker_count",
      o.idle_worker_count,
    ),
    cpu_cores: expectNumberOptional(cmd, "cpu_cores", o.cpu_cores),
    indexing_enabled: expectBooleanOptional(
      cmd,
      "indexing_enabled",
      o.indexing_enabled,
    ),
    hwaccel_decode: expectBooleanOptional(
      cmd,
      "hwaccel_decode",
      o.hwaccel_decode,
    ),
    gpu_inference: expectBooleanOptional(
      cmd,
      "gpu_inference",
      o.gpu_inference,
    ),
    decode_file_budget_minutes: expectNumberOptional(
      cmd,
      "decode_file_budget_minutes",
      o.decode_file_budget_minutes,
    ),
    folder_match_mode:
      o.folder_match_mode === undefined
        ? undefined
        : expectFolderMatchMode(cmd, o.folder_match_mode),
    hwaccel_device:
      o.hwaccel_device === undefined
        ? undefined
        : expectStringOrNull(cmd, "hwaccel_device", o.hwaccel_device),
    learned_analysis_enabled: expectBooleanOptional(
      cmd,
      "learned_analysis_enabled",
      o.learned_analysis_enabled,
    ),
    log_level: expectLogLevelOrNullOptional(cmd, "log_level", o.log_level),
    log_filter: validateLogFilterStatus(cmd, "log_filter", o.log_filter),
  };
}
