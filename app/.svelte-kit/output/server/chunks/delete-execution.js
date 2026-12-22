import { f as attr, g as escape_html, i as derived } from "./server2.js";
import { o as t } from "./i18n.js";
import { M as onAuthRestored, w as Icon } from "./progress.js";
import { t as delayedFlag } from "./delayed-flag.svelte.js";
// src/lib/components/Thumbnail.svelte
var authRestoreSeq = 0;
var authSubscribed = false;
function ensureAuthRestoreSubscription() {
	if (authSubscribed || typeof window === "undefined") return;
	authSubscribed = true;
	onAuthRestored(() => {
		authRestoreSeq += 1;
	});
}
function Thumbnail($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { src, alt, fileId = null, revision = "", timestampMs, resolveThumbnailUrl, fetchThumbnail, failureText, onfail } = $$props;
		ensureAuthRestoreSubscription();
		const syncUrl = derived(() => src !== null ? src : fileId !== null && resolveThumbnailUrl ? resolveThumbnailUrl(fileId, revision, timestampMs) : null);
		let lazyUrl = null;
		let pending = false;
		const showPending = delayedFlag(() => pending);
		const display = derived(() => syncUrl() ?? lazyUrl);
		let failedKey = null;
		const currentKey = derived(() => display() !== null ? `${authRestoreSeq}:${fileId ?? ""}:${revision}:${timestampMs ?? ""}:${display()}` : null);
		const shown = derived(() => display() !== null && currentKey() !== failedKey ? display() : null);
		$$renderer.push(`<span class="thumb svelte-16uaffw">`);
		if (shown()) $$renderer.push(`<!--[0--><img class="thumb__img svelte-16uaffw"${attr("src", shown())}${attr("alt", alt)} loading="lazy" decoding="async" onerror="this.__e=event"/>`);
		else if (showPending.current) $$renderer.push(`<!--[1--><span class="thumb__placeholder thumb__placeholder--pending svelte-16uaffw"${attr("role", alt ? "img" : void 0)}${attr("aria-label", alt || void 0)}><span class="thumb__pending-dot svelte-16uaffw"></span>${escape_html(t("thumbnail.preparing"))}</span>`);
		else if (failureText) $$renderer.push(`<!--[3--><span class="thumb__placeholder thumb__placeholder--failure svelte-16uaffw"${attr("role", alt ? "img" : void 0)}${attr("aria-label", alt ? `${alt}: ${failureText}` : void 0)}>${escape_html(failureText)}</span>`);
		else {
			$$renderer.push(`<!--[-1--><span class="thumb__placeholder svelte-16uaffw"${attr("role", alt ? "img" : void 0)}${attr("aria-label", alt || void 0)} data-testid="thumb-placeholder">`);
			Icon($$renderer, {
				name: "film",
				class: "thumb__placeholder-icon"
			});
			$$renderer.push(`<!----></span>`);
		}
		$$renderer.push(`<!--]--></span>`);
	});
}
// src/lib/data/delete-execution.ts
function modeCanUndo(mode) {
	return mode !== "permanent";
}
function undoableBatchId(outcome, mode) {
	if (!modeCanUndo(mode)) return null;
	if (outcome.removedFileIds.length === 0) return null;
	const explicitlyUndoable = outcome.params?.undoable;
	if (explicitlyUndoable !== void 0 && explicitlyUndoable !== "true") return null;
	if (typeof outcome.batchId !== "number" || !Number.isSafeInteger(outcome.batchId)) return null;
	return outcome.batchId;
}
function collectUndoableBatchIds(outcomes, mode) {
	const batchIds = [];
	for (const outcome of outcomes) {
		const batchId = undoableBatchId(outcome, mode);
		if (batchId !== null) batchIds.push(batchId);
	}
	return batchIds;
}
async function executeDeleteRequests(requests, mode, remove) {
	let ok = requests.length > 0;
	const batchIds = [];
	const removedFileIds = [];
	let reclaimedBytes = 0;
	const details = [];
	let rejectCode = null;
	let uncertainSideEffect = false;
	for (const request of requests) try {
		const outcome = await remove(request.groupId, request.fileIds, mode, request.confirmBest);
		ok = ok && outcome.ok;
		if (outcome.removedFileIds.length > 0) {
			removedFileIds.push(...outcome.removedFileIds);
			reclaimedBytes += outcome.reclaimedBytes;
			const batchId = undoableBatchId(outcome, mode);
			if (batchId !== null) batchIds.push(batchId);
		}
		details.push(outcome.detail);
		if (!outcome.ok && outcome.rejectCode !== null && rejectCode === null) rejectCode = outcome.rejectCode;
	} catch (error) {
		ok = false;
		uncertainSideEffect = true;
		details.push(error instanceof Error ? error.message : t("delete_messages.request_failed"));
		break;
	}
	return {
		ok,
		removedFileIds,
		reclaimedBytes,
		detail: details.join(" "),
		rejectCode,
		batchIds,
		uncertainSideEffect
	};
}
export { executeDeleteRequests as n, Thumbnail as r, collectUndoableBatchIds as t };

//# sourceMappingURL=delete-execution.js.map