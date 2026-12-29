import { a as ensure_array_like, f as attr, g as escape_html, i as derived, l as stringify, n as attr_style, r as bind_props } from "./server2.js";
import { o as t } from "./i18n.js";
import { C as Icon, I as onAuthRestored, T as delayedFlag } from "./progress.js";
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
// src/lib/virtual/window.ts
function computeWindow(input) {
	const { scrollTop, viewportHeight, rowHeight, count } = input;
	const overscan = input.overscan ?? 4;
	const totalHeight = Math.max(0, count) * rowHeight;
	if (count <= 0 || rowHeight <= 0) return {
		startIndex: 0,
		endIndex: 0,
		offsetY: 0,
		totalHeight
	};
	const maxScroll = Math.max(0, totalHeight - Math.max(0, viewportHeight));
	const firstVisible = Math.floor(Math.min(Math.max(0, scrollTop), maxScroll) / rowHeight);
	const visibleRows = Math.ceil(viewportHeight / rowHeight);
	const startIndex = Math.max(0, firstVisible - overscan);
	return {
		startIndex,
		endIndex: Math.min(count, firstVisible + visibleRows + overscan),
		offsetY: startIndex * rowHeight,
		totalHeight
	};
}
// src/lib/components/VirtualList.svelte
function VirtualList($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { items, rowHeight, overscan = 4, onreachend, onscroll, initialScrollTop = 0, row, key } = $$props;
		let scrollTop = 0;
		let viewportHeight = 0;
		const win = derived(() => computeWindow({
			scrollTop,
			viewportHeight,
			rowHeight,
			count: items.length,
			overscan
		}));
		function scrollToIndex(index) {}
		$$renderer.push(`<div class="vlist svelte-141dx9j"><div class="vlist__sizer svelte-141dx9j"${attr_style(`height: ${stringify(win().totalHeight)}px`)}><div class="vlist__window svelte-141dx9j" role="list"${attr_style(`transform: translateY(${stringify(win().offsetY)}px)`)}><!--[-->`);
		const each_array = ensure_array_like(items.slice(win().startIndex, win().endIndex));
		for (let i = 0, $$length = each_array.length; i < $$length; i++) {
			let item = each_array[i];
			$$renderer.push(`<div class="vlist__row svelte-141dx9j" role="listitem"${attr("aria-posinset", win().startIndex + i + 1)}${attr("aria-setsize", items.length)}${attr_style(`height: ${stringify(rowHeight)}px`)}>`);
			row($$renderer, item, win().startIndex + i);
			$$renderer.push(`<!----></div>`);
		}
		$$renderer.push(`<!--]--></div></div></div>`);
		bind_props($$props, { scrollToIndex });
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
async function executeDeleteRequests(requests, mode, bulkRemove) {
	if (requests.length === 0) return {
		ok: false,
		removedFileIds: [],
		reclaimedBytes: 0,
		detail: "",
		rejectCode: null,
		batchIds: [],
		uncertainSideEffect: false
	};
	let ok = true;
	const batchIds = [];
	const removedFileIds = [];
	let reclaimedBytes = 0;
	const details = [];
	let rejectCode = null;
	let uncertainSideEffect = false;
	try {
		const outcomes = await bulkRemove(requests, mode);
		if (outcomes.length !== requests.length) {
			ok = false;
			uncertainSideEffect = true;
		}
		for (const outcome of outcomes) {
			ok = ok && outcome.ok;
			if (outcome.removedFileIds.length > 0) {
				removedFileIds.push(...outcome.removedFileIds);
				reclaimedBytes += outcome.reclaimedBytes;
				const batchId = undoableBatchId(outcome, mode);
				if (batchId !== null) batchIds.push(batchId);
			}
			if (outcome.detail) details.push(outcome.detail);
			if (!outcome.ok && outcome.rejectCode !== null && rejectCode === null) rejectCode = outcome.rejectCode;
		}
	} catch (error) {
		ok = false;
		uncertainSideEffect = true;
		details.push(error instanceof Error ? error.message : t("delete_messages.request_failed"));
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
export { Thumbnail as i, executeDeleteRequests as n, VirtualList as r, collectUndoableBatchIds as t };

//# sourceMappingURL=delete-execution.js.map