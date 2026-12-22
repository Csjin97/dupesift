import { describe, expect, it } from "vitest";
import { parentDir } from "./format";
import {
  computeSpecDiff,
  describeRelation,
  differingSpecs,
  formatBitrateDiff,
  formatBytesDiff,
  formatDurationDiff,
  formatResolutionDiff,
  keepReason,
} from "./relation";
import type { ClipOverlap, DuplicateGroup, FileEntry, TrustLevel } from "./types";

function file(partial: Partial<FileEntry> & { fileId: number }): FileEntry {
  return {
    path: `/v/file${partial.fileId}.mp4`,
    sizeBytes: 1000,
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

function group(trust: TrustLevel, members: FileEntry[]): DuplicateGroup {
  return { groupId: 1, trust, bestFileId: null, members };
}

const overlap: ClipOverlap = {
  clipFileId: 2,
  sourceFileId: 1,
  matchedScenes: 8,
  clipScenes: 10,
  startMs: 750_000,
  endMs: 850_000,
  clipStartMs: 0,
  clipEndMs: 100_000,
};

describe("describeRelation", () => {
  it("tells exact copies apart from re-encodes", () => {
    const members = [file({ fileId: 1 }), file({ fileId: 2 })];
    expect(describeRelation(group("EXACT", members), []).headline).toContain("바이트 단위로 같습니다");
    expect(describeRelation(group("VERY_LIKELY", members), []).headline).toContain("다시 인코딩");
    // 대표 등급이 EXACT여도 재인코딩본이 섞인 묶음은 섞였다고 말한다.
    expect(describeRelation(group("EXACT", members), [], ["EXACT", "VERY_LIKELY"]).headline).toContain(
      "일부는 바이트 단위로 같고",
    );
  });

  it("names where a clip was found and does not claim the gap between matches is identical", () => {
    const g = group("POSSIBLE", [
      file({ fileId: 1, path: "/v/movie.mp4" }),
      file({ fileId: 2, path: "/v/clip.mp4" }),
    ]);
    const r = describeRelation(g, [overlap]);
    expect(r.headline).toBe("clip.mp4의 장면이 movie.mp4의 12:30–14:10에서 발견됐습니다.");
    expect(r.detail).toContain("장면 10개 중 8개가 일치");
    expect(r.detail).toContain("직접 확인");
  });

  it("flags intro/outro-only overlaps and missing positions", () => {
    const g = group("POSSIBLE", [file({ fileId: 1 }), file({ fileId: 2 })]);
    expect(describeRelation(g, [{ ...overlap, introOutro: true }]).headline).toContain("인트로");
    expect(describeRelation(g, []).detail).toContain("위치 정보가 없습니다");
  });

  it("appends the precise scan label without overwriting the base relation", () => {
    const members = [file({ fileId: 1 }), file({ fileId: 2 })];
    const r = describeRelation({ ...group("VERY_LIKELY", members), origin: "learned" }, []);
    expect(r.headline).toContain("다시 인코딩");
    expect(r.detail).toContain("심층 분석으로 발견");
  });
});

describe("keepReason", () => {
  it("formats every server BestCopyReason accurately per mode", () => {
    const best = file({ fileId: 1, codec: "h265" });
    expect(keepReason("single_copy", "archival", best)).toBe("남은 사본이 하나뿐입니다.");
    expect(keepReason("likely_original", "archival", best)).toContain("원본에 더 가까운");
    expect(keepReason("pixels", "archival", best)).toBe("다른 사본보다 해상도가 높습니다.");
    expect(keepReason("encoder", "archival", best)).toContain("재인코딩 흔적이 없는");
    expect(keepReason("encoder", "compatible", best)).toContain("H.264·MP4");
    expect(keepReason("sharpness", "archival", best)).toContain("선명도");
    expect(keepReason("dct", "archival", best)).toContain("디테일");
    expect(keepReason("bpp", "archival", best)).toContain("BPP");
    expect(keepReason("bitrate", "archival", best)).toBe("해상도가 같고 비트레이트가 더 높습니다.");
    expect(keepReason("bitrate", "space_saving", best)).toContain("h265");
    expect(keepReason("size", "archival", best)).toContain("용량이 더 큽니다");
    expect(keepReason("size", "min_size", best)).toBe("다른 사본보다 용량이 작습니다.");
    expect(keepReason("id", "archival", best)).toContain("사양이 같아");
    expect(keepReason("id", "min_size", best)).toContain("용량이 같아");
  });
});

describe("differingSpecs", () => {
  it("marks only the specs whose values differ, with a duration tolerance", () => {
    const a = file({ fileId: 1, path: "/keep/a.mp4" });
    const b = file({ fileId: 2, path: "/dl/b.mp4", width: 1280, height: 720, durationMs: 60_400 });
    expect([...differingSpecs([a, b], parentDir)].sort()).toEqual(["folder", "resolution"]);
  });
});

describe("spec diff formatting", () => {
  it("formats bytes difference with sign and the same units and spacing as formatBytes", () => {
    expect(formatBytesDiff(0)).toBe("동일");
    expect(formatBytesDiff(150 * 1024 * 1024)).toBe("+150 MB");
    expect(formatBytesDiff(-20 * 1024 * 1024)).toBe("-20 MB");
    expect(formatBytesDiff(1536)).toBe("+1.5 KB");
    expect(formatBytesDiff(3 * 1024 ** 5)).toBe("+3 PB");
  });

  it("formats bitrate difference", () => {
    expect(formatBitrateDiff(0)).toBe("동일");
    expect(formatBitrateDiff(2_000_000)).toBe("+2 Mbps");
    expect(formatBitrateDiff(-1_500_000)).toBe("-1.5 Mbps");
    expect(formatBitrateDiff(450_000)).toBe("+450 kbps");
  });

  it("formats duration difference", () => {
    expect(formatDurationDiff(500)).toBe("동일"); // within tolerance
    expect(formatDurationDiff(12_000)).toBe("+12초");
    expect(formatDurationDiff(-75_000)).toBe("-1분 15초");
  });

  it("formats resolution difference as percentage", () => {
    const best = file({ fileId: 1, width: 1920, height: 1080 }); // 2,073,600
    const lower = file({ fileId: 2, width: 1280, height: 720 }); // 921,600
    const higher = file({ fileId: 3, width: 3840, height: 2160 }); // 8,294,400

    expect(formatResolutionDiff(best, best)).toBe("동일");
    expect(formatResolutionDiff(best, lower)).toBe("-56%");
    expect(formatResolutionDiff(best, higher)).toBe("+300%");
  });
});

describe("computeSpecDiff", () => {
  it("marks best file as isBest=true", () => {
    const best = file({ fileId: 1 });
    const diff = computeSpecDiff(best, best);
    expect(diff.isBest).toBe(true);
    expect(diff.summaryDiffText).toBe("보관 추천");
  });

  it("computes full delta against best copy", () => {
    const best = file({
      fileId: 1,
      sizeBytes: 100 * 1024 * 1024,
      width: 1920,
      height: 1080,
      bitrateBps: 4_000_000,
      durationMs: 60_000,
    });
    const target = file({
      fileId: 2,
      sizeBytes: 250 * 1024 * 1024, // +150MB
      width: 1280,
      height: 720, // -56%
      bitrateBps: 2_000_000, // -2 Mbps
      durationMs: 48_000, // -12초
    });

    const diff = computeSpecDiff(best, target);
    expect(diff.isBest).toBe(false);
    expect(diff.sizeDiffText).toBe("+150 MB");
    expect(diff.resolutionDiffText).toBe("-56%");
    expect(diff.bitrateDiffText).toBe("-2 Mbps");
    expect(diff.durationDiffText).toBe("-12초");
    expect(diff.summaryDiffText).toBe("+150 MB · -56% · -2 Mbps · -12초");
  });
});
