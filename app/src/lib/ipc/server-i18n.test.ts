import { describe, expect, it } from "vitest";
import {
  IpcValidationError,
  validateBrowseDirectory,
  validateClusterSummaryArray,
  validateDeleteResult,
  validateDeleteResultArray,
  validateUndoResult,
} from "./validate";
import { localeStore, translateServerError } from "../i18n";
import { toDeleteOutcome } from "../data/rpc-datasource";

describe("server-i18n validation", () => {
  it("parses code and params in validateDeleteResult", () => {
    const raw = {
      ok: true,
      removed_file_ids: [10],
      reclaimed_bytes: 2048,
      detail: "10개 영상을 삭제했습니다.",
      reject_code: null,
      code: "DELETE_SUCCESS",
      params: { count: "10" },
    };
    const validated = validateDeleteResult("delete_redownloaded", raw);
    expect(validated.code).toBe("DELETE_SUCCESS");
    expect(validated.params).toEqual({ count: "10" });
  });

  it("handles absent code and params gracefully in validateDeleteResult", () => {
    const raw = {
      ok: false,
      removed_file_ids: [],
      reclaimed_bytes: 0,
      detail: "fallback error",
    };
    const validated = validateDeleteResult("delete_redownloaded", raw);
    expect(validated.code).toBeNull();
    expect(validated.params).toEqual({});
    expect(validated.detail).toBe("fallback error");
  });

  it("parses code and params in validateUndoResult", () => {
    const raw = {
      ok: true,
      group_id: 42,
      restored_file_ids: [1, 2],
      missing_paths: [],
      detail: "2개 파일을 복원했습니다.",
      code: "UNDO_RESTORED_ALL",
      params: { count: "2" },
    };
    const validated = validateUndoResult("undo_last_delete", raw);
    expect(validated.code).toBe("UNDO_RESTORED_ALL");
    expect(validated.params).toEqual({ count: "2" });
  });

  it("handles absent code and params gracefully in validateUndoResult", () => {
    const raw = {
      ok: false,
      group_id: null,
      restored_file_ids: [],
      missing_paths: ["/synthetic/path.mp4"],
      detail: "missing files fallback",
    };
    const validated = validateUndoResult("undo_last_delete", raw);
    expect(validated.code).toBeNull();
    expect(validated.params).toEqual({});
    expect(validated.detail).toBe("missing files fallback");
  });
});

