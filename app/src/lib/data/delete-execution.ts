import type {
  DeleteBatchRequest,
  DeleteOutcome,
  UndoOutcome,
} from "./datasource";
import type { DeleteMode } from "../model/safe-delete";
import { t } from "../i18n";

export interface ClusterDeleteExecution {
  ok: boolean;
  removedFileIds: number[];
  reclaimedBytes: number;
  detail: string;
  rejectCode: string | null;
  batchIds: number[];
  uncertainSideEffect: boolean;
}

export function modeCanUndo(mode: DeleteMode): boolean {
  return mode !== "permanent";
}

export function undoableBatchId(
  outcome: DeleteOutcome,
  mode: DeleteMode,
): number | null {
  if (!modeCanUndo(mode)) return null;
  if (outcome.removedFileIds.length === 0) return null;
  const explicitlyUndoable = outcome.params?.undoable;
  if (explicitlyUndoable !== undefined && explicitlyUndoable !== "true") {
    return null;
  }
  if (
    typeof outcome.batchId !== "number" ||
    !Number.isSafeInteger(outcome.batchId)
  ) {
    return null;
  }
  return outcome.batchId;
}

export function collectUndoableBatchIds(
  outcomes: readonly DeleteOutcome[],
  mode: DeleteMode,
): number[] {
  const batchIds: number[] = [];
  for (const outcome of outcomes) {
    const batchId = undoableBatchId(outcome, mode);
    if (batchId !== null) batchIds.push(batchId);
  }
  return batchIds;
}

export async function executeDeleteRequests(
  requests: readonly DeleteBatchRequest[],
  mode: DeleteMode,
  bulkRemove: (
    requests: readonly DeleteBatchRequest[],
    mode: DeleteMode,
  ) => Promise<DeleteOutcome[]>,
): Promise<ClusterDeleteExecution> {
  if (requests.length === 0) {
    return {
      ok: false,
      removedFileIds: [],
      reclaimedBytes: 0,
      detail: "",
      rejectCode: null,
      batchIds: [],
      uncertainSideEffect: false,
    };
  }

  let ok = true;
  const batchIds: number[] = [];
  const removedFileIds: number[] = [];
  let reclaimedBytes = 0;
  const details: string[] = [];
  let rejectCode: string | null = null;
  let uncertainSideEffect = false;

  try {
    const outcomes = await bulkRemove(requests, mode);
    if (outcomes.length !== requests.length) {
      ok = false;
      uncertainSideEffect = true;
    }
    for (const outcome of outcomes) {
      ok = ok && outcome.ok;
      if (outcome.removedFileIds.length > 0) {
        removedFileIds.push(...outcome.removedFileIds);
        reclaimedBytes += outcome.reclaimedBytes;
        const batchId = undoableBatchId(outcome, mode);
        if (batchId !== null) {
          batchIds.push(batchId);
        }
      }
      if (outcome.detail) {
        details.push(outcome.detail);
      }
      if (
        !outcome.ok &&
        outcome.rejectCode !== null &&
        rejectCode === null
      ) {
        rejectCode = outcome.rejectCode;
      }
    }
  } catch (error) {
    ok = false;
    uncertainSideEffect = true;
    details.push(
      error instanceof Error ? error.message : t("delete_messages.request_failed"),
    );
  }

  return {
    ok,
    removedFileIds,
    reclaimedBytes,
    detail: details.join(" "),
    rejectCode,
    batchIds,
    uncertainSideEffect,
  };
}

const UNDO_TERMINAL_FAILURE_CODES: ReadonlySet<string> = new Set([
  "UNDO_BATCH_SUPERSEDED",
  "UNDO_NO_HISTORY",
  "UNDO_LATEST_IRREVERSIBLE",
]);

/**
 * Whether an undo outcome ends our pending undo batch(es).
 * Succeeding (`ok: true`) or hitting a journal-level terminal code
 * (`UNDO_BATCH_SUPERSEDED`, `UNDO_NO_HISTORY`, `UNDO_LATEST_IRREVERSIBLE`)
 * means our batch(es) can no longer be undone; partial or missing-file
 * failures keep the same journal batch id on the server for retry.
 */
export function undoOutcomeEndsBatch(
  outcome: Pick<UndoOutcome, "ok" | "code">,
): boolean {
  if (outcome.ok) return true;
  return (
    typeof outcome.code === "string" &&
    UNDO_TERMINAL_FAILURE_CODES.has(outcome.code)
  );
}

export async function executeUndoBatches(
  batchIds: readonly number[],
  undoBatches: (batchIds: readonly number[]) => Promise<UndoOutcome[]>,
): Promise<{
  restoredBatches: number;
  remainingBatchIds: number[];
  lastOutcome: UndoOutcome | null;
  changed: boolean;
  error: unknown;
}> {
  const remainingBatchIds = [...batchIds];
  let restoredBatches = 0;
  let lastOutcome: UndoOutcome | null = null;
  let changed = false;
  let error: unknown = null;

  if (remainingBatchIds.length === 0) {
    return { restoredBatches, remainingBatchIds, lastOutcome, changed, error };
  }

  try {
    const outcomes = await undoBatches(batchIds);
    for (const outcome of outcomes) {
      if (remainingBatchIds.length === 0) break;
      lastOutcome = outcome;
      changed ||= outcome.restoredFileIds.length > 0;
      if (!outcome.ok) {
        if (undoOutcomeEndsBatch(outcome)) {
          remainingBatchIds.length = 0;
        }
        break;
      }
      remainingBatchIds.pop();
      restoredBatches += 1;
    }
  } catch (caught) {
    error = caught;
  }

  return { restoredBatches, remainingBatchIds, lastOutcome, changed, error };
}
