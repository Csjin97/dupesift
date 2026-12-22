import { afterEach, describe, expect, it, vi } from "vitest";
import { exportClustersToCsv, triggerFileDownload } from "./export";
import type { ClusterMember, ContentCluster, FileEntry } from "./types";

function file(fileId: number, partial: Partial<FileEntry> = {}): FileEntry {
  return {
    fileId,
    path: `/videos/${fileId}.mp4`,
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

function member(fileId: number, partial: Partial<FileEntry> = {}): ClusterMember {
  return { ...file(fileId, partial), trust: "EXACT", groupId: 1 };
}

function sampleCluster(): ContentCluster {
  return {
    clusterId: 42,
    representativeTrust: "EXACT",
    bestFileId: 1,
    members: [
      member(1, { path: "/videos/original.mp4", sizeBytes: 2_000_000 }),
      member(2, { path: '/videos/copy, "quoted".mp4', sizeBytes: 1_000_000 }),
    ],
    introOutro: false,
  };
}

describe("exportClustersToCsv", () => {
  it("Excel 호환을 위한 UTF-8 BOM과 헤더를 포함한다", () => {
    const csvStr = exportClustersToCsv([sampleCluster()]);

    expect(csvStr.startsWith("\uFEFF")).toBe(true);
    const withoutBom = csvStr.slice(1);
    const lines = withoutBom.split("\r\n");

    expect(lines[0]).toBe(
      "그룹ID,신뢰도,보관추천여부,정리대상여부,파일ID,파일명,전체경로,용량(바이트),해상도,비트레이트(bps),길이(ms),코덱,컨테이너",
    );
  });

  it("쉼표 및 큰따옴표가 포함된 파일 경로를 RFC 4180에 맞게 이스케이프한다", () => {
    const csvStr = exportClustersToCsv([sampleCluster()]);
    const lines = csvStr.slice(1).split("\r\n");

    // 두 번째 멤버: path = '/videos/copy, "quoted".mp4'
    const member2Line = lines[2];
    expect(member2Line).toContain('"/videos/copy, ""quoted"".mp4"');
  });

  it("각 행의 보관추천 및 정리대상 플래그를 정확히 기재한다", () => {
    const csvStr = exportClustersToCsv([sampleCluster()]);
    const lines = csvStr.slice(1).split("\r\n");

    // member 1: isBest=true, isSelected=false
    expect(lines[1]).toContain("42,EXACT,Y,N,1,original.mp4");
    // member 2: isBest=false, isSelected=true
    expect(lines[2]).toContain("42,EXACT,N,Y,2");
  });

  it("prefixes formula-like cells so spreadsheets do not evaluate them", () => {
    const cluster = sampleCluster();
    cluster.members[1] = member(2, { path: "=HYPERLINK(1).mp4" });
    const csvStr = exportClustersToCsv([cluster]);
    expect(csvStr).toContain(",'=HYPERLINK(1).mp4,");
    expect(csvStr).not.toContain(",=HYPERLINK");
  });

  it("U-M-05: resolves isBest consistently with defaultClusterSelection across subgroups using server groupBest", () => {
    const uniformModes = (id: number) => ({
      archival: id,
      space_saving: id,
      max_quality: id,
      min_size: id,
      compatible: id,
      max_resolution: id,
    });
    const uniformReasons = {
      archival: "pixels" as const,
      space_saving: "pixels" as const,
      max_quality: "pixels" as const,
      min_size: "size" as const,
      compatible: "pixels" as const,
      max_resolution: "pixels" as const,
    };
    const multi: ContentCluster = {
      clusterId: 77,
      representativeTrust: "EXACT",
      bestFileId: 1,
      groupBest: [
        { groupId: 10, byMode: uniformModes(1), reasonByMode: uniformReasons },
        // Server picked file 4 (lower resolution, e.g. archival original) over file 3.
        { groupId: 11, byMode: uniformModes(4), reasonByMode: { ...uniformReasons, archival: "likely_original" } },
      ],
      members: [
        { ...file(1, { width: 3840, height: 2160, sizeBytes: 4_000_000 }), trust: "EXACT", groupId: 10 },
        { ...file(2, { width: 1920, height: 1080, sizeBytes: 2_000_000 }), trust: "EXACT", groupId: 10 },
        { ...file(3, { width: 1920, height: 1080, sizeBytes: 3_000_000 }), trust: "VERY_LIKELY", groupId: 11 },
        { ...file(4, { width: 1280, height: 720, sizeBytes: 1_000_000 }), trust: "VERY_LIKELY", groupId: 11 },
      ],
    };

    const lines = exportClustersToCsv([multi], "archival").slice(1).split("\r\n");
    // Subgroup 10 best is 1 (Y,N), dup is 2 (N,Y)
    expect(lines[1]).toContain("77,EXACT,Y,N,1,");
    expect(lines[2]).toContain("77,EXACT,N,Y,2,");
    // Subgroup 11 server best is 4 (Y,N), dup is 3 (N,Y)
    expect(lines[3]).toContain("77,EXACT,N,Y,3,");
    expect(lines[4]).toContain("77,EXACT,Y,N,4,");
  });

  it("marks neither keep nor cleanup when server best is missing", () => {
    const noBest: ContentCluster = {
      clusterId: 88,
      representativeTrust: "VERY_LIKELY",
      bestFileId: null,
      members: [
        { ...file(1, { width: 3840, height: 2160 }), trust: "VERY_LIKELY", groupId: 10 },
        { ...file(2, { width: 1280, height: 720 }), trust: "VERY_LIKELY", groupId: 10 },
      ],
    };
    const lines = exportClustersToCsv([noBest], "archival").slice(1).split("\r\n");
    expect(lines[1]).toContain("88,VERY_LIKELY,N,N,1,");
    expect(lines[2]).toContain("88,VERY_LIKELY,N,N,2,");
  });
});

describe("triggerFileDownload — U-M-05", () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("defers URL.revokeObjectURL instead of revoking synchronously after click", () => {
    vi.useFakeTimers();
    const createObjectURL = vi.fn(() => "blob:synthetic-url");
    const revokeObjectURL = vi.fn();
    const click = vi.fn();
    const fakeAnchor = { href: "", download: "", click };
    vi.stubGlobal("URL", { createObjectURL, revokeObjectURL });
    vi.stubGlobal("document", {
      createElement: () => fakeAnchor,
      body: { appendChild: vi.fn(), removeChild: vi.fn() },
    });

    triggerFileDownload("a,b", "test.csv", "text/csv");

    expect(click).toHaveBeenCalledTimes(1);
    expect(revokeObjectURL).not.toHaveBeenCalled();

    vi.advanceTimersByTime(1000);
    expect(revokeObjectURL).toHaveBeenCalledWith("blob:synthetic-url");
  });
});
