import { rejectMessage, warnMessage } from "./delete-messages";
import { t } from "../i18n";
import { resolveBestFileId } from "./best-copy";
import { clusterAsGroup } from "./cluster";
import { fileName } from "./format";
import type { BestCopyMode } from "../data/settings";
import type {
  ClusterMember,
  ContentCluster,
  CrossGroupConflict,
  DuplicateGroup,
  FileEntry,
} from "./types";


export type DeleteMode = "trash" | "permanent" | "hard_link" | "symbolic_link";

export function needsModeAcknowledgement(mode: DeleteMode): boolean {
  return mode === "permanent" || isLinkDeleteMode(mode);
}

export function isLinkDeleteMode(mode: DeleteMode): boolean {
  return mode === "hard_link" || mode === "symbolic_link";
}

export function deleteModeConfirmLabel(mode: DeleteMode): string {
  if (mode === "permanent") return t("delete_dialog.btn_permanent");
  if (isLinkDeleteMode(mode)) return t("delete_dialog.btn_hard_link");
  return t("delete_dialog.btn_trash");
}

export function deleteModeActionLabel(mode: DeleteMode): string {
  if (mode === "permanent") return t("compare.btn_permanent");
  if (isLinkDeleteMode(mode)) return t("compare.btn_link");
  return t("compare.btn_trash");
}


export interface DeletionIssue {
  level: "error" | "warning" | "hint";

  code:
    | "NONE_SELECTED"
    | "DELETE_ALL"
    | "UNKNOWN_MEMBER"
    | "DELETE_BEST"
    | "PERMANENT"
    | "CROSS_GROUP_CONFLICT";

  message: string;
  conflictGroupId?: number;
}


export interface DeletionPlan {
  mode: DeleteMode;
  groupId: number;
  toDelete: FileEntry[];
  kept: FileEntry[];

  reclaimedBytes: number;
}


export interface DeletionAssessment {

  plan: DeletionPlan | null;
  issues: DeletionIssue[];

  canProceed: boolean;

  requiresExtraConfirm: boolean;
}


/**
 * 처음 열 때 삭제 대상으로 골라 둘 파일. 부분 클립(POSSIBLE) 그룹은 원본과 클립이 서로 다른 영상이라 화질로
 * 남길 파일을 정하면 긴 원본을 지우게 될 수 있다(해상도가 높은 짧은 클립이 "보관 추천"이 되면). 그래서
 * 아무것도 고르지 않고 사용자가 직접 고르게 한다.
 */
export function defaultSelection(
  group: DuplicateGroup,
  bestCopyMode: BestCopyMode = "archival",
): Set<number> {
  if (group.trust === "POSSIBLE") return new Set();
  const best = resolveBestFileId(group, bestCopyMode, bestCopyMode);
  if (best === null) return new Set();
  return new Set(
    group.members.filter((m) => m.fileId !== best).map((m) => m.fileId),
  );
}


