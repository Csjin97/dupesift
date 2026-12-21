import { R as rejectMessage, z as warnMessage } from "./progress.js";
import { m as fileName, o as t } from "./i18n.js";
// src/lib/model/best-copy.ts
function codecEfficiency(codec) {
	if (!codec) return 100;
	const c = codec.toLowerCase();
	if (c.includes("av1")) return 350;
	if (c.includes("h265") || c.includes("hevc")) return 300;
	if (c.includes("vp9")) return 260;
	if (c.includes("h264") || c.includes("avc")) return 200;
	return 100;
}
function effectiveBitrate(file, mode) {
	if (mode === "archival" || mode === "min_size" || mode === "compatible" || mode === "max_resolution") return file.bitrateBps;
	return file.bitrateBps * (codecEfficiency(file.codec) / 100);
}
function pixelCount(file) {
	return file.width * file.height;
}
function compatibilityScore(file) {
	let score = 0;
	if (file.codec) {
		const c = file.codec.toLowerCase();
		if (c.includes("h264") || c.includes("avc")) score += 5;
	}
	if (file.container) {
		if (file.container.toLowerCase().includes("mp4")) score += 5;
	}
	return score;
}
function compareQuality(a, b, mode = "archival") {
	if (mode === "min_size") {
		if (a.sizeBytes !== b.sizeBytes) return a.sizeBytes - b.sizeBytes;
		return a.fileId - b.fileId;
	}
	const byPixels = pixelCount(b) - pixelCount(a);
	if (byPixels !== 0) return byPixels;
	if (mode === "compatible") {
		const byComp = compatibilityScore(b) - compatibilityScore(a);
		if (byComp !== 0) return byComp;
	}
	const byBitrate = effectiveBitrate(b, mode) - effectiveBitrate(a, mode);
	if (byBitrate !== 0) return byBitrate;
	const bySize = b.sizeBytes - a.sizeBytes;
	if (bySize !== 0) return bySize;
	return a.fileId - b.fileId;
}
function clientBestFileId(members, mode = "archival") {
	if (members.length === 0) return null;
	let best = members[0];
	for (let i = 1; i < members.length; i += 1) {
		const candidate = members[i];
		if (compareQuality(candidate, best, mode) < 0) best = candidate;
	}
	return best.fileId;
}
function resolveBestFileId(group, mode = "archival", activeMode = "archival") {
	if (mode === activeMode && group.bestFileId !== null) {
		const members = group.members;
		for (let i = 0; i < members.length; i += 1) if (members[i].fileId === group.bestFileId) return group.bestFileId;
	}
	return clientBestFileId(group.members, mode);
}
function resolveAllModeBestIds(group, activeMode = "archival") {
	const members = group.members;
	if (members.length === 0) return {
		archival: null,
		space_saving: null,
		max_quality: null,
		min_size: null,
		compatible: null,
		max_resolution: null
	};
	let bestArchival = members[0];
	let bestArchivalPx = pixelCount(bestArchival);
	let bestSpace = members[0];
	let bestSpacePx = bestArchivalPx;
	let bestSpaceEff = effectiveBitrate(bestSpace, "space_saving");
	let bestMinSize = members[0];
	let bestCompatible = members[0];
	let bestCompatiblePx = bestArchivalPx;
	let bestCompatibleScore = compatibilityScore(bestCompatible);
	const serverBestId = group.bestFileId;
	let serverBestPresent = serverBestId !== null && members[0].fileId === serverBestId;
	for (let i = 1; i < members.length; i += 1) {
		const m = members[i];
		if (!serverBestPresent && serverBestId !== null && m.fileId === serverBestId) serverBestPresent = true;
		if (m.sizeBytes < bestMinSize.sizeBytes || m.sizeBytes === bestMinSize.sizeBytes && m.fileId < bestMinSize.fileId) bestMinSize = m;
		const px = pixelCount(m);
		if (px > bestArchivalPx || px === bestArchivalPx && (m.bitrateBps > bestArchival.bitrateBps || m.bitrateBps === bestArchival.bitrateBps && (m.sizeBytes > bestArchival.sizeBytes || m.sizeBytes === bestArchival.sizeBytes && m.fileId < bestArchival.fileId))) {
			bestArchival = m;
			bestArchivalPx = px;
		}
		if (px >= bestSpacePx) {
			const eff = effectiveBitrate(m, "space_saving");
			if (px > bestSpacePx || eff > bestSpaceEff || eff === bestSpaceEff && (m.sizeBytes > bestSpace.sizeBytes || m.sizeBytes === bestSpace.sizeBytes && m.fileId < bestSpace.fileId)) {
				bestSpace = m;
				bestSpacePx = px;
				bestSpaceEff = eff;
			}
		}
		if (px >= bestCompatiblePx) {
			const comp = compatibilityScore(m);
			if (px > bestCompatiblePx || comp > bestCompatibleScore || comp === bestCompatibleScore && (m.bitrateBps > bestCompatible.bitrateBps || m.bitrateBps === bestCompatible.bitrateBps && (m.sizeBytes > bestCompatible.sizeBytes || m.sizeBytes === bestCompatible.sizeBytes && m.fileId < bestCompatible.fileId))) {
				bestCompatible = m;
				bestCompatiblePx = px;
				bestCompatibleScore = comp;
			}
		}
	}
	const out = {
		archival: bestArchival.fileId,
		space_saving: bestSpace.fileId,
		max_quality: bestSpace.fileId,
		min_size: bestMinSize.fileId,
		compatible: bestCompatible.fileId,
		max_resolution: bestArchival.fileId
	};
	if (serverBestPresent && serverBestId !== null) out[activeMode] = serverBestId;
	return out;
}
function membersByQuality(group, activeMode = "archival") {
	const bestId = resolveBestFileId(group, activeMode, activeMode);
	if (bestId === null) return group.members.toSorted((a, b) => compareQuality(a, b, activeMode));
	return group.members.toSorted((a, b) => {
		if (a.fileId === bestId) return -1;
		if (b.fileId === bestId) return 1;
		return compareQuality(a, b, activeMode);
	});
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
function clusterAsGroup(cluster) {
	return {
		groupId: cluster.clusterId,
		trust: cluster.representativeTrust,
		bestFileId: cluster.bestFileId,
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
function clustersEqual(a, b) {
	if (a.length !== b.length) return false;
	for (let i = 0; i < a.length; i += 1) {
		const ca = a[i];
		const cb = b[i];
		if (ca.clusterId !== cb.clusterId || ca.representativeTrust !== cb.representativeTrust || ca.bestFileId !== cb.bestFileId || ca.introOutro !== cb.introOutro || ca.reviewStatus !== cb.reviewStatus || ca.origin !== cb.origin || ca.members.length !== cb.members.length || !learnedGradesEqual(ca.learnedGrades, cb.learnedGrades)) return false;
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
	const groups = [];
	for (const [groupId, members] of byGroup) {
		const carriesRepBest = cluster.bestFileId !== null && members.some((m) => m.fileId === cluster.bestFileId);
		groups.push({
			groupId,
			trust: members[0].trust,
			bestFileId: carriesRepBest ? cluster.bestFileId : null,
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
		let bestId = null;
		if (cluster.bestFileId !== null) {
			for (let i = 0; i < members.length; i += 1) if (members[i].fileId === cluster.bestFileId) {
				bestId = cluster.bestFileId;
				break;
			}
		}
		if (bestId === null) bestId = clientBestFileId(members, bestCopyMode);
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
		if (best !== null) keep.add(best);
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
function buildClusterDeleteRequests(cluster, fileIds, conflicts, bestCopyMode = "archival") {
	const best = resolveBestFileId(clusterAsGroup(cluster), bestCopyMode, bestCopyMode);
	const conflictedBestIds = new Set((conflicts ?? []).filter((c) => c.memberships.some((m) => m.isBest)).map((c) => c.fileId));
	const byGroup = /* @__PURE__ */ new Map();
	const seen = /* @__PURE__ */ new Set();
	for (const fileId of fileIds) {
		if (seen.has(fileId)) continue;
		seen.add(fileId);
		const groupId = cluster.members.find((m) => m.fileId === fileId)?.groupId;
		if (groupId === void 0) continue;
		byGroup.set(groupId, [...byGroup.get(groupId) ?? [], fileId]);
	}
	return [...byGroup].map(([groupId, ids]) => {
		const subGroupMembers = cluster.members.filter((m) => m.groupId === groupId);
		const subGroupBest = resolveBestFileId({
			groupId,
			trust: subGroupMembers[0]?.trust ?? cluster.representativeTrust,
			bestFileId: null,
			members: subGroupMembers
		}, bestCopyMode, bestCopyMode);
		return {
			groupId,
			fileIds: ids,
			confirmBest: best !== null && ids.includes(best) || subGroupBest !== null && ids.includes(subGroupBest) || ids.some((id) => conflictedBestIds.has(id))
		};
	});
}
function buildBulkDeleteRequests(plan, conflicts, bestCopyMode = "archival") {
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
		const selectedSet = new Set(uniqueSelected);
		const clusterConflicts = (conflicts ?? []).filter((conflict) => selectedSet.has(conflict.fileId));
		requests.push(...buildClusterDeleteRequests(cluster, uniqueSelected, clusterConflicts, bestCopyMode));
	}
	return requests;
}
export { effectiveBitrate as C, resolveAllModeBestIds as E, compatibilityScore as S, pixelCount as T, mergeStable as _, defaultClusterSelection as a, shouldShowIntroOutroBar as b, deleteModeConfirmLabel as c, planBulkDeletion as d, ClusterIdTracker as f, memberTrustLevels as g, clustersEqual as h, buildClusterDeleteRequests as i, isLinkDeleteMode as l, clusterOverlapGroupIds as m, assessDeletion as n, defaultSelection as o, clusterAsGroup as p, buildBulkDeleteRequests as r, deleteModeActionLabel as s, assessClusterDeletion as t, needsModeAcknowledgement as u, nextClusterAfter as v, membersByQuality as w, codecEfficiency as x, partitionClustersByIntroOutro as y };

//# sourceMappingURL=safe-delete.js.map