
import { describe, expect, it } from "vitest";
import {
  IpcValidationError,
  validateHwaccelDevices,
  validateProgressSnapshot,
  validateClusterStats,
  validateClusterTabCounts,
  validateClusterMemberDetailArray,
  validateDeleteResult,
  validateUndoResult,
  validateUndoResultArray,
  validateActionResultArray,
  validateBrowseDirectory,
  validateClipOverlapArray,
  validateFailedTaskArray,
  validateOperationArtifactArray,
  validateOperationArtifactCleanupResult,
  validateOperationArtifactPreview,
  validateCrossGroupConflictArray,
  validateWireSettings,
  validateFolderStatArray,
  validateClusterSummaryArray,
  validateLearnedEmbeddingsCleared,
  validatePrecisePaused,
  validatePingVersion,
  validateStringResponse,
  validateNullResponse,
  validateShutdownResponse,
  parseWireErrorBody,
  validateBootstrapState,
  validateDbLocationResult,
  validateBackupList,
  validateRestorePreview,
  validateRestoreRequestResult,
  validateCancelRestoreResult,
  validateRelocationSuggestion,
  WIRE_BACKUP_KINDS,
  WIRE_RESTORE_REFUSAL_CODES,
  WIRE_RESTORE_OUTCOME_CODES,
  validateRedownloads,
  validateRedownloadCount,
  validateClusterLocation,
  validateMissingHolds,
  validateComparisonEvidence,
} from "./validate";

describe("validateMissingHolds", () => {
  const row = {
    dir_key: "d:/v/gone",
    dir_path: "D:/v/gone",
    file_count: 2,
    revision: 1,
    first_seen_at: 10,
    last_seen_at: 20,
    last_online_at: null,
  };
  it("accepts a null last_online_at", () => {
    expect(validateMissingHolds("list_missing_holds", [row])[0].last_online_at).toBeNull();
  });
  it("rejects a row without revision", () => {
    const { revision: _, ...noRevision } = row;
    expect(() => validateMissingHolds("list_missing_holds", [noRevision])).toThrow(/revision/);
  });
});


describe("IpcValidationError", () => {
  it("names the command and field in the message", () => {
    const err = new IpcValidationError("my_cmd", "some_field", undefined);
    expect(err.name).toBe("IpcValidationError");
    expect(err.message).toContain("my_cmd");
    expect(err.message).toContain("some_field");
    expect(err.command).toBe("my_cmd");
    expect(err.field).toBe("some_field");
  });
});

describe("validateRedownloads", () => {
  it("rejects rows missing deleted-file evidence", () => {
    expect(() => validateRedownloads("list_redownloads", [{ file_id: 2, path: "/x.mp4", size_bytes: 1 }])).toThrow(/deleted_at/);
  });
});

describe("validateRedownloadCount", () => {
  it("accepts non-negative safe integers", () => {
    expect(validateRedownloadCount("count_redownloads", 0)).toBe(0);
    expect(validateRedownloadCount("count_redownloads", 42)).toBe(42);
    expect(validateRedownloadCount("count_redownloads", Number.MAX_SAFE_INTEGER)).toBe(Number.MAX_SAFE_INTEGER);
  });

  it("rejects negative, non-integer, unsafe, or non-number values", () => {
    for (const bad of [-1, 1.5, Number.NaN, Number.POSITIVE_INFINITY, Number.MAX_SAFE_INTEGER + 1, "3", null, undefined, [], {}]) {
      expect(() => validateRedownloadCount("count_redownloads", bad)).toThrow(IpcValidationError);
    }
  });
});

describe("validateClusterLocation", () => {
  const tok = "a".repeat(64);
  const valid = {
    review: "hold",
    index: 0,
    total: 5,
    view_token: tok,
    revision: 12,
  };

  it("accepts null and valid found locations for all review tabs", () => {
    expect(validateClusterLocation(null)).toBeNull();
    for (const review of ["unreviewed", "hold", "done"] as const) {
      expect(validateClusterLocation({ ...valid, review, index: 4, total: 5 })).toEqual({
        review,
        index: 4,
        total: 5,
        token: tok,
        revision: 12,
      });
    }
  });

  it("rejects unknown review strings, non-integers, negative index, index >= total, and bad tokens", () => {
    for (const bad of [
      undefined,
      "hold",
      123,
      [],
      { ...valid, review: "Hold" },
      { ...valid, review: "HOLD" },
      { ...valid, review: "all" },
      { ...valid, review: "unknown" },
      { ...valid, review: 1 },
      { ...valid, index: -1 },
      { ...valid, index: 1.5 },
      { ...valid, index: "0" },
      { ...valid, index: Number.NaN },
      { ...valid, index: Number.POSITIVE_INFINITY },
      { ...valid, index: 5, total: 5 },
      { ...valid, index: 6, total: 5 },
      { ...valid, index: 0, total: 0 },
      { ...valid, total: -1 },
      { ...valid, total: 2.5 },
      { ...valid, total: "5" },
      { ...valid, view_token: "short" },
      { ...valid, view_token: "G".repeat(64) },
      { ...valid, revision: -1 },
      { ...valid, revision: 1.2 },
    ]) {
      expect(() => validateClusterLocation(bad)).toThrow(IpcValidationError);
    }
  });
});


