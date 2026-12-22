import { describe, expect, it } from "vitest";
import {
  ClusterIdTracker,
  clusterAsGroup,
  clusterOverlapGroupIds,
  clustersEqual,
  memberTrustLevels,
  mergeStable,
  nextClusterAfter,
  partitionClustersByIntroOutro,
  shouldShowIntroOutroBar,
} from "./cluster";
import type {
  ClusterMember,
  ContentCluster,
  FileEntry,
  TrustLevel,
} from "./types";

function file(fileId: number): FileEntry {
  return {
    fileId,
    path: `/v/${fileId}.mp4`,
    sizeBytes: fileId * 1000,
    width: 1920,
    height: 1080,
    durationMs: 60_000,
    bitrateBps: 5_000_000,
    codec: "h264",
    container: "mp4",
    thumbnailUrl: null,
    thumbnailRevision: "r1",
  };
}

function trustMember(fileId: number, trust: TrustLevel, groupId: number): ClusterMember {
  return { ...file(fileId), trust, groupId };
}

describe("nextClusterAfter", () => {
  function c(clusterId: number): ContentCluster {
    return {
      clusterId,
      representativeTrust: "EXACT",
      bestFileId: null,
      members: [trustMember(clusterId * 10, "EXACT", clusterId)],
    };
  }

  it("advances by displayed order, not server order", () => {
    // Server order 1,2,3,4; displayed (sorted/searched) order 4,2,3 with 1 hidden by search.
    const before = [c(4), c(2), c(3)];
    const after = [c(4), c(3)];
    expect(nextClusterAfter(before, after, 2)?.clusterId).toBe(3);
  });

  it("falls back to the last item at the end and undefined when empty", () => {
    expect(nextClusterAfter([c(1), c(2)], [c(1)], 2)?.clusterId).toBe(1);
    expect(nextClusterAfter([c(1)], [], 1)).toBeUndefined();
  });

  it("skips the target if it is still listed", () => {
    expect(nextClusterAfter([c(1), c(2), c(3)], [c(1), c(2), c(3)], 2)?.clusterId).toBe(3);
  });
});

describe("memberTrustLevels", () => {
  it("returns the distinct member trust levels, strongest-first", () => {
    const cluster: ContentCluster = {
      clusterId: 1,
      representativeTrust: "EXACT",
      bestFileId: 1,
      members: [trustMember(3, "VERY_LIKELY", 2), trustMember(1, "EXACT", 1), trustMember(2, "EXACT", 1)],
    };
    expect(memberTrustLevels(cluster)).toEqual(["EXACT", "VERY_LIKELY"]);
  });
});

describe("clusterAsGroup", () => {
  it("projects a cluster onto the DuplicateGroup shape including representative groupBest", () => {
    const repBest = {
      groupId: 5,
      byMode: {
        archival: 3,
        space_saving: 3,
        max_quality: 3,
        min_size: 4,
        compatible: 3,
        max_resolution: 3,
      },
      reasonByMode: {
        archival: "pixels" as const,
        space_saving: "pixels" as const,
        max_quality: "pixels" as const,
        min_size: "size" as const,
        compatible: "pixels" as const,
        max_resolution: "pixels" as const,
      },
    };
    const cluster: ContentCluster = {
      clusterId: 5,
      representativeTrust: "EXACT",
      bestFileId: 3,
      groupBest: [repBest],
      members: [trustMember(3, "EXACT", 5), trustMember(4, "EXACT", 5)],
    };
    const projected = clusterAsGroup(cluster);
    expect(projected.groupId).toBe(cluster.clusterId);
    expect(projected.trust).toBe("EXACT");
    expect(projected.bestFileId).toBe(3);
    expect(projected.bestByMode).toEqual(repBest.byMode);
    expect(projected.reasonByMode).toEqual(repBest.reasonByMode);
    expect(projected.members).toBe(cluster.members);
  });
});

describe("clusterOverlapGroupIds", () => {
  function member(fileId: number, groupId: number): ClusterMember {
    return { ...file(fileId), trust: "POSSIBLE", groupId };
  }

  it("returns every unique member routing group, not just the first", () => {
    const cluster: ContentCluster = {
      clusterId: 61,
      representativeTrust: "POSSIBLE",
      bestFileId: null,
      members: [
        member(4, 61),
        member(6, 61),
        member(7, 62),
        member(8, 63),
      ],
    };
    expect([...clusterOverlapGroupIds(cluster)].sort((a, b) => a - b)).toEqual([
      61, 62, 63,
    ]);
  });

  it("dedups a whole-file cluster to its single routing group", () => {
    const cluster: ContentCluster = {
      clusterId: 10,
      representativeTrust: "EXACT",
      bestFileId: 1,
      members: [member(1, 10), member(2, 10), member(3, 10)],
    };
    expect(clusterOverlapGroupIds(cluster)).toEqual([10]);
  });
});

