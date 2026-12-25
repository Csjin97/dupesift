import { beforeEach, describe, expect, it, vi } from "vitest";
import { IpcValidationError } from "../ipc/validate";

const invokeSafe = vi.fn();
vi.mock("../ipc/rpc", () => ({
  invokeSafe: (...args: unknown[]) => invokeSafe(...args),
}));

const { RpcDataSource } = await import("./rpc-datasource");

beforeEach(() => {
  invokeSafe.mockReset();
});

describe("RpcDataSource redownloads", () => {
  it("validates and maps the redownload listing", async () => {
    invokeSafe.mockResolvedValueOnce([{ file_id: 7, path: "/videos/back.mp4", size_bytes: 120, deleted_at: 10, deleted_path: "/old/back.mp4" }]);
    const ds = new RpcDataSource();
    await expect(ds.listRedownloads()).resolves.toEqual([{ fileId: 7, path: "/videos/back.mp4", sizeBytes: 120, deletedAt: 10, deletedPath: "/old/back.mp4" }]);
  });

  it("validates countRedownloads and rejects non-integer responses", async () => {
    const ds = new RpcDataSource();
    invokeSafe.mockResolvedValueOnce(3);
    await expect(ds.countRedownloads()).resolves.toBe(3);
    expect(invokeSafe).toHaveBeenCalledWith("count_redownloads");

    invokeSafe.mockResolvedValueOnce(0);
    await expect(ds.countRedownloads()).resolves.toBe(0);

    for (const bad of [-1, 1.5, "3", null, []]) {
      invokeSafe.mockResolvedValueOnce(bad);
      await expect(ds.countRedownloads()).rejects.toBeInstanceOf(IpcValidationError);
    }
  });

  it("sends selected ids and the chosen deletion mode", async () => {
    invokeSafe.mockResolvedValueOnce({ ok: false, removed_file_ids: [], reclaimed_bytes: 0, detail: "stale", reject_code: "NOT_REDOWNLOADED" });
    const ds = new RpcDataSource();
    await expect(ds.deleteRedownloaded([7], true)).resolves.toMatchObject({ rejectCode: "NOT_REDOWNLOADED" });
    expect(invokeSafe).toHaveBeenCalledWith("delete_redownloaded", { file_ids: [7], permanent: true });
  });

  it("sends the ids to keep", async () => {
    const token = "a".repeat(64);
    invokeSafe.mockResolvedValueOnce({ files: 2, undo_token: token });
    const ds = new RpcDataSource();
    await expect(ds.keepRedownloads([7, 9])).resolves.toEqual({ files: 2, token });
    expect(invokeSafe).toHaveBeenCalledWith("keep_redownloads", { file_ids: [7, 9] });
    invokeSafe.mockResolvedValueOnce("ok");
    await ds.undoKeepRedownloads(token);
    expect(invokeSafe).toHaveBeenCalledWith("undo_keep_redownloads", { undo_token: token });
    for (const raw of ["ok", { files: -1, undo_token: token }, { files: 1, undo_token: "bad" }]) {
      invokeSafe.mockResolvedValueOnce(raw);
      await expect(ds.keepRedownloads([7])).rejects.toThrow();
    }
  });
});