export function assessDeletion(
  group: DuplicateGroup,
  selected: ReadonlySet<number>,
  mode: DeleteMode,
  conflicts?: readonly CrossGroupConflict[],
  bestCopyMode: BestCopyMode = "archival",
): DeletionAssessment {
  const issues: DeletionIssue[] = [];
  const memberIds = new Set(group.members.map((m) => m.fileId));

  for (const id of selected) {
    if (!memberIds.has(id)) {
      issues.push({
        level: "error",
        code: "UNKNOWN_MEMBER",
        message: rejectMessage("UNKNOWN_MEMBER"),
      });
      break;
    }
  }

  if (selected.size === 0) {
    issues.push({
      level: "hint",
      code: "NONE_SELECTED",
      message: rejectMessage("NONE_SELECTED"),
    });
  }

  if (selected.size > 0 && selected.size >= group.members.length) {
    issues.push({
      level: "error",
      code: "DELETE_ALL",
      message: rejectMessage("DELETE_ALL"),
    });
  }

  const best = resolveBestFileId(group, bestCopyMode, bestCopyMode);
  // EXACT 사본은 바이트 단위로 동일하므로 어떤 사본을 남겨도 품질 손실이 없다.
  if (group.trust !== "EXACT" && best !== null && selected.has(best)) {
    issues.push({
      level: "warning",
      code: "DELETE_BEST",
      message: warnMessage("DELETE_BEST"),
    });
  }

  if (conflicts && conflicts.length > 0) {
    for (const conflict of conflicts) {
      if (selected.has(conflict.fileId)) {
        const otherBest = conflict.memberships.find(
          (m) => m.isBest && m.groupId !== group.groupId,
        );
        if (otherBest) {
          const fileEntry = group.members.find((m) => m.fileId === conflict.fileId);
          const name = fileEntry ? fileName(fileEntry.path) : t("delete_messages.file_fallback", { fileId: conflict.fileId });
          issues.push({
            level: "warning",
            code: "CROSS_GROUP_CONFLICT",
            message: t("delete_messages.conflict_best", { name, groupId: otherBest.groupId }),
            conflictGroupId: otherBest.groupId,
          });
        }
      }
    }
  }

  if (mode === "permanent") {
    issues.push({
      level: "warning",
      code: "PERMANENT",
      message: warnMessage("PERMANENT"),
    });
  }

  const hasError = issues.some((i) => i.level === "error");
  const canProceed = !hasError && selected.size > 0;

  const toDelete = group.members.filter((m) => selected.has(m.fileId));
  const kept = group.members.filter((m) => !selected.has(m.fileId));
  const plan: DeletionPlan | null = canProceed
    ? {
        mode,
        groupId: group.groupId,
        toDelete,
        kept,
        reclaimedBytes: toDelete.reduce((sum, f) => sum + f.sizeBytes, 0),
      }
    : null;

  const requiresExtraConfirm =
    canProceed &&
    (needsModeAcknowledgement(mode) ||
      issues.some((i) => i.code === "DELETE_BEST" || i.code === "CROSS_GROUP_CONFLICT"));

  return { plan, issues, canProceed, requiresExtraConfirm };
}



export function clusterSubGroups(cluster: ContentCluster): DuplicateGroup[] {
  const byGroup = new Map<number, ClusterMember[]>();
  for (const member of cluster.members) {
    const list = byGroup.get(member.groupId) ?? [];
    list.push(member);
    byGroup.set(member.groupId, list);
  }
  const groupBestById =
    cluster.groupBest !== undefined
      ? new Map(cluster.groupBest.map((entry) => [entry.groupId, entry]))
      : undefined;
  const groups: DuplicateGroup[] = [];
  for (const [groupId, members] of byGroup) {
    const gb = groupBestById?.get(groupId);
    const carriesRepBest =
      cluster.bestFileId !== null &&
      members.some((m) => m.fileId === cluster.bestFileId);
    groups.push({
      groupId,
      trust: members[0].trust,
      bestFileId: carriesRepBest ? cluster.bestFileId : null,
      ...(gb ? { bestByMode: gb.byMode, reasonByMode: gb.reasonByMode } : {}),
      members,
    });
  }
  groups.sort((a, b) => a.groupId - b.groupId);
  return groups;
}


export function defaultClusterSelection(
  cluster: ContentCluster,
  bestCopyMode: BestCopyMode = "archival",
): Set<number> {
  const members = cluster.members;
  if (members.length <= 1) return new Set();

  // Fast path: most clusters belong to a single routing group.
  // Mirrors clusterSubGroups + resolveBestFileId without Map/sort/filter allocations.
  const firstGroupId = members[0].groupId;
  let singleGroup = true;
  for (let i = 1; i < members.length; i += 1) {
    if (members[i].groupId !== firstGroupId) {
      singleGroup = false;
      break;
    }
  }
  if (singleGroup) {
    if (members[0].trust === "POSSIBLE") return new Set();
    const gb = cluster.groupBest?.find((entry) => entry.groupId === firstGroupId);
    const candidate = gb !== undefined ? gb.byMode[bestCopyMode] : cluster.bestFileId;
    let bestId: number | null = null;
    if (candidate !== null) {
      for (let i = 0; i < members.length; i += 1) {
        if (members[i].fileId === candidate) {
          bestId = candidate;
          break;
        }
      }
    }
    if (bestId === null) {
      return new Set();
    }
    const selected = new Set<number>();
    for (let i = 0; i < members.length; i += 1) {
      const id = members[i].fileId;
      if (id !== bestId) selected.add(id);
    }
    return selected;
  }

  const keep = new Set<number>();
  for (const group of clusterSubGroups(cluster)) {
    // 부분 클립 그룹의 파일은 모두 남긴다(`defaultSelection`과 같은 이유).
    if (group.trust === "POSSIBLE") {
      for (const m of group.members) keep.add(m.fileId);
      continue;
    }
    const best = resolveBestFileId(group, bestCopyMode, bestCopyMode);
    if (best === null) {
      // 서버 값이 없으면 추측하지 않고 그 그룹은 기본 선택에서 아무것도 지우지 않는다.
      for (const m of group.members) keep.add(m.fileId);
      continue;
    }
    keep.add(best);
  }
  return new Set(
    cluster.members.filter((m) => !keep.has(m.fileId)).map((m) => m.fileId),
  );
}


