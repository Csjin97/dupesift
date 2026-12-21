import { describe, expect, it, vi } from "vitest";
import {
  collectUndoableBatchIds,
  executeDeleteRequests,
  executeUndoBatches,
  modeCanUndo,
  undoOutcomeEndsBatch,
} from "./delete-execution";

describe("delete execution safety", () => {
  it("preserves completed work when a later group request rejects", async () => {
    const remove = vi
      .fn()
      .mockResolvedValueOnce({
        ok: true,
        removedFileIds: [22],
        reclaimedBytes: 42,
        detail: "first removed",
        rejectCode: null,
        batchId: 11,
      })
      .mockRejectedValueOnce(new Error("connection lost"));

    const result = await executeDeleteRequests(
      [
        { groupId: 1, fileIds: [12] },
        { groupId: 2, fileIds: [22] },
      ],
      "trash",
      remove,
    );

    expect(result.ok).toBe(false);
    expect(result.removedFileIds).toEqual([22]);
    expect(result.reclaimedBytes).toBe(42);
    expect(result.batchIds).toEqual([11]);
    expect(result.uncertainSideEffect).toBe(true);
    expect(result.detail).toContain("connection lost");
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

  it("partial Undo pops newest first and keeps the failed batch available for retry", async () => {
    const undo = vi
      .fn()
      .mockResolvedValueOnce({
        ok: true,
        groupId: 3,
        restoredFileIds: [33],
        missingPaths: [],
        detail: "restored",
      })
      .mockResolvedValueOnce({
        ok: false,
        groupId: 2,
        restoredFileIds: [],
        missingPaths: ["/videos/two.mp4"],
        detail: "temporary restore failure",
      });

    const result = await executeUndoBatches([10, 20, 30], undo);

    expect(undo.mock.calls).toEqual([[30], [20]]);
    expect(result.restoredBatches).toBe(1);
    expect(result.remainingBatchIds).toEqual([10, 20]);
    expect(result.changed).toBe(true);
    expect(result.lastOutcome?.ok).toBe(false);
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
  ])("stops on %s without trying older batches and clears remaining ids", async (code) => {
    const undo = vi.fn().mockResolvedValueOnce({
      ok: false,
      groupId: null,
      restoredFileIds: [],
      missingPaths: [],
      code,
      detail: `terminal: ${code}`,
    });

    const result = await executeUndoBatches([10, 20], undo);

    expect(undo.mock.calls).toEqual([[20]]);
    expect(result.restoredBatches).toBe(0);
    expect(result.remainingBatchIds).toEqual([]);
    expect(result.changed).toBe(false);
    expect(result.lastOutcome?.code).toBe(code);
  });

  it.each([
    ["UNDO_FILES_MISSING", []],
    ["UNDO_LINK_TRASH_UNRECOVERABLE", []],
    ["UNDO_RESTORED_SOME_SKIPPED", [21]],
    ["UNDO_RESTORED_SOME_LINK_KEPT", [21]],
  ] as const)("keeps remaining batch ids for retry on %s", async (code, restoredFileIds) => {
    const undo = vi.fn().mockResolvedValueOnce({
      ok: false,
      groupId: 2,
      restoredFileIds: [...restoredFileIds],
      missingPaths: ["/videos/missing.mp4"],
      code,
      detail: `retryable: ${code}`,
    });

    const result = await executeUndoBatches([10, 20], undo);

    expect(undo.mock.calls).toEqual([[20]]);
    expect(result.restoredBatches).toBe(0);
    expect(result.remainingBatchIds).toEqual([10, 20]);
    expect(result.changed).toBe(restoredFileIds.length > 0);
    expect(result.lastOutcome?.code).toBe(code);
  });
});