describe("validateProgressSnapshot", () => {
  it.each([
    { root: 1, pending: 0, done: 0, failed: 0 },
    { root: "/media/a", pending: "1", done: 0, failed: 0 },
    { root: "/media/a", pending: 0, done: null, failed: 0 },
    { root: "/media/a", pending: 0, done: 0 },
  ])("rejects malformed per-root progress: %o", (root) => {
    expect(() => validateProgressSnapshot("daemon_progress", {
      pending: 0, running: 0, done: 0, failed: 0, roots: [root],
    })).toThrow(IpcValidationError);
  });

  it("validates optional per-root progress and supports older payloads", () => {
    const withRoots = validateProgressSnapshot("daemon_progress", {
      pending: 1,
      running: 0,
      done: 2,
      failed: 0,
      roots: [{ root: "/media/a", pending: 1, done: 2, failed: 0 }],
    });
    expect(withRoots.roots?.[0].root).toBe("/media/a");
    const withoutRoots = validateProgressSnapshot("daemon_progress", {
      pending: 1, running: 0, done: 2, failed: 0,
    });
    expect(withoutRoots.roots).toBeUndefined();
  });

  it("accepts a valid payload", () => {
    expect(
      validateProgressSnapshot("daemon_progress", {
        pending: 1,
        running: 2,
        done: 3,
        failed: 0,
      }),
    ).toEqual({ pending: 1, running: 2, done: 3, failed: 0 });
  });

  it("ignores unknown extra fields (forward-compat)", () => {
    expect(() =>
      validateProgressSnapshot("daemon_progress", {
        pending: 0,
        running: 0,
        done: 0,
        failed: 0,
        future_field: "ignored",
      }),
    ).not.toThrow();
  });

  it("throws IpcValidationError naming the missing field", () => {
    expect(() =>
      validateProgressSnapshot("daemon_progress", { pending: 1, running: 0, done: 0 }),
    ).toThrow(IpcValidationError);
    try {
      validateProgressSnapshot("daemon_progress", { pending: 1, running: 0, done: 0 });
    } catch (e) {
      expect((e as IpcValidationError).field).toBe("failed");
    }
  });

  it("throws when the root is not an object", () => {
    expect(() => validateProgressSnapshot("daemon_progress", null)).toThrow(
      IpcValidationError,
    );
    expect(() => validateProgressSnapshot("daemon_progress", [1, 2])).toThrow(
      IpcValidationError,
    );
  });

  it("passes the system-metrics fields through when present", () => {
    expect(
      validateProgressSnapshot("daemon_progress", {
        pending: 0,
        running: 1,
        done: 9,
        failed: 0,
        cpu_usage_permille: 125,
        rss_bytes: 104_857_600,
        throughput_bytes_per_sec: 1_500_000,
      }),
    ).toEqual({
      pending: 0,
      running: 1,
      done: 9,
      failed: 0,
      cpu_usage_permille: 125,
      rss_bytes: 104_857_600,
      throughput_bytes_per_sec: 1_500_000,
    });
  });

  it("treats the system-metrics fields as optional (pre-v11 daemon)", () => {
    const wire = validateProgressSnapshot("daemon_progress", {
      pending: 1,
      running: 0,
      done: 0,
      failed: 0,
    });
    expect(wire.cpu_usage_permille).toBeUndefined();
    expect(wire.rss_bytes).toBeUndefined();
    expect(wire.throughput_bytes_per_sec).toBeUndefined();
  });

  it("throws when a system-metrics field is the wrong type", () => {
    expect(() =>
      validateProgressSnapshot("daemon_progress", {
        pending: 0,
        running: 0,
        done: 0,
        failed: 0,
        rss_bytes: "lots",
      }),
    ).toThrow(IpcValidationError);
  });

  it("mirrors the partial-clip pass counts when present", () => {
    const wire = validateProgressSnapshot("daemon_progress", {
      pending: 0,
      running: 0,
      done: 100,
      failed: 0,
      partial_pending: 5,
      partial_running: 2,
      partial_done: 3,
    });
    expect(wire.partial_pending).toBe(5);
    expect(wire.partial_running).toBe(2);
    expect(wire.partial_done).toBe(3);
  });

  it("treats partial_done as optional (pre-v22 daemon)", () => {
    const wire = validateProgressSnapshot("daemon_progress", {
      pending: 0,
      running: 0,
      done: 100,
      failed: 0,
      partial_pending: 5,
      partial_running: 2,
    });
    expect(wire.partial_done).toBeUndefined();
  });

  it("throws when partial_done is the wrong type", () => {
    expect(() =>
      validateProgressSnapshot("daemon_progress", {
        pending: 0,
        running: 0,
        done: 0,
        failed: 0,
        partial_done: "three",
      }),
    ).toThrow(IpcValidationError);
  });

  it("passes through the partial_skipped reason→count map when present", () => {
    const wire = validateProgressSnapshot("daemon_progress", {
      pending: 0,
      running: 0,
      done: 100,
      failed: 0,
      partial_skipped: { "unsupported-codec": 2, "duration-cap": 1 },
    });
    expect(wire.partial_skipped).toEqual({
      "unsupported-codec": 2,
      "duration-cap": 1,
    });
  });

  it("treats partial_skipped as optional (pre-v24 daemon)", () => {
    const wire = validateProgressSnapshot("daemon_progress", {
      pending: 0,
      running: 0,
      done: 100,
      failed: 0,
    });
    expect(wire.partial_skipped).toBeUndefined();
  });

  it("throws when a partial_skipped value is not a number", () => {
    expect(() =>
      validateProgressSnapshot("daemon_progress", {
        pending: 0,
        running: 0,
        done: 0,
        failed: 0,
        partial_skipped: { "unsupported-codec": "two" },
      }),
    ).toThrow(IpcValidationError);
  });

  it("passes through partial_failed when present, optional otherwise", () => {
    const withField = validateProgressSnapshot("daemon_progress", {
      pending: 0,
      running: 0,
      done: 100,
      failed: 1,
      partial_failed: 3,
    });
    expect(withField.partial_failed).toBe(3);

    const without = validateProgressSnapshot("daemon_progress", {
      pending: 0,
      running: 0,
      done: 100,
      failed: 0,
    });
    expect(without.partial_failed).toBeUndefined();
  });

  it("passes through groups_revision when present, optional otherwise", () => {
    const withField = validateProgressSnapshot("daemon_progress", {
      pending: 0,
      running: 0,
      done: 100,
      failed: 0,
      groups_revision: 42,
    });
    expect(withField.groups_revision).toBe(42);

    const without = validateProgressSnapshot("daemon_progress", {
      pending: 0,
      running: 0,
      done: 100,
      failed: 0,
    });
    expect(without.groups_revision).toBeUndefined();
  });

  it("throws when partial_failed is not a number", () => {
    expect(() =>
      validateProgressSnapshot("daemon_progress", {
        pending: 0,
        running: 0,
        done: 0,
        failed: 0,
        partial_failed: "three",
      }),
    ).toThrow(IpcValidationError);
  });
});


describe("validateClusterStats", () => {
  it("accepts a valid payload", () => {
    expect(
      validateClusterStats("cluster_stats", {
        cluster_count: 3,
        reclaimable_bytes: 500,
      }),
    ).toEqual({ cluster_count: 3, reclaimable_bytes: 500 });
  });
});


describe("validateClusterMemberDetailArray", () => {
  const validMember = {
    file: {
      file_id: 1,
      path: "/a.mp4",
      size_bytes: 100,
      width: null,
      height: null,
      duration_ms: null,
      bitrate_bps: null,
      codec: null,
      container: null,
      is_best: false,
      thumbnail: null,
      thumbnail_revision: "r1",
    },
    trust: "Exact",
    group_id: 5,
    extra_similar_count: 0,
  };

  it("accepts a valid member detail array with nullable unprobed file fields", () => {
    const result = validateClusterMemberDetailArray("cluster_detail", [
      { ...validMember, extra_similar_count: 2 },
    ]);
    expect(result[0].file.file_id).toBe(1);
    expect(result[0].file.thumbnail).toBeNull();
    expect(result[0].trust).toBe("Exact");
    expect(result[0].group_id).toBe(5);
    expect(result[0].extra_similar_count).toBe(2);
  });

  it("throws when file.file_id is missing", () => {
    const { file_id: _dropped, ...restFile } = validMember.file;
    expect(() =>
      validateClusterMemberDetailArray("cluster_detail", [{ ...validMember, file: restFile }]),
    ).toThrow(IpcValidationError);
  });

  it("throws when file.is_best is not a boolean", () => {
    expect(() =>
      validateClusterMemberDetailArray("cluster_detail", [
        { ...validMember, file: { ...validMember.file, is_best: "yes" } },
      ]),
    ).toThrow(IpcValidationError);
  });

  it("throws when group_id is missing", () => {
    const { group_id: _dropped, ...rest } = validMember;
    expect(() =>
      validateClusterMemberDetailArray("cluster_detail", [rest]),
    ).toThrow(IpcValidationError);
  });

  it("throws when extra_similar_count is missing, negative, or non-integer", () => {
    const { extra_similar_count: _dropped, ...rest } = validMember;
    expect(() => validateClusterMemberDetailArray("cluster_detail", [rest])).toThrow(
      IpcValidationError,
    );
    expect(() =>
      validateClusterMemberDetailArray("cluster_detail", [
        { ...validMember, extra_similar_count: -1 },
      ]),
    ).toThrow(IpcValidationError);
    expect(() =>
      validateClusterMemberDetailArray("cluster_detail", [
        { ...validMember, extra_similar_count: 1.5 },
      ]),
    ).toThrow(IpcValidationError);
  });
});