export interface BulkDeletionPlan {

  clusterCount: number;

  skippedClusterIds: number[];

  toDelete: FileEntry[];
  kept: FileEntry[];

  reclaimedBytes: number;

  perCluster: Array<{ cluster: ContentCluster; selected: Set<number> }>;
}


export function planBulkDeletion(
  clusters: readonly ContentCluster[],
  mode: DeleteMode,
  bestCopyMode: BestCopyMode = "archival",
): BulkDeletionPlan {
  const skippedClusterIds: number[] = [];
  let active: Array<{
    cluster: ContentCluster;
    selected: Set<number>;
    plan: DeletionPlan;
  }> = [];

  for (const cluster of clusters) {
    const selected = defaultClusterSelection(cluster, bestCopyMode);
    const assessment = assessClusterDeletion(cluster, selected, mode, undefined, bestCopyMode);
    if (assessment.canProceed && assessment.plan) {
      active.push({ cluster, selected, plan: assessment.plan });
    } else {
      skippedClusterIds.push(cluster.clusterId);
    }
  }

  // Keep decisions win across selected clusters: remove any file kept by a
  // selected cluster from every other cluster's delete selection and re-assess
  // affected clusters until convergence so no cluster can lose its kept copy.
  const protectedKeepIds = new Set<number>();
  for (;;) {
    for (const entry of active) {
      for (const file of entry.plan.kept) {
        protectedKeepIds.add(file.fileId);
      }
    }
    let changed = false;
    const nextActive: typeof active = [];
    for (const entry of active) {
      let hasProtected = false;
      for (const id of entry.selected) {
        if (protectedKeepIds.has(id)) {
          hasProtected = true;
          break;
        }
      }
      if (!hasProtected) {
        nextActive.push(entry);
        continue;
      }
      changed = true;
      const nextSelected = new Set(
        [...entry.selected].filter((id) => !protectedKeepIds.has(id)),
      );
      const reassessed = assessClusterDeletion(
        entry.cluster,
        nextSelected,
        mode,
        undefined,
        bestCopyMode,
      );
      if (reassessed.canProceed && reassessed.plan) {
        nextActive.push({
          cluster: entry.cluster,
          selected: nextSelected,
          plan: reassessed.plan,
        });
      } else {
        skippedClusterIds.push(entry.cluster.clusterId);
      }
    }
    active = nextActive;
    if (!changed) break;
  }

  const toDeleteById = new Map<number, FileEntry>();
  const keptById = new Map<number, FileEntry>();
  const perCluster: Array<{ cluster: ContentCluster; selected: Set<number> }> = [];
  for (const entry of active) {
    for (const file of entry.plan.toDelete) {
      if (!toDeleteById.has(file.fileId)) {
        toDeleteById.set(file.fileId, file);
      }
    }
    for (const file of entry.plan.kept) {
      if (!keptById.has(file.fileId)) {
        keptById.set(file.fileId, file);
      }
    }
    perCluster.push({ cluster: entry.cluster, selected: entry.selected });
  }

  const toDelete = [...toDeleteById.values()];
  const kept = [...keptById.values()];
  const reclaimedBytes = toDelete.reduce((sum, f) => sum + f.sizeBytes, 0);

  return {
    clusterCount: clusters.length,
    skippedClusterIds,
    toDelete,
    kept,
    reclaimedBytes,
    perCluster,
  };
}