describe("RpcDataSource.progress", () => {
  it("preserves per-root progress for the dashboard", async () => {
    const roots = [{ root: "/media/a", pending: 3, done: 2, failed: 1 }];
    invokeSafe.mockResolvedValueOnce({ pending: 3, running: 0, done: 2, failed: 1, roots });
    expect((await new RpcDataSource().progress()).roots).toEqual(roots);
  });

  it("maps the queue counts and defaults absent metrics to 0 (pre-v11)", async () => {
    invokeSafe.mockResolvedValueOnce({
      pending: 5,
      running: 1,
      done: 40,
      failed: 2,
    });
    const ds = new RpcDataSource();
    expect(await ds.progress()).toEqual({
      pending: 5,
      running: 1,
      done: 40,
      failed: 2,
      roots: [],
      cpuUsagePermille: 0,
      rssBytes: 0,
      throughputBytesPerSec: 0,
      pendingBytes: 0,
      currentFiles: [],
      partialPending: 0,
      partialRunning: 0,
      partialDone: 0,
      partialSkipped: {},
      partialFailed: 0,
      folderScanning: false,
      scanDiscovered: 0,
      groupsRevision: undefined,
      runState: "idle",
      runGeneration: 0,
      passDone: 0,
      passTotal: 0,
      passStartedAt: 0,
      lastPassFinishedAt: 0,
      lastPassProcessed: 0,
      lastPassFailed: 0,
      lastPassOutcome: "none",
      missingHolds: 0,
      precisePending: 0,
      preciseDone: 0,
      preciseFailed: 0,
      precisePhase: "idle",
      preciseLastPassFinishedAt: 0,
      precisePaused: false,
    });
    expect(invokeSafe).toHaveBeenCalledWith("daemon_progress");
  });

  it("maps the system-metrics fields from snake_case to camelCase", async () => {
    invokeSafe.mockResolvedValueOnce({
      pending: 0,
      running: 2,
      done: 100,
      failed: 0,
      cpu_usage_permille: 375,
      rss_bytes: 188_743_680,
      throughput_bytes_per_sec: 25_165_824,
      pending_bytes: 1_073_741_824,
      current_files: ["/lib/a.mp4", "/lib/b.mkv"],
    });
    const ds = new RpcDataSource();
    expect(await ds.progress()).toEqual({
      pending: 0,
      running: 2,
      done: 100,
      failed: 0,
      roots: [],
      cpuUsagePermille: 375,
      rssBytes: 188_743_680,
      throughputBytesPerSec: 25_165_824,
      pendingBytes: 1_073_741_824,
      currentFiles: ["/lib/a.mp4", "/lib/b.mkv"],
      partialPending: 0,
      partialRunning: 0,
      partialDone: 0,
      partialSkipped: {},
      partialFailed: 0,
      folderScanning: false,
      scanDiscovered: 0,
      groupsRevision: undefined,
      runState: "idle",
      runGeneration: 0,
      passDone: 0,
      passTotal: 0,
      passStartedAt: 0,
      lastPassFinishedAt: 0,
      lastPassProcessed: 0,
      lastPassFailed: 0,
      lastPassOutcome: "none",
      missingHolds: 0,
      precisePending: 0,
      preciseDone: 0,
      preciseFailed: 0,
      precisePhase: "idle",
      preciseLastPassFinishedAt: 0,
      precisePaused: false,
    });
  });

  it("maps partial_failed through to partialFailed", async () => {
    invokeSafe.mockResolvedValueOnce({
      pending: 0,
      running: 0,
      done: 50,
      failed: 1,
      partial_failed: 3,
    });
    const ds = new RpcDataSource();
    const snap = await ds.progress();
    expect(snap.partialFailed).toBe(3);
    expect(snap.partialSkipped).toEqual({});
  });

  it("maps the precise-scan progress fields", async () => {
    invokeSafe.mockResolvedValueOnce({
      pending: 0,
      running: 0,
      done: 10,
      failed: 0,
      precise_pending: 7,
      precise_done: 2,
      precise_failed: 1,
    });
    const snap = await new RpcDataSource().progress();
    expect([snap.precisePending, snap.preciseDone, snap.preciseFailed]).toEqual([7, 2, 1]);
  });

  it("maps groups_revision through and preserves absence for legacy fallback", async () => {
    invokeSafe.mockResolvedValueOnce({
      pending: 0,
      running: 0,
      done: 50,
      failed: 0,
      groups_revision: 12,
    });
    const ds = new RpcDataSource();
    expect((await ds.progress()).groupsRevision).toBe(12);

    invokeSafe.mockResolvedValueOnce({
      pending: 0,
      running: 0,
      done: 50,
      failed: 0,
    });
    const withoutField = new RpcDataSource();
    expect((await withoutField.progress()).groupsRevision).toBeUndefined();
  });
});