describe("validateDeleteResult", () => {
  it("accepts a valid result without reject_code (pre-v12 daemon)", () => {
    expect(
      validateDeleteResult("delete_redownloaded", {
        ok: true,
        removed_file_ids: [1, 2],
        reclaimed_bytes: 500,
        detail: "done",
      }),
    ).toEqual({
      ok: true,
      removed_file_ids: [1, 2],
      reclaimed_bytes: 500,
      detail: "done",
      batch_id: null,
      reject_code: null,
      code: null,
      params: {},
    });
  });

  it("carries the journal batch_id and rejects non-safe-integer values (v68)", () => {
    const base = { ok: true, removed_file_ids: [1], reclaimed_bytes: 1, detail: "" };
    expect(validateDeleteResult("delete_redownloaded", { ...base, batch_id: 41 }).batch_id).toBe(41);
    expect(validateDeleteResult("delete_redownloaded", { ...base, batch_id: 0 }).batch_id).toBe(0);
    expect(
      validateDeleteResult("delete_redownloaded", { ...base, batch_id: Number.MAX_SAFE_INTEGER }).batch_id,
    ).toBe(Number.MAX_SAFE_INTEGER);
    expect(validateDeleteResult("delete_redownloaded", { ...base, batch_id: null }).batch_id).toBeNull();
    expect(validateDeleteResult("delete_redownloaded", base).batch_id).toBeNull();

    for (const bad of [
      "41",
      1.5,
      Number.NaN,
      Number.POSITIVE_INFINITY,
      Number.NEGATIVE_INFINITY,
      Number.MAX_SAFE_INTEGER + 1,
      -(Number.MAX_SAFE_INTEGER + 1),
    ]) {
      expect(() => validateDeleteResult("delete_redownloaded", { ...base, batch_id: bad })).toThrow(
        IpcValidationError,
      );
      try {
        validateDeleteResult("delete_redownloaded", { ...base, batch_id: bad });
      } catch (error) {
        expect((error as IpcValidationError).field).toBe("batch_id");
      }
    }
  });

  it("accepts a guard rejection with reject_code (v12+ daemon)", () => {
    expect(
      validateDeleteResult("delete_redownloaded", {
        ok: false,
        removed_file_ids: [],
        reclaimed_bytes: 0,
        detail: "",
        reject_code: "BEST_UNCONFIRMED",
      code: null,
      params: {},
      }),
    ).toEqual({
      ok: false,
      removed_file_ids: [],
      reclaimed_bytes: 0,
      detail: "",
      batch_id: null,
      reject_code: "BEST_UNCONFIRMED",
      code: null,
      params: {},
    });
  });

  it("throws when ok is not a boolean", () => {
    expect(() =>
      validateDeleteResult("delete_redownloaded", {
        ok: "yes",
        removed_file_ids: [],
        reclaimed_bytes: 0,
        detail: "",
      }),
    ).toThrow(IpcValidationError);
  });
});


describe("validateBrowseDirectory", () => {
  const ok = {
    current_path: "/media/library",
    parent_path: "/media",
    base_path: "/media",
    entries: [{ name: "shows", path: "/media/library/shows", has_subdirs: true }],
    exists: true,
    readable: true,
    error: null,
  };

  it("accepts the server shape", () => {
    expect(validateBrowseDirectory("list_directories", ok)).toEqual({
      ...ok,
      code: null,
      params: {},
    });
    expect(
      validateBrowseDirectory("list_directories", { ...ok, parent_path: null, error: "denied" }).error,
    ).toBe("denied");
  });

  it("rejects malformed entries and fields", () => {
    for (const bad of [
      null,
      { ...ok, entries: "x" },
      { ...ok, entries: [{ name: "a", path: 1, has_subdirs: false }] },
      { ...ok, exists: "yes" },
      { ...ok, current_path: undefined },
    ]) {
      expect(() => validateBrowseDirectory("list_directories", bad)).toThrow(IpcValidationError);
    }
  });
});

describe("validateUndoResult", () => {
  it("accepts ok:true with ids", () => {
    expect(
      validateUndoResult("undo_last_delete", {
        ok: true,
        group_id: 7,
        restored_file_ids: [2, 3],
        missing_paths: [],
        detail: "복원됨",
      }),
    ).toEqual({
      ok: true,
      group_id: 7,
      restored_file_ids: [2, 3],
      missing_paths: [],
      detail: "복원됨",
      code: null,
      params: {},
    });
  });

  it("accepts ok:false with null group_id", () => {
    expect(() =>
      validateUndoResult("undo_last_delete", {
        ok: false,
        group_id: null,
        restored_file_ids: [],
        missing_paths: [],
        detail: "없음",
      }),
    ).not.toThrow();
  });
  /*
        missing_paths: [],

      code: null,
      params: {},

  
      }),
    ).toEqual({
      ok: true,
      group_id: 7,
      restored_file_ids: [2, 3],
      missing_paths: [],

      code: null,
      params: {},


    });
  });

  it("accepts ok:false with null group_id", () => {
    expect(() =>
      validateUndoResult("undo_last_delete", {
        ok: false,
        group_id: null,
        restored_file_ids: [],
        missing_paths: [],

      code: null,
      params: {},

        detail: "없음",
      }),
    ).not.toThrow();
  });

  */ it("throws when missing_paths is not an array", () => {
    expect(() =>
      validateUndoResult("undo_last_delete", {
        ok: false,
        group_id: null,
        restored_file_ids: [],
        missing_paths: "nope",
        detail: "",
      }),
    ).toThrow(IpcValidationError);
  });
});