function dedupeIssues(issues: readonly DeletionIssue[]): DeletionIssue[] {
  const seen = new Set<string>();
  const out: DeletionIssue[] = [];
  for (const issue of issues) {
    const key =
      issue.code === "CROSS_GROUP_CONFLICT"
        ? `${issue.code}:${issue.conflictGroupId}:${issue.message}`
        : issue.code;
    if (!seen.has(key)) {
      seen.add(key);
      out.push(issue);
    }
  }
  return out;
}


export function assessClusterDeletion(
  cluster: ContentCluster,
  selected: ReadonlySet<number>,
  mode: DeleteMode,
  conflicts?: readonly CrossGroupConflict[],
  bestCopyMode: BestCopyMode = "archival",
): DeletionAssessment {
  const issues: DeletionIssue[] = [];

  const clusterIds = new Set(cluster.members.map((m) => m.fileId));
  for (const id of selected) {
    if (!clusterIds.has(id)) {
      issues.push({
        level: "error",
        code: "UNKNOWN_MEMBER",
        message: rejectMessage("UNKNOWN_MEMBER"),
      });
      break;
    }
  }

  const toDelete: FileEntry[] = [];
  const kept: FileEntry[] = [];
  let reclaimedBytes = 0;
  let totalSelected = 0;
  let blocked = false;
  let extraConfirm = false;

  for (const group of clusterSubGroups(cluster)) {
    const groupIds = new Set(group.members.map((m) => m.fileId));
    const groupSelected = new Set(
      [...selected].filter((id) => groupIds.has(id)),
    );
    if (groupSelected.size === 0) {
      kept.push(...group.members);
      continue;
    }
    totalSelected += groupSelected.size;
    const sub = assessDeletion(group, groupSelected, mode, conflicts, bestCopyMode);
    issues.push(...sub.issues);
    if (sub.canProceed && sub.plan) {
      toDelete.push(...sub.plan.toDelete);
      kept.push(...sub.plan.kept);
      reclaimedBytes += sub.plan.reclaimedBytes;
      extraConfirm = extraConfirm || sub.requiresExtraConfirm;
    } else {
      blocked = true;
      kept.push(...group.members.filter((m) => !groupSelected.has(m.fileId)));
    }
  }

  if (totalSelected === 0) {
    issues.push({
      level: "hint",
      code: "NONE_SELECTED",
      message: rejectMessage("NONE_SELECTED"),
    });
  }

  const deduped = dedupeIssues(issues);
  const hasError = deduped.some((i) => i.level === "error");
  const canProceed = !hasError && totalSelected > 0 && !blocked;
  const plan: DeletionPlan | null = canProceed
    ? { mode, groupId: cluster.clusterId, toDelete, kept, reclaimedBytes }
    : null;
  const requiresExtraConfirm =
    canProceed && (needsModeAcknowledgement(mode) || extraConfirm);

  return { plan, issues: deduped, canProceed, requiresExtraConfirm };
}


function indexConflictsByFileId(
  conflicts?: readonly CrossGroupConflict[],
): Map<number, CrossGroupConflict[]> {
  const byFileId = new Map<number, CrossGroupConflict[]>();
  if (!conflicts || conflicts.length === 0) return byFileId;
  for (let i = 0; i < conflicts.length; i += 1) {
    const conflict = conflicts[i];
    let list = byFileId.get(conflict.fileId);
    if (list === undefined) {
      list = [];
      byFileId.set(conflict.fileId, list);
    }
    list.push(conflict);
  }
  return byFileId;
}

function hasBestConflict(
  conflictsByFileId: ReadonlyMap<number, readonly CrossGroupConflict[]>,
  fileId: number,
): boolean {
  const list = conflictsByFileId.get(fileId);
  if (list === undefined) return false;
  for (let i = 0; i < list.length; i += 1) {
    const memberships = list[i].memberships;
    for (let j = 0; j < memberships.length; j += 1) {
      if (memberships[j].isBest) return true;
    }
  }
  return false;
}