describe("RpcDataSource.listClusters first-paint", () => {
  function memberDetail(fileId: number, isBest: boolean) {
    return {
      file: {
        file_id: fileId,
        path: `/v/${fileId}.mp4`,
        size_bytes: 1_000,
        width: 1920,
        height: 1080,
        duration_ms: 60_000,
        bitrate_bps: 5_000_000,
        codec: "h264",
        container: "mp4",
        is_best: isBest,
        thumbnail: null,
        thumbnail_revision: "r1",
      },
      trust: "Exact",
      group_id: 1,
      extra_similar_count: fileId === 2 ? 1 : 0,
    };
  }

  it("resolves the cluster list without any per-member thumbnail decode", async () => {
    invokeSafe
      .mockResolvedValueOnce([
        {
          cluster_id: 1,
          learned_grades: [{ file_a: 1, file_b: 2, grade: "CONFIRMED" }],
          group_best: [
            {
              group_id: 1,
              by_mode: {
                archival: 1,
                space_saving: 1,
                max_quality: 1,
                min_size: 2,
                compatible: 1,
                max_resolution: 1,
              },
              reason_by_mode: {
                archival: "pixels",
                space_saving: "pixels",
                max_quality: "pixels",
                min_size: "size",
                compatible: "pixels",
                max_resolution: "pixels",
              },
            },
          ],
          representative_trust: "Exact",
          best_file_id: 1,
          member_count: 2,
          member_trust_levels: ["Exact"],
          intro_outro: false,
          members: [memberDetail(1, true), memberDetail(2, false)],
          review_status: "Hold",
        },
      ]);

    const ds = new RpcDataSource();
    const clusters = await ds.listClusters({ limit: 10, offset: 0 });

    expect(clusters).toHaveLength(1);
    expect(clusters[0].members).toHaveLength(2);
    expect(clusters[0].members[0].extraSimilarCount).toBe(0);
    expect(clusters[0].members[1].extraSimilarCount).toBe(1);
    expect(clusters[0].reviewStatus).toBe("HOLD");
    expect(clusters[0].learnedGrades).toEqual([{ fileA: 1, fileB: 2, grade: "CONFIRMED" }]);
    expect(clusters[0].groupBest).toEqual([
      {
        groupId: 1,
        byMode: {
          archival: 1,
          space_saving: 1,
          max_quality: 1,
          min_size: 2,
          compatible: 1,
          max_resolution: 1,
        },
        reasonByMode: {
          archival: "pixels",
          space_saving: "pixels",
          max_quality: "pixels",
          min_size: "size",
          compatible: "pixels",
          max_resolution: "pixels",
        },
      },
    ]);
    for (const m of clusters[0].members) {
      expect(m.thumbnailUrl).toBeNull();
    }

    const commands = invokeSafe.mock.calls.map((c) => c[0]);
    expect(commands).toEqual(["list_clusters"]);
    expect(commands).not.toContain("thumbnail");
  });

  it("상세 멤버가 사라진 클러스터를 렌더링 목록에서 제외한다", async () => {
    invokeSafe.mockResolvedValueOnce([
      {
        cluster_id: 9,
        learned_grades: [],
        group_best: [],
        representative_trust: "Exact",
        best_file_id: null,
        member_count: 2,
        member_trust_levels: ["Exact"],
        intro_outro: false,
        members: [],
        review_status: "Unreviewed",
      },
    ]);

    const ds = new RpcDataSource();
    expect(await ds.listClusters({ limit: 10, offset: 0 })).toEqual([]);
    expect(invokeSafe).toHaveBeenCalledTimes(1);
  });
});

describe("RpcDataSource.fetchThumbnail binary path (BND-01)", () => {
  it("썸네일 revision이 바뀌면 브라우저 캐시 URL도 바뀐다", async () => {
    const ds = new RpcDataSource();
    const first = await ds.fetchThumbnail(42, undefined, "v1");
    const next = await ds.fetchThumbnail(42, undefined, "v2 /+");
    expect(first).not.toBe(next);
    expect(new URL(next!, "http://localhost").searchParams.get("rev")).toBe("v2 /+");
  });

  it("resolves member preview via the binary HTTP endpoint", async () => {
    const ds = new RpcDataSource();
    const uri = await ds.fetchThumbnail(42);
    expect(uri).toBe("/api/thumbnail/42");
  });

  it("returns null instead of throwing when thumbnailUrl receives an invalid timestampMs", () => {
    const ds = new RpcDataSource();
    expect(ds.thumbnailUrl(42, "v1", 0)).toBe("/api/thumbnail/42?rev=v1&timestamp_ms=0");
    expect(ds.thumbnailUrl(42, undefined, 2500)).toBe("/api/thumbnail/42?timestamp_ms=2500");
    expect(ds.thumbnailUrl(42, "v1", -1)).toBeNull();
    expect(ds.thumbnailUrl(42, "v1", 1.5)).toBeNull();
    expect(ds.thumbnailUrl(42, "v1", Number.NaN)).toBeNull();
    expect(ds.thumbnailUrl(42, "v1", Number.POSITIVE_INFINITY)).toBeNull();
  });
});

