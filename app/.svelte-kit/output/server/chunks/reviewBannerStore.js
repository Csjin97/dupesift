import { d as safeSessionStorageSet, l as safeSessionStorageGet, u as safeSessionStorageRemove } from "./i18n.js";
// src/lib/stores/reviewBannerStore.ts
var REVIEW_BANNER_STORAGE_KEY = "dupesift.reviewBanner.v1";
var VALID_DECISIONS = /* @__PURE__ */ new Set([
	"not_duplicate",
	"keep_both",
	"hold"
]);
var EMPTY = {
	detail: "",
	visible: false,
	ok: true,
	deleteBatchIds: [],
	reviewUndo: null
};
function isBannerEmpty(banner) {
	return !banner.visible && banner.deleteBatchIds.length === 0 && banner.reviewUndo === null && banner.decision === void 0;
}
function parseReviewUndo(raw) {
	if (raw === null || raw === void 0 || typeof raw !== "object") return null;
	const candidate = raw;
	if (!Array.isArray(candidate.groups) || !Array.isArray(candidate.decisions)) return null;
	const groups = [];
	for (const group of candidate.groups) {
		if (!Array.isArray(group) || !group.every((id) => typeof id === "number" && Number.isSafeInteger(id))) return null;
		groups.push([...group]);
	}
	const decisions = [];
	for (const item of candidate.decisions) {
		if (item === null || typeof item !== "object") return null;
		const entry = item;
		if (typeof entry.fileA !== "number" || !Number.isSafeInteger(entry.fileA) || typeof entry.fileB !== "number" || !Number.isSafeInteger(entry.fileB) || typeof entry.decision !== "string" || !VALID_DECISIONS.has(entry.decision)) return null;
		decisions.push({
			fileA: entry.fileA,
			fileB: entry.fileB,
			decision: entry.decision
		});
	}
	return {
		groups,
		decisions
	};
}
function parseDecisionBanner(raw) {
	if (raw === null || raw === void 0 || typeof raw !== "object") return void 0;
	const candidate = raw;
	if (typeof candidate.detail !== "string" || typeof candidate.ok !== "boolean") return;
	return {
		detail: candidate.detail,
		ok: candidate.ok
	};
}
function parseStoredBanner(raw) {
	if (!raw) return EMPTY;
	try {
		const parsed = JSON.parse(raw);
		if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) return EMPTY;
		const o = parsed;
		if (typeof o.detail !== "string" || typeof o.visible !== "boolean" || typeof o.ok !== "boolean" || !Array.isArray(o.deleteBatchIds)) return EMPTY;
		const deleteBatchIds = o.deleteBatchIds.filter((id) => typeof id === "number" && Number.isSafeInteger(id) && id >= 0);
		const reviewUndo = parseReviewUndo(o.reviewUndo);
		const decision = parseDecisionBanner(o.decision);
		const next = {
			detail: o.detail,
			visible: o.visible,
			ok: o.ok,
			deleteBatchIds,
			reviewUndo,
			...decision !== void 0 ? { decision } : {}
		};
		return isBannerEmpty(next) ? EMPTY : next;
	} catch {
		return EMPTY;
	}
}
function normalizeBanner(next) {
	const deleteBatchIds = next.deleteBatchIds.filter((id) => typeof id === "number" && Number.isSafeInteger(id) && id >= 0);
	const normalized = {
		detail: next.detail,
		visible: next.visible,
		ok: next.ok,
		deleteBatchIds,
		reviewUndo: next.reviewUndo ? {
			groups: next.reviewUndo.groups.map((g) => [...g]),
			decisions: next.reviewUndo.decisions.map((d) => ({ ...d }))
		} : null,
		...next.decision !== void 0 ? { decision: { ...next.decision } } : {}
	};
	return isBannerEmpty(normalized) ? EMPTY : normalized;
}
function persistBanner(banner) {
	if (isBannerEmpty(banner)) {
		safeSessionStorageRemove(REVIEW_BANNER_STORAGE_KEY);
		return;
	}
	safeSessionStorageSet(REVIEW_BANNER_STORAGE_KEY, JSON.stringify(banner));
}
function loadFromSessionStorage() {
	return parseStoredBanner(safeSessionStorageGet(REVIEW_BANNER_STORAGE_KEY));
}
var listeners = /* @__PURE__ */ new Set();
function notifyListeners(banner) {
	for (const listener of listeners) listener(banner);
}
var saved = loadFromSessionStorage();
var pendingPolicyCleanup = false;
var reviewBannerStore = {
	get() {
		return saved;
	},
	save(next) {
		saved = normalizeBanner(next);
		persistBanner(saved);
		notifyListeners(saved);
	},
	reset() {
		saved = EMPTY;
		pendingPolicyCleanup = false;
		safeSessionStorageRemove(REVIEW_BANNER_STORAGE_KEY);
		notifyListeners(saved);
	},
	reloadFromStorage() {
		saved = loadFromSessionStorage();
		notifyListeners(saved);
		return saved;
	},
	subscribe(listener) {
		listeners.add(listener);
		return () => {
			listeners.delete(listener);
		};
	},
	requestPolicyCleanup() {
		pendingPolicyCleanup = true;
	},
	consumePolicyCleanup() {
		if (!pendingPolicyCleanup) return false;
		pendingPolicyCleanup = false;
		return true;
	}
};
export { reviewBannerStore as t };

//# sourceMappingURL=reviewBannerStore.js.map