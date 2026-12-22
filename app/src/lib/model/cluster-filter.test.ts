import { describe, expect, it } from "vitest";
import {
  filterClusters,
  hasSelectedFiles,
  isResolvedGroup,
} from "./cluster-filter";
import type { ClusterMember, ContentCluster, FileEntry, TrustLevel } from "./types";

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

function member(
  fileId: number,
  trust: TrustLevel = "EXACT",
  groupId = 1,
  partial: Partial<FileEntry> = {},
): ClusterMember {
  return { ...file(fileId, partial), trust, groupId };
}

function cluster(
  clusterId: number,
  members: ClusterMember[],
  trust: TrustLevel = "EXACT",
): ContentCluster {
  return {
    clusterId,
    representativeTrust: trust,
    bestFileId: members[0]?.fileId ?? 1,
    members,
    introOutro: false,
  };
}

describe("isResolvedGroup", () => {
  it("사본이 1개 이하인 그룹은 정리 완료로 판정한다", () => {
    expect(isResolvedGroup(cluster(1, [member(1)]))).toBe(true);
    expect(isResolvedGroup(cluster(2, []))).toBe(true);
  });

  it("사본이 2개 이상 남아 있는 그룹은 미완료로 판정한다", () => {
    expect(isResolvedGroup(cluster(1, [member(1), member(2)]))).toBe(false);
  });
});

describe("hasSelectedFiles", () => {
  it("자동 선택 모드에서 삭제 대상 파일이 선택되면 true를 반환한다", () => {
    // 2개 사본 중 하나가 best가 아니어서 선택됨
    const c = cluster(1, [
      member(1, "EXACT", 1, { sizeBytes: 2_000_000 }),
      member(2, "EXACT", 1, { sizeBytes: 1_000_000 }),
    ]);
    expect(hasSelectedFiles(c, "archival")).toBe(true);
  });

  it("남은 파일이 1개뿐이면 false를 반환한다", () => {
    const c = cluster(1, [member(1)]);
    expect(hasSelectedFiles(c, "archival")).toBe(false);
  });

  it("POSSIBLE(추정 부분 일치) 그룹은 안전장치로 자동 선택되지 않아 false를 반환한다", () => {
    const c = cluster(
      1,
      [
        member(1, "POSSIBLE", 1, { durationMs: 120_000 }),
        member(2, "POSSIBLE", 1, { durationMs: 60_000 }),
      ],
      "POSSIBLE",
    );
    expect(hasSelectedFiles(c, "archival")).toBe(false);
  });
});

describe("filterClusters", () => {
  const c1 = cluster(1, [member(1), member(2)]); // 미완료, 선택 있음
  const c2 = cluster(2, [member(3)]); // 정리 끝남 (남은 파일 1개)
  const c3 = cluster(
    3,
    [member(4, "POSSIBLE", 3), member(5, "POSSIBLE", 3)],
    "POSSIBLE",
  ); // 미완료, 자동 선택 없음
  const list = [c1, c2, c3];

  it("아무 옵션도 주지 않으면 원본 목록을 유지한다", () => {
    expect(filterClusters(list, {})).toEqual(list);
  });

  it("hideResolved=true이면 남은 파일이 1개인 그룹을 제외한다", () => {
    const res = filterClusters(list, { hideResolved: true });
    expect(res.map((c) => c.clusterId)).toEqual([1, 3]);
  });

  it("onlyWithSelected=true이면 고른 파일이 있는 그룹만 반환한다", () => {
    const res = filterClusters(list, { onlyWithSelected: true });
    expect(res.map((c) => c.clusterId)).toEqual([1]);
  });

  it("hideResolved와 onlyWithSelected를 동시 적용한다", () => {
    const res = filterClusters(list, {
      hideResolved: true,
      onlyWithSelected: true,
    });
    expect(res.map((c) => c.clusterId)).toEqual([1]);
  });

  it("검색어 필터와 결합하여 올바르게 거른다", () => {
    const res = filterClusters(list, {
      searchQuery: "4.mp4",
      hideResolved: true,
    });
    expect(res.map((c) => c.clusterId)).toEqual([3]);
  });
});