describe("RpcDataSource.deleteFiles", () => {
  it("maps the wire DeleteResult and forwards mode + confirmBest", async () => {
    invokeSafe.mockResolvedValueOnce({
      ok: true,
      removed_file_ids: [2, 3],
      reclaimed_bytes: 700,
      detail: "2개 파일을 휴지통으로 이동했습니다.",
    });
    const ds = new RpcDataSource();
    const out = await ds.deleteFiles(1, [2, 3], "trash", false);
    expect(out).toEqual({
      ok: true,
      removedFileIds: [2, 3],
      reclaimedBytes: 700,
      detail: "2개 파일을 휴지통으로 이동했습니다.",
      rejectCode: null,
    });
    expect(invokeSafe).toHaveBeenCalledWith("delete_files", {
      groupId: 1,
      fileIds: [2, 3],
      mode: "trash",
      confirmBest: false,
    });
  });

  it("forwards reject_code from a guard rejection (v12+)", async () => {
    invokeSafe.mockResolvedValueOnce({
      ok: false,
      removed_file_ids: [],
      reclaimed_bytes: 0,
      detail: "",
      reject_code: "BEST_UNCONFIRMED",
    });
    const ds = new RpcDataSource();
    const out = await ds.deleteFiles(1, [1], "trash", false);
    expect(out.ok).toBe(false);
    expect(out.rejectCode).toBe("BEST_UNCONFIRMED");
  });

  it("passes permanent mode and the best-copy acknowledgement through", async () => {
    invokeSafe.mockResolvedValueOnce({
      ok: false,
      removed_file_ids: [],
      reclaimed_bytes: 0,
      detail: "거부됨",
    });
    const ds = new RpcDataSource();
    const out = await ds.deleteFiles(9, [1], "permanent", true);
    expect(out.ok).toBe(false);
    expect(out.removedFileIds).toEqual([]);
    expect(invokeSafe).toHaveBeenCalledWith("delete_files", {
      groupId: 9,
      fileIds: [1],
      mode: "permanent",
      confirmBest: true,
    });
  });

  it("defaults confirmBest to false when omitted", async () => {
    invokeSafe.mockResolvedValueOnce({
      ok: true,
      removed_file_ids: [2],
      reclaimed_bytes: 10,
      detail: "",
    });
    const ds = new RpcDataSource();
    await ds.deleteFiles(1, [2], "trash");
    expect(invokeSafe).toHaveBeenCalledWith("delete_files", {
      groupId: 1,
      fileIds: [2],
      mode: "trash",
      confirmBest: false,
    });
  });
});

describe("RpcDataSource.bulkDeleteFiles", () => {
  it("sends one bounded-worker command and maps every group result", async () => {
    invokeSafe.mockResolvedValueOnce([
      {
        ok: true,
        removed_file_ids: [2],
        reclaimed_bytes: 100,
        detail: "삭제됨",
        reject_code: null,
      },
      {
        ok: false,
        removed_file_ids: [],
        reclaimed_bytes: 0,
        detail: "실패",
        reject_code: null,
      },
    ]);
    const ds = new RpcDataSource();
    const out = await ds.bulkDeleteFiles(
      [
        { groupId: 1, fileIds: [2] },
        { groupId: 3, fileIds: [4], confirmBest: true },
      ],
      "trash",
    );

    expect(out).toHaveLength(2);
    expect(out[0].removedFileIds).toEqual([2]);
    expect(out[1].ok).toBe(false);
    expect(invokeSafe).toHaveBeenCalledWith("bulk_delete_files", {
      groupRequests: [
        { group_id: 1, file_ids: [2], confirm_best: false },
        { group_id: 3, file_ids: [4], confirm_best: true },
      ],
      mode: "trash",
    });
  });
});
describe("RpcDataSource.partialOverlaps", () => {
  it("maps wire ClipOverlap rows onto the UI shape", async () => {
    invokeSafe.mockResolvedValueOnce([
      {
        clip_file_id: 43,
        source_file_id: 42,
        matched_scenes: 9,
        clip_scenes: 12,
        start_ms: 30_000,
        end_ms: 90_000,
        clip_start_ms: 0,
        clip_end_ms: 60_000,
        intro_outro: false,
      },
    ]);
    const ds = new RpcDataSource();
    const overlaps = await ds.partialOverlaps([7]);
    expect(overlaps).toEqual([
      {
        clipFileId: 43,
        sourceFileId: 42,
        matchedScenes: 9,
        clipScenes: 12,
        startMs: 30_000,
        endMs: 90_000,
        clipStartMs: 0,
        clipEndMs: 60_000,
        introOutro: false,
      },
    ]);
    expect(invokeSafe).toHaveBeenCalledWith("partial_overlaps", { groupIds: [7] });
  });

  it("returns an empty list for a non-partial group", async () => {
    invokeSafe.mockResolvedValueOnce([]);
    const ds = new RpcDataSource();
    expect(await ds.partialOverlaps([1])).toEqual([]);
  });
});