describe("server-i18n DeleteOutcome translation", () => {
  it("translates delete code in ko and en", async () => {
    const wire = {
      ok: true,
      removed_file_ids: [1, 2, 3],
      reclaimed_bytes: 1000,
      detail: "fallback detail",
      batch_id: null,
      reject_code: null,
      code: "DELETE_SUCCESS",
      params: { count: "3" },
    };

    await localeStore.set("ko");
    const outcomeKo = toDeleteOutcome(wire);
    expect(outcomeKo.detail).toBe("3개 영상을 삭제했습니다.");

    await localeStore.set("en");
    const outcomeEn = toDeleteOutcome(wire);
    expect(outcomeEn.detail).toBe("Deleted 3 video(s).");
  });

  it("translates delete failure code with error param in ko and en", async () => {
    const wire = {
      ok: false,
      removed_file_ids: [],
      reclaimed_bytes: 0,
      detail: "fallback detail",
      batch_id: null,
      reject_code: null,
      code: "DELETE_FAILED",
      params: { error: "PermissionDenied" },
    };

    await localeStore.set("ko");
    expect(toDeleteOutcome(wire).detail).toBe("삭제 실패: PermissionDenied");

    await localeStore.set("en");
    expect(toDeleteOutcome(wire).detail).toBe("Deletion failed: PermissionDenied");
  });

  it("falls back to detail when code is missing or unknown", async () => {
    const noCode = {
      ok: false,
      removed_file_ids: [],
      reclaimed_bytes: 0,
      detail: "Raw server detail that should be preserved",
      batch_id: null,
      reject_code: null,
      code: null,
      params: {},
    };

    await localeStore.set("ko");
    expect(toDeleteOutcome(noCode).detail).toBe("Raw server detail that should be preserved");
    await localeStore.set("en");
    expect(toDeleteOutcome(noCode).detail).toBe("Raw server detail that should be preserved");

    const unknownCode = {
      ...noCode,
      code: "SOME_FUTURE_UNKNOWN_CODE",
    };
    expect(toDeleteOutcome(unknownCode).detail).toBe("Raw server detail that should be preserved");
  });

  it("A-11: translates DELETE_FILES_COMPLETED in ko and en including trash_unavailable, link_created, and failed counts", async () => {
    const wire = {
      ok: true,
      removed_file_ids: [1, 2],
      reclaimed_bytes: 5000,
      detail: "fallback",
      batch_id: null,
      reject_code: null,
      code: "DELETE_FILES_COMPLETED",
      params: {
        trashed: "1",
        permanently_deleted: "1",
        already_absent: "1",
        failed: "2",
        trash_unavailable: "true",
        link_created: "true",
        undoable: "true",
      },
    };

    await localeStore.set("ko");
    const koDetail = toDeleteOutcome(wire).detail;
    expect(koDetail).toContain("1개 파일을 휴지통으로 이동");
    expect(koDetail).toContain("1개 파일을 영구 삭제 (휴지통 이동 불가)");
    expect(koDetail).toContain("1개 파일은 이미 존재하지 않아 목록에서만 정리");
    expect(koDetail).toContain("보존 파일 링크 생성");
    expect(koDetail).toContain("(2개 실패)");

    await localeStore.set("en");
    const enDetail = toDeleteOutcome(wire).detail;
    expect(enDetail).toContain("Moved 1 file(s) to trash");
    expect(enDetail).toContain("Permanently deleted 1 file(s) (trash unavailable)");
    expect(enDetail).toContain("Removed 1 already-missing file(s) from the list");
    expect(enDetail).toContain("created link to kept copy");
    expect(enDetail).toContain("(2 failed)");
  });

  it("A-11: parses optional code/params in validateBrowseDirectory and translates new bootstrap server_errors", async () => {
    const withCode = validateBrowseDirectory("list_directories", {
      current_path: "/synthetic/missing",
      parent_path: "/synthetic",
      base_path: "/synthetic",
      entries: [],
      exists: false,
      readable: false,
      error: "fallback",
      code: "BROWSE_READ_FAILED",
      params: { path: "/synthetic/missing", error: "EACCES" },
    });
    expect(withCode.code).toBe("BROWSE_READ_FAILED");
    expect(withCode.params).toEqual({ path: "/synthetic/missing", error: "EACCES" });

    const withoutCode = validateBrowseDirectory("list_directories", {
      current_path: "/synthetic",
      parent_path: null,
      base_path: "/synthetic",
      entries: [],
      exists: true,
      readable: true,
      error: null,
    });
    expect(withoutCode.code).toBeNull();
    expect(withoutCode.params).toEqual({});

    await localeStore.set("ko");
    expect(translateServerError("bootstrap.rebuild_required", { choice: "migrate" })).toContain("migrate");
    expect(translateServerError("bootstrap.update_execution_failed", { reason: "disk full" })).toContain("disk full");
    expect(translateServerError("bootstrap.update_retry_unavailable", { retry_reason: "backup missing" })).toContain("backup missing");

    await localeStore.set("en");
    expect(translateServerError("bootstrap.rebuild_required", { choice: "migrate" })).toContain("rebuild");
    expect(translateServerError("bootstrap.update_execution_failed", { reason: "disk full" })).toContain("disk full");
    expect(translateServerError("bootstrap.update_retry_unavailable", { retry_reason: "backup missing" })).toContain("backup missing");
  });

  it("C5-8: rejects unknown trust/review_status enums and non-array bulk_delete_files in validate.ts", () => {
    expect(() =>
      validateClusterSummaryArray("list_clusters", [
        {
          cluster_id: 1,
          representative_trust: "BogusTrust",
          best_file_id: 1,
          intro_outro: false,
          members: [],
          review_status: "Unreviewed",
          learned_grades: [],
          group_best: [],
        },
      ]),
    ).toThrow(IpcValidationError);

    expect(() =>
      validateClusterSummaryArray("list_clusters", [
        {
          cluster_id: 1,
          representative_trust: "Exact",
          best_file_id: 1,
          intro_outro: false,
          members: [],
          review_status: "BogusStatus",
          learned_grades: [],
          group_best: [],
        },
      ]),
    ).toThrow(IpcValidationError);

    expect(() => validateDeleteResultArray("bulk_delete_files", { notAnArray: true })).toThrow(
      IpcValidationError,
    );
  });
});