describe("partitionClustersByIntroOutro", () => {
  function member(fileId: number, groupId: number): ClusterMember {
    return { ...file(fileId), trust: "POSSIBLE", groupId };
  }

  function cluster(clusterId: number, introOutro?: boolean): ContentCluster {
    return {
      clusterId,
      representativeTrust: "POSSIBLE",
      bestFileId: null,
      members: [member(1, clusterId), member(2, clusterId)],
      introOutro,
    };
  }

  it("puts introOutro:true clusters in `hidden`, everything else in `visible`", () => {
    const tagged = cluster(1, true);
    const explicitFalse = cluster(2, false);
    const omitted = cluster(3);
    const { visible, hidden } = partitionClustersByIntroOutro([
      tagged,
      explicitFalse,
      omitted,
    ]);
    expect(hidden).toEqual([tagged]);
    expect(visible).toEqual([explicitFalse, omitted]);
  });

  it("never hides a cluster merely because the flag is undefined [recall-safe]", () => {
    const omitted = cluster(1);
    const { visible, hidden } = partitionClustersByIntroOutro([omitted]);
    expect(visible).toEqual([omitted]);
    expect(hidden).toEqual([]);
  });

  it("returns everything visible when no cluster is tagged", () => {
    const a = cluster(1);
    const b = cluster(2, false);
    const { visible, hidden } = partitionClustersByIntroOutro([a, b]);
    expect(visible).toEqual([a, b]);
    expect(hidden).toEqual([]);
  });

  it("returns everything hidden when every cluster is tagged", () => {
    const a = cluster(1, true);
    const b = cluster(2, true);
    const { visible, hidden } = partitionClustersByIntroOutro([a, b]);
    expect(visible).toEqual([]);
    expect(hidden).toEqual([a, b]);
  });

  it("is a no-op on an empty list", () => {
    expect(partitionClustersByIntroOutro([])).toEqual({
      visible: [],
      hidden: [],
    });
  });

  it("incrementally partitions appended chunks without re-partitioning prefix (UI-03)", () => {
    const a = cluster(1, false);
    const b = cluster(2, true);
    const initial = [a, b];
    const p1 = partitionClustersByIntroOutro(initial);
    expect(p1.visible).toEqual([a]);
    expect(p1.hidden).toEqual([b]);

    const c = cluster(3, false);
    const d = cluster(4, true);
    const extended = [...initial, c, d];
    const p2 = partitionClustersByIntroOutro(extended);
    expect(p2.visible).toEqual([a, c]);
    expect(p2.hidden).toEqual([b, d]);
  });
});

describe("shouldShowIntroOutroBar", () => {
  it("is false when nothing is hidden (N=0) — no toggle/count clutter", () => {
    expect(shouldShowIntroOutroBar(0)).toBe(false);
  });

  it("is true for any positive hidden count", () => {
    expect(shouldShowIntroOutroBar(1)).toBe(true);
    expect(shouldShowIntroOutroBar(42)).toBe(true);
  });
});

describe("clustersEqual", () => {
  function member(fileId: number, groupId: number): ClusterMember {
    return { ...file(fileId), trust: "POSSIBLE", groupId };
  }

  function cluster(clusterId: number, memberIds: number[] = [1, 2]): ContentCluster {
    return {
      clusterId,
      representativeTrust: "POSSIBLE",
      bestFileId: null,
      members: memberIds.map((id) => member(id, clusterId)),
    };
  }

  it("is true for two empty lists", () => {
    expect(clustersEqual([], [])).toBe(true);
  });

  it("is true for value-identical pages built from independent object graphs", () => {
    const a = [cluster(1, [10, 11]), cluster(2, [20])];
    const b = [cluster(1, [10, 11]), cluster(2, [20])];
    expect(a[0]).not.toBe(b[0]);
    expect(a[0].members[0]).not.toBe(b[0].members[0]);
    expect(clustersEqual(a, b)).toBe(true);
  });

  it("is false when the page length differs", () => {
    expect(clustersEqual([cluster(1)], [])).toBe(false);
    expect(clustersEqual([cluster(1)], [cluster(1), cluster(2)])).toBe(false);
  });

  it("is false when a cluster's id, trust, best copy, intro/outro flag, or groupBest differs", () => {
    const base = cluster(1);
    expect(clustersEqual([base], [{ ...base, clusterId: 2 }])).toBe(false);
    expect(
      clustersEqual([base], [{ ...base, representativeTrust: "EXACT" }]),
    ).toBe(false);
    expect(clustersEqual([base], [{ ...base, bestFileId: 1 }])).toBe(false);
    expect(clustersEqual([base], [{ ...base, introOutro: true }])).toBe(false);
    expect(
      clustersEqual(
        [base],
        [{
          ...base,
          groupBest: [{
            groupId: 1,
            byMode: { archival: 1, space_saving: 1, max_quality: 1, min_size: 1, compatible: 1, max_resolution: 1 },
            reasonByMode: { archival: "id", space_saving: "id", max_quality: "id", min_size: "id", compatible: "id", max_resolution: "id" },
          }],
        }],
      ),
    ).toBe(false);
  });

  it("is false when member order differs (a real reorder must not be swallowed)", () => {
    const a = [cluster(1, [10, 11])];
    const b = [cluster(1, [11, 10])];
    expect(clustersEqual(a, b)).toBe(false);
  });

  it("is false when a member field changes (e.g. a thumbnail resolves)", () => {
    const a = [cluster(1, [10])];
    const withThumb = {
      ...a[0],
      members: [{ ...a[0].members[0], thumbnailUrl: "data:image/jpeg;base64,x" }],
    };
    expect(clustersEqual(a, [withThumb])).toBe(false);
  });
});