describe("RpcDataSource.undoLastDelete", () => {
  it("maps wire UndoResult (snake_case) to camelCase UndoOutcome", async () => {
    invokeSafe.mockResolvedValueOnce({
      ok: true,
      group_id: 7,
      restored_file_ids: [2, 3],
      missing_paths: [],
      detail: "2개 파일을 복원했습니다.",
    });
    const ds = new RpcDataSource();
    const out = await ds.undoLastDelete();
    expect(out).toEqual({
      ok: true,
      groupId: 7,
      restoredFileIds: [2, 3],
      missingPaths: [],
      detail: "2개 파일을 복원했습니다.",
    });
    expect(invokeSafe).toHaveBeenCalledWith("undo_last_delete");
  });

  it("maps ok:false (empty journal) verbatim", async () => {
    invokeSafe.mockResolvedValueOnce({
      ok: false,
      group_id: null,
      restored_file_ids: [],
      missing_paths: [],
      detail: "되돌릴 삭제 내역이 없습니다.",
    });
    const ds = new RpcDataSource();
    const out = await ds.undoLastDelete();
    expect(out.ok).toBe(false);
    expect(out.groupId).toBeNull();
    expect(out.restoredFileIds).toEqual([]);
    expect(invokeSafe).toHaveBeenCalledWith("undo_last_delete");
  });

  it("sends the expected batch id so the server only undoes that delete", async () => {
    invokeSafe.mockResolvedValueOnce({
      ok: false,
      group_id: null,
      restored_file_ids: [],
      missing_paths: [],
      detail: "",
      code: "UNDO_BATCH_SUPERSEDED",
    });
    await new RpcDataSource().undoLastDelete(41);
    expect(invokeSafe).toHaveBeenCalledWith("undo_last_delete", { batchId: 41 });
  });

  it("translates every server undo code in the current locale instead of the Korean detail", async () => {
    const { localeStore } = await import("#lib/i18n/i18n.svelte.ts");
    await localeStore.set("en");
    try {
      const cases: Array<[string, Record<string, string>, string]> = [
        ["UNDO_NO_HISTORY", {}, "No deletion history to undo."],
        ["UNDO_LATEST_IRREVERSIBLE", {}, "The most recent deletion was permanent"],
        ["UNDO_BATCH_SUPERSEDED", {}, "system Trash or Recycle Bin"],
        ["UNDO_FILES_MISSING", {}, "Files to restore are not on disk."],
        ["UNDO_LINK_TRASH_UNRECOVERABLE", {}, "Cannot recover original from trash"],
        ["UNDO_RESTORED_ALL", { count: "2" }, "Restored 2 file(s)."],
        ["UNDO_RESTORED_SOME_LINK_KEPT", { count: "1" }, "Restored 1 file(s). Some originals"],
        ["UNDO_RESTORED_SOME_SKIPPED", { restored: "1", skipped: "2" }, "Restored 1 file(s). (2 skipped"],
      ];
      for (const [code, params, expected] of cases) {
        invokeSafe.mockResolvedValueOnce({
          ok: code.startsWith("UNDO_RESTORED"),
          group_id: null,
          restored_file_ids: [],
          missing_paths: [],
          detail: "한국어 원문",
          code,
          params,
        });
        const out = await new RpcDataSource().undoLastDelete();
        expect(out.detail, code).toContain(expected);
      }
    } finally {
      localeStore.reset();
    }
  });
});