describe("validateUndoResultArray", () => {
  it("accepts an empty array and valid UndoResult items in order", () => {
    expect(validateUndoResultArray("undo_delete_batches", [])).toEqual([]);
    expect(
      validateUndoResultArray("undo_delete_batches", [
        {
          ok: true,
          group_id: 7,
          restored_file_ids: [2, 3],
          missing_paths: [],
          code: "UNDO_RESTORED_ALL",
          params: { count: "2" },
          detail: "restored",
        },
        {
          ok: false,
          group_id: null,
          restored_file_ids: [],
          missing_paths: ["/synthetic/missing.mp4"],
          code: "UNDO_FILES_MISSING",
          detail: "missing",
        },
      ]),
    ).toEqual([
      {
        ok: true,
        group_id: 7,
        restored_file_ids: [2, 3],
        missing_paths: [],
        code: "UNDO_RESTORED_ALL",
        params: { count: "2" },
        detail: "restored",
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
  });

  it("rejects non-array responses", () => {
    for (const bad of [
      null,
      undefined,
      "ok",
      42,
      { ok: true, group_id: null, restored_file_ids: [], missing_paths: [], detail: "" },
    ]) {
      expect(() => validateUndoResultArray("undo_delete_batches", bad)).toThrow(
        IpcValidationError,
      );
    }
  });

  it("rejects unknown or malformed item shapes with indexed command name", () => {
    const valid = {
      ok: true,
      group_id: 1,
      restored_file_ids: [10],
      missing_paths: [],
      detail: "",
    };
    for (const badItem of [
      null,
      "not-an-object",
      {},
      { ...valid, ok: "yes" },
      { ...valid, restored_file_ids: ["10"] },
      { ...valid, missing_paths: "nope" },
    ]) {
      try {
        validateUndoResultArray("undo_delete_batches", [valid, badItem]);
        expect.unreachable("should have thrown IpcValidationError");
      } catch (err) {
        expect(err).toBeInstanceOf(IpcValidationError);
        expect((err as IpcValidationError).command).toBe("undo_delete_batches[1]");
      }
    }
  });
});


describe("validateActionResultArray", () => {
  it("accepts an empty array and valid ActionResult items in order", () => {
    expect(validateActionResultArray("force_rescan_paths", [])).toEqual([]);
    expect(
      validateActionResultArray("force_rescan_paths", [
        { accepted: true, detail: "queued", code: null, params: {} },
        {
          accepted: false,
          detail: "raw fallback",
          code: "busy.database_locked",
          params: { path: "/synthetic/a.mp4" },
        },
        { accepted: true, detail: "minimal" },
      ]),
    ).toEqual([
      { accepted: true, detail: "queued", code: null, params: {} },
      {
        accepted: false,
        detail: "raw fallback",
        code: "busy.database_locked",
        params: { path: "/synthetic/a.mp4" },
      },
      { accepted: true, detail: "minimal", code: null, params: {} },
    ]);
  });

  it("rejects non-array responses and malformed ActionResult entries", () => {
    for (const bad of [
      null,
      undefined,
      "ok",
      123,
      { accepted: true, detail: "not an array", code: null, params: {} },
    ]) {
      expect(() => validateActionResultArray("force_rescan_paths", bad)).toThrow(
        IpcValidationError,
      );
    }

    const valid = { accepted: true, detail: "ok", code: null, params: {} };
    for (const badItem of [
      null,
      "str",
      {},
      { ...valid, accepted: "yes" },
      { ...valid, detail: 42 },
      { ...valid, code: 123 },
      { ...valid, params: ["bad"] },
      { ...valid, params: { count: 1 } },
    ]) {
      try {
        validateActionResultArray("force_rescan_paths", [valid, badItem]);
        expect.unreachable("should have thrown IpcValidationError");
      } catch (err) {
        expect(err).toBeInstanceOf(IpcValidationError);
        expect((err as IpcValidationError).command).toBe("force_rescan_paths[1]");
      }
    }
  });
});


describe("validateClipOverlapArray", () => {
  it("accepts a valid overlap array", () => {
    const result = validateClipOverlapArray("partial_overlaps", [
      {
        clip_file_id: 43,
        source_file_id: 42,
        matched_scenes: 9,
        clip_scenes: 12,
        start_ms: 0,
        end_ms: 60000,
        clip_start_ms: 0,
        clip_end_ms: 60000,
        intro_outro: false,
      },
    ]);
    expect(result[0].clip_file_id).toBe(43);
    expect(result[0].clip_start_ms).toBe(0);
    expect(result[0].clip_end_ms).toBe(60000);
    expect(result[0].intro_outro).toBe(false);
  });

  it("throws when clip_end_ms is missing (v18 field)", () => {
    expect(() =>
      validateClipOverlapArray("partial_overlaps", [
        {
          clip_file_id: 1,
          source_file_id: 2,
          matched_scenes: 3,
          clip_scenes: 5,
          start_ms: 0,
          end_ms: 60000,
          clip_start_ms: 0,
        },
      ]),
    ).toThrow(IpcValidationError);
  });

  it("accepts an empty array", () => {
    expect(validateClipOverlapArray("partial_overlaps", [])).toEqual([]);
  });

  it("throws when end_ms is missing", () => {
    expect(() =>
      validateClipOverlapArray("partial_overlaps", [
        {
          clip_file_id: 1,
          source_file_id: 2,
          matched_scenes: 3,
          clip_scenes: 5,
          start_ms: 0,
        },
      ]),
    ).toThrow(IpcValidationError);
  });
});


describe("validateFailedTaskArray", () => {
  it("accepts valid rows", () => {
    const result = validateFailedTaskArray("failed_tasks", [
      { task_id: 1, path: "/a.mp4", reason: "err", attempts: 3 },
    ]);
    expect(result[0].task_id).toBe(1);
  });

  it("throws when reason is not a string", () => {
    expect(() =>
      validateFailedTaskArray("failed_tasks", [
        { task_id: 1, path: "/a.mp4", reason: 99, attempts: 1 },
      ]),
    ).toThrow(IpcValidationError);
  });
});


describe("validateCrossGroupConflictArray", () => {
  it("accepts a valid conflict array", () => {
    const result = validateCrossGroupConflictArray("cross_group_conflicts", [
      {
        file_id: 42,
        path: "/v/shared.mp4",
        memberships: [
          { group_id: 1, trust: "Exact", is_best: true },
          { group_id: 9, trust: "Possible", is_best: false },
        ],
      },
    ]);
    expect(result[0].file_id).toBe(42);
    expect(result[0].memberships).toHaveLength(2);
  });

  it("throws when a membership is_best is missing", () => {
    expect(() =>
      validateCrossGroupConflictArray("cross_group_conflicts", [
        {
          file_id: 1,
          path: "/v/x.mp4",
          memberships: [{ group_id: 1, trust: "Exact" }],
        },
      ]),
    ).toThrow(IpcValidationError);
  });
});


describe("validateWireSettings", () => {
  const defaultLogFilter = {
    default_level: "info" as const,
    env_default_level: null,
    has_operator_directives: false,
  };
  const validSettings = {
    scan_folders: ["/a", "/b"],
    auto_index: false,
    exclude_rules: ["node_modules"],
    run_on_boot: false,
    cpu_throttle: "balanced",
    best_copy_mode: "archival",
    log_filter: defaultLogFilter,
  };

  it("accepts a valid settings payload", () => {
    expect(validateWireSettings("get_settings", validSettings)).toEqual(
      validSettings,
    );
  });

  it("accepts folder match mode and rejects unknown values", () => {
    expect(validateWireSettings("get_settings", {
      ...validSettings,
      folder_match_mode: "across_roots_only",
    }).folder_match_mode).toBe("across_roots_only");
    expect(() => validateWireSettings("get_settings", {
      ...validSettings,
      folder_match_mode: "same_root_only",
    })).toThrow(IpcValidationError);
  });

  it("carries the v13 worker fields when present (idle_worker_count / cpu_cores)", () => {
    const v = validateWireSettings("get_settings", {
      ...validSettings,
      idle_worker_count: 4,
      cpu_cores: 16,
    });
    expect(v.idle_worker_count).toBe(4);
    expect(v.cpu_cores).toBe(16);
  });

  it("accepts a null idle_worker_count (auto) and an omitted cpu_cores", () => {
    const v = validateWireSettings("get_settings", {
      ...validSettings,
      idle_worker_count: null,
    });
    expect(v.idle_worker_count).toBeNull();
    expect(v.cpu_cores).toBeUndefined();
  });

  it("throws when idle_worker_count is neither number nor null", () => {
    expect(() =>
      validateWireSettings("get_settings", {
        ...validSettings,
        idle_worker_count: "lots",
      }),
    ).toThrow(IpcValidationError);
  });

  it("ignores unknown extra fields (forward-compat / additive protocol)", () => {
    expect(() =>
      validateWireSettings("get_settings", {
        ...validSettings,
        new_field_in_future_version: 42,
      }),
    ).not.toThrow();
  });

  it("throws when scan_folders is not an array", () => {
    expect(() =>
      validateWireSettings("get_settings", { ...validSettings, scan_folders: "nope" }),
    ).toThrow(IpcValidationError);
  });

  it("hwaccel_device는 선택이며 문자열·null만 받는다", () => {
    expect(validateWireSettings("get_settings", validSettings).hwaccel_device).toBeUndefined();
    expect(
      validateWireSettings("get_settings", { ...validSettings, hwaccel_device: "1" }).hwaccel_device,
    ).toBe("1");
    expect(
      validateWireSettings("get_settings", { ...validSettings, hwaccel_device: null }).hwaccel_device,
    ).toBeNull();
    expect(() =>
      validateWireSettings("get_settings", { ...validSettings, hwaccel_device: 1 }),
    ).toThrow(IpcValidationError);
  });

  it("learned_analysis_enabled는 선택이며 boolean만 받는다", () => {
    expect(validateWireSettings("get_settings", validSettings).learned_analysis_enabled).toBeUndefined();
    expect(
      validateWireSettings("get_settings", { ...validSettings, learned_analysis_enabled: true })
        .learned_analysis_enabled,
    ).toBe(true);
    expect(() =>
      validateWireSettings("get_settings", { ...validSettings, learned_analysis_enabled: "precise" }),
    ).toThrow(IpcValidationError);
  });

  it("precise 진행 필드는 선택이며 숫자와 정의된 phase만 받는다", () => {
    const base = { pending: 0, running: 0, done: 0, failed: 0 };
    expect(
      validateProgressSnapshot("daemon_progress", { ...base, precise_pending: 3 }).precise_pending,
    ).toBe(3);
    expect(
      validateProgressSnapshot("daemon_progress", { ...base, precise_phase: "extracting" }).precise_phase,
    ).toBe("extracting");
    expect(
      validateProgressSnapshot("daemon_progress", {
        ...base,
        precise_phase: "unavailable",
        precise_unavailable_reason: "precise model is unavailable",
      }),
    ).toMatchObject({
      precise_phase: "unavailable",
      precise_unavailable_reason: "precise model is unavailable",
    });
    expect(validateProgressSnapshot("daemon_progress", base).precise_unavailable_reason).toBeUndefined();
    expect(
      validateProgressSnapshot("daemon_progress", { ...base, precise_last_pass_finished_at: 123456 }).precise_last_pass_finished_at,
    ).toBe(123456);
    expect(
      validateProgressSnapshot("daemon_progress", { ...base, precise_paused: true }).precise_paused,
    ).toBe(true);
    expect(() =>
      validateProgressSnapshot("daemon_progress", { ...base, precise_done: "3" }),
    ).toThrow(IpcValidationError);
    expect(() =>
      validateProgressSnapshot("daemon_progress", { ...base, precise_phase: "unknown" }),
    ).toThrow(IpcValidationError);
    expect(() =>
      validateProgressSnapshot("daemon_progress", {
        ...base,
        precise_unavailable_reason: 17,
      }),
    ).toThrow(IpcValidationError);
    expect(
      validateProgressSnapshot("daemon_progress", {
        ...base,
        gpu_inference_fallback_reason: "GPU check crashed (exit 0xC0000005)",
      }).gpu_inference_fallback_reason,
    ).toBe("GPU check crashed (exit 0xC0000005)");
    expect(validateProgressSnapshot("daemon_progress", base).gpu_inference_fallback_reason).toBeUndefined();
    expect(() =>
      validateProgressSnapshot("daemon_progress", { ...base, gpu_inference_fallback_reason: 1 }),
    ).toThrow(IpcValidationError);
  });

  it("하드웨어 가속 장치 목록은 사용 불가 사유를 지키고 형식이 틀리면 거부한다", () => {
    expect(
      validateHwaccelDevices("list_hwaccel_devices", [
        { id: "0", label: "AMD Radeon(TM) Graphics", available: true, reason: null },
        { id: "/dev/dri/renderD129", label: "/dev/dri/renderD129", available: false, reason: "no VAAPI driver" },
      ]),
    ).toEqual([
      { id: "0", label: "AMD Radeon(TM) Graphics", available: true, reason: null },
      { id: "/dev/dri/renderD129", label: "/dev/dri/renderD129", available: false, reason: "no VAAPI driver" },
    ]);
    expect(() =>
      validateHwaccelDevices("list_hwaccel_devices", [{ id: 0, label: "x", available: true }]),
    ).toThrow(IpcValidationError);
  });

  it.each(["hwaccel_decode", "gpu_inference"] as const)("%s는 선택이며 boolean이 아니면 거부한다", (field) => {
    expect(
      validateWireSettings("get_settings", { ...validSettings, [field]: true })[field],
    ).toBe(true);
    expect(() =>
      validateWireSettings("get_settings", { ...validSettings, [field]: "yes" }),
    ).toThrow(IpcValidationError);
  });

  it("throws when cpu_throttle is not a string", () => {
    expect(() =>
      validateWireSettings("get_settings", { ...validSettings, cpu_throttle: 99 }),
    ).toThrow(IpcValidationError);
  });

  it("log_level은 null 또는 5개 레벨만 허용하고 잘못된 값을 거부한다", () => {
    expect(validateWireSettings("get_settings", { ...validSettings, log_level: null }).log_level).toBeNull();
    for (const level of ["error", "warn", "info", "debug", "trace"] as const) {
      expect(
        validateWireSettings("get_settings", { ...validSettings, log_level: level }).log_level,
      ).toBe(level);
    }
    expect(() =>
      validateWireSettings("get_settings", { ...validSettings, log_level: "verbose" }),
    ).toThrow(IpcValidationError);
    expect(() =>
      validateWireSettings("get_settings", { ...validSettings, log_level: 3 }),
    ).toThrow(IpcValidationError);
  });

  it("log_filter는 default_level·env_default_level·has_operator_directives를 엄격 검증한다", () => {
    const off = validateWireSettings("get_settings", { ...validSettings, log_filter: { default_level: "off", env_default_level: "off", has_operator_directives: false } });
    expect(off.log_filter.default_level).toBe("off");
    expect(off.log_filter.env_default_level).toBe("off");
    expect(() => validateWireSettings("get_settings", { ...validSettings, log_level: "off" })).toThrow(IpcValidationError);
    const valid = validateWireSettings("get_settings", {
      ...validSettings,
      log_filter: {
        default_level: "debug",
        env_default_level: "info",
        has_operator_directives: true,
      },
    });
    expect(valid.log_filter).toEqual({
      default_level: "debug",
      env_default_level: "info",
      has_operator_directives: true,
    });
    expect(
      validateWireSettings("get_settings", {
        ...validSettings,
        log_filter: {
          default_level: "info",
          env_default_level: null,
          has_operator_directives: false,
        },
      }).log_filter?.env_default_level,
    ).toBeNull();
    expect(() =>
      validateWireSettings("get_settings", {
        ...validSettings,
        log_filter: { default_level: "bogus", env_default_level: null, has_operator_directives: false },
      }),
    ).toThrow(IpcValidationError);
    expect(() =>
      validateWireSettings("get_settings", {
        ...validSettings,
        log_filter: { default_level: "info", has_operator_directives: false },
      }),
    ).toThrow(IpcValidationError);
    expect(() =>
      validateWireSettings("get_settings", {
        ...validSettings,
        log_filter: { default_level: "info", env_default_level: null, has_operator_directives: "yes" },
      }),
    ).toThrow(IpcValidationError);

    const { log_filter: _omitted, ...withoutLogFilter } = validSettings;
    expect(() => validateWireSettings("get_settings", withoutLogFilter)).toThrow(IpcValidationError);
  });
});

describe("validateComparisonEvidence", () => {
  it("rejects unsafe, nonpositive, duplicate and unexpected file ids", () => {
    for (const id of [0, -1, 1.5, Number.MAX_SAFE_INTEGER + 1]) {
      expect(() => validateComparisonEvidence("comparison_evidence", {
        left: { file_id: id, timestamp_ms: 0, thumbnail_revision: "a" },
        right: { file_id: 20, timestamp_ms: 1, thumbnail_revision: "b" }, kind: "scene_match",
      })).toThrow(IpcValidationError);
    }
    expect(() => validateComparisonEvidence("comparison_evidence", {
      left: { file_id: 10, timestamp_ms: 0, thumbnail_revision: "a" },
      right: { file_id: 10, timestamp_ms: 1, thumbnail_revision: "b" }, kind: "scene_match",
    })).toThrow(IpcValidationError);
  });
  const validPair = {
    left: { file_id: 10, timestamp_ms: 2000, thumbnail_revision: "rev-l" },
    right: { file_id: 20, timestamp_ms: 7000, thumbnail_revision: "rev-r" },
    kind: "scene_match",
    segments: [
      {
        left_start_ms: 2000,
        left_end_ms: 12000,
        right_start_ms: 7000,
        right_end_ms: 17000,
        matched_scenes: 5,
        total_scenes: 6,
        intro_outro: false,
      },
    ],
    summary: {
      picture_source: "phash",
      matched_scenes: 5,
      total_scenes: 6,
      audio_status: "confirmed",
      audio_similarity_x1000: 880,
      continuity: "continuous",
      max_gap_ms: 1000,
      static_background_caution: false,
    },
    differing_scenes: [],
  };

  it("requires ordered ranges and scene counts on learned evidence", () => {
    const alignment = { left_end_ms: 4000, right_end_ms: 9000, matched_scenes: 3, clip_scenes: 4 };
    const pair = { ...validPair, kind: "learned_alignment", alignment };
    expect(validateComparisonEvidence("comparison_evidence", pair)).toEqual(pair);
    expect(() => validateComparisonEvidence("comparison_evidence", { ...pair, alignment: { ...alignment, left_end_ms: 0 } })).toThrow(IpcValidationError);
  });

  it("accepts null and a valid scene_match pair including 0 and MAX_SAFE_INTEGER", () => {
    expect(() => validateComparisonEvidence("comparison_evidence", validPair, [20, 10])).toThrow(IpcValidationError);
    expect(validateComparisonEvidence("comparison_evidence", null)).toBeNull();
    expect(validateComparisonEvidence("comparison_evidence", validPair)).toEqual(validPair);
    expect(
      validateComparisonEvidence("comparison_evidence", {
        ...validPair,
        left: { ...validPair.left, timestamp_ms: 0 },
        right: { ...validPair.right, timestamp_ms: Number.MAX_SAFE_INTEGER },
      }),
    ).toBeTruthy();
  });

  it("validates v74 segments, summary enums, and differing_scenes bounds", () => {
    const withDiff = {
      ...validPair,
      summary: { ...validPair.summary, static_background_caution: true },
      differing_scenes: [
        {
          left_timestamp_ms: 15000,
          right_timestamp_ms: 20000,
          left_thumbnail_revision: "diff-l",
          right_thumbnail_revision: "diff-r",
        },
      ],
    };
    expect(validateComparisonEvidence("comparison_evidence", withDiff)).toEqual(withDiff);

    // Reversed segment range
    expect(() =>
      validateComparisonEvidence("comparison_evidence", {
        ...validPair,
        segments: [{ ...validPair.segments[0], left_end_ms: 1000 }],
      }),
    ).toThrow(IpcValidationError);
    // matched_scenes > total_scenes
    expect(() =>
      validateComparisonEvidence("comparison_evidence", {
        ...validPair,
        segments: [{ ...validPair.segments[0], matched_scenes: 7, total_scenes: 6 }],
      }),
    ).toThrow(IpcValidationError);
    // Invalid summary enum / out-of-range audio_similarity_x1000
    expect(() =>
      validateComparisonEvidence("comparison_evidence", {
        ...validPair,
        summary: { ...validPair.summary, audio_status: "maybe" },
      }),
    ).toThrow(IpcValidationError);
    expect(() =>
      validateComparisonEvidence("comparison_evidence", {
        ...validPair,
        summary: { ...validPair.summary, audio_similarity_x1000: 1001 },
      }),
    ).toThrow(IpcValidationError);
    // > 3 differing_scenes
    expect(() =>
      validateComparisonEvidence("comparison_evidence", {
        ...validPair,
        differing_scenes: Array.from({ length: 4 }, (_, i) => ({
          left_timestamp_ms: i * 5000,
          right_timestamp_ms: i * 5000,
          left_thumbnail_revision: `l${i}`,
          right_thumbnail_revision: `r${i}`,
        })),
      }),
    ).toThrow(IpcValidationError);
  });

  it("rejects unknown kind, missing fields, and unsafe/negative/non-integer timestamps", () => {
    expect(() =>
      validateComparisonEvidence("comparison_evidence", { ...validPair, kind: "audio_match" }),
    ).toThrow(IpcValidationError);
    expect(() =>
      validateComparisonEvidence("comparison_evidence", { ...validPair, left: { file_id: 10, timestamp_ms: 0 } }),
    ).toThrow(IpcValidationError);
    for (const badTs of [-1, 1.5, Number.NaN, Number.POSITIVE_INFINITY, Number.MAX_SAFE_INTEGER + 1, "2000"]) {
      expect(() =>
        validateComparisonEvidence("comparison_evidence", {
          ...validPair,
          left: { ...validPair.left, timestamp_ms: badTs },
        }),
      ).toThrow(IpcValidationError);
    }
  });
});

describe("validateFolderStatArray", () => {
  it("maps wire rows and rejects a malformed entry", () => {
    expect(
      validateFolderStatArray("folder_stats", [
        {
          root_path: "/media/movies",
          last_scan_at: 1700,
          files_seen: 12,
          bytes_seen: 345,
        },
      ]),
    ).toEqual([
      {
        root_path: "/media/movies",
        last_scan_at: 1700,
        files_seen: 12,
        bytes_seen: 345,
      },
    ]);

    expect(validateFolderStatArray("folder_stats", [])).toEqual([]);
    expect(() =>
      validateFolderStatArray("folder_stats", [{ root_path: 1 }]),
    ).toThrow();
    expect(() => validateFolderStatArray("folder_stats", {})).toThrow();
  });
});

describe("validateLearnedEmbeddingsCleared & validatePrecisePaused & cluster origin", () => {
  it("validateLearnedEmbeddingsCleared accepts non-negative integers only", () => {
    expect(validateLearnedEmbeddingsCleared("clear_learned_embeddings", 0)).toBe(0);
    expect(validateLearnedEmbeddingsCleared("clear_learned_embeddings", 42)).toBe(42);
    for (const bad of [-1, 1.5, "3", null]) {
      expect(() => validateLearnedEmbeddingsCleared("clear_learned_embeddings", bad)).toThrow();
    }
  });

  it("validatePrecisePaused accepts booleans only", () => {
    expect(validatePrecisePaused("set_precise_paused", true)).toBe(true);
    expect(validatePrecisePaused("set_precise_paused", false)).toBe(false);
    expect(() => validatePrecisePaused("set_precise_paused", "true")).toThrow(IpcValidationError);
  });

  it("validateClusterSummaryArray validates origin, learned_grades, and group_best strictly", () => {
    const validGroupBest = {
      group_id: 1,
      by_mode: {
        archival: 10,
        space_saving: 10,
        max_quality: 20,
        min_size: 20,
        compatible: 10,
        max_resolution: 10,
      },
      reason_by_mode: {
        archival: "likely_original",
        space_saving: "bitrate",
        max_quality: "sharpness",
        min_size: "size",
        compatible: "encoder",
        max_resolution: "pixels",
      },
    };
    const base = {
      cluster_id: 1,
      learned_grades: [],
      group_best: [validGroupBest],
      representative_trust: "VeryLikely",
      best_file_id: 10,
      member_count: 2,
      member_trust_levels: ["VeryLikely"],
      intro_outro: false,
      members: [],
      review_status: "Unreviewed",
    };
    const pair = { file_a: 10, file_b: 20, grade: "NEEDS_REVIEW" };
    expect(validateClusterSummaryArray("list_clusters", [{ ...base, learned_grades: [pair] }])[0].learned_grades).toEqual([pair]);
    expect(validateClusterSummaryArray("list_clusters", [base])[0].group_best).toEqual([validGroupBest]);
    expect(() => validateClusterSummaryArray("list_clusters", [{ ...base, learned_grades: [{ ...pair, grade: "UNKNOWN" }] }])).toThrow(IpcValidationError);
    expect(validateClusterSummaryArray("list_clusters", [{ ...base, origin: "learned" }])[0].origin).toBe("learned");
    expect(validateClusterSummaryArray("list_clusters", [{ ...base, origin: null }])[0].origin).toBeUndefined();
    expect(() => validateClusterSummaryArray("list_clusters", [{ ...base, origin: "invalid" }])).toThrow(IpcValidationError);
    // Missing or malformed group_best must be rejected.
    expect(() => validateClusterSummaryArray("list_clusters", [{ ...base, group_best: undefined }])).toThrow(IpcValidationError);
    expect(() => validateClusterSummaryArray("list_clusters", [{
      ...base,
      group_best: [{ ...validGroupBest, reason_by_mode: { ...validGroupBest.reason_by_mode, archival: "unknown_reason" } }],
    }])).toThrow(IpcValidationError);
    expect(() => validateClusterSummaryArray("list_clusters", [{
      ...base,
      group_best: [{ ...validGroupBest, by_mode: { ...validGroupBest.by_mode, archival: 0 } }],
    }])).toThrow(IpcValidationError);
    expect(() => validateClusterSummaryArray("list_clusters", [{
      ...base,
      group_best: [{ ...validGroupBest, by_mode: { ...validGroupBest.by_mode, min_size: undefined } }],
    }])).toThrow(IpcValidationError);
  });
});

describe("operation artifact validators", () => {
  const artifact = {
    artifact_id: "op:backup",
    operation_id: "op",
    kind: "backup",
    size_bytes: 10,
    cleanup_allowed: false,
    blocked_reason: "current_reference",
  };

  it("accepts list, preview and cleanup result shapes", () => {
    expect(validateOperationArtifactArray("operation_artifact_list", [artifact])[0].kind).toBe("backup");
    const preview = validateOperationArtifactPreview("operation_artifact_preview", {
      preview_token: "t",
      expires_at_unix_ms: 1,
      total_bytes: 10,
      artifacts: [artifact],
    });
    expect(preview.artifacts).toHaveLength(1);
    const result = validateOperationArtifactCleanupResult("operation_artifact_cleanup", {
      attempt_id: "a",
      status: "partial",
      entries: [{ artifact_id: "op:backup", deleted_files: 1, remaining_files: 2, error_code: "artifact_delete_failed" }],
    });
    expect(result.entries[0].remaining_files).toBe(2);
  });

  it("rejects unknown kinds and statuses", () => {
    expect(() => validateOperationArtifactArray("x", [{ ...artifact, kind: "other" }])).toThrow();
    expect(() =>
      validateOperationArtifactCleanupResult("x", { attempt_id: "a", status: "done", entries: [] }),
    ).toThrow();
  });
});

describe("validateClusterTabCounts", () => {
  const valid = {
    all: 10,
    exact: 4,
    very_likely: 3,
    possible: 3,
    unreviewed: 6,
    hold: 2,
    done: 2,
  };

  it("accepts a complete ClusterTabCounts payload", () => {
    expect(validateClusterTabCounts("cluster_tab_counts", valid)).toEqual(valid);
  });

  it("rejects missing or non-numeric fields", () => {
    const { hold: _missing, ...incomplete } = valid;
    expect(() => validateClusterTabCounts("cluster_tab_counts", incomplete)).toThrow(IpcValidationError);
    expect(() => validateClusterTabCounts("cluster_tab_counts", { ...valid, exact: "4" })).toThrow(IpcValidationError);
  });
});

describe("primitive and shutdown IPC validators", () => {
  it("validatePingVersion reads the product and a non-negative safe integer version", () => {
    const ping = (protocol_version: unknown, product: unknown = "dupesift") => ({
      product,
      protocol_version,
    });
    expect(validatePingVersion("ping_daemon", ping(62))).toEqual({ product: "dupesift", protocolVersion: 62 });
    expect(validatePingVersion("ping_daemon", ping(0))).toEqual({ product: "dupesift", protocolVersion: 0 });
    for (const bad of ["62", -1, 1.5, null, undefined, {}, Number.NaN]) {
      expect(() => validatePingVersion("ping_daemon", ping(bad))).toThrow(IpcValidationError);
    }
    // Pre-handshake dupesift servers answer a bare number: reported without a product.
    expect(validatePingVersion("ping_daemon", 71)).toEqual({ product: null, protocolVersion: 71 });
    // Another product is reported whatever version it sends.
    expect(validatePingVersion("ping_daemon", ping("x", "other")).product).toBe("other");
    for (const bad of [-1, "71", null, { protocol_version: 62 }, ping(62, 5)]) {
      expect(() => validatePingVersion("ping_daemon", bad)).toThrow(IpcValidationError);
    }
  });

  it("validateStringResponse accepts strings only", () => {
    expect(validateStringResponse("run_command", "ok")).toBe("ok");
    for (const bad of [123, null, undefined, {}, []]) {
      expect(() => validateStringResponse("run_command", bad)).toThrow(IpcValidationError);
    }
  });

  it("validateNullResponse accepts null only", () => {
    expect(validateNullResponse("open_folder", null)).toBeNull();
    for (const bad of [undefined, "", 0, {}, false]) {
      expect(() => validateNullResponse("open_folder", bad)).toThrow(IpcValidationError);
    }
  });

  it("validateShutdownResponse requires an object with string status", () => {
    expect(validateShutdownResponse("shutdown_server", { status: "shutting_down" })).toEqual({
      status: "shutting_down",
    });
    for (const bad of [null, "shutting_down", {}, { status: 1 }]) {
      expect(() => validateShutdownResponse("shutdown_server", bad)).toThrow(IpcValidationError);
    }
  });
});

describe("parseWireErrorBody", () => {
  it("extracts valid string fields and string-only params", () => {
    expect(
      parseWireErrorBody({
        code: "DELETE_FAILED",
        error: "disk error",
        detail: "details",
        params: { count: "2", badNum: 5, badObj: {} },
      }),
    ).toEqual({
      code: "DELETE_FAILED",
      error: "disk error",
      detail: "details",
      params: { count: "2" },
    });
  });

  it("ignores non-object bodies and array/non-object params", () => {
    expect(parseWireErrorBody(null)).toEqual({});
    expect(parseWireErrorBody(["err"])).toEqual({});
    expect(parseWireErrorBody({ code: 404, params: ["a", "b"], error: 123 })).toEqual({});
  });
});

describe("validateBootstrapState", () => {
  const validState = {
    phase: "awaiting_update_decision",
    plan_id: "plan-1",
    operation_id: "op-1",
    allowed_choices: ["migrate", "rebuild"],
    retry_available: true,
    message: null,
    code: "UPDATE_REQUIRED",
    params: { version: "0.7.0" },
  };

  it("accepts a valid bootstrap state", () => {
    expect(validateBootstrapState("bootstrap/state", validState)).toEqual(validState);
  });

  it("rejects malformed code or non-string params", () => {
    expect(() =>
      validateBootstrapState("bootstrap/state", { ...validState, code: 123 }),
    ).toThrow(IpcValidationError);
    expect(() =>
      validateBootstrapState("bootstrap/state", { ...validState, params: ["not-a-map"] }),
    ).toThrow(IpcValidationError);
    expect(() =>
      validateBootstrapState("bootstrap/state", { ...validState, params: { n: 42 } }),
    ).toThrow(IpcValidationError);
  });

  it("accepts a known database location source only", () => {
    const db_location = { path: "/synthetic/data/dupesift.db", source: "saved" };
    expect(validateBootstrapState("bootstrap/state", { ...validState, db_location }).db_location)
      .toEqual(db_location);
    for (const bad of [{ path: 1, source: "env" }, { path: "/x", source: "other" }, "x"]) {
      expect(() =>
        validateBootstrapState("bootstrap/state", { ...validState, db_location: bad }),
      ).toThrow(IpcValidationError);
    }
  });
});

describe("validateDbLocationResult", () => {
  const result = {
    path: "/synthetic/library/dupesift.db",
    code: "db_location.requires_migration",
    params: { current: "60", target: "61" },
    selectable: true,
  };

  it("accepts inspect and select results", () => {
    expect(validateDbLocationResult("db-location/inspect", result)).toEqual(result);
    expect(
      validateDbLocationResult("db-location/select", { ...result, restart_required: true })
        .restart_required,
    ).toBe(true);
  });

  it("rejects a result without code or selectable", () => {
    for (const bad of [
      { ...result, code: undefined },
      { ...result, selectable: "yes" },
      { ...result, restart_required: 1 },
    ]) {
      expect(() => validateDbLocationResult("db-location/inspect", bad)).toThrow(IpcValidationError);
    }
  });
});

describe("validateBackupList", () => {
  const validEntry = {
    name: "index-1700000000.db",
    kind: "after_delete" as const,
    created_at: 1700000000,
    size_bytes: 4096,
    schema_version: 5,
    restorable: true,
  };

  it("accepts all backup kinds, pending_restore, and last_restore (with null or omitted optionals)", () => {
    const raw = {
      backups: WIRE_BACKUP_KINDS.map((kind, i) => ({
        ...validEntry,
        name: `backup-${i}.db`,
        kind,
        schema_version: i === 3 ? null : 5,
      })),
      pending_restore: { name: "backup-0.db", requested_at: 1700000100 },
      last_restore: {
        name: "backup-1.db",
        ok: true,
        finished_at: 1700000050,
        before_restore: "before-restore-1700000050.db",
      },
    };
    const parsed = validateBackupList("bootstrap/backups", raw);
    expect(parsed.backups).toHaveLength(4);
    expect(parsed.backups[3].schema_version).toBeNull();
    expect(parsed.pending_restore).toEqual({ name: "backup-0.db", requested_at: 1700000100 });
    expect(parsed.last_restore).toEqual({
      name: "backup-1.db",
      ok: true,
      code: null,
      reason: null,
      finished_at: 1700000050,
      before_restore: "before-restore-1700000050.db",
    });

    for (const code of WIRE_RESTORE_OUTCOME_CODES) {
      const failed = validateBackupList("bootstrap/backups", {
        backups: [],
        pending_restore: null,
        last_restore: {
          name: "",
          ok: false,
          code,
          reason: "detail",
          finished_at: 1700000200,
        },
      });
      expect(failed.last_restore?.code).toBe(code);
    }
  });

  it("rejects unknown backup kind, unknown last_restore code, empty backup name, or bad numbers", () => {
    for (const bad of [
      { backups: [{ ...validEntry, kind: "manual_snapshot" }], pending_restore: null, last_restore: null },
      { backups: [{ ...validEntry, name: "" }], pending_restore: null, last_restore: null },
      { backups: [{ ...validEntry, created_at: -1 }], pending_restore: null, last_restore: null },
      { backups: [{ ...validEntry, size_bytes: 1.5 }], pending_restore: null, last_restore: null },
      { backups: [], pending_restore: { name: "", requested_at: 1 }, last_restore: null },
      {
        backups: [],
        pending_restore: null,
        last_restore: { name: "x.db", ok: false, code: "restore.bogus", finished_at: 1 },
      },
    ]) {
      expect(() => validateBackupList("bootstrap/backups", bad)).toThrow(IpcValidationError);
    }
  });
});

describe("validateRestorePreview & validateRestoreRequestResult & validateCancelRestoreResult", () => {
  const summary = {
    schema_version: 5,
    files: 120,
    decisions: 14,
    folders: ["/synthetic/a", "/synthetic/b"],
  };
  const basePreview = {
    name: "index-1700000000.db",
    backup: summary,
    current: { ...summary, files: 100, folders: ["/synthetic/a"] },
    folders_added: ["/synthetic/b"],
    folders_removed: [],
    needs_update: false,
    undoable_deletes: 2,
    refusal: null,
  };

  it("accepts valid preview (with current or null current) and known refusal codes", () => {
    expect(validateRestorePreview("bootstrap/backups/preview", basePreview)).toEqual(basePreview);
    expect(
      validateRestorePreview("bootstrap/backups/preview", { ...basePreview, current: null }).current,
    ).toBeNull();

    for (const code of WIRE_RESTORE_REFUSAL_CODES) {
      const p = validateRestorePreview("bootstrap/backups/preview", {
        ...basePreview,
        refusal: { code, params: { count: "3" } },
      });
      expect(p.refusal?.code).toBe(code);
    }
  });

  it("rejects unknown refusal code or malformed fields", () => {
    for (const bad of [
      { ...basePreview, refusal: { code: "restore.unknown_future", params: {} } },
      { ...basePreview, undoable_deletes: -1 },
      { ...basePreview, backup: { ...summary, files: "120" } },
      { ...basePreview, folders_added: [123] },
    ]) {
      expect(() => validateRestorePreview("bootstrap/backups/preview", bad)).toThrow(
        IpcValidationError,
      );
    }
  });

  it("requires restart_required: true in validateRestoreRequestResult", () => {
    expect(
      validateRestoreRequestResult("bootstrap/backups/restore", {
        ...basePreview,
        restart_required: true,
      }).restart_required,
    ).toBe(true);
    for (const bad of [basePreview, { ...basePreview, restart_required: false }, { ...basePreview, restart_required: "true" }]) {
      expect(() => validateRestoreRequestResult("bootstrap/backups/restore", bad)).toThrow(
        IpcValidationError,
      );
    }
  });

  it("validates cancel restore response", () => {
    expect(validateCancelRestoreResult("bootstrap/backups/cancel", { cancelled: true })).toEqual({
      cancelled: true,
    });
    expect(validateCancelRestoreResult("bootstrap/backups/cancel", { cancelled: false })).toEqual({
      cancelled: false,
    });
    expect(() =>
      validateCancelRestoreResult("bootstrap/backups/cancel", { cancelled: "yes" }),
    ).toThrow(IpcValidationError);
  });
});

describe("validateRelocationSuggestion", () => {
  it("accepts RELOCATE_SUGGESTED and RELOCATE_NO_SUGGESTION", () => {
    expect(
      validateRelocationSuggestion("suggest_relocation", {
        accepted: true,
        detail: "",
        code: "RELOCATE_SUGGESTED",
        params: { old: "/synthetic/old", matched: "8", sampled: "10" },
      }),
    ).toEqual({
      code: "RELOCATE_SUGGESTED",
      old: "/synthetic/old",
      matched: 8,
      sampled: 10,
    });

    expect(
      validateRelocationSuggestion("suggest_relocation", {
        accepted: true,
        detail: "",
        code: "RELOCATE_NO_SUGGESTION",
        params: {},
      }),
    ).toEqual({ code: "RELOCATE_NO_SUGGESTION" });
  });

  it("rejects unknown codes, unaccepted actions, and invalid suggestion params", () => {
    for (const bad of [
      { accepted: false, detail: "", code: "RELOCATE_NO_SUGGESTION", params: {} },
      { accepted: true, detail: "", code: "RELOCATE_UNKNOWN", params: {} },
      { accepted: true, detail: "", code: null, params: {} },
      { accepted: true, detail: "", code: "RELOCATE_SUGGESTED", params: { old: "", matched: "1", sampled: "1" } },
      { accepted: true, detail: "", code: "RELOCATE_SUGGESTED", params: { old: "/a", matched: "2", sampled: "1" } },
      { accepted: true, detail: "", code: "RELOCATE_SUGGESTED", params: { old: "/a", matched: "0", sampled: "0" } },
      { accepted: true, detail: "", code: "RELOCATE_SUGGESTED", params: { old: "/a", matched: "-1", sampled: "5" } },
      { accepted: true, detail: "", code: "RELOCATE_SUGGESTED", params: { old: "/a", matched: "1" } },
    ]) {
      expect(() => validateRelocationSuggestion("suggest_relocation", bad)).toThrow(
        IpcValidationError,
      );
    }
  });
});
