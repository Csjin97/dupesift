import { describe, expect, it } from "vitest";
import {
  assessClusterDeletion,
  assessDeletion,
  clusterSubGroups,
  defaultClusterSelection,
  defaultSelection, deleteModeActionLabel, deleteModeConfirmLabel, isLinkDeleteMode,
  buildBulkDeleteRequests,
  buildClusterDeleteRequests,
  planBulkDeletion,
} from "./safe-delete"; import { t } from "../i18n";
import type {
  ClusterMember,
  ContentCluster,
  DuplicateGroup,
  FileEntry,
  CrossGroupConflict,
  TrustLevel,
} from "./types";

function file(fileId: number, partial: Partial<FileEntry> = {}): FileEntry {
  return {
    fileId,
    path: `/v/${fileId}.mp4`,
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

function sampleGroup(): DuplicateGroup {
  return {
    groupId: 42,
    trust: "VERY_LIKELY",
    bestFileId: 1,
    members: [
      file(1, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
      file(2, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
      file(3, { width: 1280, height: 720, sizeBytes: 1_000_000 }),
    ],
  };
}

describe("defaultSelection", () => {
  it("pre-selects every member except the best copy", () => {
    const sel = defaultSelection(sampleGroup());
    expect([...sel].sort()).toEqual([2, 3]);
  });
});

describe("assessDeletion — safe path", () => {
  it.each(["hard_link", "symbolic_link"] as const)("requires acknowledgement for %s", mode => {
    expect(assessDeletion(sampleGroup(), new Set([2, 3]), mode).requiresExtraConfirm).toBe(true);
  });

  it("approves deleting the non-best duplicates and computes reclaimed space", () => {
    const g = sampleGroup();
    const a = assessDeletion(g, new Set([2, 3]), "trash");
    expect(a.canProceed).toBe(true);
    expect(a.issues).toEqual([]);
    expect(a.requiresExtraConfirm).toBe(false);
    expect(a.plan).not.toBeNull();
    expect(a.plan?.toDelete.map((f) => f.fileId)).toEqual([2, 3]);
    expect(a.plan?.kept.map((f) => f.fileId)).toEqual([1]);
    expect(a.plan?.reclaimedBytes).toBe(3_000_000);
    expect(a.plan?.mode).toBe("trash");
  });
});

describe("assessDeletion — accidental-deletion guards", () => {
  it("blocks an empty selection", () => {
    const a = assessDeletion(sampleGroup(), new Set(), "trash");
    expect(a.canProceed).toBe(false);
    expect(a.plan).toBeNull();
    expect(a.issues.find((i) => i.code === "NONE_SELECTED")?.level).toBe("hint");
  });

  it("blocks deleting every copy in the group", () => {
    const a = assessDeletion(sampleGroup(), new Set([1, 2, 3]), "trash");
    expect(a.canProceed).toBe(false);
    expect(a.plan).toBeNull();
    const err = a.issues.find((i) => i.code === "DELETE_ALL");
    expect(err?.level).toBe("error");
  });

  it("rejects ids that do not belong to the group", () => {
    const a = assessDeletion(sampleGroup(), new Set([2, 777]), "trash");
    expect(a.canProceed).toBe(false);
    expect(a.issues.map((i) => i.code)).toContain("UNKNOWN_MEMBER");
  });
});

describe("assessDeletion — deliberate but loud paths", () => {
  it("warns (does not block) when the best copy is selected, and forces extra confirm", () => {
    const a = assessDeletion(sampleGroup(), new Set([1, 2]), "trash");
    expect(a.canProceed).toBe(true); 
    const warn = a.issues.find((i) => i.code === "DELETE_BEST");
    expect(warn?.level).toBe("warning"); 
    expect(a.requiresExtraConfirm).toBe(true); 
  });

  it("always requires an extra confirm for permanent deletion", () => {
    const a = assessDeletion(sampleGroup(), new Set([2, 3]), "permanent");
    expect(a.canProceed).toBe(true);
    expect(a.requiresExtraConfirm).toBe(true);
    expect(a.issues.map((i) => i.code)).toContain("PERMANENT");
  });

  it("stacks permanent + best-copy warnings", () => {
    const a = assessDeletion(sampleGroup(), new Set([1, 2]), "permanent");
    const codes = a.issues.map((i) => i.code);
    expect(codes).toContain("DELETE_BEST");
    expect(codes).toContain("PERMANENT");
    expect(a.requiresExtraConfirm).toBe(true);
  });
});


function clusterMember(
  fileId: number,
  trust: TrustLevel,
  groupId: number,
  partial: Partial<FileEntry> = {},
): ClusterMember {
  return { ...file(fileId, partial), trust, groupId };
}

function sampleCluster(): ContentCluster {
  return {
    clusterId: 1,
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
      {
        groupId: 11,
        byMode: {
          archival: 3,
          space_saving: 3,
          max_quality: 3,
          min_size: 4,
          compatible: 3,
          max_resolution: 3,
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
      clusterMember(1, "EXACT", 10, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
      clusterMember(2, "EXACT", 10, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
      clusterMember(3, "VERY_LIKELY", 11, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
      clusterMember(4, "VERY_LIKELY", 11, { width: 1280, height: 720, sizeBytes: 1_000_000 }),
    ],
  };
}

describe("clusterSubGroups", () => {
  it("partitions members by routing group, keeping the rep best and server groupBest with each group", () => {
    const groups = clusterSubGroups(sampleCluster());
    expect(groups.map((g) => g.groupId)).toEqual([10, 11]);
    expect(groups[0].bestFileId).toBe(1);
    expect(groups[0].bestByMode?.archival).toBe(1);
    expect(groups[0].members.map((m) => m.fileId)).toEqual([1, 2]);
    expect(groups[1].bestFileId).toBeNull();
    expect(groups[1].bestByMode?.archival).toBe(3);
    expect(groups[1].members.map((m) => m.fileId)).toEqual([3, 4]);
  });
});

describe("defaultClusterSelection", () => {
  it("spares EACH sub-group's server best, not just the representative", () => {
    const sel = defaultClusterSelection(sampleCluster());
    expect([...sel].sort((a, b) => a - b)).toEqual([2, 4]);
  });

  it("follows the server pick for a non-representative subgroup even when client specs disagree", () => {
    const cluster = sampleCluster();
    // Server picked file 4 (720p, e.g. likely original) over file 3 (1080p) in subgroup 11.
    cluster.groupBest = [
      cluster.groupBest![0],
      {
        groupId: 11,
        byMode: {
          archival: 4,
          space_saving: 3,
          max_quality: 3,
          min_size: 4,
          compatible: 3,
          max_resolution: 3,
        },
        reasonByMode: {
          archival: "likely_original",
          space_saving: "pixels",
          max_quality: "pixels",
          min_size: "size",
          compatible: "pixels",
          max_resolution: "pixels",
        },
      },
    ];
    expect([...defaultClusterSelection(cluster, "archival")].sort((a, b) => a - b)).toEqual([2, 3]);
    expect([...defaultClusterSelection(cluster, "space_saving")].sort((a, b) => a - b)).toEqual([2, 4]);
  });

  it("selects nothing to delete when server best is missing (safety first)", () => {
    const noBestGroup: DuplicateGroup = {
      groupId: 50,
      trust: "VERY_LIKELY",
      bestFileId: null,
      members: [
        file(1, { width: 3840, height: 2160 }),
        file(2, { width: 1280, height: 720 }),
      ],
    };
    expect([...defaultSelection(noBestGroup)]).toEqual([]);

    const singleNoBest: ContentCluster = {
      clusterId: 50,
      representativeTrust: "VERY_LIKELY",
      bestFileId: null,
      members: [
        clusterMember(1, "VERY_LIKELY", 50, { width: 3840, height: 2160 }),
        clusterMember(2, "VERY_LIKELY", 50, { width: 1280, height: 720 }),
      ],
    };
    expect([...defaultClusterSelection(singleNoBest)]).toEqual([]);

    // Multi-group cluster where subgroup 11 has no server best: deletes nothing in subgroup 11.
    const partialMissing: ContentCluster = {
      ...sampleCluster(),
      groupBest: [sampleCluster().groupBest![0]],
    };
    expect([...defaultClusterSelection(partialMissing)]).toEqual([2]);
  });
});

describe("assessClusterDeletion (§L2b)", () => {
  it("approves deleting each sub-group's non-best and sums reclaimed bytes", () => {
    const a = assessClusterDeletion(sampleCluster(), new Set([2, 4]), "trash");
    expect(a.canProceed).toBe(true);
    expect(a.issues).toEqual([]);
    expect(a.plan?.toDelete.map((f) => f.fileId).sort((x, y) => x - y)).toEqual([
      2, 4,
    ]);
    expect(a.plan?.reclaimedBytes).toBe(3_000_000); 
  });

  it("warns when a NON-representative sub-group's best is selected (the §L2b fix)", () => {
    const a = assessClusterDeletion(sampleCluster(), new Set([2, 3]), "trash");
    expect(a.canProceed).toBe(true); 
    expect(a.issues.map((i) => i.code)).toContain("DELETE_BEST"); 
    expect(a.requiresExtraConfirm).toBe(true);
  });

  it("blocks emptying any one sub-group even when others are fine", () => {
    const a = assessClusterDeletion(sampleCluster(), new Set([3, 4]), "trash");
    expect(a.canProceed).toBe(false);
    expect(a.plan).toBeNull();
    expect(a.issues.map((i) => i.code)).toContain("DELETE_ALL");
  });

  it("rejects ids outside the cluster", () => {
    const a = assessClusterDeletion(sampleCluster(), new Set([2, 999]), "trash");
    expect(a.canProceed).toBe(false);
    expect(a.issues.map((i) => i.code)).toContain("UNKNOWN_MEMBER");
  });

  it("dedupes the permanent warning across sub-groups and gates an extra confirm", () => {
    const a = assessClusterDeletion(sampleCluster(), new Set([2, 4]), "permanent");
    expect(a.canProceed).toBe(true);
    expect(a.issues.filter((i) => i.code === "PERMANENT")).toHaveLength(1);
    expect(a.requiresExtraConfirm).toBe(true);
  });

  it("blocks an empty selection", () => {
    const a = assessClusterDeletion(sampleCluster(), new Set(), "trash");
    expect(a.canProceed).toBe(false);
    expect(a.issues.find((i) => i.code === "NONE_SELECTED")?.level).toBe("hint");
  });
});

function otherCluster(): ContentCluster {
  return {
    clusterId: 2,
    representativeTrust: "POSSIBLE",
    bestFileId: 10,
    members: [
      clusterMember(10, "POSSIBLE", 20, { sizeBytes: 5_000_000 }),
      clusterMember(11, "POSSIBLE", 20, { sizeBytes: 3_000_000 }),
    ],
  };
}

function singletonCluster(): ContentCluster {
  return {
    clusterId: 3,
    representativeTrust: "POSSIBLE",
    bestFileId: null,
    members: [clusterMember(99, "POSSIBLE", 900)],
  };
}

describe("planBulkDeletion", () => {
  it("applies the default (keep-best) selection across every selected cluster", () => {
    const plan = planBulkDeletion([sampleCluster(), otherCluster()], "trash");
    expect(plan.clusterCount).toBe(2);
    // 부분 클립 묶음(otherCluster)은 아무것도 고르지 않아 건너뛴다.
    expect(plan.skippedClusterIds).toEqual([2]);
    expect(plan.perCluster.map((p) => p.cluster.clusterId)).toEqual([1]);
    expect([...plan.perCluster[0].selected].sort((a, b) => a - b)).toEqual([
      2, 4,
    ]);
    expect(plan.toDelete.map((f) => f.fileId).sort((a, b) => a - b)).toEqual([
      2, 4,
    ]);
    expect(plan.reclaimedBytes).toBe(3_000_000);
  });

  it("skips a cluster with nothing safely deletable instead of blocking the rest", () => {
    const plan = planBulkDeletion(
      [sampleCluster(), singletonCluster()],
      "trash",
    );
    expect(plan.skippedClusterIds).toEqual([3]);
    expect(plan.perCluster.map((p) => p.cluster.clusterId)).toEqual([1]);
    expect(plan.toDelete.map((f) => f.fileId).sort((a, b) => a - b)).toEqual([
      2, 4,
    ]);
  });

  it("never preselects a partial-clip file, even when one copy has better specs", () => {
    // 해상도가 높은 짧은 클립(10)과 긴 원본(11): 화질로 고르면 원본을 지우게 된다.
    const clip = clusterMember(10, "POSSIBLE", 20, { sizeBytes: 1_000_000, width: 3840, height: 2160 });
    const source = clusterMember(11, "POSSIBLE", 20, { sizeBytes: 8_000_000, durationMs: 6_700_000 });
    const cluster: ContentCluster = {
      clusterId: 9,
      representativeTrust: "POSSIBLE",
      bestFileId: 10,
      members: [clip, source],
    };
    expect([...defaultClusterSelection(cluster)]).toEqual([]);
    expect([
      ...defaultSelection({ groupId: 20, trust: "POSSIBLE", bestFileId: 10, members: [clip, source] }),
    ]).toEqual([]);
  });

  it("returns an empty plan for an empty cluster list", () => {
    const plan = planBulkDeletion([], "trash");
    expect(plan.clusterCount).toBe(0);
    expect(plan.perCluster).toEqual([]);
    expect(plan.toDelete).toEqual([]);
    expect(plan.reclaimedBytes).toBe(0);
  });

  it("deduplicates shared fileIds across clusters in toDelete, kept, and reclaimedBytes", () => {
    const c1: ContentCluster = {
      clusterId: 101,
      representativeTrust: "VERY_LIKELY",
      bestFileId: 1,
      members: [
        clusterMember(1, "VERY_LIKELY", 101, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
        clusterMember(2, "VERY_LIKELY", 101, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
      ],
    };
    const c2: ContentCluster = {
      clusterId: 102,
      representativeTrust: "VERY_LIKELY",
      bestFileId: 1,
      members: [
        clusterMember(1, "VERY_LIKELY", 102, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
        clusterMember(2, "VERY_LIKELY", 102, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
        clusterMember(3, "VERY_LIKELY", 102, { width: 1280, height: 720, sizeBytes: 1_000_000 }),
      ],
    };

    const plan = planBulkDeletion([c1, c2], "trash");
    expect(plan.toDelete.map((f) => f.fileId)).toEqual([2, 3]);
    expect(plan.kept.map((f) => f.fileId)).toEqual([1]);
    expect(plan.reclaimedBytes).toBe(3_000_000);
  });

  it("keep decision wins when a file is kept in one selected cluster and deleted in another", () => {
    const c1: ContentCluster = {
      clusterId: 201,
      representativeTrust: "EXACT",
      bestFileId: 1,
      members: [
        clusterMember(1, "EXACT", 201, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
        clusterMember(2, "EXACT", 201, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
      ],
    };
    const c2: ContentCluster = {
      clusterId: 202,
      representativeTrust: "EXACT",
      bestFileId: 2,
      members: [
        clusterMember(2, "EXACT", 202, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
        clusterMember(3, "EXACT", 202, { width: 1280, height: 720, sizeBytes: 1_000_000 }),
      ],
    };

    const plan = planBulkDeletion([c1, c2], "trash");
    // File 2 is kept in c2, so keep must win: 2 is removed from c1's selection and toDelete.
    // Because c1 has nothing left to delete, c1 must be skipped after re-assessment.
    expect(plan.toDelete.map((f) => f.fileId)).toEqual([3]);
    expect(plan.kept.map((f) => f.fileId)).toEqual([2]);
    expect(plan.reclaimedBytes).toBe(1_000_000);
    expect(plan.skippedClusterIds).toEqual([201]);
    expect(plan.perCluster).toHaveLength(1);
    expect(plan.perCluster[0].cluster.clusterId).toBe(202);
    expect([...plan.perCluster[0].selected]).toEqual([3]);
    // Never generate in-plan confirmBest bypasses.
    const reqs = plan.perCluster.flatMap(({ cluster, selected }) =>
      buildClusterDeleteRequests(cluster, selected, []),
    );
    expect(reqs).toEqual([{ groupId: 202, fileIds: [3], confirmBest: false }]);
  });

  it("removes only the kept file from another cluster and re-assesses its remaining deletable files", () => {
    const c1: ContentCluster = {
      clusterId: 301,
      representativeTrust: "EXACT",
      bestFileId: 1,
      members: [
        clusterMember(1, "EXACT", 301, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
        clusterMember(2, "EXACT", 301, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
        clusterMember(4, "EXACT", 301, { width: 1280, height: 720, sizeBytes: 1_500_000 }),
      ],
    };
    const c2: ContentCluster = {
      clusterId: 302,
      representativeTrust: "EXACT",
      bestFileId: 2,
      members: [
        clusterMember(2, "EXACT", 302, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
        clusterMember(3, "EXACT", 302, { width: 1280, height: 720, sizeBytes: 1_000_000 }),
      ],
    };

    const plan = planBulkDeletion([c1, c2], "trash");
    expect(plan.skippedClusterIds).toEqual([]);
    expect(plan.perCluster.map((p) => ({ id: p.cluster.clusterId, selected: [...p.selected] }))).toEqual([
      { id: 301, selected: [4] },
      { id: 302, selected: [3] },
    ]);
    expect(plan.toDelete.map((f) => f.fileId).sort((a, b) => a - b)).toEqual([3, 4]);
    expect(plan.kept.map((f) => f.fileId).sort((a, b) => a - b)).toEqual([1, 2]);
    expect(plan.reclaimedBytes).toBe(2_500_000);
  });

  it("preserves kept files across a multi-hop cluster chain", () => {
    const c1: ContentCluster = {
      clusterId: 401,
      representativeTrust: "EXACT",
      bestFileId: 1,
      members: [
        clusterMember(1, "EXACT", 401, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
        clusterMember(2, "EXACT", 401, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
      ],
    };
    const c2: ContentCluster = {
      clusterId: 402,
      representativeTrust: "EXACT",
      bestFileId: 2,
      members: [
        clusterMember(2, "EXACT", 402, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
        clusterMember(3, "EXACT", 402, { width: 1280, height: 720, sizeBytes: 1_000_000 }),
      ],
    };
    const c3: ContentCluster = {
      clusterId: 403,
      representativeTrust: "EXACT",
      bestFileId: 4,
      members: [
        clusterMember(4, "EXACT", 403, { width: 3840, height: 2160, sizeBytes: 5_000_000 }),
        clusterMember(1, "EXACT", 403, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
      ],
    };

    const plan = planBulkDeletion([c1, c2, c3], "trash");
    // 1 is kept in c1 and 2 is kept in c2; both must be protected from deletion in c3 and c1.
    expect(plan.toDelete.map((f) => f.fileId)).toEqual([3]);
    expect(plan.skippedClusterIds.sort((a, b) => a - b)).toEqual([401, 403]);
    expect(plan.perCluster.map((p) => p.cluster.clusterId)).toEqual([402]);
  });
});

describe("Cross-group conflict warning in safe-delete", () => {
  const conflictFile2: CrossGroupConflict = {
    fileId: 2,
    path: "/v/2.mp4",
    memberships: [
      { groupId: 42, trust: "VERY_LIKELY", isBest: false },
      { groupId: 99, trust: "EXACT", isBest: true },
    ],
  };

  it("adds CROSS_GROUP_CONFLICT warning and requires extra confirm when deleting file kept elsewhere", () => {
    const g = sampleGroup(); // group 42: best is 1, candidates 2 and 3
    const a = assessDeletion(g, new Set([2]), "trash", [conflictFile2]);

    expect(a.canProceed).toBe(true);
    expect(a.requiresExtraConfirm).toBe(true);
    const warn = a.issues.find((i) => i.code === "CROSS_GROUP_CONFLICT");
    expect(warn).toBeDefined();
    expect(warn?.level).toBe("warning");
    expect(warn?.conflictGroupId).toBe(99);
    expect(warn?.message).toContain("그룹 #99에서 보관 추천");
  });

  it("does not warn if the selected file is not kept in any other group", () => {
    const g = sampleGroup();
    const benignConflict: CrossGroupConflict = {
      fileId: 3,
      path: "/v/3.mp4",
      memberships: [
        { groupId: 42, trust: "VERY_LIKELY", isBest: false },
        { groupId: 100, trust: "POSSIBLE", isBest: false },
      ],
    };
    const a = assessDeletion(g, new Set([3]), "trash", [benignConflict]);

    expect(a.canProceed).toBe(true);
    expect(a.requiresExtraConfirm).toBe(false);
    expect(a.issues.find((i) => i.code === "CROSS_GROUP_CONFLICT")).toBeUndefined();
  });

  it("surfaces cross-group conflict warnings through assessClusterDeletion", () => {
    const cluster: ContentCluster = {
      clusterId: 42,
      representativeTrust: "VERY_LIKELY",
      bestFileId: 1,
      members: [
        { ...file(1), groupId: 42, trust: "VERY_LIKELY" },
        { ...file(2), groupId: 42, trust: "VERY_LIKELY" },
      ],
    };
    const a = assessClusterDeletion(cluster, new Set([2]), "trash", [conflictFile2]);
    expect(a.canProceed).toBe(true);
    expect(a.requiresExtraConfirm).toBe(true);
    expect(a.issues.some((i) => i.code === "CROSS_GROUP_CONFLICT" && i.conflictGroupId === 99)).toBe(true);
  });
});

describe("buildClusterDeleteRequests", () => {
  it("marks confirmBest = true when deleting a file conflicted as best in another group", () => {
    const cluster: ContentCluster = {
      clusterId: 42,
      representativeTrust: "VERY_LIKELY",
      bestFileId: 1,
      members: [
        { ...file(1), groupId: 42, trust: "VERY_LIKELY" },
        { ...file(2), groupId: 42, trust: "VERY_LIKELY" },
      ],
    };
    const conflict: CrossGroupConflict = {
      fileId: 2,
      path: "/v/2.mp4",
      memberships: [{ groupId: 99, trust: "EXACT", isBest: true }],
    };

    const requests = buildClusterDeleteRequests(cluster, [2], [conflict]);
    expect(requests).toHaveLength(1);
    expect(requests[0].groupId).toBe(42);
    expect(requests[0].fileIds).toEqual([2]);
    expect(requests[0].confirmBest).toBe(true);
  });

  it("marks confirmBest = false when deleting a non-best, non-conflicted candidate", () => {
    const cluster: ContentCluster = {
      clusterId: 42,
      representativeTrust: "VERY_LIKELY",
      bestFileId: 1,
      members: [
        { ...file(1), groupId: 42, trust: "VERY_LIKELY" },
        { ...file(2), groupId: 42, trust: "VERY_LIKELY" },
      ],
    };

    const requests = buildClusterDeleteRequests(cluster, [2], []);
    expect(requests).toHaveLength(1);
    expect(requests[0].confirmBest).toBe(false);
  });
});

describe("buildBulkDeleteRequests", () => {
  it("puts each fileId in exactly one group request when two selected clusters share a deletable file", () => {
    const c1: ContentCluster = {
      clusterId: 101,
      representativeTrust: "VERY_LIKELY",
      bestFileId: 1,
      members: [
        clusterMember(1, "VERY_LIKELY", 101, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
        clusterMember(2, "VERY_LIKELY", 101, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
      ],
    };
    const c2: ContentCluster = {
      clusterId: 102,
      representativeTrust: "VERY_LIKELY",
      bestFileId: 1,
      members: [
        clusterMember(1, "VERY_LIKELY", 102, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
        clusterMember(2, "VERY_LIKELY", 102, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
        clusterMember(3, "VERY_LIKELY", 102, { width: 1280, height: 720, sizeBytes: 1_000_000 }),
      ],
    };
    const conflictOnFile2: CrossGroupConflict = {
      fileId: 2,
      path: "/v/2.mp4",
      memberships: [{ groupId: 999, trust: "EXACT", isBest: true }],
    };

    const plan = planBulkDeletion([c1, c2], "trash");
    const requests = buildBulkDeleteRequests(plan, [conflictOnFile2]);

    // File 2 appears only in group 101 (with confirmBest: true); group 102 only deletes file 3 (confirmBest: false).
    expect(requests).toEqual([
      { groupId: 101, fileIds: [2], confirmBest: true },
      { groupId: 102, fileIds: [3], confirmBest: false },
    ]);
  });

  it("omits a second cluster request completely when all of its deletable files were already assigned", () => {
    const c1: ContentCluster = {
      clusterId: 101,
      representativeTrust: "VERY_LIKELY",
      bestFileId: 1,
      members: [
        clusterMember(1, "VERY_LIKELY", 101, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
        clusterMember(2, "VERY_LIKELY", 101, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
      ],
    };
    const c2: ContentCluster = {
      clusterId: 102,
      representativeTrust: "VERY_LIKELY",
      bestFileId: 1,
      members: [
        clusterMember(1, "VERY_LIKELY", 102, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
        clusterMember(2, "VERY_LIKELY", 102, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
      ],
    };

    const plan = planBulkDeletion([c1, c2], "trash");
    const requests = buildBulkDeleteRequests(plan, []);
    expect(requests).toEqual([{ groupId: 101, fileIds: [2], confirmBest: false }]);
  });

  it("indexes conflicts once across many clusters and preserves per-file confirmBest accuracy", () => {
    const clusters: ContentCluster[] = Array.from({ length: 400 }, (_, i) => {
      const id = i + 1;
      const keepId = id * 10 + 1;
      const delId = id * 10 + 2;
      return {
        clusterId: id,
        representativeTrust: "VERY_LIKELY",
        bestFileId: keepId,
        members: [
          clusterMember(keepId, "VERY_LIKELY", id, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
          clusterMember(delId, "VERY_LIKELY", id, { width: 1920, height: 1080, sizeBytes: 2_000_000 }),
        ],
      };
    });
    const conflicts: CrossGroupConflict[] = [
      // Duplicate fileId entries: first is non-best, second is best -> must still mark confirmBest=true.
      {
        fileId: 52,
        path: "/v/52.mp4",
        memberships: [{ groupId: 9001, trust: "POSSIBLE", isBest: false }],
      },
      {
        fileId: 52,
        path: "/v/52.mp4",
        memberships: [{ groupId: 9002, trust: "EXACT", isBest: true }],
      },
      {
        fileId: 2502,
        path: "/v/2502.mp4",
        memberships: [{ groupId: 9003, trust: "EXACT", isBest: true }],
      },
    ];
    const plan = planBulkDeletion(clusters, "trash");
    const requests = buildBulkDeleteRequests(plan, conflicts);

    expect(requests).toHaveLength(400);
    const confirmBestGroups = requests.filter((r) => r.confirmBest).map((r) => r.groupId);
    expect(confirmBestGroups).toEqual([5, 250]);
  });

  it("sets confirmBest = true when a non-default preview policy deletes the server's stored bestFileId (AG-1)", () => {
    const cluster: ContentCluster = {
      clusterId: 501,
      representativeTrust: "VERY_LIKELY",
      bestFileId: 1,
      groupBest: [
        {
          groupId: 501,
          byMode: {
            archival: 1,
            space_saving: 2,
            max_quality: 1,
            min_size: 2,
            compatible: 1,
            max_resolution: 1,
          },
          reasonByMode: {
            archival: "pixels",
            space_saving: "size",
            max_quality: "pixels",
            min_size: "size",
            compatible: "pixels",
            max_resolution: "pixels",
          },
        },
      ],
      members: [
        clusterMember(1, "VERY_LIKELY", 501, { width: 3840, height: 2160, sizeBytes: 4_000_000 }),
        clusterMember(2, "VERY_LIKELY", 501, { width: 1920, height: 1080, sizeBytes: 1_000_000 }),
      ],
    };

    const plan = planBulkDeletion([cluster], "trash", "min_size");
    expect(plan.toDelete.map((f) => f.fileId)).toEqual([1]);

    const requests = buildBulkDeleteRequests(plan, [], "min_size");
    expect(requests).toEqual([{ groupId: 501, fileIds: [1], confirmBest: true }]);
  });
});

describe("assessDeletion — EXACT byte-identical groups (UX-03)", () => {
  it("omits DELETE_BEST warning and extra confirm for EXACT groups while keeping permanent and delete-all guards", () => {
    const exactGroup: DuplicateGroup = {
      groupId: 77,
      trust: "EXACT",
      bestFileId: 1,
      members: [
        file(1, { sizeBytes: 4_000_000 }),
        file(2, { sizeBytes: 4_000_000 }),
      ],
    };
    const trashBest = assessDeletion(exactGroup, new Set([1]), "trash");
    expect(trashBest.canProceed).toBe(true);
    expect(trashBest.issues).toEqual([]);
    expect(trashBest.requiresExtraConfirm).toBe(false);

    const permBest = assessDeletion(exactGroup, new Set([1]), "permanent");
    expect(permBest.requiresExtraConfirm).toBe(true);
    expect(permBest.issues.map((i) => i.code)).toEqual(["PERMANENT"]);

    const deleteAll = assessDeletion(exactGroup, new Set([1, 2]), "trash");
    expect(deleteAll.canProceed).toBe(false);
    expect(deleteAll.issues.map((i) => i.code)).toContain("DELETE_ALL");
  });
});

describe("delete mode label helpers (A-21)", () => {
  it("classifies link modes and resolves dialog/action labels consistently", () => {
    expect(isLinkDeleteMode("trash")).toBe(false);
    expect(isLinkDeleteMode("permanent")).toBe(false);
    expect(isLinkDeleteMode("hard_link")).toBe(true);
    expect(isLinkDeleteMode("symbolic_link")).toBe(true);

    expect(deleteModeConfirmLabel("trash")).toBe(t("delete_dialog.btn_trash"));
    expect(deleteModeConfirmLabel("permanent")).toBe(t("delete_dialog.btn_permanent"));
    expect(deleteModeConfirmLabel("hard_link")).toBe(t("delete_dialog.btn_hard_link"));
    expect(deleteModeConfirmLabel("symbolic_link")).toBe(t("delete_dialog.btn_hard_link"));

    expect(deleteModeActionLabel("trash")).toBe(t("compare.btn_trash"));
    expect(deleteModeActionLabel("permanent")).toBe(t("compare.btn_permanent"));
    expect(deleteModeActionLabel("hard_link")).toBe(t("compare.btn_link"));
    expect(deleteModeActionLabel("symbolic_link")).toBe(t("compare.btn_link"));
  });
});