describe("RpcDataSource.undoDeleteBatches", () => {
  it("sends batchIds in one RPC and maps wire UndoResult[] to UndoOutcome[]", async () => {
    invokeSafe.mockResolvedValueOnce([
      {
        ok: true,
        group_id: 2,
        restored_file_ids: [22],
        missing_paths: [],
        detail: "restored 22",
      },
      {
        ok: false,
        group_id: null,
        restored_file_ids: [],
        missing_paths: ["/synthetic/missing.mp4"],
        code: "UNDO_FILES_MISSING",
        params: {},
        detail: "missing",
      },
    ]);
    const ds = new RpcDataSource();
    const out = await ds.undoDeleteBatches([10, 20]);
    expect(invokeSafe).toHaveBeenCalledWith("undo_delete_batches", {
      batchIds: [10, 20],
    });
    expect(out).toHaveLength(2);
    expect(out[0]).toEqual({
      ok: true,
      groupId: 2,
      restoredFileIds: [22],
      missingPaths: [],
      detail: "restored 22",
    });
    expect(out[1].ok).toBe(false);
    expect(out[1].code).toBe("UNDO_FILES_MISSING");
    expect(out[1].missingPaths).toEqual(["/synthetic/missing.mp4"]);
  });

  it("rejects non-array or malformed responses via IpcValidationError", async () => {
    invokeSafe.mockResolvedValueOnce({ ok: true });
    await expect(new RpcDataSource().undoDeleteBatches([10])).rejects.toBeInstanceOf(
      IpcValidationError,
    );

    invokeSafe.mockResolvedValueOnce([{ unexpected: true }]);
    await expect(new RpcDataSource().undoDeleteBatches([10])).rejects.toBeInstanceOf(
      IpcValidationError,
    );
  });
});

describe("RpcDataSource garbage / transport-failure handling (§M3)", () => {
  it("propagates a transport error so the caller can catch it (no swallow)", async () => {
    invokeSafe.mockRejectedValueOnce(new Error("postcard: unexpected end of input"));
    const ds = new RpcDataSource();
    await expect(ds.progress()).rejects.toThrow("postcard");
  });

});

describe("RpcDataSource.failedTasks", () => {
  it("maps wire failed-task rows to the UI shape and forwards the limit", async () => {
    invokeSafe.mockResolvedValueOnce([
      {
        task_id: 1002,
        path: "/lib/broken.mkv",
        reason: "decode error",
        attempts: 3,
      },
    ]);
    const ds = new RpcDataSource();
    expect(await ds.failedTasks(50)).toEqual([
      {
        taskId: 1002,
        path: "/lib/broken.mkv",
        reason: "decode error",
        attempts: 3,
      },
    ]);
    expect(invokeSafe).toHaveBeenCalledWith("failed_tasks", { limit: 50 });
  });

  it("returns an empty list when nothing has failed", async () => {
    invokeSafe.mockResolvedValueOnce([]);
    const ds = new RpcDataSource();
    expect(await ds.failedTasks(10)).toEqual([]);
  });
});

describe("RpcDataSource.crossGroupConflicts", () => {
  it("maps wire conflicts (snake_case + trust enum) to the UI shape using groupIds batch", async () => {
    invokeSafe.mockResolvedValueOnce([
      {
        file_id: 42,
        path: "/v/shared.mp4",
        memberships: [
          { group_id: 1, trust: "Exact", is_best: true },
          { group_id: 9, trust: "Possible", is_best: false },
        ],
      },
    ]);
    const ds = new RpcDataSource();
    expect(await ds.crossGroupConflicts([1, 9])).toEqual([
      {
        fileId: 42,
        path: "/v/shared.mp4",
        memberships: [
          { groupId: 1, trust: "EXACT", isBest: true },
          { groupId: 9, trust: "POSSIBLE", isBest: false },
        ],
      },
    ]);
    expect(invokeSafe).toHaveBeenCalledWith("cross_group_conflicts", {
      groupIds: [1, 9],
    });
  });

  it("returns an empty list without calling RPC when groupIds is empty", async () => {
    const ds = new RpcDataSource();
    expect(await ds.crossGroupConflicts([])).toEqual([]);
    expect(invokeSafe).not.toHaveBeenCalled();
  });

  it("returns an empty list when no member is entangled", async () => {
    invokeSafe.mockResolvedValueOnce([]);
    const ds = new RpcDataSource();
    expect(await ds.crossGroupConflicts([5])).toEqual([]);
  });
});

