import { U as rejectMessage, W as warnMessage } from "./progress.js";
import { _ as fileName, o as t } from "./i18n.js";
// src/lib/model/best-copy.ts
function hasMember(members, fileId) {
	for (let i = 0; i < members.length; i += 1) if (members[i].fileId === fileId) return true;
	return false;
}
function resolveBestFileId(group, mode = "archival", activeMode = "archival") {
	if (group.bestByMode !== void 0) {
		const id = group.bestByMode[mode];
		return id !== null && hasMember(group.members, id) ? id : null;
	}
	if (mode === activeMode && group.bestFileId !== null && hasMember(group.members, group.bestFileId)) return group.bestFileId;
	return null;
}
function resolveAllModeBestIds(group, activeMode = "archival") {
	return {
		archival: resolveBestFileId(group, "archival", activeMode),
		space_saving: resolveBestFileId(group, "space_saving", activeMode),
		max_quality: resolveBestFileId(group, "max_quality", activeMode),
		min_size: resolveBestFileId(group, "min_size", activeMode),
		compatible: resolveBestFileId(group, "compatible", activeMode),
		max_resolution: resolveBestFileId(group, "max_resolution", activeMode)
	};
}
function membersByQuality(group, mode = "archival", activeMode = mode) {
	const bestId = resolveBestFileId(group, mode, activeMode);
	if (bestId === null) return [...group.members];
	const bestIdx = group.members.findIndex((m) => m.fileId === bestId);
	if (bestIdx <= 0) return [...group.members];
	const ordered = [...group.members];
	const [best] = ordered.splice(bestIdx, 1);
	ordered.unshift(best);
	return ordered;
}
// src/lib/model/types.ts
var TRUST_ORDER = [
	"EXACT",
	"VERY_LIKELY",
	"POSSIBLE"
];
// src/lib/model/cluster.ts
function memberTrustLevels(cluster) {
	return TRUST_ORDER.filter((t) => cluster.members.some((m) => m.trust === t));
}
function representativeGroupBest(cluster) {
	const entries = cluster.groupBest;
	if (!entries || entries.length === 0) return void 0;
	if (entries.length === 1) return entries[0];
	if (cluster.bestFileId !== null) {
		const bestMember = cluster.members.find((m) => m.fileId === cluster.bestFileId);
		if (bestMember) {
			const match = entries.find((e) => e.groupId === bestMember.groupId);
			if (match) return match;
		}
	}
	let repGroupId = null;
	for (let i = 0; i < cluster.members.length; i += 1) {
		const m = cluster.members[i];
		if (m.trust === cluster.representativeTrust) {
			if (repGroupId === null || m.groupId < repGroupId) repGroupId = m.groupId;
		}
	}
	if (repGroupId !== null) {
		const match = entries.find((e) => e.groupId === repGroupId);
		if (match) return match;
	}
	return entries[0];
}
function clusterAsGroup(cluster) {
	const repBest = representativeGroupBest(cluster);
	return {
		groupId: cluster.clusterId,
		trust: cluster.representativeTrust,
		bestFileId: cluster.bestFileId,
		bestByMode: repBest?.byMode,
		reasonByMode: repBest?.reasonByMode,
		members: cluster.members,
		origin: cluster.origin,
		learnedGrades: cluster.learnedGrades
	};
}
function clusterOverlapGroupIds(cluster) {
	return [...new Set(cluster.members.map((m) => m.groupId))];
}
var partitionCache = /* @__PURE__ */ new WeakMap();
var lastSourceRef = null;
function partitionClustersByIntroOutro(clusters) {
	const cached = partitionCache.get(clusters);
	if (cached !== void 0) return cached;
	const prevSource = lastSourceRef?.deref();
	const prevPartition = prevSource ? partitionCache.get(prevSource) : void 0;
	if (prevSource !== void 0 && prevPartition !== void 0 && clusters.length > prevSource.length) {
		let samePrefix = true;
		for (let i = 0; i < prevSource.length; i += 1) if (clusters[i] !== prevSource[i]) {
			samePrefix = false;
			break;
		}
		if (samePrefix) {
			const visible = prevPartition.visible.slice();
			const hidden = prevPartition.hidden.slice();
			for (let i = prevSource.length; i < clusters.length; i += 1) {
				const c = clusters[i];
				if (c.introOutro === true) hidden.push(c);
				else visible.push(c);
			}
			const partition = {
				visible,
				hidden
			};
			partitionCache.set(clusters, partition);
			lastSourceRef = new WeakRef(clusters);
			return partition;
		}
	}
	const visible = [];
	const hidden = [];
	for (let i = 0; i < clusters.length; i += 1) {
		const c = clusters[i];
		if (c.introOutro === true) hidden.push(c);
		else visible.push(c);
	}
	const partition = {
		visible,
		hidden
	};
	partitionCache.set(clusters, partition);
	lastSourceRef = new WeakRef(clusters);
	return partition;
}
function shouldShowIntroOutroBar(hiddenCount) {
	return hiddenCount > 0;
}
function fileEntryEqual(a, b) {
	return a.fileId === b.fileId && a.path === b.path && a.sizeBytes === b.sizeBytes && a.width === b.width && a.height === b.height && a.durationMs === b.durationMs && a.bitrateBps === b.bitrateBps && a.codec === b.codec && a.container === b.container && a.thumbnailUrl === b.thumbnailUrl && a.thumbnailRevision === b.thumbnailRevision;
}
function clusterMemberEqual(a, b) {
	return a.trust === b.trust && a.groupId === b.groupId && fileEntryEqual(a, b);
}
function learnedGradesEqual(a, b) {
	const lenA = a?.length ?? 0;
	if (lenA !== (b?.length ?? 0)) return false;
	if (lenA === 0) return true;
	for (let i = 0; i < lenA; i += 1) {
		const ga = a[i];
		const gb = b[i];
		if (ga.fileA !== gb.fileA || ga.fileB !== gb.fileB || ga.grade !== gb.grade) return false;
	}
	return true;
}
function groupBestEqual(a, b) {
	const lenA = a?.length ?? 0;
	if (lenA !== (b?.length ?? 0)) return false;
	if (lenA === 0) return true;
	for (let i = 0; i < lenA; i += 1) {
		const ga = a[i];
		const gb = b[i];
		if (ga.groupId !== gb.groupId || ga.byMode.archival !== gb.byMode.archival || ga.byMode.space_saving !== gb.byMode.space_saving || ga.byMode.max_quality !== gb.byMode.max_quality || ga.byMode.min_size !== gb.byMode.min_size || ga.byMode.compatible !== gb.byMode.compatible || ga.byMode.max_resolution !== gb.byMode.max_resolution || ga.reasonByMode.archival !== gb.reasonByMode.archival || ga.reasonByMode.space_saving !== gb.reasonByMode.space_saving || ga.reasonByMode.max_quality !== gb.reasonByMode.max_quality || ga.reasonByMode.min_size !== gb.reasonByMode.min_size || ga.reasonByMode.compatible !== gb.reasonByMode.compatible || ga.reasonByMode.max_resolution !== gb.reasonByMode.max_resolution) return false;
	}
	return true;
}
function clustersEqual(a, b) {
	if (a.length !== b.length) return false;
	for (let i = 0; i < a.length; i += 1) {
		const ca = a[i];
		const cb = b[i];
		if (ca.clusterId !== cb.clusterId || ca.representativeTrust !== cb.representativeTrust || ca.bestFileId !== cb.bestFileId || ca.introOutro !== cb.introOutro || ca.reviewStatus !== cb.reviewStatus || ca.origin !== cb.origin || ca.members.length !== cb.members.length || !learnedGradesEqual(ca.learnedGrades, cb.learnedGrades) || !groupBestEqual(ca.groupBest, cb.groupBest)) return false;
		for (let j = 0; j < ca.members.length; j += 1) if (!clusterMemberEqual(ca.members[j], cb.members[j])) return false;
	}
	return true;
}
function mergeStable(current, next) {
	if (current.length === 0) return {
		clusters: [...next],
		newCount: 0
	};
	const byId = new Map(next.map((c) => [c.clusterId, c]));
	const clusters = current.flatMap((c) => byId.get(c.clusterId) ?? []);
	return {
		clusters,
		newCount: next.length - clusters.length
	};
}
function nextClusterAfter(before, after, targetId) {
	const index = Math.max(0, before.findIndex((c) => c.clusterId === targetId));
	const rest = after.filter((c) => c.clusterId !== targetId);
	return rest[Math.min(index, rest.length - 1)];
}
var ClusterIdTracker = class {
	ids = /* @__PURE__ */ new Set();
	generation = -1;
	replace(clusters, generation) {
		const next = /* @__PURE__ */ new Set();
		for (let i = 0; i < clusters.length; i += 1) next.add(clusters[i].clusterId);
		this.ids = next;
		this.generation = generation;
	}
	filterUnique(incoming, generation, current) {
		if (this.generation !== generation) this.replace(current ?? [], generation);
		const added = [];
		for (let i = 0; i < incoming.length; i += 1) {
			const cluster = incoming[i];
			if (!this.ids.has(cluster.clusterId)) {
				this.ids.add(cluster.clusterId);
				added.push(cluster);
			}
		}
		return added;
	}
	appendUnique(current, incoming, generation) {
		const added = this.filterUnique(incoming, generation, current);
		if (added.length === 0) return {
			clusters: current,
			addedCount: 0
		};
		return {
			clusters: current.concat(added),
			addedCount: added.length
		};
	}
};
// src/lib/model/safe-delete.ts
function needsModeAcknowledgement(mode) {
	return mode === "permanent" || isLinkDeleteMode(mode);
}
function isLinkDeleteMode(mode) {
	return mode === "hard_link" || mode === "symbolic_link";
}
function deleteModeConfirmLabel(mode) {
	if (mode === "permanent") return t("delete_dialog.btn_permanent");
	if (isLinkDeleteMode(mode)) return t("delete_dialog.btn_hard_link");
	return t("delete_dialog.btn_trash");
}
function deleteModeActionLabel(mode) {
	if (mode === "permanent") return t("compare.btn_permanent");
	if (isLinkDeleteMode(mode)) return t("compare.btn_link");
	return t("compare.btn_trash");
}
function defaultSelection(group, bestCopyMode = "archival") {
	if (group.trust === "POSSIBLE") return /* @__PURE__ */ new Set();
	const best = resolveBestFileId(group, bestCopyMode, bestCopyMode);
	if (best === null) return /* @__PURE__ */ new Set();
	return new Set(group.members.filter((m) => m.fileId !== best).map((m) => m.fileId));
}
function assessDeletion(group, selected, mode, conflicts, bestCopyMode = "archival") {
	const issues = [];
	const memberIds = new Set(group.members.map((m) => m.fileId));
	for (const id of selected) if (!memberIds.has(id)) {
		issues.push({
			level: "error",
			code: "UNKNOWN_MEMBER",
			message: rejectMessage("UNKNOWN_MEMBER")
		});
		break;
	}
	if (selected.size === 0) issues.push({
		level: "hint",
		code: "NONE_SELECTED",
		message: rejectMessage("NONE_SELECTED")
	});
	if (selected.size > 0 && selected.size >= group.members.length) issues.push({
		level: "error",
		code: "DELETE_ALL",
		message: rejectMessage("DELETE_ALL")
	});
	const best = resolveBestFileId(group, bestCopyMode, bestCopyMode);
	if (group.trust !== "EXACT" && best !== null && selected.has(best)) issues.push({
		level: "warning",
		code: "DELETE_BEST",
		message: warnMessage("DELETE_BEST")
	});
	if (conflicts && conflicts.length > 0) {
		for (const conflict of conflicts) if (selected.has(conflict.fileId)) {
			const otherBest = conflict.memberships.find((m) => m.isBest && m.groupId !== group.groupId);
			if (otherBest) {
				const fileEntry = group.members.find((m) => m.fileId === conflict.fileId);
				const name = fileEntry ? fileName(fileEntry.path) : t("delete_messages.file_fallback", { fileId: conflict.fileId });
				issues.push({
					level: "warning",
					code: "CROSS_GROUP_CONFLICT",
					message: t("delete_messages.conflict_best", {
						name,
						groupId: otherBest.groupId
					}),
					conflictGroupId: otherBest.groupId
				});
			}
		}
	}
	if (mode === "permanent") issues.push({
		level: "warning",
		code: "PERMANENT",
		message: warnMessage("PERMANENT")
	});
	const canProceed = !issues.some((i) => i.level === "error") && selected.size > 0;
	const toDelete = group.members.filter((m) => selected.has(m.fileId));
	const kept = group.members.filter((m) => !selected.has(m.fileId));
	return {
		plan: canProceed ? {
			mode,
			groupId: group.groupId,
			toDelete,
			kept,
			reclaimedBytes: toDelete.reduce((sum, f) => sum + f.sizeBytes, 0)
		} : null,
		issues,
		canProceed,
		requiresExtraConfirm: canProceed && (needsModeAcknowledgement(mode) || issues.some((i) => i.code === "DELETE_BEST" || i.code === "CROSS_GROUP_CONFLICT"))
	};
}
function clusterSubGroups(cluster) {
	const byGroup = /* @__PURE__ */ new Map();
	for (const member of cluster.members) {
		const list = byGroup.get(member.groupId) ?? [];
		list.push(member);
		byGroup.set(member.groupId, list);
	}
	const groupBestById = cluster.groupBest !== void 0 ? new Map(cluster.groupBest.map((entry) => [entry.groupId, entry])) : void 0;
	const groups = [];
	for (const [groupId, members] of byGroup) {
		const gb = groupBestById?.get(groupId);
		const carriesRepBest = cluster.bestFileId !== null && members.some((m) => m.fileId === cluster.bestFileId);
		groups.push({
			groupId,
			trust: members[0].trust,
			bestFileId: carriesRepBest ? cluster.bestFileId : null,
			...gb ? {
				bestByMode: gb.byMode,
				reasonByMode: gb.reasonByMode
			} : {},
			members
		});
	}
	groups.sort((a, b) => a.groupId - b.groupId);
	return groups;
}
function defaultClusterSelection(cluster, bestCopyMode = "archival") {
	const members = cluster.members;
	if (members.length <= 1) return /* @__PURE__ */ new Set();
	const firstGroupId = members[0].groupId;
	let singleGroup = true;
	for (let i = 1; i < members.length; i += 1) if (members[i].groupId !== firstGroupId) {
		singleGroup = false;
		break;
	}
	if (singleGroup) {
		if (members[0].trust === "POSSIBLE") return /* @__PURE__ */ new Set();
		const gb = cluster.groupBest?.find((entry) => entry.groupId === firstGroupId);
		const candidate = gb !== void 0 ? gb.byMode[bestCopyMode] : cluster.bestFileId;
		let bestId = null;
		if (candidate !== null) {
			for (let i = 0; i < members.length; i += 1) if (members[i].fileId === candidate) {
				bestId = candidate;
				break;
			}
		}
		if (bestId === null) return /* @__PURE__ */ new Set();
		const selected = /* @__PURE__ */ new Set();
		for (let i = 0; i < members.length; i += 1) {
			const id = members[i].fileId;
			if (id !== bestId) selected.add(id);
		}
		return selected;
	}
	const keep = /* @__PURE__ */ new Set();
	for (const group of clusterSubGroups(cluster)) {
		if (group.trust === "POSSIBLE") {
			for (const m of group.members) keep.add(m.fileId);
			continue;
		}
		const best = resolveBestFileId(group, bestCopyMode, bestCopyMode);
		if (best === null) {
			for (const m of group.members) keep.add(m.fileId);
			continue;
		}
		keep.add(best);
	}
	return new Set(cluster.members.filter((m) => !keep.has(m.fileId)).map((m) => m.fileId));
}
function planBulkDeletion(clusters, mode, bestCopyMode = "archival") {
	const skippedClusterIds = [];
	let active = [];
	for (const cluster of clusters) {
		const selected = defaultClusterSelection(cluster, bestCopyMode);
		const assessment = assessClusterDeletion(cluster, selected, mode, void 0, bestCopyMode);
		if (assessment.canProceed && assessment.plan) active.push({
			cluster,
			selected,
			plan: assessment.plan
		});
		else skippedClusterIds.push(cluster.clusterId);
	}
	const protectedKeepIds = /* @__PURE__ */ new Set();
	for (;;) {
		for (const entry of active) for (const file of entry.plan.kept) protectedKeepIds.add(file.fileId);
		let changed = false;
		const nextActive = [];
		for (const entry of active) {
			let hasProtected = false;
			for (const id of entry.selected) if (protectedKeepIds.has(id)) {
				hasProtected = true;
				break;
			}
			if (!hasProtected) {
				nextActive.push(entry);
				continue;
			}
			changed = true;
			const nextSelected = new Set([...entry.selected].filter((id) => !protectedKeepIds.has(id)));
			const reassessed = assessClusterDeletion(entry.cluster, nextSelected, mode, void 0, bestCopyMode);
			if (reassessed.canProceed && reassessed.plan) nextActive.push({
				cluster: entry.cluster,
				selected: nextSelected,
				plan: reassessed.plan
			});
			else skippedClusterIds.push(entry.cluster.clusterId);
		}
		active = nextActive;
		if (!changed) break;
	}
	const toDeleteById = /* @__PURE__ */ new Map();
	const keptById = /* @__PURE__ */ new Map();
	const perCluster = [];
	for (const entry of active) {
		for (const file of entry.plan.toDelete) if (!toDeleteById.has(file.fileId)) toDeleteById.set(file.fileId, file);
		for (const file of entry.plan.kept) if (!keptById.has(file.fileId)) keptById.set(file.fileId, file);
		perCluster.push({
			cluster: entry.cluster,
			selected: entry.selected
		});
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
		perCluster
	};
}
function dedupeIssues(issues) {
	const seen = /* @__PURE__ */ new Set();
	const out = [];
	for (const issue of issues) {
		const key = issue.code === "CROSS_GROUP_CONFLICT" ? `${issue.code}:${issue.conflictGroupId}:${issue.message}` : issue.code;
		if (!seen.has(key)) {
			seen.add(key);
			out.push(issue);
		}
	}
	return out;
}
function assessClusterDeletion(cluster, selected, mode, conflicts, bestCopyMode = "archival") {
	const issues = [];
	const clusterIds = new Set(cluster.members.map((m) => m.fileId));
	for (const id of selected) if (!clusterIds.has(id)) {
		issues.push({
			level: "error",
			code: "UNKNOWN_MEMBER",
			message: rejectMessage("UNKNOWN_MEMBER")
		});
		break;
	}
	const toDelete = [];
	const kept = [];
	let reclaimedBytes = 0;
	let totalSelected = 0;
	let blocked = false;
	let extraConfirm = false;
	for (const group of clusterSubGroups(cluster)) {
		const groupIds = new Set(group.members.map((m) => m.fileId));
		const groupSelected = new Set([...selected].filter((id) => groupIds.has(id)));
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
	if (totalSelected === 0) issues.push({
		level: "hint",
		code: "NONE_SELECTED",
		message: rejectMessage("NONE_SELECTED")
	});
	const deduped = dedupeIssues(issues);
	const canProceed = !deduped.some((i) => i.level === "error") && totalSelected > 0 && !blocked;
	return {
		plan: canProceed ? {
			mode,
			groupId: cluster.clusterId,
			toDelete,
			kept,
			reclaimedBytes
		} : null,
		issues: deduped,
		canProceed,
		requiresExtraConfirm: canProceed && (needsModeAcknowledgement(mode) || extraConfirm)
	};
}
function indexConflictsByFileId(conflicts) {
	const byFileId = /* @__PURE__ */ new Map();
	if (!conflicts || conflicts.length === 0) return byFileId;
	for (let i = 0; i < conflicts.length; i += 1) {
		const conflict = conflicts[i];
		let list = byFileId.get(conflict.fileId);
		if (list === void 0) {
			list = [];
			byFileId.set(conflict.fileId, list);
		}
		list.push(conflict);
	}
	return byFileId;
}
function hasBestConflict(conflictsByFileId, fileId) {
	const list = conflictsByFileId.get(fileId);
	if (list === void 0) return false;
	for (let i = 0; i < list.length; i += 1) {
		const memberships = list[i].memberships;
		for (let j = 0; j < memberships.length; j += 1) if (memberships[j].isBest) return true;
	}
	return false;
}
function buildClusterDeleteRequestsIndexed(cluster, fileIds, conflictsByFileId, bestCopyMode = "archival", serverBestCopyMode) {
	const best = resolveBestFileId(clusterAsGroup(cluster), bestCopyMode, bestCopyMode);
	const serverBest = serverBestCopyMode && serverBestCopyMode !== bestCopyMode ? resolveBestFileId(clusterAsGroup(cluster), serverBestCopyMode, serverBestCopyMode) : null;
	const groupIdByFileId = /* @__PURE__ */ new Map();
	for (let i = 0; i < cluster.members.length; i += 1) {
		const member = cluster.members[i];
		if (!groupIdByFileId.has(member.fileId)) groupIdByFileId.set(member.fileId, member.groupId);
	}
	const byGroup = /* @__PURE__ */ new Map();
	const seen = /* @__PURE__ */ new Set();
	for (const fileId of fileIds) {
		if (seen.has(fileId)) continue;
		seen.add(fileId);
		const groupId = groupIdByFileId.get(fileId);
		if (groupId === void 0) continue;
		let list = byGroup.get(groupId);
		if (list === void 0) {
			list = [];
			byGroup.set(groupId, list);
		}
		list.push(fileId);
	}
	const subGroupsById = new Map(clusterSubGroups(cluster).map((sub) => [sub.groupId, sub]));
	return [...byGroup].map(([groupId, ids]) => {
		const subGroup = subGroupsById.get(groupId);
		const subGroupBest = subGroup ? resolveBestFileId(subGroup, bestCopyMode, bestCopyMode) : null;
		const serverSubGroupBest = subGroup && serverBestCopyMode && serverBestCopyMode !== bestCopyMode ? resolveBestFileId(subGroup, serverBestCopyMode, serverBestCopyMode) : null;
		return {
			groupId,
			fileIds: ids,
			confirmBest: cluster.bestFileId !== null && ids.includes(cluster.bestFileId) || best !== null && ids.includes(best) || serverBest !== null && ids.includes(serverBest) || subGroupBest !== null && ids.includes(subGroupBest) || serverSubGroupBest !== null && ids.includes(serverSubGroupBest) || ids.some((id) => hasBestConflict(conflictsByFileId, id))
		};
	});
}
function buildClusterDeleteRequests(cluster, fileIds, conflicts, bestCopyMode = "archival", serverBestCopyMode) {
	return buildClusterDeleteRequestsIndexed(cluster, fileIds, indexConflictsByFileId(conflicts), bestCopyMode, serverBestCopyMode);
}
function buildBulkDeleteRequests(plan, conflicts, bestCopyMode = "archival", serverBestCopyMode) {
	const conflictsByFileId = indexConflictsByFileId(conflicts);
	const assignedFileIds = /* @__PURE__ */ new Set();
	const requests = [];
	for (const { cluster, selected } of plan.perCluster) {
		const uniqueSelected = [];
		for (const fileId of selected) {
			if (assignedFileIds.has(fileId)) continue;
			assignedFileIds.add(fileId);
			uniqueSelected.push(fileId);
		}
		if (uniqueSelected.length === 0) continue;
		requests.push(...buildClusterDeleteRequestsIndexed(cluster, uniqueSelected, conflictsByFileId, bestCopyMode, serverBestCopyMode));
	}
	return requests;
}
export { resolveAllModeBestIds as S, mergeStable as _, defaultClusterSelection as a, shouldShowIntroOutroBar as b, deleteModeConfirmLabel as c, planBulkDeletion as d, ClusterIdTracker as f, memberTrustLevels as g, clustersEqual as h, buildClusterDeleteRequests as i, isLinkDeleteMode as l, clusterOverlapGroupIds as m, assessDeletion as n, defaultSelection as o, clusterAsGroup as p, buildBulkDeleteRequests as r, deleteModeActionLabel as s, assessClusterDeletion as t, needsModeAcknowledgement as u, nextClusterAfter as v, membersByQuality as x, partitionClustersByIntroOutro as y };

//# sourceMappingURL=safe-delete.js.map