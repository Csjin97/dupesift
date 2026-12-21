import { describe, expect, it } from "vitest";
import {
  clientBestFileId,
  compareQuality,
  membersByQuality,
  resolveAllModeBestIds,
  resolveBestFileId,
} from "./best-copy";
import type { BestCopyMode } from "../data/settings";
import type { DuplicateGroup, FileEntry } from "./types";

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

function group(members: FileEntry[], bestFileId: number | null): DuplicateGroup {
  return { groupId: 1, trust: "VERY_LIKELY", bestFileId, members };
}

describe("compareQuality", () => {
  it("prefers higher resolution first", () => {
    const lo = file({ fileId: 1, width: 1280, height: 720 });
    const hi = file({ fileId: 2, width: 3840, height: 2160 });
    expect(compareQuality(hi, lo)).toBeLessThan(0);
    expect([lo, hi].sort(compareQuality)[0]).toBe(hi);
  });

  it("breaks a resolution tie on bitrate, then size, then fileId", () => {
    const a = file({ fileId: 5, bitrateBps: 8_000_000, sizeBytes: 10 });
    const b = file({ fileId: 6, bitrateBps: 4_000_000, sizeBytes: 99 });
    expect(compareQuality(a, b)).toBeLessThan(0); 

    const c = file({ fileId: 7, bitrateBps: 4_000_000, sizeBytes: 200 });
    const d = file({ fileId: 8, bitrateBps: 4_000_000, sizeBytes: 100 });
    expect(compareQuality(c, d)).toBeLessThan(0); 

    const e = file({ fileId: 3, bitrateBps: 4_000_000, sizeBytes: 100 });
    const f = file({ fileId: 9, bitrateBps: 4_000_000, sizeBytes: 100 });
    expect(compareQuality(e, f)).toBeLessThan(0); 
  });

  it("applies codec efficiency boost in space_saving mode, but not in archival mode", () => {
    const a = file({ fileId: 1, bitrateBps: 8_000_000, codec: "h264" });
    const b = file({ fileId: 2, bitrateBps: 6_000_000, codec: "h265" });

    expect(compareQuality(a, b, "archival")).toBeLessThan(0);

    expect(compareQuality(b, a, "space_saving")).toBeLessThan(0);
  });
});

describe("resolveBestFileId", () => {
  it("uses the server pick when it names a present member", () => {
    const g = group([file({ fileId: 1 }), file({ fileId: 2 })], 2);
    expect(resolveBestFileId(g)).toBe(2);
  });

  it("falls back to the client heuristic when the server has not picked", () => {
    const lo = file({ fileId: 1, width: 1280, height: 720 });
    const hi = file({ fileId: 2, width: 3840, height: 2160 });
    const g = group([lo, hi], null);
    expect(resolveBestFileId(g)).toBe(2);
  });

  it("ignores a stale server pick that is no longer a member", () => {
    const g = group([file({ fileId: 1 }), file({ fileId: 2 })], 999);
    expect(resolveBestFileId(g)).toBe(1);
  });

  it("returns null for an empty group", () => {
    expect(clientBestFileId([])).toBeNull();
    expect(resolveBestFileId(group([], null))).toBeNull();
  });
});

describe("membersByQuality", () => {
  it("orders members best-first without mutating the group", () => {
    const lo = file({ fileId: 1, width: 1280, height: 720 });
    const hi = file({ fileId: 2, width: 3840, height: 2160 });
    const g = group([lo, hi], null);
    expect(membersByQuality(g).map((m) => m.fileId)).toEqual([2, 1]);
    expect(g.members.map((m) => m.fileId)).toEqual([1, 2]); 
  });
});

describe("resolveAllModeBestIds", () => {
  const ALL_MODES: BestCopyMode[] = [
    "archival",
    "space_saving",
    "max_quality",
    "min_size",
    "compatible",
    "max_resolution",
  ];

  function expectMatchesReference(g: DuplicateGroup): void {
    for (const activeMode of ALL_MODES) {
      const actual = resolveAllModeBestIds(g, activeMode);
      for (const mode of ALL_MODES) {
        expect(actual[mode]).toBe(resolveBestFileId(g, mode, activeMode));
      }
    }
  }

  it("matches resolveBestFileId for empty groups", () => {
    expectMatchesReference(group([], null));
    expectMatchesReference(group([], 1));
  });

  it("matches resolveBestFileId across all modes with distinct winners and server best overrides", () => {
    const members = [
      // Highest archival raw bitrate at 1080p, mkv/h264
      file({ fileId: 10, width: 1920, height: 1080, bitrateBps: 9_000_000, sizeBytes: 9_000_000, codec: "h264", container: "mkv" }),
      // Highest space_saving/max_quality via av1 efficiency boost (6M * 3.5 = 21M > 9M * 2 = 18M)
      file({ fileId: 11, width: 1920, height: 1080, bitrateBps: 6_000_000, sizeBytes: 6_000_000, codec: "av1", container: "webm" }),
      // Highest compatibility (h264 + mp4 = 10)
      file({ fileId: 12, width: 1920, height: 1080, bitrateBps: 5_000_000, sizeBytes: 5_000_000, codec: "h264", container: "mp4" }),
      // Smallest size (min_size winner) at lower resolution
      file({ fileId: 13, width: 1280, height: 720, bitrateBps: 2_000_000, sizeBytes: 500_000, codec: "hevc", container: "mp4" }),
    ];

    expectMatchesReference(group(members, null));
    expectMatchesReference(group(members, 13)); // valid server best overrides activeMode only
    expectMatchesReference(group(members, 999)); // stale server best ignored
  });

  it("matches resolveBestFileId on every tie-breaker (pixels, compat, bitrate, size, fileId)", () => {
    const tiedMembers = [
      file({ fileId: 50, width: 1920, height: 1080, bitrateBps: 5_000_000, sizeBytes: 2_000_000, codec: "h264", container: "mp4" }),
      file({ fileId: 20, width: 1920, height: 1080, bitrateBps: 5_000_000, sizeBytes: 2_000_000, codec: "h264", container: "mp4" }),
      file({ fileId: 30, width: 1920, height: 1080, bitrateBps: 5_000_000, sizeBytes: 2_500_000, codec: "h264", container: "mp4" }),
      file({ fileId: 40, width: 1920, height: 1080, bitrateBps: 5_000_000, sizeBytes: 2_500_000, codec: "avc1", container: "mp4" }),
      file({ fileId: 10, width: 1280, height: 720, bitrateBps: 3_000_000, sizeBytes: 1_000_000, codec: "hevc", container: "mkv" }),
      file({ fileId: 5, width: 1280, height: 720, bitrateBps: 3_000_000, sizeBytes: 1_000_000, codec: "hevc", container: "mkv" }),
    ];
    expectMatchesReference(group(tiedMembers, null));
    expectMatchesReference(group([...tiedMembers].reverse(), null));
  });
});