describe("RpcDataSource link replacement", () => {
  it.each(["hard_link", "symbolic_link"] as const)("forwards %s in single and bulk requests", async (mode) => {
    const result = { ok: true, removed_file_ids: [2], reclaimed_bytes: 0, detail: "" };
    invokeSafe.mockResolvedValueOnce(result).mockResolvedValueOnce([result]);
    const ds = new RpcDataSource();
    await ds.deleteFiles(1, [2], mode, true);
    expect(invokeSafe).toHaveBeenLastCalledWith("delete_files", {
      groupId: 1, fileIds: [2], mode, confirmBest: true,
    });
    await ds.bulkDeleteFiles([{ groupId: 1, fileIds: [2], confirmBest: true }], mode);
    expect(invokeSafe).toHaveBeenLastCalledWith("bulk_delete_files", {
      groupRequests: [{ group_id: 1, file_ids: [2], confirm_best: true }], mode,
    });
  });
});

describe("RpcDataSource precise scan fields", () => {
  it("maps precisePhase, preciseLastPassFinishedAt, and precisePaused in progress()", async () => {
    invokeSafe.mockResolvedValueOnce({
      pending: 0,
      running: 0,
      done: 10,
      failed: 0,
      precise_pending: 4,
      precise_done: 6,
      precise_failed: 1,
      precise_phase: "unavailable",
      precise_unavailable_reason: "precise model is unavailable",
      precise_last_pass_finished_at: 1700000123,
      precise_paused: true,
    });
    const ds = new RpcDataSource();
    const p = await ds.progress();
    expect(p.precisePending).toBe(4);
    expect(p.preciseDone).toBe(6);
    expect(p.preciseFailed).toBe(1);
    expect(p.precisePhase).toBe("unavailable");
    expect(p.preciseUnavailableReason).toBe("precise model is unavailable");
    expect(p.preciseLastPassFinishedAt).toBe(1700000123);
    expect(p.precisePaused).toBe(true);
  });

  it("validates clearLearnedEmbeddings response", async () => {
    invokeSafe.mockResolvedValueOnce(12);
    const ds = new RpcDataSource();
    expect(await ds.clearLearnedEmbeddings()).toBe(12);

    invokeSafe.mockResolvedValueOnce("invalid");
    await expect(ds.clearLearnedEmbeddings()).rejects.toThrow();
  });
});

describe("RpcDataSource IPC v59 batch and tab count methods", () => {
  it("maps clusterTabCounts wire payload and forwards trust/review filters", async () => {
    invokeSafe.mockResolvedValueOnce({
      all: 9,
      exact: 4,
      very_likely: 3,
      possible: 2,
      unreviewed: 5,
      hold: 2,
      done: 2,
    });
    const ds = new RpcDataSource();
    expect(await ds.clusterTabCounts("VERY_LIKELY", "HOLD")).toEqual({
      all: 9,
      exact: 4,
      veryLikely: 3,
      possible: 2,
      unreviewed: 5,
      hold: 2,
      done: 2,
    });
    expect(invokeSafe).toHaveBeenCalledWith("cluster_tab_counts", {
      trust: "VeryLikely",
      review: "hold",
    });
  });

  it("forwards bulkSetReviewDecision and bulkClearReviewDecision payloads", async () => {
    invokeSafe.mockResolvedValue("ok");
    const ds = new RpcDataSource();
    await ds.bulkSetReviewDecision([[1, 2], [3, 4]], "keep_both");
    expect(invokeSafe).toHaveBeenCalledWith("bulk_set_review_decision", {
      groups: [[1, 2], [3, 4]],
      decision: "keep_both",
    });
    await ds.bulkClearReviewDecision([[1, 2]]);
    expect(invokeSafe).toHaveBeenCalledWith("bulk_clear_review_decision", {
      groups: [[1, 2]],
    });
  });

  it("maps review pair decisions between wire and UI names in both directions", async () => {
    const ds = new RpcDataSource();
    invokeSafe.mockResolvedValueOnce([{ file_a: 1, file_b: 2, decision: "KeepBoth" }]);
    const pairs = await ds.reviewPairDecisions([[2, 1]]);
    expect(invokeSafe).toHaveBeenCalledWith("review_pair_decisions", { groups: [[2, 1]] });
    expect(pairs).toEqual([{ fileA: 1, fileB: 2, decision: "keep_both" }]);

    invokeSafe.mockResolvedValueOnce("1 pairs restored");
    await ds.restoreReviewDecisions([[1, 2]], pairs);
    expect(invokeSafe).toHaveBeenCalledWith("restore_review_decisions", {
      groups: [[1, 2]],
      decisions: [{ file_a: 1, file_b: 2, decision: "KeepBoth" }],
    });

    invokeSafe.mockResolvedValueOnce([{ file_a: 1, file_b: 2, decision: "keep_both" }]);
    await expect(ds.reviewPairDecisions([[1, 2]])).rejects.toThrow();
  });

  it("U-M-07: validates string responses on all 5 mutation RPC wrappers", async () => {
    const ds = new RpcDataSource();
    invokeSafe.mockResolvedValueOnce({ unexpected: true });
    await expect(ds.resolveMissingHold("k", 1, "keep")).rejects.toThrow();

    invokeSafe.mockResolvedValueOnce(123);
    await expect(ds.setReviewDecision([1, 2], "hold")).rejects.toThrow();

    invokeSafe.mockResolvedValueOnce(false);
    await expect(ds.clearReviewDecision([1, 2])).rejects.toThrow();

    invokeSafe.mockResolvedValueOnce([]);
    await expect(ds.bulkSetReviewDecision([[1, 2]], "keep_both")).rejects.toThrow();

    invokeSafe.mockResolvedValueOnce({ ok: true });
    await expect(ds.bulkClearReviewDecision([[1, 2]])).rejects.toThrow();
  });
});