describe("mergeStable", () => {
  const c = (clusterId: number, bestFileId: number | null = null): ContentCluster => ({
    clusterId,
    representativeTrust: "EXACT",
    bestFileId,
    members: [],
  });

  it("keeps the visible order, updates in place, drops removed and counts new", () => {
    const out = mergeStable([c(1), c(2), c(3)], [c(4), c(3, 9), c(1)]);
    expect(out.clusters.map((x) => x.clusterId)).toEqual([1, 3]);
    expect(out.clusters[1].bestFileId).toBe(9);
    expect(out.newCount).toBe(1);
  });

  it("takes the first results as they are", () => {
    expect(mergeStable([], [c(2), c(1)])).toEqual({ clusters: [c(2), c(1)], newCount: 0 });
  });
});

describe("ClusterIdTracker", () => {
  const c = (clusterId: number): ContentCluster => ({
    clusterId,
    representativeTrust: "EXACT",
    bestFileId: null,
    members: [],
  });

  it("reuses the generation ID set across incremental pages and deduplicates overlaps", () => {
    const tracker = new ClusterIdTracker();
    let list = [c(1), c(2)];
    tracker.replace(list, 1);

    const page2 = tracker.appendUnique(list, [c(2), c(3), c(3), c(4)], 1);
    expect(page2.addedCount).toBe(2);
    expect(page2.clusters.map((x) => x.clusterId)).toEqual([1, 2, 3, 4]);
    list = page2.clusters;

    const dupPage = tracker.appendUnique(list, [c(1), c(4)], 1);
    expect(dupPage.addedCount).toBe(0);
    expect(dupPage.clusters).toBe(list);
  });

  it("drops removed IDs on replace so reappearing rows are never hidden", () => {
    const tracker = new ClusterIdTracker();
    let list = [c(1), c(2), c(3)];
    tracker.replace(list, 1);

    // Background refresh or delete removes cluster 2.
    list = [c(1), c(3)];
    tracker.replace(list, 1);

    // Subsequent loadMore returns cluster 2 again -> must be appended.
    const next = tracker.appendUnique(list, [c(2), c(4)], 1);
    expect(next.addedCount).toBe(2);
    expect(next.clusters.map((x) => x.clusterId)).toEqual([1, 3, 2, 4]);
  });

  it("rebuilds automatically when generation changes", () => {
    const tracker = new ClusterIdTracker();
    tracker.replace([c(10), c(20)], 1);

    // Generation 2 starts from [c(10)] without an explicit replace -> 20 is not treated as stale.
    const next = tracker.appendUnique([c(10)], [c(20), c(30)], 2);
    expect(next.addedCount).toBe(2);
    expect(next.clusters.map((x) => x.clusterId)).toEqual([10, 20, 30]);
  });

  it("filterUnique deduplicates across multiple chunks without copying the base array", () => {
    const tracker = new ClusterIdTracker();
    const initial = [c(1), c(2)];
    tracker.replace(initial, 1);

    const chunk1 = tracker.filterUnique([c(2), c(3), c(4)], 1, initial);
    const chunk2 = tracker.filterUnique([c(3), c(5)], 1, initial);
    expect(chunk1.map((x) => x.clusterId)).toEqual([3, 4]);
    expect(chunk2.map((x) => x.clusterId)).toEqual([5]);
  });
});

describe("clustersEqual — U-M-03 origin and learnedGrades", () => {
  const base = (): ContentCluster => ({
    clusterId: 1,
    representativeTrust: "VERY_LIKELY",
    bestFileId: 10,
    members: [],
    origin: "phash",
    learnedGrades: [],
  });

  it("returns false when origin changes", () => {
    expect(clustersEqual([base()], [{ ...base(), origin: "learned" }])).toBe(false);
  });

  it("returns false when learnedGrades are added or change grade", () => {
    const a = base();
    const b: ContentCluster = {
      ...base(),
      learnedGrades: [{ fileA: 10, fileB: 11, grade: "CONFIRMED" }],
    };
    const c: ContentCluster = {
      ...base(),
      learnedGrades: [{ fileA: 10, fileB: 11, grade: "NEEDS_REVIEW" }],
    };
    expect(clustersEqual([a], [b])).toBe(false);
    expect(clustersEqual([b], [c])).toBe(false);
    expect(clustersEqual([b], [{ ...b, learnedGrades: [{ fileA: 10, fileB: 11, grade: "CONFIRMED" }] }])).toBe(true);
  });
});
