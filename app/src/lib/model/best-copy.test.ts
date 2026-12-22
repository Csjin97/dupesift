import { describe, expect, it } from "vitest";
import {
  membersByQuality,
  resolveAllModeBestIds,
  resolveBestFileId,
} from "./best-copy";
import type { BestCopyMode } from "../data/settings";
import type { DuplicateGroup, FileEntry, ModeBestIds } from "./types";

function file(partial: Partial<FileEntry> & { fileId: number }): FileEntry {
  return {
    path: `/v/${partial.fileId}.mp4`,
    sizeBytes: 1_000_000,
    width: 1920,
    height: 1080,
    durationMs: 60_000,
    bitrateBps: 5_000_000,
    codec: "h264",
    container: "mp4",
    thumbnailUrl: null,
    thumbnailRevision: "r1",
    ...partial,
  };
}

function group(
  members: FileEntry[],
  bestFileId: number | null,
  bestByMode?: ModeBestIds,
): DuplicateGroup {
  return { groupId: 1, trust: "VERY_LIKELY", bestFileId, bestByMode, members };
}

const ALL_MODES: BestCopyMode[] = [
  "archival",
  "space_saving",
  "max_quality",
  "min_size",
  "compatible",
  "max_resolution",
];

describe("resolveBestFileId", () => {
  it("uses the server bestByMode pick for each mode when present in members", () => {
    const members = [file({ fileId: 10 }), file({ fileId: 11 }), file({ fileId: 12 }), file({ fileId: 13 })];
    const byMode: ModeBestIds = {
      archival: 10,
      space_saving: 11,
      max_quality: 11,
      min_size: 13,
      compatible: 12,
      max_resolution: 10,
    };
    const g = group(members, 10, byMode);
    for (const mode of ALL_MODES) {
      expect(resolveBestFileId(g, mode, "archival")).toBe(byMode[mode]);
    }
  });

  it("returns null instead of guessing when the server has not picked", () => {
    const lo = file({ fileId: 1, width: 1280, height: 720 });
    const hi = file({ fileId: 2, width: 3840, height: 2160 });
    const g = group([lo, hi], null);
    expect(resolveBestFileId(g)).toBeNull();
  });

  it("ignores a stale server pick that is no longer a member and returns null", () => {
    const g = group([file({ fileId: 1 }), file({ fileId: 2 })], 999);
    expect(resolveBestFileId(g)).toBeNull();

    const gByMode = group([file({ fileId: 1 }), file({ fileId: 2 })], 1, {
      archival: 999,
      space_saving: 2,
      max_quality: 2,
      min_size: 1,
      compatible: 2,
      max_resolution: 999,
    });
    expect(resolveBestFileId(gByMode, "archival")).toBeNull();
    expect(resolveBestFileId(gByMode, "space_saving")).toBe(2);
  });

  it("falls back to bestFileId only for the active mode when bestByMode is absent", () => {
    const g = group([file({ fileId: 1 }), file({ fileId: 2 })], 2);
    expect(resolveBestFileId(g, "archival", "archival")).toBe(2);
    expect(resolveBestFileId(g, "min_size", "archival")).toBeNull();
  });

  it("returns null for an empty group", () => {
    expect(resolveBestFileId(group([], null))).toBeNull();
    expect(resolveBestFileId(group([], 1))).toBeNull();
  });
});

describe("membersByQuality", () => {
  it("places the server best copy first without mutating the group or re-ranking other members", () => {
    const a = file({ fileId: 1, width: 1280, height: 720 });
    const b = file({ fileId: 2, width: 3840, height: 2160 });
    const c = file({ fileId: 3, width: 1920, height: 1080 });
    const g = group([a, b, c], 3, {
      archival: 3,
      space_saving: 2,
      max_quality: 2,
      min_size: 1,
      compatible: 3,
      max_resolution: 2,
    });
    expect(membersByQuality(g, "archival").map((m) => m.fileId)).toEqual([3, 1, 2]);
    expect(membersByQuality(g, "space_saving").map((m) => m.fileId)).toEqual([2, 1, 3]);
    expect(g.members.map((m) => m.fileId)).toEqual([1, 2, 3]);
  });

  it("preserves server order when no server best is available", () => {
    const g = group([file({ fileId: 1, width: 1280, height: 720 }), file({ fileId: 2, width: 3840, height: 2160 })], null);
    expect(membersByQuality(g).map((m) => m.fileId)).toEqual([1, 2]);
  });
});

describe("resolveAllModeBestIds", () => {
  it("returns all six server picks from bestByMode and nulls stale ids", () => {
    const members = [file({ fileId: 10 }), file({ fileId: 11 }), file({ fileId: 12 })];
    const g = group(members, 10, {
      archival: 10,
      space_saving: 11,
      max_quality: 11,
      min_size: 12,
      compatible: 999,
      max_resolution: null,
    });
    expect(resolveAllModeBestIds(g, "archival")).toEqual({
      archival: 10,
      space_saving: 11,
      max_quality: 11,
      min_size: 12,
      compatible: null,
      max_resolution: null,
    });
  });

  it("returns nulls for all modes on empty groups", () => {
    expect(resolveAllModeBestIds(group([], null), "archival")).toEqual({
      archival: null,
      space_saving: null,
      max_quality: null,
      min_size: null,
      compatible: null,
      max_resolution: null,
    });
  });
});