describe("filterClusters caching & selection reactivity", () => {
  it("reflects selection/mode changes immediately for hasSelectedFiles without stale caching", () => {
    const c: ContentCluster = {
      clusterId: 10,
      representativeTrust: "EXACT",
      bestFileId: 1,
      groupBest: [
        {
          groupId: 10,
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
      ],
      members: [
        member(1, "EXACT", 10, { sizeBytes: 10_000_000, width: 1920, height: 1080 }),
        member(2, "EXACT", 10, { sizeBytes: 2_000_000, width: 1280, height: 720 }),
      ],
      introOutro: false,
    };
    expect(hasSelectedFiles(c, "archival")).toBe(true);
    expect(hasSelectedFiles(c, "min_size")).toBe(true);

    // Without server best, nothing is selected for deletion.
    expect(hasSelectedFiles({ ...c, bestFileId: null, groupBest: undefined }, "archival")).toBe(false);

    // Switching cluster to POSSIBLE immediately flips hasSelectedFiles to false.
    c.members = [
      member(1, "POSSIBLE", 10, { sizeBytes: 10_000_000 }),
      member(2, "POSSIBLE", 10, { sizeBytes: 2_000_000 }),
    ];
    expect(hasSelectedFiles(c, "archival")).toBe(false);
  });

  it("keeps case-insensitive search and clusterId matching identical across repeated calls", () => {
    const c = cluster(42, [
      member(1, "EXACT", 42, { path: "/Media/Movie_Alpha.MKV" }),
      member(2, "EXACT", 42, { path: "/Archive/Clip_Beta.MP4" }),
    ]);
    expect(filterClusters([c], { searchQuery: "  ALPHA.mkv  " })).toEqual([c]);
    expect(filterClusters([c], { searchQuery: "BETA" })).toEqual([c]);
    expect(filterClusters([c], { searchQuery: "42" })).toEqual([c]);
    expect(filterClusters([c], { searchQuery: "gamma" })).toEqual([]);
  });

  it("preserves exact clusterId matches across prefix extension and recomputes on backspace", () => {
    const c12 = cluster(12, [
      member(1, "EXACT", 12, { path: "/videos/alpha.mp4" }),
      member(2, "EXACT", 12, { path: "/videos/alpha_dup.mp4" }),
    ]);
    const c123 = cluster(123, [
      member(3, "EXACT", 123, { path: "/videos/beta.mp4" }),
      member(4, "EXACT", 123, { path: "/videos/beta_dup.mp4" }),
    ]);
    const c500 = cluster(500, [
      member(5, "EXACT", 500, { path: "/videos/clip_1234.mp4" }),
      member(6, "EXACT", 500, { path: "/videos/other.mp4" }),
    ]);
    const list = [c12, c123, c500];

    // Step 1: "12" matches #12 by ID and #500 by path (NOT #123).
    expect(filterClusters(list, { searchQuery: "12" }).map((c) => c.clusterId)).toEqual([12, 500]);
    // Step 2: extending to "123" MUST still find #123 by exact ID in original order, plus #500 by path.
    expect(filterClusters(list, { searchQuery: "123" }).map((c) => c.clusterId)).toEqual([123, 500]);
    // Step 3: backspacing back to "12" recomputes from full list and restores #12.
    expect(filterClusters(list, { searchQuery: "12" }).map((c) => c.clusterId)).toEqual([12, 500]);
    // Step 4: extending to "1234" matches #500 only (not #123).
    expect(filterClusters(list, { searchQuery: "1234" }).map((c) => c.clusterId)).toEqual([500]);
  });

  it("does not match a search query spanning across two member paths", () => {
    const c = cluster(77, [
      member(1, "EXACT", 77, { path: "/dir/first_end.mp4" }),
      member(2, "EXACT", 77, { path: "/dir/second_start.mp4" }),
    ]);
    expect(filterClusters([c], { searchQuery: "end.mp4/dir/second" })).toEqual([]);
    expect(filterClusters([c], { searchQuery: "end.mp4\n/dir/second" })).toEqual([]);
    expect(filterClusters([c], { searchQuery: "first_end.mp4" })).toEqual([c]);
    expect(filterClusters([c], { searchQuery: "second_start.mp4" })).toEqual([c]);
  });

  it("invalidates prefix search cache when clusters, hideResolved, onlyWithSelected, or bestCopyMode changes", () => {
    const cResolved = cluster(1, [member(1, "EXACT", 1, { path: "/v/sample_abc.mp4" })]);
    const cPossible = cluster(
      2,
      [
        member(2, "POSSIBLE", 2, { path: "/v/sample_abcd.mp4" }),
        member(3, "POSSIBLE", 2, { path: "/v/sample_other.mp4" }),
      ],
      "POSSIBLE",
    );
    const cNormal = cluster(3, [
      member(4, "EXACT", 3, { path: "/v/sample_abcde.mp4" }),
      member(5, "EXACT", 3, { path: "/v/sample_copy.mp4" }),
    ]);
    const list = [cResolved, cPossible, cNormal];

    // Prime cache with hideResolved=true on "sample_a"
    expect(filterClusters(list, { searchQuery: "sample_a", hideResolved: true }).map((c) => c.clusterId)).toEqual([2, 3]);
    // Flip hideResolved=false while extending prefix -> must include #1
    expect(filterClusters(list, { searchQuery: "sample_ab", hideResolved: false }).map((c) => c.clusterId)).toEqual([1, 2, 3]);
    // Flip onlyWithSelected=true while extending prefix -> must drop #1 and #2
    expect(filterClusters(list, { searchQuery: "sample_abc", onlyWithSelected: true }).map((c) => c.clusterId)).toEqual([3]);
    // New clusters array with extended prefix -> must reflect new array
    const list2 = [cNormal, cluster(4, [member(6, "EXACT", 4, { path: "/v/sample_abcd_new.mp4" }), member(7, "EXACT", 4, { path: "/v/x.mp4" })])];
    expect(filterClusters(list2, { searchQuery: "sample_abcd", onlyWithSelected: true }).map((c) => c.clusterId)).toEqual([3, 4]);
  });
});
