import { describe, expect, it, vi } from "vitest";
import {
  collectUndoableBatchIds,
  executeDeleteRequests,
  executeUndoBatches,
  modeCanUndo,
  undoOutcomeEndsBatch,
} from "./delete-execution";

describe("delete execution safety", () => {
  it("sends all cluster sub-group requests in one bulk call and aggregates outcomes", async () => {
    const bulkRemove = vi.fn().mockResolvedValueOnce([
      {
        ok: true,
        removedFileIds: [12],
        reclaimedBytes: 42,
        detail: "first removed",
        rejectCode: null,
        batchId: 11,
      },
      {
        ok: true,
        removedFileIds: [22, 23],
        reclaimedBytes: 58,
        detail: "second removed",
        rejectCode: null,
        batchId: 12,
      },
    ]);

    const requests = [
      { groupId: 1, fileIds: [12] },
      { groupId: 2, fileIds: [22, 23], confirmBest: true },
    ];
    const result = await executeDeleteRequests(requests, "trash", bulkRemove);

    expect(bulkRemove).toHaveBeenCalledTimes(1);
    expect(bulkRemove).toHaveBeenCalledWith(requests, "trash");
    expect(result).toEqual({
      ok: true,
      removedFileIds: [12, 22, 23],
      reclaimedBytes: 100,
      detail: "first removed second removed",
      rejectCode: null,
      batchIds: [11, 12],
      uncertainSideEffect: false,
    });
  });

  it("preserves completed sub-group work when another sub-group outcome fails", async () => {
    const bulkRemove = vi.fn().mockResolvedValueOnce([
      {
        ok: true,
        removedFileIds: [12],
        reclaimedBytes: 42,
        detail: "first removed",
        rejectCode: null,
        batchId: 11,
      },
      {
        ok: false,
        removedFileIds: [],
        reclaimedBytes: 0,
        detail: "group rejected",
        rejectCode: "BEST_COPY_PROTECTED",
      },
    ]);

    const result = await executeDeleteRequests(
      [
        { groupId: 1, fileIds: [12] },
        { groupId: 2, fileIds: [22] },
      ],
      "trash",
      bulkRemove,
    );

    expect(bulkRemove).toHaveBeenCalledTimes(1);
    expect(result.ok).toBe(false);
    expect(result.removedFileIds).toEqual([12]);
    expect(result.reclaimedBytes).toBe(42);
    expect(result.batchIds).toEqual([11]);
    expect(result.rejectCode).toBe("BEST_COPY_PROTECTED");
    expect(result.uncertainSideEffect).toBe(false);
    expect(result.detail).toBe("first removed group rejected");
  });

  it("marks uncertainSideEffect when bulkRemove rejects", async () => {
    const bulkRemove = vi.fn().mockRejectedValueOnce(new Error("connection lost"));

    const result = await executeDeleteRequests(
      [
        { groupId: 1, fileIds: [12] },
        { groupId: 2, fileIds: [22] },
      ],
      "trash",
      bulkRemove,
    );

    expect(bulkRemove).toHaveBeenCalledTimes(1);
    expect(result.ok).toBe(false);
    expect(result.removedFileIds).toEqual([]);
    expect(result.reclaimedBytes).toBe(0);
    expect(result.batchIds).toEqual([]);
    expect(result.uncertainSideEffect).toBe(true);
    expect(result.detail).toContain("connection lost");
  });

  it("does not call bulkRemove when requests is empty", async () => {
    const bulkRemove = vi.fn();
    const result = await executeDeleteRequests([], "trash", bulkRemove);
    expect(bulkRemove).not.toHaveBeenCalled();
    expect(result).toEqual({
      ok: false,
      removedFileIds: [],
      reclaimedBytes: 0,
      detail: "",
      rejectCode: null,
      batchIds: [],
      uncertainSideEffect: false,
    });
  });

  it("marks uncertainSideEffect when outcome count does not match request count", async () => {
    const bulkRemove = vi.fn().mockResolvedValueOnce([
      {
        ok: true,
        removedFileIds: [12],
        reclaimedBytes: 42,
        detail: "first removed",
        rejectCode: null,
        batchId: 11,
      },
    ]);

    const result = await executeDeleteRequests(
      [
        { groupId: 1, fileIds: [12] },
        { groupId: 2, fileIds: [22] },
      ],
      "trash",
      bulkRemove,
    );

    expect(result.ok).toBe(false);
    expect(result.uncertainSideEffect).toBe(true);
    expect(result.removedFileIds).toEqual([12]);
    expect(result.batchIds).toEqual([11]);
  });

  it("excludes outcomes without batchId, undoable=false, or permanent mode from batchIds", () => {
    const outcomes = [
      { ok: true, removedFileIds: [1], reclaimedBytes: 10, detail: "", rejectCode: null, batchId: 101 },
      { ok: true, removedFileIds: [2], reclaimedBytes: 10, detail: "", rejectCode: null },
      { ok: true, removedFileIds: [3], reclaimedBytes: 10, detail: "", rejectCode: null, batchId: 103, params: { undoable: "false" } },
      { ok: true, removedFileIds: [], reclaimedBytes: 0, detail: "", rejectCode: null, batchId: 104 },
      { ok: true, removedFileIds: [5], reclaimedBytes: 10, detail: "", rejectCode: null, batchId: 105 },
    ];

    expect(collectUndoableBatchIds(outcomes, "trash")).toEqual([101, 105]);
    expect(collectUndoableBatchIds(outcomes, "permanent")).toEqual([]);
  });

  it("permanent deletion is never presented as undoable", () => {
    expect(modeCanUndo("permanent")).toBe(false);
    expect(modeCanUndo("trash")).toBe(true);
    expect(modeCanUndo("hard_link")).toBe(true);
    expect(modeCanUndo("symbolic_link")).toBe(true);
  });

  it("restores all batches in one undoDeleteBatches call when every outcome is ok", async () => {
    const undoBatches = vi.fn().mockResolvedValueOnce([
      {
        ok: true,
        groupId: 3,
        restoredFileIds: [33],
        missingPaths: [],
        detail: "restored 30",
      },
      {
        ok: true,
        groupId: 2,
        restoredFileIds: [22],
        missingPaths: [],
        detail: "restored 20",
      },
      {
        ok: true,
        groupId: 1,
        restoredFileIds: [11],
        missingPaths: [],
        detail: "restored 10",
      },
    ]);

    const result = await executeUndoBatches([10, 20, 30], undoBatches);

    expect(undoBatches).toHaveBeenCalledTimes(1);
    expect(undoBatches).toHaveBeenCalledWith([10, 20, 30]);
    expect(result.restoredBatches).toBe(3);
    expect(result.remainingBatchIds).toEqual([]);
    expect(result.changed).toBe(true);
    expect(result.lastOutcome?.ok).toBe(true);
    expect(result.lastOutcome?.detail).toBe("restored 10");
    expect(result.error).toBeNull();
  });

  it("partial Undo pops leading ok results (newest first) and keeps the failed batch for retry", async () => {
    const undoBatches = vi.fn().mockResolvedValueOnce([
      {
        ok: true,
        groupId: 3,
        restoredFileIds: [33],
        missingPaths: [],
        detail: "restored",
      },
      {
        ok: false,
        groupId: 2,
        restoredFileIds: [],
        missingPaths: ["/videos/two.mp4"],
        detail: "temporary restore failure",
      },
    ]);

    const result = await executeUndoBatches([10, 20, 30], undoBatches);

    expect(undoBatches).toHaveBeenCalledTimes(1);
    expect(undoBatches).toHaveBeenCalledWith([10, 20, 30]);
    expect(result.restoredBatches).toBe(1);
    expect(result.remainingBatchIds).toEqual([10, 20]);
    expect(result.changed).toBe(true);
    expect(result.lastOutcome?.ok).toBe(false);
    expect(result.error).toBeNull();
  });

  it("classifies undo outcomes that end the batch vs keep the same batch for retry", () => {
    expect(undoOutcomeEndsBatch({ ok: true, code: "UNDO_RESTORED_ALL" })).toBe(true);
    expect(undoOutcomeEndsBatch({ ok: true, code: null })).toBe(true);
    for (const code of [
      "UNDO_BATCH_SUPERSEDED",
      "UNDO_NO_HISTORY",
      "UNDO_LATEST_IRREVERSIBLE",
    ]) {
      expect(undoOutcomeEndsBatch({ ok: false, code })).toBe(true);
    }
    for (const code of [
      "UNDO_FILES_MISSING",
      "UNDO_LINK_TRASH_UNRECOVERABLE",
      "UNDO_RESTORED_SOME_SKIPPED",
      "UNDO_RESTORED_SOME_LINK_KEPT",
      null,
      undefined,
    ]) {
      expect(undoOutcomeEndsBatch({ ok: false, code })).toBe(false);
    }
  });

  it.each([
    "UNDO_BATCH_SUPERSEDED",
    "UNDO_NO_HISTORY",
    "UNDO_LATEST_IRREVERSIBLE",
  ])("clears remaining ids when %s occurs immediately", async (code) => {
    const undoBatches = vi.fn().mockResolvedValueOnce([
      {
        ok: false,
        groupId: null,
        restoredFileIds: [],
        missingPaths: [],
        code,
        detail: `terminal: ${code}`,
      },
    ]);

    const result = await executeUndoBatches([10, 20], undoBatches);

    expect(undoBatches).toHaveBeenCalledTimes(1);
    expect(undoBatches).toHaveBeenCalledWith([10, 20]);
    expect(result.restoredBatches).toBe(0);
    expect(result.remainingBatchIds).toEqual([]);
    expect(result.changed).toBe(false);
    expect(result.lastOutcome?.code).toBe(code);
    expect(result.error).toBeNull();
  });

  it("counts leading ok results and clears remaining ids when a terminal code occurs mid-batch", async () => {
    const undoBatches = vi.fn().mockResolvedValueOnce([
      {
        ok: true,
        groupId: 3,
        restoredFileIds: [33],
        missingPaths: [],
        detail: "restored 30",
      },
      {
        ok: false,
        groupId: null,
        restoredFileIds: [],
        missingPaths: [],
        code: "UNDO_BATCH_SUPERSEDED",
        detail: "superseded",
      },
    ]);

    const result = await executeUndoBatches([10, 20, 30], undoBatches);

    expect(result.restoredBatches).toBe(1);
    expect(result.remainingBatchIds).toEqual([]);
    expect(result.changed).toBe(true);
    expect(result.lastOutcome?.code).toBe("UNDO_BATCH_SUPERSEDED");
    expect(result.error).toBeNull();
  });

  it.each([
    ["UNDO_FILES_MISSING", []],
    ["UNDO_LINK_TRASH_UNRECOVERABLE", []],
    ["UNDO_RESTORED_SOME_SKIPPED", [21]],
    ["UNDO_RESTORED_SOME_LINK_KEPT", [21]],
  ] as const)("keeps remaining batch ids for retry on %s", async (code, restoredFileIds) => {
    const undoBatches = vi.fn().mockResolvedValueOnce([
      {
        ok: false,
        groupId: 2,
        restoredFileIds: [...restoredFileIds],
        missingPaths: ["/videos/missing.mp4"],
        code,
        detail: `retryable: ${code}`,
      },
    ]);

    const result = await executeUndoBatches([10, 20], undoBatches);

    expect(undoBatches).toHaveBeenCalledTimes(1);
    expect(undoBatches).toHaveBeenCalledWith([10, 20]);
    expect(result.restoredBatches).toBe(0);
    expect(result.remainingBatchIds).toEqual([10, 20]);
    expect(result.changed).toBe(restoredFileIds.length > 0);
    expect(result.lastOutcome?.code).toBe(code);
    expect(result.error).toBeNull();
  });

  it("captures thrown error and leaves remainingBatchIds intact", async () => {
    const failure = new Error("undo RPC failed");
    const undoBatches = vi.fn().mockRejectedValueOnce(failure);

    const result = await executeUndoBatches([10, 20], undoBatches);

    expect(undoBatches).toHaveBeenCalledTimes(1);
    expect(result.restoredBatches).toBe(0);
    expect(result.remainingBatchIds).toEqual([10, 20]);
    expect(result.lastOutcome).toBeNull();
    expect(result.changed).toBe(false);
    expect(result.error).toBe(failure);
  });

  it("skips calling undoBatches when batchIds is empty", async () => {
    const undoBatches = vi.fn();
    const result = await executeUndoBatches([], undoBatches);
    expect(undoBatches).not.toHaveBeenCalled();
    expect(result).toEqual({
      restoredBatches: 0,
      remainingBatchIds: [],
      lastOutcome: null,
      changed: false,
      error: null,
    });
  });
});
