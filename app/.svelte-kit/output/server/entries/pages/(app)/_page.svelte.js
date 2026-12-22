import { a as ensure_array_like, f as attr, g as escape_html, h as run, i as derived, l as stringify, n as attr_style, o as head, r as bind_props, t as attr_class } from "../../../chunks/server2.js";
import { C as splitFileName, _ as formatBytes, a as localeStore, d as safeStorageSet, f as errorStore, l as safeStorageGet, m as fileName, o as t, r as formatNumber, x as resolutionLabel } from "../../../chunks/i18n.js";
import { t as DataFreshness } from "../../../chunks/DataFreshness.js";
import { n as tick, t as onDestroy } from "../../../chunks/index-server.js";
import { t as page } from "../../../chunks/state.js";
import { i as snapshot, n as goto, t as afterNavigate } from "../../../chunks/navigation.js";
import { t as delayedFlag } from "../../../chunks/delayed-flag.svelte.js";
import { n as executeDeleteRequests, r as Thumbnail, t as collectUndoableBatchIds } from "../../../chunks/delete-execution.js";
import { C as warnCode, S as dataSource, _ as refreshLimit, o as fetchPrefix, r as canSkipGroupRefresh, u as isScanning, w as Icon, y as shouldRefreshGroups } from "../../../chunks/progress.js";
import { n as introOutroVisibilityStore, r as computeSpecDiff, s as TrustBadge, t as IntroOutroToggleBar } from "../../../chunks/IntroOutroToggleBar.js";
import { _ as mergeStable, a as defaultClusterSelection, d as planBulkDeletion, f as ClusterIdTracker, g as memberTrustLevels, h as clustersEqual, i as buildClusterDeleteRequests, m as clusterOverlapGroupIds, p as clusterAsGroup, r as buildBulkDeleteRequests, v as nextClusterAfter, x as membersByQuality, y as partitionClustersByIntroOutro } from "../../../chunks/safe-delete.js";
import { t as settingsStore } from "../../../chunks/settingsStore.svelte.js";
import { t as createLazyComponent } from "../../../chunks/lazy-component.svelte.js";
import { t as ModalDialog } from "../../../chunks/ModalDialog.js";
import "../../../chunks/lockStore.svelte.js";
import { t as progressStore } from "../../../chunks/progressStore.svelte.js";
// src/lib/model/view-query.ts
var TRUSTS = [
	"ALL",
	"EXACT",
	"VERY_LIKELY",
	"POSSIBLE"
];
var REVIEWS = [
	"ALL",
	"UNREVIEWED",
	"HOLD",
	"DONE"
];
var SORTS = [
	"default",
	"reclaimable",
	"max_size",
	"members",
	"match_rate_desc",
	"match_rate_asc"
];
function pick(values, raw) {
	return values.find((v) => v === raw);
}
function readReviewView(params) {
	const view = {};
	const trust = pick(TRUSTS, params.get("trust"));
	const review = pick(REVIEWS, params.get("review"));
	const sort = pick(SORTS, params.get("sort"));
	const query = params.get("q");
	if (trust) view.trust = trust;
	if (review) view.review = review;
	if (sort) view.sort = sort;
	if (query) view.query = query;
	if (params.get("selected") === "1") view.onlyWithSelected = true;
	if (params.get("hideResolved") === "1") view.hideResolved = true;
	return view;
}
function writeReviewView(params, view) {
	const next = new URLSearchParams(params.toString());
	const set = (key, value, fallback) => {
		if (value === fallback) next.delete(key);
		else next.set(key, value);
	};
	set("trust", view.trust, "ALL");
	set("review", view.review, "UNREVIEWED");
	set("sort", view.sort, "default");
	set("q", view.query.trim(), "");
	set("selected", view.onlyWithSelected ? "1" : "", "");
	set("hideResolved", view.hideResolved ? "1" : "", "");
	return next;
}
// src/lib/components/ClusterCard.svelte
var computedCache = /* @__PURE__ */ new WeakMap();
function getComputed(cluster, mode, locale) {
	let modeMap = computedCache.get(cluster);
	if (!modeMap) {
		modeMap = /* @__PURE__ */ new Map();
		computedCache.set(cluster, modeMap);
	}
	const cacheKey = `${mode}|${locale}`;
	let cached = modeMap.get(cacheKey);
	if (!cached) {
		const ordered = membersByQuality(clusterAsGroup(cluster), mode);
		const best = ordered[0];
		let reclaimable = 0;
		for (let i = 1; i < ordered.length; i += 1) reclaimable += ordered[i].sizeBytes;
		const thumbMembers = ordered.slice(0, 4);
		const sameLabel = t("common.same");
		const bestTitle = t("cluster_card.best_file_title");
		const thumbs = thumbMembers.map((member) => {
			const diff = computeSpecDiff(best, member);
			return {
				member,
				title: diff.isBest ? bestTitle : t("cluster_card.diff_vs_best", { diff: diff.summaryDiffText }),
				sizeDiffBadge: !diff.isBest && diff.sizeDiffText !== sameLabel ? diff.sizeDiffText : null
			};
		});
		const overflow = cluster.members.length - thumbMembers.length;
		const badges = memberTrustLevels(cluster);
		const partialOnly = badges.every((trust) => trust === "POSSIBLE");
		cached = {
			ordered,
			best,
			bestNameParts: best ? splitFileName(fileName(best.path)) : {
				stem: t("cluster_card.updating_info"),
				ext: ""
			},
			subText: partialOnly ? t("cluster_card.partial_notice") : best ? t("cluster_card.max_reclaim", {
				res: resolutionLabel(best.width, best.height),
				size: formatBytes(reclaimable)
			}) : "",
			filesCountText: t("cluster_card.files_count", { count: cluster.members.length }),
			selectBulkAria: t("cluster_card.select_bulk_aria", { clusterId: cluster.clusterId }),
			thumbs,
			overflow,
			badges,
			partialOnly
		};
		modeMap.set(cacheKey, cached);
	}
	return cached;
}
function ClusterCard($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { cluster, selected = false, checked = false, onselect, onchecktoggle, resolveThumbnailUrl, fetchThumbnail } = $$props;
		const computed = derived(() => getComputed(cluster, settingsStore.current.bestCopyMode, localeStore.current));
		const best = derived(() => computed().best);
		const thumbs = derived(() => computed().thumbs);
		const overflow = derived(() => computed().overflow);
		const badges = derived(() => computed().badges);
		const learnedGrade = derived(() => cluster.learnedGrades?.length ? cluster.learnedGrades.some((pair) => pair.grade === "NEEDS_REVIEW") ? "NEEDS_REVIEW" : "CONFIRMED" : null);
		const bestNameParts = derived(() => computed().bestNameParts);
		const subText = derived(() => computed().subText);
		const hasLearnedBadge = derived(() => Boolean(learnedGrade() || cluster.origin === "learned"));
		const totalBadgeCount = derived(() => (hasLearnedBadge() ? 1 : 0) + badges().length + (cluster.introOutro ? 1 : 0));
		const compactHiddenBadgeCount = derived(() => Math.max(0, totalBadgeCount() - 2));
		$$renderer.push(`<div class="card-row svelte-1nzocng"><label class="card__check svelte-1nzocng"><input type="checkbox"${attr("checked", checked, true)} data-testid="cluster-select-checkbox"${attr("data-cluster-id", cluster.clusterId)}${attr("aria-label", computed().selectBulkAria)}${attr("title", computed().selectBulkAria + " (X / Space)")}/></label> <button${attr_class("card svelte-1nzocng", void 0, { "card--selected": selected })} type="button"${attr("aria-pressed", selected)}${attr("data-cluster-id", cluster.clusterId)}><span class="card__thumbs svelte-1nzocng"><!--[-->`);
		const each_array = ensure_array_like(thumbs());
		for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
			let item = each_array[$$index];
			$$renderer.push(`<span class="card__thumb-item svelte-1nzocng"${attr("title", item.title)}>`);
			Thumbnail($$renderer, {
				src: item.member.thumbnailUrl,
				fileId: item.member.fileId,
				revision: item.member.thumbnailRevision,
				resolveThumbnailUrl,
				fetchThumbnail,
				alt: ""
			});
			$$renderer.push(`<!----> `);
			if (item.sizeDiffBadge) $$renderer.push(`<!--[0--><span class="card__thumb-diff svelte-1nzocng">${escape_html(item.sizeDiffBadge)}</span>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></span>`);
		}
		$$renderer.push(`<!--]--> `);
		if (overflow() > 0) $$renderer.push(`<!--[0--><span class="card__more svelte-1nzocng">+${escape_html(overflow())}</span>`);
		else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--></span> <span class="card__meta svelte-1nzocng"><span class="card__top svelte-1nzocng"><span class="card__badges svelte-1nzocng">`);
		if (learnedGrade()) $$renderer.push(`<!--[0--><span class="badge badge--learned" data-testid="cluster-learned-grade"${attr("data-grade", learnedGrade())}>${escape_html(learnedGrade() === "NEEDS_REVIEW" ? t("relation.grade_review") : t("relation.grade_confirmed"))}</span>`);
		else if (cluster.origin === "learned") $$renderer.push(`<!--[1--><span class="badge badge--learned" data-testid="cluster-learned-badge">${escape_html(t("relation.found_by_precise_scan"))}</span>`);
		else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--> <!--[-->`);
		const each_array_1 = ensure_array_like(badges());
		for (let $$index_1 = 0, $$length = each_array_1.length; $$index_1 < $$length; $$index_1++) {
			let trust = each_array_1[$$index_1];
			TrustBadge($$renderer, {
				trust,
				collapseAt: 470
			});
		}
		$$renderer.push(`<!--]--> `);
		if (cluster.introOutro) $$renderer.push(`<!--[0--><span class="card__introoutro svelte-1nzocng" data-testid="cluster-intro-outro-badge">${escape_html(t("timeline.intro_outro_suspect"))}</span>`);
		else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--> `);
		if (compactHiddenBadgeCount() > 0) $$renderer.push(`<!--[0--><span class="card__badge-more svelte-1nzocng">+${escape_html(compactHiddenBadgeCount())}</span>`);
		else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--></span> <span class="card__count svelte-1nzocng">${escape_html(computed().filesCountText)}</span></span> <span class="card__title filename-ellipsis svelte-1nzocng" translate="no"${attr("title", best()?.path)}>`);
		if (bestNameParts().ext) $$renderer.push(`<!--[0--><span class="filename-ellipsis__stem">${escape_html(bestNameParts().stem)}</span>${escape_html(bestNameParts().ext)}`);
		else $$renderer.push(`<!--[-1--><span class="filename-ellipsis__stem">${escape_html(bestNameParts().stem)}</span>`);
		$$renderer.push(`<!--]--></span> <span class="card__sub svelte-1nzocng"${attr("title", subText() || void 0)}>${escape_html(subText())}</span></span> <span class="card__chevron svelte-1nzocng" aria-hidden="true">`);
		Icon($$renderer, { name: "chevron-right" });
		$$renderer.push(`<!----></span></button></div>`);
	});
}
// src/lib/components/lazy-review.ts
function loadCompareView() {
	return import("../../../chunks/CompareView.js").then((m) => m.default);
}
function loadBulkDeleteDialog() {
	return import("../../../chunks/BulkDeleteDialog.js").then((m) => m.default);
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
// src/lib/model/cluster-changes.ts
async function readClusterPage(source, query) {
	let view;
	const rows = await source.listClusters({
		...query,
		onView: (meta) => {
			view = meta;
		}
	});
	return {
		view,
		rows
	};
}
function sameView(first, page) {
	return first?.token === page?.token && first?.revision === page?.revision && first?.total === page?.total;
}
async function readClusterPrefix(source, filter, count, max) {
	for (let attempt = 0; attempt < 2; attempt++) {
		let view;
		let expired = false;
		const rows = await fetchPrefix(count, max, async (offset, limit) => {
			const page = await readClusterPage(source, {
				...filter,
				offset,
				limit
			});
			if (offset === 0) view = page.view;
			if (!sameView(view, page.view)) {
				expired = true;
				return [];
			}
			return page.rows;
		});
		if (!expired) return {
			rows,
			view
		};
	}
	throw new Error("Cluster view expired during refresh");
}
function applyClusterChanges(previous, change) {
	const { view, rows } = previous;
	if (!view || view.total !== rows.length || change.kind === "reset" || change.base !== view.token) return null;
	if (change.kind === "unchanged") return previous;
	const { revision, token, total, upserts, removed } = change;
	if (revision !== view.revision + 1 || token === view.token || total > rows.length + upserts.length) return null;
	const skip = new Set(removed);
	if (skip.size !== removed.length) return null;
	let last = -1;
	for (const { index, summary } of upserts) {
		if (index <= last || index >= total || skip.has(summary.clusterId)) return null;
		skip.add(summary.clusterId);
		last = index;
	}
	const retained = rows.filter((row) => !skip.has(row.clusterId));
	if (retained.length + upserts.length !== total) return null;
	const known = new Set(rows.map((row) => row.clusterId));
	if (known.size !== rows.length || removed.some((id) => !known.has(id))) return null;
	const next = [];
	let pos = 0;
	for (const { index, summary } of upserts) {
		while (next.length < index) next.push(retained[pos++]);
		next.push(summary);
	}
	while (pos < retained.length) next.push(retained[pos++]);
	return {
		view: {
			revision,
			token,
			total
		},
		rows: next
	};
}
// src/lib/model/frame-timing.ts
var FRAME_BUDGET_MS_60FPS = 1e3 / 60;
var FrameTimingBuffer = class {
	capacity;
	buffer = [];
	constructor(capacity) {
		this.capacity = Math.max(1, Math.floor(capacity));
	}
	record(durationMs) {
		if (!Number.isFinite(durationMs) || durationMs < 0) return;
		this.buffer.push(durationMs);
		if (this.buffer.length > this.capacity) this.buffer.splice(0, this.buffer.length - this.capacity);
	}
	samples() {
		return [...this.buffer];
	}
	clear() {
		this.buffer = [];
	}
	stats(budgetMs = FRAME_BUDGET_MS_60FPS) {
		const frames = this.buffer.length;
		if (frames === 0) return {
			frames: 0,
			meanMs: 0,
			p95Ms: 0,
			maxMs: 0,
			droppedFrames: 0,
			droppedFraction: 0
		};
		let sum = 0;
		let max = 0;
		let dropped = 0;
		for (const d of this.buffer) {
			sum += d;
			if (d > max) max = d;
			if (d > budgetMs) dropped += 1;
		}
		return {
			frames,
			meanMs: sum / frames,
			p95Ms: percentile(this.buffer, .95),
			maxMs: max,
			droppedFrames: dropped,
			droppedFraction: dropped / frames
		};
	}
};
function percentile(values, q) {
	if (values.length === 0) return 0;
	const sorted = values.toSorted((a, b) => a - b);
	const rank = Math.ceil(Math.min(1, Math.max(0, q)) * sorted.length);
	return sorted[Math.min(sorted.length - 1, Math.max(0, rank - 1))];
}
// src/lib/stores/reviewBannerStore.ts
var EMPTY = {
	detail: "",
	visible: false,
	ok: true,
	deleteBatchIds: [],
	reviewUndo: null
};
var saved = EMPTY;
var reviewBannerStore = {
	get() {
		return saved;
	},
	save(next) {
		saved = next;
	},
	reset() {
		saved = EMPTY;
	}
};
var cache = /* @__PURE__ */ new Map();
var inFlight = /* @__PURE__ */ new Map();
var cacheGeneration = 0;
function touchCache(groupId, result) {
	cache.delete(groupId);
	cache.set(groupId, result);
	while (cache.size > 512) {
		const oldest = cache.keys().next().value;
		if (oldest !== void 0) cache.delete(oldest);
	}
}
function enqueueBatchChunk(dataSource, chunk) {
	const generation = cacheGeneration;
	const partitionedPromise = dataSource.crossGroupConflicts(chunk).then((conflicts) => {
		const byGroup = /* @__PURE__ */ new Map();
		for (let i = 0; i < chunk.length; i += 1) byGroup.set(chunk[i], []);
		for (let i = 0; i < conflicts.length; i += 1) {
			const c = conflicts[i];
			const seenGroups = /* @__PURE__ */ new Set();
			for (let j = 0; j < c.memberships.length; j += 1) {
				const gid = c.memberships[j].groupId;
				const list = byGroup.get(gid);
				if (list !== void 0 && !seenGroups.has(gid)) {
					seenGroups.add(gid);
					list.push(c);
				}
			}
		}
		if (generation === cacheGeneration) for (const [gid, list] of byGroup) touchCache(gid, list);
		return byGroup;
	});
	const groupPromises = [];
	for (let i = 0; i < chunk.length; i += 1) {
		const gid = chunk[i];
		const groupPromise = partitionedPromise.then((byGroup) => byGroup.get(gid) ?? []).finally(() => {
			if (inFlight.get(gid) === groupPromise) inFlight.delete(gid);
		});
		inFlight.set(gid, groupPromise);
		groupPromises.push(groupPromise);
	}
	return groupPromises;
}
async function fetchClusterCrossGroupConflicts(dataSource, groupIds) {
	const ids = [...new Set(groupIds)];
	if (ids.length === 0) return [];
	const cachedLists = [];
	const promises = [];
	const missingIds = [];
	for (let i = 0; i < ids.length; i += 1) {
		const id = ids[i];
		const cached = cache.get(id);
		if (cached !== void 0) {
			touchCache(id, cached);
			cachedLists.push(cached);
			continue;
		}
		const pending = inFlight.get(id);
		if (pending) {
			promises.push(pending);
			continue;
		}
		missingIds.push(id);
	}
	for (let i = 0; i < missingIds.length; i += 256) {
		const chunk = missingIds.slice(i, i + 256);
		promises.push(...enqueueBatchChunk(dataSource, chunk));
	}
	const fetchedLists = promises.length > 0 ? await Promise.all(promises) : [];
	const byFile = /* @__PURE__ */ new Map();
	const appendLists = (lists) => {
		for (let i = 0; i < lists.length; i += 1) {
			const list = lists[i];
			for (let j = 0; j < list.length; j += 1) {
				const c = list[j];
				const existing = byFile.get(c.fileId);
				if (!existing) byFile.set(c.fileId, {
					...c,
					memberships: [...c.memberships]
				});
				else {
					const seen = new Set(existing.memberships.map((m) => m.groupId));
					for (const m of c.memberships) if (!seen.has(m.groupId)) {
						existing.memberships.push(m);
						seen.add(m.groupId);
					}
				}
			}
		}
	};
	appendLists(cachedLists);
	appendLists(fetchedLists);
	return [...byFile.values()];
}
function clearCrossGroupConflictsCache() {
	cacheGeneration += 1;
	cache.clear();
	inFlight.clear();
}
// src/lib/model/cluster-filter.ts
var immutableMetaCache = /* @__PURE__ */ new WeakMap();
function getImmutableMeta(cluster) {
	const members = cluster.members;
	const cached = immutableMetaCache.get(cluster);
	if (cached !== void 0 && cached.membersRef === members && cached.memberCount === members.length) return cached;
	const lowerParts = new Array(members.length);
	for (let i = 0; i < members.length; i += 1) lowerParts[i] = members[i].path.toLowerCase();
	const meta = {
		membersRef: members,
		memberCount: members.length,
		idStr: String(cluster.clusterId),
		lowerPathsJoined: lowerParts.join("\n")
	};
	immutableMetaCache.set(cluster, meta);
	return meta;
}
var listSearchIndexCache = /* @__PURE__ */ new WeakMap();
function getListSearchIndex(clusters) {
	const n = clusters.length;
	const cached = listSearchIndexCache.get(clusters);
	if (cached !== void 0 && cached.length === n) return cached;
	const searchTexts = new Array(n);
	const membersRefs = new Array(n);
	const memberCounts = new Int32Array(n);
	const byIdStr = /* @__PURE__ */ new Map();
	for (let i = 0; i < n; i += 1) {
		const meta = getImmutableMeta(clusters[i]);
		searchTexts[i] = meta.lowerPathsJoined;
		membersRefs[i] = meta.membersRef;
		memberCounts[i] = meta.memberCount;
		const prev = byIdStr.get(meta.idStr);
		if (prev === void 0) byIdStr.set(meta.idStr, i);
		else if (typeof prev === "number") byIdStr.set(meta.idStr, [prev, i]);
		else prev.push(i);
	}
	const index = {
		length: n,
		searchTexts,
		membersRefs,
		memberCounts,
		byIdStr
	};
	listSearchIndexCache.set(clusters, index);
	return index;
}
function searchTextAt(index, clusters, i) {
	const c = clusters[i];
	if (c.members === index.membersRefs[i] && c.members.length === index.memberCounts[i]) return index.searchTexts[i];
	const meta = getImmutableMeta(c);
	index.searchTexts[i] = meta.lowerPathsJoined;
	index.membersRefs[i] = meta.membersRef;
	index.memberCounts[i] = meta.memberCount;
	return meta.lowerPathsJoined;
}
var lastPrefixSearch = null;
function mergeSortedIdMatches(clusters, pathMatchIndices, extraIdIndices) {
	if (extraIdIndices.length === 0) {
		const out = new Array(pathMatchIndices.length);
		for (let k = 0; k < pathMatchIndices.length; k += 1) out[k] = clusters[pathMatchIndices[k]];
		return out;
	}
	const out = [];
	let p = 0;
	let e = 0;
	while (p < pathMatchIndices.length && e < extraIdIndices.length) {
		const pi = pathMatchIndices[p];
		const ei = extraIdIndices[e];
		if (pi < ei) {
			out.push(clusters[pi]);
			p += 1;
		} else if (ei < pi) {
			out.push(clusters[ei]);
			e += 1;
		} else {
			out.push(clusters[pi]);
			p += 1;
			e += 1;
		}
	}
	while (p < pathMatchIndices.length) {
		out.push(clusters[pathMatchIndices[p]]);
		p += 1;
	}
	while (e < extraIdIndices.length) {
		out.push(clusters[extraIdIndices[e]]);
		e += 1;
	}
	return out;
}
function hasSelectedFiles(cluster, mode = "archival") {
	if (cluster.members.length <= 1) return false;
	return defaultClusterSelection(cluster, mode).size > 0;
}
function isResolvedGroup(cluster) {
	return cluster.members.length <= 1;
}
function filterClusters(clusters, options) {
	const { onlyWithSelected = false, hideResolved = false, searchQuery = "", bestCopyMode = "archival" } = options;
	const q = searchQuery.trim().toLowerCase();
	if (!hideResolved && !onlyWithSelected && !q) return clusters;
	if (q && !q.includes("\n")) {
		const index = getListSearchIndex(clusters);
		const idRaw = index.byIdStr.get(q);
		const extraIdIndices = [];
		if (idRaw !== void 0) {
			if (typeof idRaw === "number") {
				const c = clusters[idRaw];
				if ((!hideResolved || !isResolvedGroup(c)) && (!onlyWithSelected || hasSelectedFiles(c, bestCopyMode))) extraIdIndices.push(idRaw);
			} else for (let k = 0; k < idRaw.length; k += 1) {
				const idx = idRaw[k];
				const c = clusters[idx];
				if ((!hideResolved || !isResolvedGroup(c)) && (!onlyWithSelected || hasSelectedFiles(c, bestCopyMode))) extraIdIndices.push(idx);
			}
		}
		const canReusePrefix = lastPrefixSearch !== null && lastPrefixSearch.clustersRef.deref() === clusters && lastPrefixSearch.length === clusters.length && lastPrefixSearch.hideResolved === hideResolved && lastPrefixSearch.onlyWithSelected === onlyWithSelected && lastPrefixSearch.bestCopyMode === bestCopyMode && q.length >= lastPrefixSearch.query.length && q.startsWith(lastPrefixSearch.query);
		const nextPathIndices = [];
		if (canReusePrefix) {
			const prevIndices = lastPrefixSearch.pathMatchIndices;
			for (let k = 0; k < prevIndices.length; k += 1) {
				const i = prevIndices[k];
				const cluster = clusters[i];
				if (hideResolved && isResolvedGroup(cluster)) continue;
				if (onlyWithSelected && !hasSelectedFiles(cluster, bestCopyMode)) continue;
				if (searchTextAt(index, clusters, i).includes(q)) nextPathIndices.push(i);
			}
		} else for (let i = 0; i < clusters.length; i += 1) {
			const cluster = clusters[i];
			if (hideResolved && isResolvedGroup(cluster)) continue;
			if (onlyWithSelected && !hasSelectedFiles(cluster, bestCopyMode)) continue;
			if (searchTextAt(index, clusters, i).includes(q)) nextPathIndices.push(i);
		}
		lastPrefixSearch = {
			clustersRef: new WeakRef(clusters),
			length: clusters.length,
			hideResolved,
			onlyWithSelected,
			bestCopyMode,
			query: q,
			pathMatchIndices: nextPathIndices
		};
		return mergeSortedIdMatches(clusters, nextPathIndices, extraIdIndices);
	}
	const out = [];
	for (let i = 0; i < clusters.length; i += 1) {
		const cluster = clusters[i];
		if (hideResolved && isResolvedGroup(cluster)) continue;
		if (onlyWithSelected && !hasSelectedFiles(cluster, bestCopyMode)) continue;
		if (q) {
			const meta = getImmutableMeta(cluster);
			if (meta.idStr !== q) {
				let matched = false;
				const paths = meta.lowerPathsJoined.split("\n");
				for (let j = 0; j < paths.length; j += 1) if (paths[j].includes(q)) {
					matched = true;
					break;
				}
				if (!matched) continue;
			}
		}
		out.push(cluster);
	}
	return out;
}
// src/routes/(app)/+page.svelte
function _page($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		const PAGE_SIZE = 30;
		const BASE_ROW_HEIGHT = 140;
		const FRAME_TIMING_SAMPLE_CAPACITY = 120;
		const LIST_MIN_WIDTH = 300;
		const DETAIL_MIN_WIDTH = 390;
		const SPLITTER_WIDTH = 6;
		const initialView = readReviewView(page.url.searchParams);
		let filter = initialView.trust ?? "ALL";
		const REVIEW_TAB_KEY = "dupesift.reviewTab";
		const reviewTabs = [
			{
				id: "UNREVIEWED",
				key: "review.status_unreviewed"
			},
			{
				id: "HOLD",
				key: "review.status_hold"
			},
			{
				id: "DONE",
				key: "review.status_done"
			}
		];
		function loadReviewTab() {
			const saved = safeStorageGet(REVIEW_TAB_KEY);
			if (reviewTabs.some((t) => t.id === saved)) return saved;
			return "UNREVIEWED";
		}
		function saveReviewTab(next) {
			if (next !== "ALL") safeStorageSet(REVIEW_TAB_KEY, next);
		}
		let review = initialView.review ?? loadReviewTab();
		function reviewArg(rev = review) {
			return rev === "ALL" ? void 0 : rev;
		}
		function viewKey() {
			return `${filter}|${review}|${serverSearch}|${serverSort() ?? ""}`;
		}
		function listArgs() {
			return {
				search: serverSearch || void 0,
				sort: serverSort()
			};
		}
		const MAX_LIST_LIMIT = 1e4;
		function listPrefix(trust, rev, count) {
			return readClusterPrefix(dataSource, {
				trust,
				review: reviewArg(rev),
				...listArgs()
			}, count, MAX_LIST_LIMIT);
		}
		let pageView;
		let serverWindow;
		function rememberWindow(window, displayed) {
			const { view, rows } = window;
			pageView = rows === displayed ? view : void 0;
			serverWindow = view && rows.length === view.total ? window : void 0;
		}
		let clusters = [];
		const shownClusterIds = new ClusterIdTracker();
		function replaceClusters(next, generation) {
			clusters = next;
			shownClusterIds.replace(next, generation);
		}
		function appendUniqueClusters(incoming, generation) {
			const merged = shownClusterIds.appendUnique(clusters, incoming, generation);
			if (merged.addedCount > 0) clusters = merged.clusters;
			return merged.addedCount;
		}
		let listScrollTop = 0;
		let restoredListScrollTop = 0;
		snapshot({
			id: "review-list-scroll",
			capture: () => listScrollTop,
			restore: (value) => {
				restoredListScrollTop = value;
			}
		});
		let total = 0;
		let loading = false;
		let replacingList = false;
		const showInitialLoading = delayedFlag(() => loading && total === 0);
		let trustCounts = {};
		let reviewCounts = {};
		let searchQuery = initialView.query ?? "";
		let onlyWithSelected = initialView.onlyWithSelected ?? false;
		let hideResolved = initialView.hideResolved ?? false;
		function isClipOnlySort(mode) {
			return mode === "match_rate_desc" || mode === "match_rate_asc";
		}
		function normalizeSortForFilter(nextFilter, mode) {
			return nextFilter !== "POSSIBLE" && isClipOnlySort(mode) ? "default" : mode;
		}
		let sortMode = normalizeSortForFilter(initialView.trust ?? "ALL", initialView.sort ?? "default");
		let serverSearch = run(() => searchQuery.trim());
		const serverSort = derived(() => sortMode === "default" ? void 0 : sortMode);
		let lastServerListKey = run(() => `${serverSearch}|${serverSort() ?? ""}`);
		let searchUrlTimer = null;
		let pendingSearchUrlView = null;
		run(() => `${filter}|${review}|${sortMode}|${onlyWithSelected}|${hideResolved}`);
		let selfShallowSyncCount = 0;
		function syncReviewUrlNow(view) {
			const current = new URL(location.href);
			const next = writeReviewView(current.searchParams, view);
			if (next.toString() === current.searchParams.toString()) return;
			current.search = next.toString();
			selfShallowSyncCount += 1;
			try {
				goto(current, {
					state: page.state,
					shallow: true,
					replace: true
				}).catch(() => {
					selfShallowSyncCount = Math.max(0, selfShallowSyncCount - 1);
				});
			} catch {
				selfShallowSyncCount = Math.max(0, selfShallowSyncCount - 1);
			}
		}
		function cancelPendingSearchUrlSync() {
			if (searchUrlTimer !== null) {
				clearTimeout(searchUrlTimer);
				searchUrlTimer = null;
			}
			pendingSearchUrlView = null;
		}
		function flushPendingSearchUrlSync() {
			if (searchUrlTimer === null || pendingSearchUrlView === null) return;
			const view = pendingSearchUrlView;
			clearTimeout(searchUrlTimer);
			searchUrlTimer = null;
			pendingSearchUrlView = null;
			if (typeof location !== "undefined" && location.pathname === "/") syncReviewUrlNow(view);
		}
		onDestroy(() => {
			groupLoadGeneration += 1;
			flushPendingSearchUrlSync();
		});
		afterNavigate((navigation) => {
			if (navigation.type === "goto" && selfShallowSyncCount > 0) {
				selfShallowSyncCount -= 1;
				return;
			}
			if (navigation.type !== "link" && navigation.type !== "popstate" && navigation.type !== "goto") return;
			cancelPendingSearchUrlSync();
			const view = readReviewView(navigation.to?.url.searchParams ?? page.url.searchParams);
			const nextQuery = view.query ?? "";
			const nextServerSearch = nextQuery.trim();
			const nextFilter = view.trust ?? "ALL";
			const nextSort = normalizeSortForFilter(nextFilter, view.sort ?? "default");
			const nextServerSort = nextSort === "default" ? void 0 : nextSort;
			const nextReview = view.review ?? loadReviewTab();
			const filterOrReviewChanged = nextFilter !== filter || nextReview !== review;
			const nextServerListKey = `${nextServerSearch}|${nextServerSort ?? ""}`;
			const serverListChanged = nextServerListKey !== lastServerListKey;
			searchQuery = nextQuery;
			serverSearch = nextServerSearch;
			sortMode = nextSort;
			onlyWithSelected = view.onlyWithSelected ?? false;
			hideResolved = view.hideResolved ?? false;
			filter = nextFilter;
			review = nextReview;
			`${nextFilter}${nextReview}${nextSort}${onlyWithSelected}${hideResolved}`;
			lastServerListKey = nextServerListKey;
			if (filterOrReviewChanged) reload();
			else if (serverListChanged) reload({ keepSelection: true });
		});
		let pendingNew = 0;
		const introOutroSplit = derived(() => partitionClustersByIntroOutro(clusters));
		const visibleClusters = derived(() => introOutroVisibilityStore.shown ? clusters : introOutroSplit().visible);
		const activeBestCopyMode = derived(() => settingsStore.current.bestCopyMode);
		const displayedClusters = derived(() => filterClusters(visibleClusters(), {
			onlyWithSelected,
			hideResolved,
			searchQuery,
			bestCopyMode: activeBestCopyMode()
		}));
		const hiddenIntroOutroCount = derived(() => introOutroSplit().hidden.length);
		let selectedCluster = null;
		let selectedOverlaps = [];
		let selectedConflicts = [];
		let rootFontPx = 16;
		const rowHeight = derived(() => Math.max(BASE_ROW_HEIGHT, Math.round(BASE_ROW_HEIGHT * (rootFontPx / 16))));
		const compareViewLoader = createLazyComponent(() => loadCompareView());
		const LoadedCompareView = derived(() => compareViewLoader.component);
		const bulkDeleteDialogLoader = createLazyComponent(() => loadBulkDeleteDialog());
		const LoadedBulkDeleteDialog = derived(() => bulkDeleteDialogLoader.component);
		const listBounds = derived(() => ({
			min: LIST_MIN_WIDTH,
			max: Math.max(LIST_MIN_WIDTH, 300)
		}));
		const effectiveListWidth = derived(() => null);
		const isSinglePane = derived(() => false);
		const progressSnapshot = derived(() => progressStore.snapshot);
		let lastGroupsRevision = null;
		const savedBanner = reviewBannerStore.get();
		let undoBatchIds = [...savedBanner.deleteBatchIds];
		let undoBannerDetail = savedBanner.detail;
		let undoBannerVisible = savedBanner.visible;
		let undoBannerOk = savedBanner.ok;
		let undoInProgress = false;
		let decisionBanner = savedBanner.decision;
		let notice = "";
		let shortcutsOpen = false;
		let moreFiltersOpen = false;
		let reviewUndo = savedBanner.reviewUndo;
		onDestroy(() => {});
		let bulkSelectedIds = /* @__PURE__ */ new Set();
		let bulkTargetClusterIds = /* @__PURE__ */ new Set();
		let bulkDialogOpen = false;
		let bulkProgress = null;
		let bulkPlan = null;
		let bulkConflicts = [];
		let bulkPlanChangedNotice = "";
		let bulkMode = "trash";
		let bulkPolicy = "archival";
		let bulkRecomputing = false;
		let bulkPolicyRequestId = 0;
		let bulkBusy = false;
		let openingBulk = false;
		let deciding = false;
		const EMPTY_BULK_PLAN = {
			clusterCount: 0,
			skippedClusterIds: [],
			toDelete: [],
			kept: [],
			reclaimedBytes: 0,
			perCluster: []
		};
		let reloadInFlight = null;
		let groupRefreshInFlight = null;
		let relistInFlight = 0;
		let groupLoadGeneration = 0;
		let selectionRequestId = 0;
		new FrameTimingBuffer(FRAME_TIMING_SAMPLE_CAPACITY);
		derived(() => progressSnapshot() ? isScanning(progressSnapshot()) : false);
		async function selectCluster(cluster) {
			const requestId = ++selectionRequestId;
			selectedCluster = cluster;
			selectedOverlaps = [];
			selectedConflicts = [];
			try {
				const gids = clusterOverlapGroupIds(cluster);
				const [overlaps, conflicts] = await Promise.all([dataSource.partialOverlaps(gids), fetchClusterCrossGroupConflicts(dataSource, gids)]);
				if (requestId === selectionRequestId) {
					selectedOverlaps = overlaps;
					selectedConflicts = conflicts;
				}
			} catch (err) {
				if (requestId === selectionRequestId) errorStore.reportError(err);
			}
		}
		function findClusterByGroupId(list, groupId) {
			return list.find((c) => c.members.some((m) => m.groupId === groupId));
		}
		let navigationId = 0;
		async function navigateToGroup(groupId) {
			const request = ++navigationId;
			const generation = groupLoadGeneration;
			const selection = selectionRequestId;
			const query = searchQuery;
			const stale = () => request !== navigationId || generation !== groupLoadGeneration || selection !== selectionRequestId || query !== searchQuery;
			notice = "";
			const visible = findClusterByGroupId(displayedClusters(), groupId);
			if (visible) {
				await selectCluster(visible);
				return;
			}
			try {
				for (const tab of reviewTabs.toSorted((a, b) => Number(b.id === review) - Number(a.id === review))) {
					const rows = [];
					let view;
					const count = await dataSource.countClusters(void 0, tab.id);
					if (stale()) return;
					while (rows.length < count) {
						const page = await readClusterPage(dataSource, {
							review: tab.id,
							offset: rows.length,
							limit: Math.min(MAX_LIST_LIMIT, count - rows.length)
						});
						if (stale()) return;
						if (!rows.length) view = page.view;
						if (!sameView(view, page.view)) throw new Error("Cluster view changed");
						if (!page.rows.length) break;
						const target = findClusterByGroupId(page.rows, groupId);
						rows.push(...page.rows);
						if (!target) continue;
						filter = "ALL";
						review = tab.id;
						saveReviewTab(review);
						searchQuery = serverSearch = "";
						sortMode = "default";
						lastServerListKey = "|";
						hideResolved = onlyWithSelected = false;
						if (target.introOutro) introOutroVisibilityStore.set(true);
						bulkSelectedIds = /* @__PURE__ */ new Set();
						total = view?.total ?? count;
						replaceClusters(rows, ++groupLoadGeneration);
						rememberWindow({
							rows,
							view
						}, rows);
						lastGroupsRevision = view?.revision ?? null;
						pendingNew = 0;
						loading = replacingList = listError = false;
						loadedOk = true;
						clearCrossGroupConflictsCache();
						refreshTabCounts(filter, review);
						notice = t("review.goto_found", { tab: t(tab.key) });
						await /* @__PURE__ */ tick();
						if (request !== navigationId || generation + 1 !== groupLoadGeneration) return;
						await selectCluster(target);
						return;
					}
				}
				notice = t("review.goto_group_not_found", { groupId });
			} catch {
				if (!stale()) notice = t("review.goto_failed");
			}
		}
		const tabs = [
			{
				id: "ALL",
				key: "review.tab_all",
				icon: "all"
			},
			{
				id: "EXACT",
				key: "review.tab_exact",
				icon: "exact"
			},
			{
				id: "VERY_LIKELY",
				key: "review.tab_very_likely",
				shortKey: "review.tab_very_likely_short",
				icon: "reencode"
			},
			{
				id: "POSSIBLE",
				key: "review.tab_possible",
				shortKey: "review.tab_possible_short",
				icon: "possible"
			}
		];
		function trustArg() {
			return filter === "ALL" ? void 0 : filter;
		}
		const resolveThumbnailUrl = dataSource.thumbnailUrl ? (fileId, revision, timestampMs) => dataSource.thumbnailUrl(fileId, revision, timestampMs) : void 0;
		function loadThumbnail(fileId, signal, revision, timestampMs) {
			return dataSource.fetchThumbnail(fileId, signal, revision, timestampMs);
		}
		function loadComparisonEvidence(left, right, signal) {
			return dataSource.comparisonEvidence(left, right, signal);
		}
		let loadedOk = false;
		let listError = false;
		let appendFailed = false;
		let tabCountRequestId = 0;
		function applyTabCounts(counts) {
			trustCounts = {
				ALL: counts.all,
				EXACT: counts.exact,
				VERY_LIKELY: counts.veryLikely,
				POSSIBLE: counts.possible
			};
			reviewCounts = {
				UNREVIEWED: counts.unreviewed,
				HOLD: counts.hold,
				DONE: counts.done
			};
		}
		async function refreshTabCounts(currentFilter, currentReview) {
			const requestId = ++tabCountRequestId;
			try {
				const trustArgForFilter = currentFilter === "ALL" ? void 0 : currentFilter;
				const counts = await dataSource.clusterTabCounts(trustArgForFilter, currentReview === "ALL" ? "UNREVIEWED" : currentReview);
				if (requestId === tabCountRequestId && filter === currentFilter && review === currentReview) {
					if (currentReview === "ALL") {
						trustCounts = {};
						reviewCounts = {
							UNREVIEWED: counts.unreviewed,
							HOLD: counts.hold,
							DONE: counts.done
						};
					} else applyTabCounts(counts);
				}
			} catch {}
		}
		async function reload(options = {}) {
			const generation = ++groupLoadGeneration;
			const previous = reloadInFlight;
			if (previous) await previous;
			if (generation !== groupLoadGeneration) return;
			const request = performReload(generation, viewKey(), trustArg(), progressSnapshot()?.groupsRevision ?? null, options.keepSelection ?? false);
			reloadInFlight = request;
			try {
				await request;
			} finally {
				if (reloadInFlight === request) reloadInFlight = null;
			}
		}
		async function performReload(generation, requestedFilter, requestedTrust, requestedRevision, keepSelection) {
			loading = true;
			replacingList = true;
			try {
				if (!keepSelection) {
					selectionRequestId += 1;
					selectedCluster = null;
					selectedOverlaps = [];
					selectedConflicts = [];
				}
				const args = listArgs();
				const requestedReview = reviewArg();
				const [nextTotal, nextClusters] = await Promise.all([dataSource.countClusters(requestedTrust, requestedReview, args.search), readClusterPage(dataSource, {
					trust: requestedTrust,
					review: requestedReview,
					limit: PAGE_SIZE,
					offset: 0,
					...args
				})]);
				if (generation !== groupLoadGeneration || requestedFilter !== viewKey()) return;
				total = nextClusters.view?.total ?? nextTotal;
				if (!args.search && review !== "ALL") {
					trustCounts = {
						...trustCounts,
						[filter]: total
					};
					reviewCounts = {
						...reviewCounts,
						[review]: total
					};
				}
				refreshTabCounts(filter, review);
				replaceClusters(nextClusters.rows, generation);
				rememberWindow(nextClusters, clusters);
				pendingNew = 0;
				loadedOk = true;
				listError = false;
				lastGroupsRevision = nextClusters.view?.revision ?? requestedRevision;
				clearCrossGroupConflictsCache();
			} catch (err) {
				if (generation === groupLoadGeneration) {
					warnCode("cluster reload failed", err);
					loadedOk = false;
					appendFailed = false;
					listError = true;
				}
			} finally {
				if (generation === groupLoadGeneration) {
					loading = false;
					replacingList = false;
				}
			}
		}
		async function refreshGroupList() {
			if (groupRefreshInFlight) return groupRefreshInFlight;
			if (loading || reloadInFlight || relistInFlight > 0) return;
			const request = performGroupRefresh();
			groupRefreshInFlight = request;
			try {
				await request;
			} finally {
				if (groupRefreshInFlight === request) groupRefreshInFlight = null;
			}
		}
		async function performGroupRefresh() {
			const generation = groupLoadGeneration;
			const requestedFilter = viewKey();
			const requestedTrust = trustArg();
			const groupsRevision = progressSnapshot()?.groupsRevision ?? null;
			if (canSkipGroupRefresh(groupsRevision, lastGroupsRevision)) return;
			const revisionChanged = groupsRevision !== null && groupsRevision !== lastGroupsRevision;
			if (!revisionChanged && selectedCluster !== null) return;
			const stale = () => generation !== groupLoadGeneration || requestedFilter !== viewKey();
			const args = listArgs();
			const requestedReview = reviewArg();
			const baseline = serverWindow;
			loading = true;
			try {
				let window = null;
				let counts;
				if (revisionChanged && baseline?.view && requestedReview !== void 0) try {
					const change = await dataSource.clusterChanges({
						trust: requestedTrust,
						review: requestedReview,
						...args
					}, baseline.view.token);
					if (stale() || baseline !== serverWindow) return;
					window = applyClusterChanges(baseline, change);
					if (window && change.kind === "delta") counts = change.counts;
				} catch {}
				if (stale()) return;
				if (!window) {
					const newTotal = await dataSource.countClusters(requestedTrust, requestedReview, args.search);
					if (stale()) return;
					const scanning = progressSnapshot() ? isScanning(progressSnapshot()) : false;
					if (!revisionChanged && !shouldRefreshGroups(total, newTotal, scanning, selectedCluster !== null, false)) {
						total = newTotal;
						return;
					}
					window = await listPrefix(requestedTrust, review, refreshLimit(PAGE_SIZE, baseline?.rows.length ?? clusters.length));
					if (stale()) return;
					total = window.view?.total ?? newTotal;
				} else total = window.rows.length;
				const merged = mergeStable(clusters, window.rows);
				if (!clustersEqual(clusters, merged.clusters)) replaceClusters(merged.clusters, generation);
				rememberWindow(window, clusters);
				pruneBulkSelection(merged.clusters);
				pendingNew = merged.newCount;
				loadedOk = true;
				lastGroupsRevision = window.view?.revision ?? groupsRevision;
				clearCrossGroupConflictsCache();
				listError = false;
				if (counts) {
					tabCountRequestId++;
					applyTabCounts(counts);
				} else refreshTabCounts(filter, review);
			} catch (err) {
				if (generation === groupLoadGeneration && requestedFilter === viewKey()) {
					warnCode("group list refresh failed", err);
					appendFailed = false;
					listError = true;
				}
			} finally {
				if (generation === groupLoadGeneration) loading = false;
			}
		}
		async function loadMore() {
			if (loading || clusters.length >= total) return;
			const generation = groupLoadGeneration;
			const requestedFilter = viewKey();
			const requestedTrust = trustArg();
			const offset = clusters.length;
			loading = true;
			try {
				const page = await readClusterPage(dataSource, {
					trust: requestedTrust,
					review: reviewArg(),
					limit: PAGE_SIZE,
					offset,
					...listArgs()
				});
				if (generation !== groupLoadGeneration || requestedFilter !== viewKey()) return;
				const addedCount = appendUniqueClusters(page.rows, generation);
				if (!sameView(pageView, page.view) || addedCount !== page.rows.length) pageView = void 0;
				rememberWindow({
					view: pageView,
					rows: clusters
				}, clusters);
				listError = false;
			} catch (err) {
				if (generation === groupLoadGeneration) {
					warnCode("load more failed", err);
					appendFailed = true;
					listError = true;
				}
			} finally {
				if (generation === groupLoadGeneration) loading = false;
			}
		}
		function pruneBulkSelection(validClusters) {
			if (bulkSelectedIds.size === 0) return;
			const validIds = /* @__PURE__ */ new Set();
			for (let i = 0; i < validClusters.length; i += 1) validIds.add(validClusters[i].clusterId);
			let changed = false;
			for (const id of bulkSelectedIds) if (!validIds.has(id)) {
				changed = true;
				break;
			}
			if (changed) {
				const next = /* @__PURE__ */ new Set();
				for (const id of bulkSelectedIds) if (validIds.has(id)) next.add(id);
				bulkSelectedIds = next;
			}
		}
		async function relistCurrentView() {
			const generation = ++groupLoadGeneration;
			const requestedFilter = viewKey();
			const requestedTrust = trustArg();
			const requestedReview = review;
			relistInFlight += 1;
			try {
				await progressStore.refreshAfterControl(false);
				if (generation !== groupLoadGeneration || requestedFilter !== viewKey()) return false;
				const requestedRevision = progressSnapshot()?.groupsRevision ?? null;
				const [nextTotal, nextClusters] = await Promise.all([dataSource.countClusters(requestedTrust, reviewArg(requestedReview), listArgs().search), listPrefix(requestedTrust, requestedReview, refreshLimit(PAGE_SIZE, clusters.length))]);
				if (generation !== groupLoadGeneration || requestedFilter !== viewKey()) return false;
				total = nextClusters.view?.total ?? nextTotal;
				replaceClusters(nextClusters.rows, generation);
				rememberWindow(nextClusters, clusters);
				pendingNew = 0;
				pruneBulkSelection(nextClusters.rows);
				lastGroupsRevision = nextClusters.view?.revision ?? requestedRevision;
				clearCrossGroupConflictsCache();
				refreshTabCounts(filter, review);
				return true;
			} finally {
				relistInFlight -= 1;
				if (generation === groupLoadGeneration) {
					loading = false;
					replacingList = false;
				}
			}
		}
		async function relistAndAdvance(target, keepIfPresent) {
			const before = displayedClusters();
			if (!await relistCurrentView()) return;
			if (selectedCluster?.clusterId !== target.clusterId) return;
			const same = clusters.find((c) => c.clusterId === target.clusterId);
			if (keepIfPresent && same) {
				await selectCluster(same);
				return;
			}
			const next = nextClusterAfter(before, displayedClusters(), target.clusterId);
			if (next) await selectCluster(next);
			else {
				selectionRequestId += 1;
				selectedCluster = null;
				selectedOverlaps = [];
				selectedConflicts = [];
			}
		}
		function decisionLabel(decision) {
			return decision === "keep_both" ? t("compare.mark_done") : decision === "hold" ? t("compare.mark_hold") : decision === "not_duplicate" ? t("compare.mark_not_dup") : t("compare.mark_unreviewed");
		}
		async function snapshotReviewPairs(groups) {
			try {
				const decisions = [];
				for (let i = 0; i < groups.length; i += BULK_DECIDE_BATCH_LIMIT) decisions.push(...await dataSource.reviewPairDecisions(groups.slice(i, i + BULK_DECIDE_BATCH_LIMIT)));
				return {
					groups,
					decisions
				};
			} catch (err) {
				warnCode("review pair snapshot failed", err);
				return null;
			}
		}
		async function decide(decision) {
			const target = selectedCluster;
			if (!target || deciding) return;
			deciding = true;
			const fileIds = target.members.map((m) => m.fileId);
			try {
				const undo = await snapshotReviewPairs([fileIds]);
				if (decision) await dataSource.setReviewDecision(fileIds, decision);
				else await dataSource.clearReviewDecision(fileIds);
				reviewUndo = undo;
				decisionBanner = {
					detail: t("review.undo_status_change", {
						count: 1,
						status: decisionLabel(decision)
					}),
					ok: true
				};
				await relistAndAdvance(target, false);
			} catch (err) {
				errorStore.reportError(err);
			} finally {
				deciding = false;
			}
		}
		async function deleteClusterFiles(cluster, fileIds, mode) {
			const requests = buildClusterDeleteRequests(cluster, fileIds, selectedConflicts, activeBestCopyMode());
			return executeDeleteRequests(requests, mode, async (...args) => {
				try {
					return await dataSource.deleteFiles(...args);
				} finally {
					clearCrossGroupConflictsCache();
				}
			});
		}
		async function execute(fileIds, mode) {
			const target = selectedCluster;
			if (!target) {
				const detail = t("review.delete_none_selected");
				errorStore.reportError(new Error(detail));
				return {
					ok: false,
					removedFileIds: [],
					reclaimedBytes: 0,
					detail,
					rejectCode: null
				};
			}
			const result = await deleteClusterFiles(target, fileIds, mode);
			if (result.removedFileIds.length > 0) {
				undoBatchIds = result.batchIds;
				undoBannerDetail = result.detail || t("review.deleted_success");
				undoBannerOk = result.ok;
				undoBannerVisible = true;
			}
			if (result.uncertainSideEffect && result.removedFileIds.length === 0) {
				undoBatchIds = [];
				undoBannerDetail = result.detail || t("review.delete_error_generic");
				undoBannerOk = false;
				undoBannerVisible = true;
			}
			if (result.removedFileIds.length > 0 || result.uncertainSideEffect) try {
				await relistAndAdvance(target, true);
			} catch (err) {
				errorStore.reportError(err);
				return {
					ok: result.removedFileIds.length > 0 || result.uncertainSideEffect,
					removedFileIds: result.removedFileIds,
					reclaimedBytes: result.reclaimedBytes,
					detail: result.detail.trim() || t("review.deleted_success"),
					rejectCode: null
				};
			}
			if (!result.ok && result.rejectCode === null && result.removedFileIds.length === 0) errorStore.reportError(new Error(result.detail || t("review.delete_failed")));
			return {
				ok: result.ok || result.removedFileIds.length > 0 || result.uncertainSideEffect,
				removedFileIds: result.removedFileIds,
				reclaimedBytes: result.reclaimedBytes,
				detail: result.detail.trim() || t("review.delete_nothing"),
				rejectCode: result.rejectCode
			};
		}
		const displayedClusterIndexCache = /* @__PURE__ */ new WeakMap();
		function getDisplayedClusterIndex(list) {
			let map = displayedClusterIndexCache.get(list);
			if (!map) {
				map = /* @__PURE__ */ new Map();
				for (let i = 0; i < list.length; i += 1) map.set(list[i].clusterId, i);
				displayedClusterIndexCache.set(list, map);
			}
			return map;
		}
		const selectedDisplayedCount = derived(() => {
			if (bulkSelectedIds.size === 0) return 0;
			const index = getDisplayedClusterIndex(displayedClusters());
			let count = 0;
			for (const clusterId of bulkSelectedIds) if (index.has(clusterId)) count += 1;
			return count;
		});
		const allLoadedSelected = derived(() => displayedClusters().length > 0 && selectedDisplayedCount() === displayedClusters().length);
		const BULK_DECIDE_BATCH_LIMIT = 500;
		const BULK_DELETE_CHUNK = 20;
		function clearSelectedIfMissing() {
			if (selectedCluster && !clusters.some((c) => c.clusterId === selectedCluster?.clusterId)) {
				selectionRequestId += 1;
				selectedCluster = null;
				selectedOverlaps = [];
				selectedConflicts = [];
			}
		}
		function toggleBulkSelect(cluster) {
			const next = new Set(bulkSelectedIds);
			if (next.has(cluster.clusterId)) next.delete(cluster.clusterId);
			else next.add(cluster.clusterId);
			bulkSelectedIds = next;
		}
		function sameFileIdSet(a, b) {
			if (a.length !== b.length) return false;
			const setA = new Set(a.map((item) => item.fileId));
			if (setA.size !== b.length) return false;
			for (const item of b) if (!setA.has(item.fileId)) return false;
			return true;
		}
		async function changeBulkPolicy(nextPolicy) {
			if (bulkBusy || !bulkDialogOpen || nextPolicy === bulkPolicy) return;
			const targetIds = bulkTargetClusterIds.size > 0 ? bulkTargetClusterIds : bulkSelectedIds;
			const targets = clusters.filter((c) => targetIds.has(c.clusterId));
			if (targets.length === 0) return;
			const requestId = ++bulkPolicyRequestId;
			const generation = groupLoadGeneration;
			const requestedFilter = viewKey();
			const nextPlan = planBulkDeletion(targets, bulkMode, nextPolicy);
			bulkPolicy = nextPolicy;
			bulkPlan = nextPlan;
			bulkPlanChangedNotice = "";
			bulkRecomputing = true;
			try {
				const groupIds = nextPlan.perCluster.flatMap(({ cluster }) => cluster.members.map((member) => member.groupId));
				const conflicts = await fetchClusterCrossGroupConflicts(dataSource, groupIds);
				if (requestId !== bulkPolicyRequestId || generation !== groupLoadGeneration || requestedFilter !== viewKey() || !bulkDialogOpen) return;
				const deletingIds = new Set(nextPlan.toDelete.map((item) => item.fileId));
				bulkConflicts = conflicts.filter((conflict) => deletingIds.has(conflict.fileId));
			} catch (err) {
				if (requestId === bulkPolicyRequestId && bulkDialogOpen) errorStore.reportError(err);
			} finally {
				if (requestId === bulkPolicyRequestId) bulkRecomputing = false;
			}
		}
		async function confirmBulkDelete(excludedClusterIds) {
			if (bulkBusy || bulkRecomputing) return;
			const targetIds = bulkTargetClusterIds.size > 0 ? bulkTargetClusterIds : bulkSelectedIds;
			const allTargets = clusters.filter((c) => targetIds.has(c.clusterId));
			const fullPlan = allTargets.length > 0 ? planBulkDeletion(allTargets, bulkMode, bulkPolicy) : null;
			if (!fullPlan || fullPlan.perCluster.length === 0) {
				bulkPlanChangedNotice = "";
				bulkDialogOpen = false;
				bulkSelectedIds = /* @__PURE__ */ new Set();
				bulkTargetClusterIds = /* @__PURE__ */ new Set();
				bulkConflicts = [];
				notice = t("bulk_dialog.desc_empty");
				return;
			}
			if (!bulkPlan || !sameFileIdSet(fullPlan.toDelete, bulkPlan.toDelete)) {
				const generation = groupLoadGeneration;
				const requestedFilter = viewKey();
				bulkBusy = true;
				try {
					const groupIds = fullPlan.perCluster.flatMap(({ cluster }) => cluster.members.map((member) => member.groupId));
					const conflicts = await fetchClusterCrossGroupConflicts(dataSource, groupIds);
					if (generation !== groupLoadGeneration || requestedFilter !== viewKey() || !bulkDialogOpen) return;
					const deletingIds = new Set(fullPlan.toDelete.map((item) => item.fileId));
					bulkConflicts = conflicts.filter((conflict) => deletingIds.has(conflict.fileId));
					bulkPlan = fullPlan;
					bulkPlanChangedNotice = t("bulk_dialog.plan_changed_reconfirm");
				} catch (err) {
					if (generation === groupLoadGeneration && requestedFilter === viewKey()) errorStore.reportError(err);
				} finally {
					bulkBusy = false;
				}
				return;
			}
			const plan = excludedClusterIds && excludedClusterIds.size > 0 ? planBulkDeletion(allTargets.filter((c) => !excludedClusterIds.has(c.clusterId)), bulkMode, bulkPolicy) : fullPlan;
			if (plan.perCluster.length === 0) {
				bulkPlanChangedNotice = "";
				bulkDialogOpen = false;
				return;
			}
			bulkBusy = true;
			let totalRemoved = 0;
			let totalReclaimed = 0;
			let anyFailed = false;
			const requests = buildBulkDeleteRequests(plan, bulkConflicts, bulkPolicy);
			let firstFailureDetail = "";
			const outcomes = [];
			bulkProgress = {
				done: 0,
				total: requests.length
			};
			try {
				for (let start = 0; start < requests.length; start += BULK_DELETE_CHUNK) {
					const chunk = requests.slice(start, start + BULK_DELETE_CHUNK);
					outcomes.push(...await dataSource.bulkDeleteFiles(chunk, bulkMode));
					bulkProgress = {
						done: outcomes.length,
						total: requests.length
					};
				}
			} catch (err) {
				errorStore.reportError(err);
				anyFailed = true;
			} finally {
				bulkProgress = null;
				clearCrossGroupConflictsCache();
			}
			const batchIds = collectUndoableBatchIds(outcomes, bulkMode);
			totalRemoved = outcomes.reduce((sum, outcome) => sum + outcome.removedFileIds.length, 0);
			totalReclaimed = outcomes.reduce((sum, outcome) => sum + outcome.reclaimedBytes, 0);
			anyFailed ||= outcomes.some((outcome) => !outcome.ok);
			firstFailureDetail = outcomes.find((outcome) => !outcome.ok)?.detail ?? "";
			bulkBusy = false;
			bulkDialogOpen = false;
			bulkSelectedIds = /* @__PURE__ */ new Set();
			bulkTargetClusterIds = /* @__PURE__ */ new Set();
			bulkConflicts = [];
			bulkPlanChangedNotice = "";
			if (totalRemoved > 0) {
				undoBatchIds = batchIds;
				const skippedNote = plan.skippedClusterIds.length > 0 ? ` (${t("review.bulk_skipped_note", { count: plan.skippedClusterIds.length })})` : "";
				const failureNote = anyFailed && firstFailureDetail ? ` — ${firstFailureDetail}` : "";
				undoBannerDetail = t("review.bulk_cleanup_summary", {
					clusters: plan.perCluster.length,
					files: totalRemoved,
					reclaimed: formatBytes(totalReclaimed)
				}) + `${skippedNote}${failureNote}.`;
				undoBannerOk = !anyFailed;
				undoBannerVisible = true;
			} else if (anyFailed) {
				undoBatchIds = [];
				undoBannerDetail = `${t("review.delete_failed_prefix")}: ${firstFailureDetail || t("review.delete_all_failed")}`;
				undoBannerOk = false;
				undoBannerVisible = true;
			}
			try {
				if (!await relistCurrentView()) return;
				clearSelectedIfMissing();
			} catch (err) {
				errorStore.reportError(err);
			}
		}
		let addingEmptyFolder = false;
		const isEmptyNoFolders = derived(() => loadedOk && total === 0 && !loading && !listError && !serverSearch && review === "UNREVIEWED" && filter === "ALL" && !(progressSnapshot() && isScanning(progressSnapshot())) && (progressSnapshot()?.done ?? 0) + (progressSnapshot()?.failed ?? 0) === 0);
		const activeExtraFilterCount = derived(() => (onlyWithSelected ? 1 : 0) + (hideResolved ? 1 : 0));
		const selectedDisplayedIndex = derived(() => selectedCluster ? getDisplayedClusterIndex(displayedClusters()).get(selectedCluster.clusterId) ?? -1 : -1);
		function stepSelectedCluster(delta) {
			if (displayedClusters().length === 0) return;
			let nextIdx;
			if (!selectedCluster) nextIdx = delta > 0 ? 0 : displayedClusters().length - 1;
			else {
				const idx = selectedDisplayedIndex();
				if (idx < 0) return;
				nextIdx = idx + delta;
			}
			if (nextIdx < 0 || nextIdx >= displayedClusters().length) return;
			const followFocus = document.activeElement?.closest(".vlist");
			const next = displayedClusters()[nextIdx];
			selectCluster(next);
			if (followFocus) (/* @__PURE__ */ tick()).then(() => {
				if (selectedCluster?.clusterId === next.clusterId) followFocus.querySelector(`button.card[data-cluster-id="${next.clusterId}"]`)?.focus({ preventScroll: true });
			});
		}
		function closeSelectedCluster() {
			const closedId = selectedCluster?.clusterId ?? null;
			selectedCluster = null;
			selectedOverlaps = [];
			selectedConflicts = [];
			const groupsRevision = progressSnapshot()?.groupsRevision ?? null;
			if (!canSkipGroupRefresh(groupsRevision, lastGroupsRevision)) refreshGroupList();
			if (closedId !== null) (/* @__PURE__ */ tick()).then(() => {});
		}
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			head("h7bcrl", $$renderer, ($$renderer) => {
				$$renderer.title(($$renderer) => {
					$$renderer.push(`<title>${escape_html(t("nav.review"))} · dupesift</title>`);
				});
			});
			ModalDialog($$renderer, {
				titleId: "shortcut-title",
				class: "shortcut-modal",
				testId: "shortcut-dialog",
				get open() {
					return shortcutsOpen;
				},
				set open($$value) {
					shortcutsOpen = $$value;
					$$settled = false;
				},
				children: ($$renderer) => {
					$$renderer.push(`<h2 id="shortcut-title" class="dlg__title svelte-h7bcrl">${escape_html(t("review.shortcuts"))}</h2> <div class="shortcut-sections svelte-h7bcrl"><section class="shortcut-section svelte-h7bcrl"><h3 class="shortcut-section__title svelte-h7bcrl">${escape_html(t("review.shortcut_cat_nav"))}</h3> <table class="shortcut-table svelte-h7bcrl"><thead class="sr-only svelte-h7bcrl"><tr class="svelte-h7bcrl"><th scope="col" class="svelte-h7bcrl">${escape_html(t("review.shortcut_col_key"))}</th><th scope="col" class="svelte-h7bcrl">${escape_html(t("review.shortcut_col_action"))}</th></tr></thead><tbody class="svelte-h7bcrl"><tr class="svelte-h7bcrl"><td class="shortcut-table__keys svelte-h7bcrl"><kbd class="shortcut-kbd svelte-h7bcrl">J</kbd> / <kbd class="shortcut-kbd svelte-h7bcrl">K</kbd></td><td class="svelte-h7bcrl">${escape_html(t("review.shortcut_nav_step"))}</td></tr><tr class="svelte-h7bcrl"><td class="shortcut-table__keys svelte-h7bcrl"><kbd class="shortcut-kbd svelte-h7bcrl">Ctrl</kbd>+<kbd class="shortcut-kbd svelte-h7bcrl">K</kbd></td><td class="svelte-h7bcrl">${escape_html(t("review.shortcut_cmd_palette"))}</td></tr><tr class="svelte-h7bcrl"><td class="shortcut-table__keys svelte-h7bcrl"><kbd class="shortcut-kbd svelte-h7bcrl">Esc</kbd></td><td class="svelte-h7bcrl">${escape_html(t("review.shortcut_escape"))}</td></tr><tr class="svelte-h7bcrl"><td class="shortcut-table__keys svelte-h7bcrl"><kbd class="shortcut-kbd svelte-h7bcrl">?</kbd></td><td class="svelte-h7bcrl">${escape_html(t("review.shortcut_help_open"))}</td></tr></tbody></table></section> <section class="shortcut-section svelte-h7bcrl"><h3 class="shortcut-section__title svelte-h7bcrl">${escape_html(t("review.shortcut_cat_select"))}</h3> <table class="shortcut-table svelte-h7bcrl"><thead class="sr-only svelte-h7bcrl"><tr class="svelte-h7bcrl"><th scope="col" class="svelte-h7bcrl">${escape_html(t("review.shortcut_col_key"))}</th><th scope="col" class="svelte-h7bcrl">${escape_html(t("review.shortcut_col_action"))}</th></tr></thead><tbody class="svelte-h7bcrl"><tr class="svelte-h7bcrl"><td class="shortcut-table__keys svelte-h7bcrl"><kbd class="shortcut-kbd svelte-h7bcrl">X</kbd> / <kbd class="shortcut-kbd svelte-h7bcrl">Space</kbd></td><td class="svelte-h7bcrl">${escape_html(t("review.shortcut_toggle_select"))}</td></tr><tr class="svelte-h7bcrl"><td class="shortcut-table__keys svelte-h7bcrl"><kbd class="shortcut-kbd svelte-h7bcrl">Delete</kbd> / <kbd class="shortcut-kbd svelte-h7bcrl">Backspace</kbd></td><td class="svelte-h7bcrl">${escape_html(t("review.shortcut_delete"))}</td></tr></tbody></table></section> <section class="shortcut-section svelte-h7bcrl"><h3 class="shortcut-section__title svelte-h7bcrl">${escape_html(t("review.shortcut_cat_decide"))}</h3> <table class="shortcut-table svelte-h7bcrl"><thead class="sr-only svelte-h7bcrl"><tr class="svelte-h7bcrl"><th scope="col" class="svelte-h7bcrl">${escape_html(t("review.shortcut_col_key"))}</th><th scope="col" class="svelte-h7bcrl">${escape_html(t("review.shortcut_col_action"))}</th></tr></thead><tbody class="svelte-h7bcrl"><tr class="svelte-h7bcrl"><td class="shortcut-table__keys svelte-h7bcrl"><kbd class="shortcut-kbd svelte-h7bcrl">1</kbd></td><td class="svelte-h7bcrl">${escape_html(t("review.shortcut_decide_keep"))}</td></tr><tr class="svelte-h7bcrl"><td class="shortcut-table__keys svelte-h7bcrl"><kbd class="shortcut-kbd svelte-h7bcrl">2</kbd></td><td class="svelte-h7bcrl">${escape_html(t("review.shortcut_decide_not_dup"))}</td></tr><tr class="svelte-h7bcrl"><td class="shortcut-table__keys svelte-h7bcrl"><kbd class="shortcut-kbd svelte-h7bcrl">3</kbd></td><td class="svelte-h7bcrl">${escape_html(t("review.shortcut_decide_hold"))}</td></tr></tbody></table></section></div> <p class="shortcut-priority-note svelte-h7bcrl">${escape_html(t("review.shortcut_priority_note"))}</p> <div class="dlg__actions svelte-h7bcrl"><button type="button" class="btn btn--outline svelte-h7bcrl" data-initial-focus="">${escape_html(t("compare.close_btn"))}</button></div>`);
				},
				$$slots: { default: true }
			});
			$$renderer.push(`<!----> <div class="page svelte-h7bcrl"><span class="review__rem-probe svelte-h7bcrl" aria-hidden="true"></span> <div${attr_class("review svelte-h7bcrl", void 0, { "review--split": selectedCluster })}${attr_style("", {
				"--list-min-px": `${LIST_MIN_WIDTH}px`,
				"--splitter-px": `${SPLITTER_WIDTH}px`,
				"--detail-min-px": `${DETAIL_MIN_WIDTH}px`,
				"--list-px": selectedCluster && effectiveListWidth() !== null ? `min(${effectiveListWidth()}px, calc(100% - var(--splitter-px, 6px) - var(--detail-min-px, 390px)))` : null
			})}><section class="review__list svelte-h7bcrl"><header class="review__header svelte-h7bcrl"><div class="svelte-h7bcrl"><h1 class="page-title svelte-h7bcrl">${escape_html(t("review.title"))}</h1> `);
			DataFreshness($$renderer, {});
			$$renderer.push(`<!----> <p class="review__subtitle svelte-h7bcrl">${escape_html(t("review.subtitle"))}</p></div> <button type="button" class="btn btn--ghost svelte-h7bcrl"${attr("title", t("review.shortcuts"))}${attr("aria-label", t("review.shortcuts"))} aria-keyshortcuts="?">?</button></header> <span class="sr-only svelte-h7bcrl" role="status">`);
			if (selectedDisplayedIndex() >= 0) $$renderer.push(`<!--[0-->${escape_html(t("review.position", {
				index: selectedDisplayedIndex() + 1,
				count: displayedClusters().length
			}))}`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></span> `);
			if (notice) {
				$$renderer.push(`<!--[0--><div class="undo-banner svelte-h7bcrl" role="status"><span class="undo-banner__detail svelte-h7bcrl">${escape_html(notice)}</span> <button type="button" class="btn btn--ghost svelte-h7bcrl"${attr("aria-label", t("review.undo_dismiss"))}>`);
				Icon($$renderer, { name: "close" });
				$$renderer.push(`<!----></button></div>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (undoBannerVisible) {
				$$renderer.push(`<!--[0--><div${attr_class("undo-banner svelte-h7bcrl", void 0, { "undo-banner--error": !undoBannerOk })}${attr("role", undoBannerOk ? "status" : "alert")}${attr("aria-live", undoBannerOk ? "polite" : "assertive")}><span class="undo-banner__detail svelte-h7bcrl">${escape_html(undoBannerDetail)}</span> `);
				if (undoBatchIds.length > 0) $$renderer.push(`<!--[0--><button class="btn btn--ghost undo-banner__action svelte-h7bcrl" type="button"${attr("disabled", undoInProgress, true)}>${escape_html(t("review.undo"))}</button>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <button class="btn btn--ghost undo-banner__close svelte-h7bcrl" type="button"${attr("aria-label", t("review.undo_dismiss"))}>`);
				Icon($$renderer, { name: "close" });
				$$renderer.push(`<!----></button></div>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (decisionBanner) {
				$$renderer.push(`<!--[0--><div${attr_class("undo-banner svelte-h7bcrl", void 0, { "undo-banner--error": !decisionBanner.ok })}${attr("role", decisionBanner.ok ? "status" : "alert")}><span class="undo-banner__detail svelte-h7bcrl">${escape_html(decisionBanner.detail)}</span> `);
				if (reviewUndo) $$renderer.push(`<!--[0--><button class="btn btn--ghost undo-banner__action svelte-h7bcrl" type="button"${attr("disabled", undoInProgress, true)} data-testid="undo-review-decision">${escape_html(t("review.undo"))}</button>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <button class="btn btn--ghost undo-banner__close svelte-h7bcrl" type="button"${attr("aria-label", t("review.undo_dismiss"))}>`);
				Icon($$renderer, { name: "close" });
				$$renderer.push(`<!----></button></div>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (!isEmptyNoFolders()) {
				$$renderer.push(`<!--[0--><div role="group" class="review__tabs svelte-h7bcrl"${attr("aria-label", t("review.trust_tabs_aria"))}><!--[-->`);
				const each_array = ensure_array_like(tabs);
				for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
					let tab = each_array[$$index];
					const tabCount = trustCounts[tab.id];
					$$renderer.push(`<button${attr_class("tab svelte-h7bcrl", void 0, { "tab--active": filter === tab.id })} type="button"${attr("aria-pressed", filter === tab.id)}${attr("title", t(tab.key))}>`);
					Icon($$renderer, {
						name: tab.icon,
						class: "tab__icon"
					});
					$$renderer.push(`<!----> <span class="tab__label svelte-h7bcrl"><span class="tab__label-full svelte-h7bcrl">${escape_html(t(tab.key))}</span> <span class="tab__label-short svelte-h7bcrl">${escape_html(tab.shortKey ? t(tab.shortKey) : t(tab.key))}</span> `);
					if (tabCount !== void 0) $$renderer.push(`<!--[0--><span class="tab__count svelte-h7bcrl">(${escape_html(formatNumber(tabCount))})</span>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--></span></button>`);
				}
				$$renderer.push(`<!--]--></div> <div role="group" class="review__tabs review__tabs--status svelte-h7bcrl"${attr("aria-label", t("review.status_tabs_aria"))}>`);
				if (review === "ALL") $$renderer.push(`<!--[0--><button class="tab tab--small tab--current svelte-h7bcrl" type="button" aria-pressed="true" data-testid="review-tab-all"><span class="svelte-h7bcrl">${escape_html(t("review.status_all"))}</span></button>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <!--[-->`);
				const each_array_1 = ensure_array_like(reviewTabs);
				for (let $$index_1 = 0, $$length = each_array_1.length; $$index_1 < $$length; $$index_1++) {
					let tab = each_array_1[$$index_1];
					const reviewCount = reviewCounts[tab.id];
					$$renderer.push(`<button${attr_class("tab tab--small svelte-h7bcrl", void 0, { "tab--current": review === tab.id })} type="button"${attr("aria-pressed", review === tab.id)}><span class="svelte-h7bcrl">${escape_html(t(tab.key))}</span> `);
					if (reviewCount !== void 0) $$renderer.push(`<!--[0--><span class="tab__count svelte-h7bcrl">(${escape_html(formatNumber(reviewCount))})</span>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--></button>`);
				}
				$$renderer.push(`<!--]--> `);
				if (displayedClusters().length > 0) $$renderer.push(`<!--[0--><label class="review__select-all svelte-h7bcrl"><input type="checkbox" data-testid="select-all-checkbox"${attr("checked", allLoadedSelected(), true)} class="svelte-h7bcrl"/> ${escape_html(searchQuery.trim() ? t("review.select_all_search", { count: formatNumber(displayedClusters().length) }) : t("review.select_all_loaded"))}</label>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> `);
				if (pendingNew > 0) $$renderer.push(`<!--[0--><button class="btn btn--ghost review__fresh svelte-h7bcrl" type="button"${attr("disabled", loading, true)}>${escape_html(t("review.refresh_new_results", { count: formatNumber(pendingNew) }))}</button>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <span class="review__total svelte-h7bcrl">`);
				if (searchQuery.trim()) $$renderer.push(`<!--[0-->${escape_html(t("review.count_search_loaded", {
					count: formatNumber(displayedClusters().length),
					total: formatNumber(total)
				}))}`);
				else if (clusters.length > 0 && clusters.length < total) $$renderer.push(`<!--[1-->${escape_html(t("review.count_partial", {
					count: formatNumber(clusters.length),
					total: formatNumber(total)
				}))}`);
				else $$renderer.push(`<!--[-1-->${escape_html(t("review.count_total", { total: formatNumber(total) }))}`);
				$$renderer.push(`<!--]--></span> `);
				if (hiddenIntroOutroCount() > 0) $$renderer.push(`<!--[0--><span class="review__hidden-note svelte-h7bcrl">${escape_html(t("review.hidden_intro_suffix", { count: formatNumber(hiddenIntroOutroCount()) }))}</span>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></div>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (total > 0 || (trustCounts[filter] ?? 0) > 0 || serverSearch !== "" || searchQuery.trim() !== "") {
				$$renderer.push(`<!--[0--><search class="review__controls svelte-h7bcrl"${attr("aria-label", t("review.controls_aria"))}><label for="review-search" class="sr-only svelte-h7bcrl">${escape_html(t("review.search_aria"))}</label> <input id="review-search" class="input review__search svelte-h7bcrl" type="search" spellcheck="false" autocomplete="off" autocorrect="off" autocapitalize="none" enterkeyhint="search"${attr("placeholder", t("review.search_placeholder"))}${attr("aria-label", t("review.search_aria"))} data-testid="review-search"${attr("value", searchQuery)}/> `);
				$$renderer.select({
					class: "input review__sort",
					"aria-label": t("review.sort_aria"),
					"data-testid": "review-sort",
					value: sortMode
				}, ($$renderer) => {
					$$renderer.option({
						value: "default",
						class: ""
					}, ($$renderer) => {
						$$renderer.push(`${escape_html(t("review.sort_default"))}`);
					}, "svelte-h7bcrl");
					$$renderer.option({
						value: "reclaimable",
						class: ""
					}, ($$renderer) => {
						$$renderer.push(`${escape_html(t("review.sort_reclaim"))}`);
					}, "svelte-h7bcrl");
					$$renderer.option({
						value: "max_size",
						class: ""
					}, ($$renderer) => {
						$$renderer.push(`${escape_html(t("review.sort_max_size"))}`);
					}, "svelte-h7bcrl");
					$$renderer.option({
						value: "members",
						class: ""
					}, ($$renderer) => {
						$$renderer.push(`${escape_html(t("review.sort_members"))}`);
					}, "svelte-h7bcrl");
					if (filter === "POSSIBLE") {
						$$renderer.push("<!--[0-->");
						$$renderer.option({
							value: "match_rate_desc",
							class: ""
						}, ($$renderer) => {
							$$renderer.push(`${escape_html(t("review.sort_match_rate_desc"))}`);
						}, "svelte-h7bcrl");
						$$renderer.push(` `);
						$$renderer.option({
							value: "match_rate_asc",
							class: ""
						}, ($$renderer) => {
							$$renderer.push(`${escape_html(t("review.sort_match_rate_asc"))}`);
						}, "svelte-h7bcrl");
					} else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]-->`);
				}, "svelte-h7bcrl");
				$$renderer.push(` `);
				if (clusters.length < total) $$renderer.push(`<!--[0--><button class="btn btn--outline review__load-all svelte-h7bcrl" type="button"${attr("disabled", loading || listError, true)}${attr("aria-busy", loading)} data-testid="load-all-clusters"${attr("title", listError ? t(appendFailed ? "review.more_error" : "review.load_error_desc") : t("review.fetch_all_title"))}>${escape_html(t("review.fetch_all", {
					count: formatNumber(clusters.length),
					total: formatNumber(total)
				}))}</button>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> `);
				if (displayedClusters().length > 0) {
					$$renderer.push(`<!--[0--><button class="btn btn--outline review__policy-btn svelte-h7bcrl" type="button"${attr("disabled", bulkBusy || openingBulk, true)} data-testid="open-policy-bulk-cleanup"${attr("title", t("review.policy_cleanup_title"))}>`);
					Icon($$renderer, { name: "sliders" });
					$$renderer.push(`<!----> <span class="svelte-h7bcrl">${escape_html(t("review.policy_cleanup"))}</span></button>`);
				} else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <details class="review__more-filters svelte-h7bcrl"${attr("open", moreFiltersOpen, true)}><summary${attr_class("btn btn--ghost review__more-toggle svelte-h7bcrl", void 0, { "review__chip--active": activeExtraFilterCount() > 0 })}>${escape_html(activeExtraFilterCount() > 0 ? t("review.more_filters_active", { count: formatNumber(activeExtraFilterCount()) }) : t("review.more_filters"))}</summary> <div class="review__more-panel svelte-h7bcrl"><button${attr_class("btn btn--ghost review__chip svelte-h7bcrl", void 0, { "review__chip--active": onlyWithSelected })} type="button"${attr("aria-pressed", onlyWithSelected)} data-testid="filter-only-selected"${attr("title", t("review.filter_only_selected_title"))}>${escape_html(t("review.filter_only_selected"))}</button> <button${attr_class("btn btn--ghost review__chip svelte-h7bcrl", void 0, { "review__chip--active": hideResolved })} type="button"${attr("aria-pressed", hideResolved)} data-testid="filter-hide-resolved"${attr("title", t("review.filter_hide_resolved_title"))}>${escape_html(t("review.filter_hide_resolved"))}</button> <button class="btn btn--ghost review__chip svelte-h7bcrl" type="button" data-testid="export-csv"${attr("title", t("review.export_csv_title"))}>${escape_html(t("review.export_csv"))}</button></div></details></search>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			IntroOutroToggleBar($$renderer, { hiddenCount: hiddenIntroOutroCount() });
			$$renderer.push(`<!----> <div${attr_class("review__scroll svelte-h7bcrl", void 0, {
				"review__scroll--replacing": replacingList,
				"review__scroll--bulk": bulkSelectedIds.size > 0
			})}${attr("aria-busy", loading)} data-testid="review-scroll"${attr("inert", replacingList, true)}>`);
			if (listError) $$renderer.push(`<!--[0--><div class="review__error svelte-h7bcrl" role="alert"><p class="svelte-h7bcrl">${escape_html(t(appendFailed ? "review.more_error" : "review.load_error_desc"))}</p> <button class="btn btn--outline svelte-h7bcrl" type="button"${attr("disabled", loading, true)}>${escape_html(t(appendFailed ? "review.retry_more" : "review.refresh_list"))}</button></div>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (showInitialLoading.current) $$renderer.push(`<!--[0--><div class="review__loading svelte-h7bcrl" role="status" data-testid="cluster-list-loading"><span class="review__loading-dot svelte-h7bcrl"></span>${escape_html(t("review.loading_groups"))}</div>`);
			else if (total === 0 && !loading && !listError && !serverSearch) {
				$$renderer.push(`<!--[1--><div class="empty svelte-h7bcrl">`);
				if (progressSnapshot() && isScanning(progressSnapshot())) $$renderer.push(`<!--[0--><p class="svelte-h7bcrl">${escape_html(t("review.empty_indexing"))}</p> <p class="empty__hint svelte-h7bcrl">${escape_html(t("review.empty_indexing_hint"))}</p> <div class="empty__actions svelte-h7bcrl"><a class="btn btn--outline svelte-h7bcrl" href="/dashboard">${escape_html(t("review.empty_indexing_btn"))}</a></div>`);
				else if (review !== "UNREVIEWED" || filter !== "ALL") $$renderer.push(`<!--[1--><p class="svelte-h7bcrl">${escape_html(t("review.empty_filtered"))}</p> <p class="empty__hint svelte-h7bcrl">${escape_html(t("review.empty_filtered_hint"))}</p> <div class="empty__actions svelte-h7bcrl"><button class="btn btn--outline svelte-h7bcrl" type="button">${escape_html(t("review.empty_filtered_btn"))}</button></div>`);
				else if ((progressSnapshot()?.done ?? 0) + (progressSnapshot()?.failed ?? 0) > 0) $$renderer.push(`<!--[2--><p class="svelte-h7bcrl">${escape_html(t("review.empty_done"))}</p> <p class="empty__hint svelte-h7bcrl">${escape_html(t("review.empty_done_hint"))}</p> <div class="empty__actions svelte-h7bcrl"><a class="btn btn--outline svelte-h7bcrl" href="/dashboard">${escape_html(t("review.empty_done_btn"))}</a></div> <p class="empty__hint svelte-h7bcrl" data-testid="empty-diag-hint">${escape_html(t("review.empty_feedback_prompt"))} <a href="/options#diagnostics" class="svelte-h7bcrl">${escape_html(t("review.empty_feedback_link"))}</a>${escape_html(t("review.empty_feedback_tail"))}</p>`);
				else {
					$$renderer.push(`<!--[-1--><p class="svelte-h7bcrl">${escape_html(t("review.empty_no_folders"))}</p> <p class="empty__hint svelte-h7bcrl">${escape_html(t("review.empty_no_folders_hint"))}</p> `);
					$$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> <div class="empty__actions svelte-h7bcrl"><button class="btn btn--emphasis svelte-h7bcrl" type="button"${attr("disabled", addingEmptyFolder, true)}${attr("aria-busy", addingEmptyFolder)} data-testid="empty-add-folder">${escape_html(t("review.empty_add_folder_btn"))}</button> `);
					$$renderer.push(`<!--[-1--><a class="btn btn--outline svelte-h7bcrl" href="/options#folders">${escape_html(t("review.empty_no_folders_btn"))}</a>`);
					$$renderer.push(`<!--]--></div> <p class="empty__hint svelte-h7bcrl" data-testid="empty-diag-hint">${escape_html(t("review.empty_feedback_prompt"))} <a href="/options#diagnostics" class="svelte-h7bcrl">${escape_html(t("review.empty_feedback_link"))}</a>${escape_html(t("review.empty_feedback_tail"))}</p>`);
				}
				$$renderer.push(`<!--]--></div>`);
			} else if (visibleClusters().length === 0 && hiddenIntroOutroCount() > 0 && !loading && !listError) $$renderer.push(`<!--[2--><div class="empty svelte-h7bcrl"><p class="svelte-h7bcrl">${escape_html(t("review.empty_intro_hidden", { count: hiddenIntroOutroCount() }))}</p> <p class="empty__hint svelte-h7bcrl">${escape_html(t("review.empty_intro_hidden_hint"))}</p></div>`);
			else if (displayedClusters().length === 0 && (onlyWithSelected || hideResolved)) $$renderer.push(`<!--[3--><div class="empty svelte-h7bcrl"><p class="svelte-h7bcrl">${escape_html(t("review.empty_filter_loaded"))}</p> <div class="empty__actions svelte-h7bcrl"><button class="btn btn--outline svelte-h7bcrl" type="button" data-testid="empty-filter-reset">${escape_html(t("review.empty_filter_btn"))}</button></div></div>`);
			else if (displayedClusters().length === 0 && searchQuery.trim() !== "") $$renderer.push(`<!--[4--><div class="empty svelte-h7bcrl"><p class="svelte-h7bcrl">${escape_html(t("review.empty_search_none"))}</p> <div class="empty__actions svelte-h7bcrl"><button class="btn btn--outline svelte-h7bcrl" type="button">${escape_html(t("review.empty_search_btn"))}</button></div></div>`);
			else {
				$$renderer.push("<!--[-1-->");
				{
					function row($$renderer, cluster) {
						$$renderer.push(`<div class="review__rowpad svelte-h7bcrl">`);
						ClusterCard($$renderer, {
							cluster,
							selected: selectedCluster?.clusterId === cluster.clusterId,
							checked: bulkSelectedIds.has(cluster.clusterId),
							onselect: (c) => selectCluster(c),
							onchecktoggle: (c) => toggleBulkSelect(c),
							resolveThumbnailUrl,
							fetchThumbnail: loadThumbnail
						});
						$$renderer.push(`<!----></div>`);
					}
					VirtualList($$renderer, {
						items: displayedClusters(),
						rowHeight: rowHeight(),
						key: (c) => c.clusterId,
						onreachend: () => {
							if (!listError) loadMore();
						},
						initialScrollTop: restoredListScrollTop,
						onscroll: (top) => listScrollTop = top,
						row,
						$$slots: { row: true }
					});
				}
			}
			$$renderer.push(`<!--]--></div> `);
			if (bulkSelectedIds.size > 0) {
				$$renderer.push(`<!--[0--><div class="bulk-bar svelte-h7bcrl" data-testid="bulk-action-bar"><span class="bulk-bar__count svelte-h7bcrl">${escape_html(t("review.bulk_count", { count: formatNumber(bulkSelectedIds.size) }))}</span> <span class="bulk-bar__scope svelte-h7bcrl" data-testid="bulk-shortcut-scope">${escape_html(t("review.bulk_shortcut_hint"))}</span> <button class="btn btn--ghost bulk-bar__clear svelte-h7bcrl" type="button"${attr("disabled", bulkBusy, true)}>${escape_html(t("review.bulk_deselect"))}</button> <button class="btn btn--outline svelte-h7bcrl" type="button"${attr("disabled", bulkBusy, true)} aria-keyshortcuts="1" data-testid="bulk-decide-keep"${attr("title", t("review.bulk_keep_all_title"))}>${escape_html(t("review.bulk_keep_all"))}<kbd class="bulk-bar__key svelte-h7bcrl" aria-hidden="true">1</kbd></button> <button class="btn btn--outline svelte-h7bcrl" type="button"${attr("disabled", bulkBusy, true)} aria-keyshortcuts="2" data-testid="bulk-decide-not-dup"${attr("title", t("review.bulk_not_dup_title"))}>${escape_html(t("review.bulk_not_dup"))}<kbd class="bulk-bar__key svelte-h7bcrl" aria-hidden="true">2</kbd></button> <button class="btn btn--outline svelte-h7bcrl" type="button"${attr("disabled", bulkBusy, true)} aria-keyshortcuts="3" data-testid="bulk-decide-hold"${attr("title", t("review.bulk_hold_title"))}>${escape_html(t("review.bulk_hold"))}<kbd class="bulk-bar__key svelte-h7bcrl" aria-hidden="true">3</kbd></button> `);
				if (review !== "UNREVIEWED") $$renderer.push(`<!--[0--><button class="btn btn--ghost svelte-h7bcrl" type="button"${attr("disabled", bulkBusy, true)} data-testid="bulk-decide-unreviewed">${escape_html(t("review.bulk_unreviewed"))}</button>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <button class="btn btn--outline bulk-bar__cleanup svelte-h7bcrl" type="button"${attr("disabled", bulkBusy || openingBulk, true)} aria-keyshortcuts="Delete Backspace" data-testid="bulk-delete-trash">${escape_html(t("review.bulk_open_dialog"))}<kbd class="bulk-bar__key svelte-h7bcrl" aria-hidden="true">Del</kbd></button></div>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></section> `);
			if (selectedCluster) {
				$$renderer.push(`<!--[0--><label for="review-splitter" class="sr-only svelte-h7bcrl">${escape_html(t("review.splitter_aria"))}</label> <input id="review-splitter" class="splitter svelte-h7bcrl" type="range"${attr("min", listBounds().min)}${attr("max", listBounds().max)}${attr("value", Math.round(effectiveListWidth() ?? (listBounds().min + listBounds().max) / 2))}${attr("aria-label", t("review.splitter_aria"))}${attr("title", t("review.splitter_title"))}/> <section class="review__detail svelte-h7bcrl">`);
				if (LoadedCompareView()) {
					$$renderer.push("<!--[0-->");
					if (LoadedCompareView()) {
						$$renderer.push("<!--[-->");
						LoadedCompareView()($$renderer, {
							group: clusterAsGroup(selectedCluster),
							cluster: selectedCluster,
							overlaps: selectedOverlaps,
							conflicts: selectedConflicts,
							onclose: closeSelectedCluster,
							onexecute: execute,
							ondecide: decide,
							onnavigategroup: navigateToGroup,
							onprevgroup: () => stepSelectedCluster(-1),
							onnextgroup: () => stepSelectedCluster(1),
							hasPrevGroup: selectedDisplayedIndex() > 0,
							hasNextGroup: selectedDisplayedIndex() >= 0 && selectedDisplayedIndex() + 1 < displayedClusters().length,
							bulkSelectionCount: bulkSelectedIds.size,
							singlePane: isSinglePane(),
							resolveThumbnailUrl,
							fetchThumbnail: loadThumbnail,
							fetchComparisonEvidence: loadComparisonEvidence
						});
						$$renderer.push("<!--]-->");
					} else {
						$$renderer.push("<!--[!-->");
						$$renderer.push("<!--]-->");
					}
				} else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></section>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div> `);
			if (LoadedBulkDeleteDialog()) {
				$$renderer.push("<!--[0-->");
				if (LoadedBulkDeleteDialog()) {
					$$renderer.push("<!--[-->");
					LoadedBulkDeleteDialog()($$renderer, {
						plan: bulkPlan ?? EMPTY_BULK_PLAN,
						policy: bulkPolicy,
						defaultPolicy: activeBestCopyMode(),
						recomputing: bulkRecomputing,
						busy: bulkBusy,
						conflicts: bulkConflicts,
						notice: bulkPlanChangedNotice,
						progress: bulkProgress,
						onpolicychange: (nextPolicy) => void changeBulkPolicy(nextPolicy),
						onconfirm: (excludedClusterIds) => void confirmBulkDelete(excludedClusterIds),
						get open() {
							return bulkDialogOpen;
						},
						set open($$value) {
							bulkDialogOpen = $$value;
							$$settled = false;
						},
						get mode() {
							return bulkMode;
						},
						set mode($$value) {
							bulkMode = $$value;
							$$settled = false;
						}
					});
					$$renderer.push("<!--]-->");
				} else {
					$$renderer.push("<!--[!-->");
					$$renderer.push("<!--]-->");
				}
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div>`);
		}
		do {
			$$settled = true;
			$$inner_renderer = $$renderer.copy();
			$$render_inner($$inner_renderer);
		} while (!$$settled);
		$$renderer.subsume($$inner_renderer);
	});
}
export { _page as default };

//# sourceMappingURL=_page.svelte.js.map