function buildClusterDeleteRequestsIndexed(
  cluster: ContentCluster,
  fileIds: Iterable<number>,
  conflictsByFileId: ReadonlyMap<number, readonly CrossGroupConflict[]>,
  bestCopyMode: BestCopyMode = "archival",
  serverBestCopyMode?: BestCopyMode,
): Array<{ groupId: number; fileIds: number[]; confirmBest: boolean }> {
  const best = resolveBestFileId(clusterAsGroup(cluster), bestCopyMode, bestCopyMode);
  const serverBest =
    serverBestCopyMode && serverBestCopyMode !== bestCopyMode
      ? resolveBestFileId(clusterAsGroup(cluster), serverBestCopyMode, serverBestCopyMode)
      : null;
  const groupIdByFileId = new Map<number, number>();
  for (let i = 0; i < cluster.members.length; i += 1) {
    const member = cluster.members[i];
    if (!groupIdByFileId.has(member.fileId)) {
      groupIdByFileId.set(member.fileId, member.groupId);
    }
  }
  const byGroup = new Map<number, number[]>();
  const seen = new Set<number>();
  for (const fileId of fileIds) {
    if (seen.has(fileId)) continue;
    seen.add(fileId);
    const groupId = groupIdByFileId.get(fileId);
    if (groupId === undefined) continue;
    let list = byGroup.get(groupId);
    if (list === undefined) {
      list = [];
      byGroup.set(groupId, list);
    }
    list.push(fileId);
  }
  const subGroupsById = new Map(
    clusterSubGroups(cluster).map((sub) => [sub.groupId, sub]),
  );
  return [...byGroup].map(([groupId, ids]) => {
    const subGroup = subGroupsById.get(groupId);
    const subGroupBest = subGroup
      ? resolveBestFileId(subGroup, bestCopyMode, bestCopyMode)
      : null;
    const serverSubGroupBest =
      subGroup && serverBestCopyMode && serverBestCopyMode !== bestCopyMode
        ? resolveBestFileId(subGroup, serverBestCopyMode, serverBestCopyMode)
        : null;
    const touchesBest =
      (cluster.bestFileId !== null && ids.includes(cluster.bestFileId)) ||
      (best !== null && ids.includes(best)) ||
      (serverBest !== null && ids.includes(serverBest)) ||
      (subGroupBest !== null && ids.includes(subGroupBest)) ||
      (serverSubGroupBest !== null && ids.includes(serverSubGroupBest)) ||
      ids.some((id) => hasBestConflict(conflictsByFileId, id));
    return {
      groupId,
      fileIds: ids,
      confirmBest: touchesBest,
    };
  });
}

export function buildClusterDeleteRequests(
  cluster: ContentCluster,
  fileIds: Iterable<number>,
  conflicts?: readonly CrossGroupConflict[],
  bestCopyMode: BestCopyMode = "archival",
  serverBestCopyMode?: BestCopyMode,
): Array<{ groupId: number; fileIds: number[]; confirmBest: boolean }> {
  return buildClusterDeleteRequestsIndexed(
    cluster,
    fileIds,
    indexConflictsByFileId(conflicts),
    bestCopyMode,
    serverBestCopyMode,
  );
}

export function buildBulkDeleteRequests(
  plan: BulkDeletionPlan,
  conflicts?: readonly CrossGroupConflict[],
  bestCopyMode: BestCopyMode = "archival",
  serverBestCopyMode?: BestCopyMode,
): Array<{ groupId: number; fileIds: number[]; confirmBest: boolean }> {
  const conflictsByFileId = indexConflictsByFileId(conflicts);
  const assignedFileIds = new Set<number>();
  const requests: Array<{ groupId: number; fileIds: number[]; confirmBest: boolean }> = [];

  for (const { cluster, selected } of plan.perCluster) {
    const uniqueSelected: number[] = [];
    for (const fileId of selected) {
      if (assignedFileIds.has(fileId)) continue;
      assignedFileIds.add(fileId);
      uniqueSelected.push(fileId);
    }
    if (uniqueSelected.length === 0) continue;
    requests.push(
      ...buildClusterDeleteRequestsIndexed(
        cluster,
        uniqueSelected,
        conflictsByFileId,
        bestCopyMode,
        serverBestCopyMode,
      ),
    );
  }

  return requests;
}