describe("RpcDataSource clusterChanges limit and clusterLocate", () => {
  const tokenA = "a".repeat(64);
  const tokenB = "b".repeat(64);

  it("omits limit for full windows and forwards limit for partial windows in clusterChanges", async () => {
    const ds = new RpcDataSource();
    invokeSafe.mockResolvedValueOnce({ kind: "unchanged", base_token: tokenA });
    await expect(ds.clusterChanges({ review: "UNREVIEWED" }, tokenA)).resolves.toEqual({
      kind: "unchanged",
      base: tokenA,
    });
    expect(invokeSafe).toHaveBeenLastCalledWith("cluster_changes", {
      trust: null,
      review: "unreviewed",
      base_token: tokenA,
    });

    invokeSafe.mockResolvedValueOnce({
      kind: "delta",
      base_token: tokenA,
      next_token: tokenB,
      revision: 2,
      total: 100,
      removed_ids: [30],
      upserts: [],
      tab_counts: { all: 100, exact: 100, very_likely: 0, possible: 0, unreviewed: 100, hold: 0, done: 0 },
    });
    const out = await ds.clusterChanges({ trust: "EXACT", review: "UNREVIEWED" }, tokenA, 30);
    expect(out.kind).toBe("delta");
    expect(invokeSafe).toHaveBeenLastCalledWith("cluster_changes", {
      trust: "Exact",
      review: "unreviewed",
      base_token: tokenA,
      limit: 30,
    });
  });

  it("maps found, null, and invalid clusterLocate responses", async () => {
    const ds = new RpcDataSource();
    invokeSafe.mockResolvedValueOnce({
      review: "hold",
      index: 35,
      total: 100,
      view_token: tokenA,
      revision: 7,
    });
    await expect(ds.clusterLocate(999, ["UNREVIEWED", "HOLD", "DONE"])).resolves.toEqual({
      review: "HOLD",
      index: 35,
      total: 100,
      token: tokenA,
      revision: 7,
    });
    expect(invokeSafe).toHaveBeenLastCalledWith("cluster_locate", {
      groupId: 999,
      reviews: ["unreviewed", "hold", "done"],
    });

    invokeSafe.mockResolvedValueOnce(null);
    await expect(ds.clusterLocate(999, ["HOLD", "UNREVIEWED", "DONE"])).resolves.toBeNull();

    for (const bad of [
      { review: "bogus", index: 0, total: 1, view_token: tokenA, revision: 1 },
      { review: "hold", index: 1, total: 1, view_token: tokenA, revision: 1 },
      { review: "hold", index: -1, total: 1, view_token: tokenA, revision: 1 },
      { review: "hold", index: 0.5, total: 2, view_token: tokenA, revision: 1 },
    ]) {
      invokeSafe.mockResolvedValueOnce(bad);
      await expect(ds.clusterLocate(999, ["UNREVIEWED"])).rejects.toBeInstanceOf(IpcValidationError);
    }
  });
});
