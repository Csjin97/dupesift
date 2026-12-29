import { a as ensure_array_like, f as attr, g as escape_html, h as run, i as derived, l as stringify, n as attr_style, r as bind_props, s as props_id, t as attr_class } from "./server2.js";
import { C as parentDir, E as splitFileName, S as formatResolution, T as shortParentDir, _ as fileName, b as formatBytes, g as normalizeError, o as t, r as formatNumber, v as formatBitrate, x as formatDuration } from "./i18n.js";
import { C as Icon, T as delayedFlag, U as rejectMessage, w as ModalDialog } from "./progress.js";
import { t as DeleteModeSelect } from "./DeleteModeSelect.js";
import { S as resolveAllModeBestIds, a as defaultClusterSelection, c as deleteModeConfirmLabel, g as memberTrustLevels, n as assessDeletion, o as defaultSelection, s as deleteModeActionLabel, t as assessClusterDeletion, x as membersByQuality } from "./safe-delete.js";
import { a as differingSpecs, i as describeRelation, n as introOutroVisibilityStore, o as keepReason, r as computeSpecDiff, s as TrustBadge, t as IntroOutroToggleBar } from "./IntroOutroToggleBar.js";
import { i as Thumbnail } from "./delete-execution.js";
import "./index-server.js";
import { t as createCopyFeedback } from "./copyFeedback.svelte.js";
import { n as BEST_COPY_MODE_OPTIONS, t as settingsStore } from "./settingsStore.svelte.js";
// src/lib/components/DeleteDialog.svelte
function DeleteDialog($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		const uid = props_id($$renderer);
		let { open = false, assessment, recommendation = null, mode = void 0, busy = false, error = null, onconfirm, onnavigategroup } = $$props;
		const titleId = `${uid}-title`;
		const descId = `${uid}-desc`;
		let acknowledged = false;
		const errors = derived(() => assessment.issues.filter((i) => i.level === "error"));
		const hints = derived(() => assessment.issues.filter((i) => i.level === "hint"));
		const warnings = derived(() => assessment.issues.filter((i) => i.level === "warning"));
		const confirmLabel = derived(() => deleteModeConfirmLabel(mode));
		const confirmDisabled = derived(() => busy || !assessment.canProceed || assessment.requiresExtraConfirm && true);
		const dialogPaths = derived(() => assessment.plan ? [...assessment.plan.toDelete, ...assessment.plan.kept].map((f) => f.path) : []);
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			ModalDialog($$renderer, {
				busy,
				titleId,
				descId,
				get open() {
					return open;
				},
				set open($$value) {
					open = $$value;
					$$settled = false;
				},
				children: ($$renderer) => {
					$$renderer.push(`<h2${attr("id", titleId)} class="dlg__title">${escape_html(t("delete_dialog.confirm_title", { label: confirmLabel() }))}</h2> <p${attr("id", descId)} class="dlg__desc">${escape_html(t("delete_dialog.desc_proceed", {
						toDelete: assessment.plan?.toDelete.length ?? 0,
						kept: assessment.plan?.kept.length ?? 0
					}))}</p> `);
					DeleteModeSelect($$renderer, {
						busy,
						testId: "delete-mode",
						get mode() {
							return mode;
						},
						set mode($$value) {
							mode = $$value;
							$$settled = false;
						}
					});
					$$renderer.push(`<!----> `);
					if (assessment.plan) {
						$$renderer.push(`<!--[0--><div class="dlg__reclaim svelte-1wpsb6h">${escape_html(t("delete_dialog.reclaim_available"))} <span class="num-unit svelte-1wpsb6h">${escape_html(formatBytes(assessment.plan.reclaimedBytes))}</span></div> <ul class="dlg__list" tabindex="0"${attr("aria-label", t("delete_dialog.list_aria"))}><!--[-->`);
						const each_array = ensure_array_like(assessment.plan.toDelete);
						for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
							let f = each_array[$$index];
							$$renderer.push(`<li class="dlg__row dlg__row--del"><div class="dlg__file-info"><span class="dlg__badge dlg__badge--del">${escape_html(t("delete_dialog.badge_delete"))}</span> <span class="dlg__file-name" translate="no"${attr("title", f.path)}>${escape_html(fileName(f.path))}</span> <span class="dlg__file-path" translate="no"${attr("title", f.path)}>${escape_html(shortParentDir(f.path, dialogPaths()))}</span></div> <span class="dlg__size num-unit">${escape_html(formatBytes(f.sizeBytes))}</span></li>`);
						}
						$$renderer.push(`<!--]--> <!--[-->`);
						const each_array_1 = ensure_array_like(assessment.plan.kept);
						for (let $$index_1 = 0, $$length = each_array_1.length; $$index_1 < $$length; $$index_1++) {
							let f = each_array_1[$$index_1];
							$$renderer.push(`<li class="dlg__row dlg__row--keep"><div class="dlg__file-info"><span class="dlg__badge dlg__badge--keep">${escape_html(t("delete_dialog.badge_keep"))}</span> <span class="dlg__file-name" translate="no"${attr("title", f.path)}>${escape_html(fileName(f.path))}</span> <span class="dlg__file-path" translate="no"${attr("title", f.path)}>${escape_html(shortParentDir(f.path, dialogPaths()))}</span> `);
							if (recommendation?.fileId === f.fileId) $$renderer.push(`<!--[0--><span class="dlg__reason svelte-1wpsb6h">${escape_html(recommendation.text)}</span>`);
							else $$renderer.push("<!--[-1-->");
							$$renderer.push(`<!--]--></div> <span class="dlg__size num-unit">${escape_html(formatBytes(f.sizeBytes))}</span></li>`);
						}
						$$renderer.push(`<!--]--></ul>`);
					} else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> <!--[-->`);
					const each_array_2 = ensure_array_like(errors());
					for (let $$index_2 = 0, $$length = each_array_2.length; $$index_2 < $$length; $$index_2++) {
						let issue = each_array_2[$$index_2];
						$$renderer.push(`<p class="dlg__issue dlg__issue--error">${escape_html(issue.message)}</p>`);
					}
					$$renderer.push(`<!--]--> <!--[-->`);
					const each_array_3 = ensure_array_like(hints());
					for (let $$index_3 = 0, $$length = each_array_3.length; $$index_3 < $$length; $$index_3++) {
						let issue = each_array_3[$$index_3];
						$$renderer.push(`<p class="dlg__issue dlg__issue--hint">${escape_html(issue.message)}</p>`);
					}
					$$renderer.push(`<!--]--> <!--[-->`);
					const each_array_4 = ensure_array_like(warnings());
					for (let $$index_4 = 0, $$length = each_array_4.length; $$index_4 < $$length; $$index_4++) {
						let issue = each_array_4[$$index_4];
						$$renderer.push(`<div class="dlg__issue-container svelte-1wpsb6h"><p${attr_class(`dlg__issue ${issue.code === "PERMANENT" ? "dlg__issue--error" : "dlg__issue--warn"}`, "svelte-1wpsb6h")}>⚠ ${escape_html(issue.message)}</p> `);
						if (issue.conflictGroupId && onnavigategroup) $$renderer.push(`<!--[0--><button type="button" class="btn btn--ghost dlg__goto-btn svelte-1wpsb6h">${escape_html(t("delete_dialog.goto_group", { groupId: issue.conflictGroupId }))}</button>`);
						else $$renderer.push("<!--[-1-->");
						$$renderer.push(`<!--]--></div>`);
					}
					$$renderer.push(`<!--]--> `);
					if (assessment.requiresExtraConfirm && assessment.canProceed) $$renderer.push(`<!--[0--><label class="dlg__ack"><input type="checkbox"${attr("checked", acknowledged, true)}/> ${escape_html(t("bulk_dialog.ack_danger"))}</label>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (error) $$renderer.push(`<!--[0--><p class="dlg__issue dlg__issue--error" role="alert" data-testid="delete-error">${escape_html(error)}</p>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> <div class="dlg__actions"><button type="button" class="btn btn--outline" data-initial-focus=""${attr("disabled", busy, true)}>${escape_html(t("common.cancel"))}</button> <button type="button"${attr_class(`btn ${mode === "permanent" ? "btn--danger" : "btn--primary"}`)}${attr("disabled", confirmDisabled(), true)}${attr("aria-busy", busy)}>${escape_html(confirmLabel())}</button></div>`);
				},
				$$slots: { default: true }
			});
		}
		do {
			$$settled = true;
			$$inner_renderer = $$renderer.copy();
			$$render_inner($$inner_renderer);
		} while (!$$settled);
		$$renderer.subsume($$inner_renderer);
		bind_props($$props, {
			open,
			mode
		});
	});
}
function clamp01(n) {
	if (n < 0) return 0;
	if (n > 1) return 1;
	return n;
}
function partitionByIntroOutro(overlaps) {
	const shown = [];
	const hidden = [];
	for (const o of overlaps) if (o.introOutro === true) hidden.push(o);
	else shown.push(o);
	return {
		shown,
		hidden
	};
}
function coverageFraction(o) {
	if (o.clipScenes <= 0) return 0;
	return clamp01(o.matchedScenes / o.clipScenes);
}
function overlapFraction(o, sourceDurationMs) {
	if (sourceDurationMs <= 0) return {
		start: 0,
		end: 0
	};
	const start = clamp01(o.startMs / sourceDurationMs);
	const end = clamp01(o.endMs / sourceDurationMs);
	return {
		start,
		end: Math.max(start, end)
	};
}
function layoutOverlaps(sourceDurationMs, overlaps, maxSegments = 200) {
	if (sourceDurationMs <= 0 || overlaps.length === 0) return [];
	const limit = Math.max(0, Math.floor(maxSegments));
	const ordered = (overlaps.length <= limit ? overlaps : overlaps.toSorted((a, b) => {
		const byCoverage = coverageFraction(b) - coverageFraction(a);
		if (byCoverage !== 0) return byCoverage;
		return a.clipFileId - b.clipFileId;
	}).slice(0, limit)).map((o) => {
		const { start, end } = overlapFraction(o, sourceDurationMs);
		return {
			clipFileId: o.clipFileId,
			startFraction: start,
			endFraction: end,
			startMs: o.startMs,
			endMs: o.endMs,
			coverage: coverageFraction(o),
			introOutro: o.introOutro
		};
	}).sort((a, b) => {
		if (a.startFraction !== b.startFraction) return a.startFraction - b.startFraction;
		if (a.endFraction !== b.endFraction) return a.endFraction - b.endFraction;
		return a.clipFileId - b.clipFileId;
	});
	const laneEnds = [];
	return ordered.map((seg) => {
		let lane = laneEnds.findIndex((end) => end <= seg.startFraction);
		if (lane === -1) {
			lane = laneEnds.length;
			laneEnds.push(seg.endFraction);
		} else laneEnds[lane] = seg.endFraction;
		return {
			...seg,
			lane
		};
	});
}
function laneCount(segments) {
	let max = -1;
	for (const s of segments) if (s.lane > max) max = s.lane;
	return max + 1;
}
// src/lib/components/OverlapTimeline.svelte
function OverlapTimeline($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { sourceDurationMs, overlaps, sourceLabel = t("timeline.source"), headingLabel = t("timeline.heading_partial"), notice = void 0, clipLabels = void 0, onselectclip = void 0, selectedClipId = null } = $$props;
		function formatClipLabel(clipFileId) {
			const name = clipLabels?.get(clipFileId);
			return name ? name : t("timeline.video_label", { id: clipFileId });
		}
		const LANE_HEIGHT = 18;
		const sortedRows = derived(() => notice || sourceDurationMs <= 0 ? [] : overlaps.toSorted((a, b) => a.startMs - b.startMs || a.endMs - b.endMs || a.clipFileId - b.clipFileId));
		let offset = 0;
		const pageRows = derived(() => sortedRows().slice(offset, 200));
		const segments = derived(() => layoutOverlaps(sourceDurationMs, notice ? overlaps : pageRows()));
		const lanes = derived(() => laneCount(segments()));
		const ticks = derived(() => [
			0,
			.25,
			.5,
			.75,
			1
		].map((f) => ({
			fraction: f,
			label: formatDuration(sourceDurationMs * f)
		})));
		$$renderer.push(`<section class="timeline svelte-1eblzmg" data-testid="overlap-timeline"><header class="timeline__head svelte-1eblzmg"><span class="eyebrow">${escape_html(headingLabel)}</span> <span class="timeline__source svelte-1eblzmg" translate="no"${attr("title", sourceLabel)}>${escape_html(sourceLabel)}</span></header> `);
		if (notice) $$renderer.push(`<!--[0--><p class="timeline__notice svelte-1eblzmg" data-testid="overlap-notice">${escape_html(notice)}</p>`);
		else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--> `);
		if (segments().length === 0) {
			$$renderer.push("<!--[0-->");
			if (!notice) $$renderer.push(`<!--[0--><p class="timeline__empty svelte-1eblzmg">${escape_html(t("timeline.empty_overlaps"))}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]-->`);
		} else {
			$$renderer.push("<!--[-1-->");
			if (sortedRows().length > 200) $$renderer.push(`<!--[0--><div class="timeline__controls svelte-1eblzmg"><button class="btn btn--outline" type="button"${attr("disabled", true, true)}>${escape_html(t("timeline.previous"))}</button> <span class="timeline__page-range svelte-1eblzmg" aria-live="polite">${escape_html(t("timeline.page_range", {
				first: 1,
				last: offset + pageRows().length,
				total: sortedRows().length
			}))}</span> <button class="btn btn--outline" type="button"${attr("disabled", offset + pageRows().length >= sortedRows().length, true)}>${escape_html(t("timeline.next"))}</button></div>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <div class="timeline__lanes-scroll svelte-1eblzmg"${attr("role", Math.max(1, lanes()) * LANE_HEIGHT > 240 ? "region" : void 0)}${attr("aria-label", Math.max(1, lanes()) * LANE_HEIGHT > 240 ? headingLabel : void 0)}${attr("tabindex", Math.max(1, lanes()) * LANE_HEIGHT > 240 ? 0 : void 0)}><div class="timeline__lanes svelte-1eblzmg"${attr_style(`height: ${stringify(Math.max(1, lanes()) * LANE_HEIGHT)}px`)}><!--[-->`);
			const each_array = ensure_array_like(ticks());
			for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
				let tick = each_array[$$index];
				$$renderer.push(`<span class="timeline__grid svelte-1eblzmg"${attr_style(`left: ${stringify(tick.fraction * 100)}%`)}></span>`);
			}
			$$renderer.push(`<!--]--> <!--[-->`);
			const each_array_1 = ensure_array_like(segments());
			for (let i = 0, $$length = each_array_1.length; i < $$length; i++) {
				let seg = each_array_1[i];
				$$renderer.push(`<div${attr_class("timeline__bar svelte-1eblzmg", void 0, {
					"timeline__bar--intro-outro": seg.introOutro,
					"timeline__bar--active": selectedClipId === seg.clipFileId
				})} data-testid="overlap-bar"${attr_style(` left: ${stringify(seg.startFraction * 100)}%; width: ${stringify(Math.max(.6, (seg.endFraction - seg.startFraction) * 100))}%; top: ${stringify(seg.lane * LANE_HEIGHT)}px; opacity: ${stringify(.4 + seg.coverage * .6)}; `)}${attr("title", `${formatClipLabel(seg.clipFileId)} · ${formatDuration(seg.startMs)}–${formatDuration(seg.endMs)} · ${t("timeline.match_rate", { percent: Math.round(seg.coverage * 100) })}${seg.introOutro ? t("timeline.intro_outro_suspect_suffix") : ""}`)}></div>`);
			}
			$$renderer.push(`<!--]--></div></div> <div class="timeline__ruler svelte-1eblzmg"><!--[-->`);
			const each_array_2 = ensure_array_like(ticks());
			for (let $$index_2 = 0, $$length = each_array_2.length; $$index_2 < $$length; $$index_2++) {
				let tick = each_array_2[$$index_2];
				$$renderer.push(`<span${attr_class("timeline__tick svelte-1eblzmg", void 0, { "timeline__tick--end": tick.fraction === 1 })}>${escape_html(tick.label)}</span>`);
			}
			$$renderer.push(`<!--]--></div> `);
			if (!notice) {
				$$renderer.push("<!--[0-->");
				function overlapItem($$renderer, seg) {
					$$renderer.push(`<span class="timeline__list-id svelte-1eblzmg" translate="no"${attr("title", formatClipLabel(seg.clipFileId))}>${escape_html(formatClipLabel(seg.clipFileId))}</span> <span class="timeline__list-range svelte-1eblzmg">${escape_html(formatDuration(seg.startMs))}–${escape_html(formatDuration(seg.endMs))}</span> `);
					if (seg.introOutro) $$renderer.push(`<!--[0--><span class="timeline__list-badge svelte-1eblzmg" data-testid="overlap-intro-outro-badge">${escape_html(t("timeline.intro_outro_suspect"))}</span>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> <span class="timeline__list-coverage svelte-1eblzmg">${escape_html(t("timeline.match_rate", { percent: Math.round(coverageFraction(seg) * 100) }))}</span>`);
				}
				$$renderer.push(`<ul class="timeline__list svelte-1eblzmg"${attr("aria-label", t("timeline.overlaps_list_aria"))}${attr("tabindex", !onselectclip && pageRows().length > 6 ? 0 : void 0)}><!--[-->`);
				const each_array_3 = ensure_array_like(pageRows());
				for (let i = 0, $$length = each_array_3.length; i < $$length; i++) {
					let seg = each_array_3[i];
					$$renderer.push(`<li class="timeline__list-item svelte-1eblzmg" data-testid="overlap-range">`);
					if (onselectclip) {
						$$renderer.push(`<!--[0--><button type="button"${attr_class("timeline__list-btn svelte-1eblzmg", void 0, { "timeline__list-btn--active": selectedClipId === seg.clipFileId })}${attr("aria-pressed", selectedClipId === seg.clipFileId)}${attr("title", t("timeline.select_clip_title"))}>`);
						overlapItem($$renderer, seg);
						$$renderer.push(`<!----></button>`);
					} else {
						$$renderer.push("<!--[-1-->");
						overlapItem($$renderer, seg);
					}
					$$renderer.push(`<!--]--></li>`);
				}
				$$renderer.push(`<!--]--></ul>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]-->`);
		}
		$$renderer.push(`<!--]--></section>`);
	});
}
// src/lib/components/CompareView.svelte
function CompareView($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { group, cluster = null, overlaps = [], conflicts = [], onclose, onexecute, ondecide, onnavigategroup, onprevgroup, onnextgroup, hasPrevGroup = false, hasNextGroup = false, bulkSelectionCount = 0, singlePane = void 0, resolveThumbnailUrl, fetchThumbnail, fetchComparisonEvidence } = $$props;
		const DECISIONS = [
			{
				value: "keep_both",
				key: "1",
				label: () => t("compare.decide_keep_both"),
				title: () => t("compare.decide_keep_both_title")
			},
			{
				value: "not_duplicate",
				key: "2",
				label: () => t("compare.decide_not_duplicate"),
				title: () => t("compare.decide_not_duplicate_title")
			},
			{
				value: "hold",
				key: "3",
				label: () => t("compare.decide_hold"),
				title: () => t("compare.decide_hold_title")
			}
		];
		let deciding = false;
		function initialSelection(bestMode = settingsStore.current.bestCopyMode) {
			return cluster ? defaultClusterSelection(cluster, bestMode) : defaultSelection(group, bestMode);
		}
		const MEMBER_PAGE_SIZE = 60;
		const introOutroPartition = derived(() => partitionByIntroOutro(overlaps));
		const effectiveOverlaps = derived(() => introOutroVisibilityStore.shown ? overlaps : introOutroPartition().shown);
		const onlyHidden = derived(() => overlaps.length > 0 && effectiveOverlaps().length === 0);
		const overlapSource = derived(() => {
			if (group.trust !== "POSSIBLE" || onlyHidden()) return null;
			if (!effectiveOverlaps().length) return group.members[0] ?? null;
			const canonical = group.members.find((m) => m.fileId === effectiveOverlaps()[0].sourceFileId);
			if (canonical) return canonical;
			for (const o of effectiveOverlaps()) {
				const survivor = group.members.find((m) => m.fileId === o.sourceFileId || m.fileId === o.clipFileId);
				if (survivor) return survivor;
			}
			return null;
		});
		let selectedMemberId = run(() => overlapSource()?.fileId ?? null);
		run(() => overlapSource()?.fileId ?? null);
		const perspective = derived(() => {
			const id = selectedMemberId;
			if (id === null) return null;
			const member = group.members.find((m) => m.fileId === id) ?? null;
			if (!member) return null;
			if (!overlapSource()) return null;
			const remapped = [];
			for (const o of effectiveOverlaps()) if (o.sourceFileId === id) remapped.push(o);
			else if (o.clipFileId === id) remapped.push({
				...o,
				clipFileId: o.sourceFileId,
				startMs: o.clipStartMs,
				endMs: o.clipEndMs
			});
			if (remapped.length === 0 && effectiveOverlaps().length > 0) return null;
			return {
				durationMs: member.durationMs,
				label: fileName(member.path),
				overlaps: remapped
			};
		});
		const memberById = derived(() => {
			const map = /* @__PURE__ */ new Map();
			for (let i = 0; i < group.members.length; i += 1) {
				const m = group.members[i];
				map.set(m.fileId, m);
			}
			return map;
		});
		const memberLabels = derived(() => {
			const byId = memberById();
			const cache = /* @__PURE__ */ new Map();
			return { get(fileId) {
				const hit = cache.get(fileId);
				if (hit !== void 0) return hit;
				const m = byId.get(fileId);
				if (!m) return void 0;
				const label = fileName(m.path);
				cache.set(fileId, label);
				return label;
			} };
		});
		let previewMode = null;
		let manualSelectionKeptNotice = false;
		let lightboxOpen = false;
		let lightboxView = "side-by-side";
		let lightboxSide = "left";
		let selected = run(() => initialSelection());
		let diffOnly = false;
		let mode = "trash";
		let dialogOpen = false;
		let busy = false;
		let deleteError = null;
		let memberOffset = 0;
		const pathCopy = createCopyFeedback();
		run(() => group.groupId);
		let isNarrowViewport = false;
		const isSinglePane = derived(() => singlePane ?? isNarrowViewport);
		const defaultMode = derived(() => settingsStore.current.bestCopyMode ?? "archival");
		const defaultModeLabel = derived(() => {
			const opt = BEST_COPY_MODE_OPTIONS.find((o) => o.value === defaultMode());
			return opt ? t(opt.labelKey) : defaultMode();
		});
		const activeMode = derived(() => previewMode ?? defaultMode());
		const modeBestIds = derived(() => resolveAllModeBestIds(group, defaultMode()));
		const bestId = derived(() => modeBestIds()[activeMode()]);
		const ordered = derived(() => membersByQuality(group, activeMode(), defaultMode()));
		const pagedMembers = derived(() => ordered().length <= MEMBER_PAGE_SIZE ? ordered() : ordered().slice(memberOffset, 60));
		const clusterGroupByFileId = derived(() => {
			const map = /* @__PURE__ */ new Map();
			if (!cluster) return map;
			for (let i = 0; i < cluster.members.length; i += 1) {
				const cm = cluster.members[i];
				if (!map.has(cm.fileId)) map.set(cm.fileId, cm.groupId);
			}
			return map;
		});
		const extraSimilarByFileId = derived(() => {
			const map = /* @__PURE__ */ new Map();
			if (!cluster) return map;
			for (let i = 0; i < cluster.members.length; i += 1) {
				const cm = cluster.members[i];
				const count = cm.extraSimilarCount ?? 0;
				if (count > 0) map.set(cm.fileId, count);
			}
			return map;
		});
		function getAltBadges(fileId) {
			const badges = [];
			if (fileId === bestId()) return badges;
			if (activeMode() !== "space_saving" && fileId === modeBestIds().space_saving) badges.push(t("compare.badge_optimal"));
			if (activeMode() !== "max_quality" && fileId === modeBestIds().max_quality) badges.push(t("compare.badge_quality"));
			if (activeMode() !== "min_size" && fileId === modeBestIds().min_size) badges.push(t("compare.badge_min_size"));
			if (activeMode() !== "archival" && fileId === modeBestIds().archival) badges.push(t("compare.badge_archival"));
			if (activeMode() !== "compatible" && fileId === modeBestIds().compatible) badges.push(t("compare.badge_compatible"));
			if (activeMode() !== "max_resolution" && fileId === modeBestIds().max_resolution) badges.push(t("compare.badge_resolution"));
			return badges;
		}
		const relation = derived(() => group.trust === "POSSIBLE" && onlyHidden() ? {
			headline: t("relation.partial_intro_outro_headline"),
			detail: t("relation.hidden_intro_outro_detail")
		} : describeRelation(group, effectiveOverlaps(), cluster ? memberTrustLevels(cluster) : [group.trust]));
		const diffs = derived(() => differingSpecs(group.members, parentDir));
		const SPEC_ROW_KEYS = [
			"resolution",
			"duration",
			"size",
			"bitrate",
			"codec"
		];
		const canFilterDiffOnly = derived(() => SPEC_ROW_KEYS.some((k) => diffs().has(k)) && SPEC_ROW_KEYS.some((k) => !diffs().has(k)));
		const hideSameSpecs = derived(() => diffOnly);
		const bestMember = derived(() => group.members.find((m) => m.fileId === bestId()));
		const evidenceLeftMember = derived(() => bestMember() ?? overlapSource() ?? ordered()[0]);
		const comparisonMember = derived(() => group.members.find((m) => m.fileId === selectedMemberId && m.fileId !== evidenceLeftMember()?.fileId) ?? ordered().find((m) => m.fileId !== evidenceLeftMember()?.fileId));
		const selectedGrade = derived(() => group.learnedGrades?.find((pair) => pair.fileA === evidenceLeftMember()?.fileId && pair.fileB === comparisonMember()?.fileId || pair.fileB === evidenceLeftMember()?.fileId && pair.fileA === comparisonMember()?.fileId)?.grade);
		let evidencePending = false;
		let evidenceError = false;
		const exactGroup = derived(() => group.trust === "EXACT" && (!cluster || cluster.members.every((member) => member.trust === "EXACT" && member.groupId === cluster.members[0]?.groupId)));
		const hasOverlapPerspective = derived(() => perspective() !== null);
		const canSwitchSceneTarget = derived(() => !exactGroup() && !hasOverlapPerspective() && group.members.length > 2);
		const isPossibleOnly = derived(() => group.trust === "POSSIBLE" && (!cluster || cluster.members.every((member) => member.trust === "POSSIBLE")));
		const memberPaths = derived(() => group.members.map((m) => m.path));
		const evidenceLoading = delayedFlag(() => evidencePending);
		const displayLeftSide = derived(() => void 0);
		const displayRightSide = derived(() => void 0);
		function sceneTime(timestampMs) {
			return formatDuration(timestampMs, "milliseconds");
		}
		const keep = derived(() => {
			const best = bestMember();
			if (!best) return null;
			if (exactGroup()) return t("compare.keep_exact");
			const reason = group.reasonByMode?.[activeMode()] ?? null;
			if (!reason) return null;
			const opt = BEST_COPY_MODE_OPTIONS.find((o) => o.value === activeMode());
			const label = opt ? t(opt.labelKey) : activeMode();
			return t("compare.keep_reason_desc", {
				label,
				reason: keepReason(reason, activeMode(), best)
			});
		});
		const conflictsByFileId = derived(() => new Map((conflicts ?? []).map((c) => [c.fileId, c])));
		const assessment = derived(() => cluster ? assessClusterDeletion(cluster, selected, mode, conflicts, activeMode()) : assessDeletion(group, selected, mode, conflicts, activeMode()));
		const blockingError = derived(() => assessment().issues.find((i) => i.level === "error") ?? null);
		const blockingHint = derived(() => assessment().issues.find((i) => i.level === "hint") ?? null);
		function handleModeChange(newMode) {
			previewMode = newMode === defaultMode() ? null : newMode;
			selected = initialSelection(newMode);
			manualSelectionKeptNotice = false;
		}
		function flipLightboxSide() {
			if (lightboxView === "side-by-side") {
				lightboxView = "single";
				lightboxSide = lightboxSide === "left" ? "right" : "left";
			} else lightboxSide = lightboxSide === "left" ? "right" : "left";
		}
		function handleLightboxKeydown(event) {
			if (event.altKey || event.ctrlKey || event.metaKey) return;
			if (event.key === "ArrowLeft") {
				event.preventDefault();
				if (lightboxView === "single") lightboxSide = lightboxSide === "left" ? "right" : "left";
				else {
					lightboxView = "single";
					lightboxSide = "left";
				}
				return;
			}
			if (event.key === "ArrowRight") {
				event.preventDefault();
				if (lightboxView === "single") lightboxSide = lightboxSide === "right" ? "left" : "right";
				else {
					lightboxView = "single";
					lightboxSide = "right";
				}
				return;
			}
			if (event.key === " ") {
				const target = event.target;
				if (target?.closest("button") && !target.closest("[data-testid=\"lightbox-flip\"]")) return;
				event.preventDefault();
				flipLightboxSide();
			}
		}
		function selectMember(fileId) {
			selectedMemberId = fileId;
		}
		function openDeleteDialog() {
			if (busy || !assessment().canProceed) return false;
			deleteError = null;
			dialogOpen = true;
			return true;
		}
		async function confirmDelete() {
			if (busy || !dialogOpen || !assessment().canProceed) return;
			deleteError = null;
			busy = true;
			try {
				const outcome = await onexecute([...selected], mode);
				if (outcome.ok) dialogOpen = false;
				else if (outcome.rejectCode !== null) deleteError = normalizeError(outcome.detail || t("compare.delete_error_fallback")).message;
				else dialogOpen = false;
			} finally {
				busy = false;
			}
		}
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			$$renderer.push(`<section${attr_class("compare svelte-17zgfxi", void 0, { "compare--single-pane": isSinglePane() })}><header class="compare__head svelte-17zgfxi"><div class="compare__heading svelte-17zgfxi">`);
			TrustBadge($$renderer, {
				trust: group.trust,
				collapseAt: 428
			});
			$$renderer.push(`<!----> `);
			if (selectedGrade()) {
				$$renderer.push("<!--[0-->");
				const gradeLabel = selectedGrade() === "NEEDS_REVIEW" ? t("relation.grade_review") : t("relation.grade_confirmed");
				$$renderer.push(`<span class="badge badge--learned"${attr("title", gradeLabel)}>${escape_html(gradeLabel)}</span>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (group.origin === "learned") $$renderer.push(`<!--[0--><span class="badge badge--learned" data-testid="evidence-learned-badge"${attr("title", t("relation.found_by_precise_scan"))}>${escape_html(t("relation.found_by_precise_scan"))}</span>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <h2 class="compare__title svelte-17zgfxi">${escape_html(t("compare.group_heading", { groupId: group.groupId }))}</h2> <span class="compare__count svelte-17zgfxi">${escape_html(t("compare.copies_count", { count: group.members.length }))}</span></div> <div class="compare__head-actions svelte-17zgfxi">`);
			if (canFilterDiffOnly()) $$renderer.push(`<!--[0--><button${attr_class("btn btn--outline compare__diff-toggle svelte-17zgfxi", void 0, { "compare__diff-toggle--active": diffOnly })} type="button"${attr("aria-pressed", diffOnly)} data-testid="compare-diff-toggle">${escape_html(t("compare.diff_only"))}</button>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (onprevgroup || onnextgroup) {
				$$renderer.push(`<!--[0--><div class="compare__step-nav svelte-17zgfxi"><button class="btn btn--ghost compare__step-btn svelte-17zgfxi" type="button"${attr("disabled", !hasPrevGroup, true)}${attr("aria-label", t("compare.prev_group"))}${attr("title", t("compare.prev_group") + " (K / ↑)")} aria-keyshortcuts="K ArrowUp">`);
				Icon($$renderer, { name: "chevron-left" });
				$$renderer.push(`<!----></button> <button class="btn btn--ghost compare__step-btn svelte-17zgfxi" type="button"${attr("disabled", !hasNextGroup, true)}${attr("aria-label", t("compare.next_group"))}${attr("title", t("compare.next_group") + " (J / ↓)")} aria-keyshortcuts="J ArrowDown">`);
				Icon($$renderer, { name: "chevron-right" });
				$$renderer.push(`<!----></button></div>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <button class="btn btn--ghost compare__close svelte-17zgfxi" type="button">${escape_html(isSinglePane() ? t("compare.back_to_list") : t("compare.close_btn"))}</button></div></header> <div class="compare__scroll svelte-17zgfxi"><div class="relation svelte-17zgfxi" data-testid="relation-summary"><div class="relation__header svelte-17zgfxi"><div class="relation__info svelte-17zgfxi"><p class="relation__headline svelte-17zgfxi">${escape_html(relation().headline)}</p> <p class="relation__detail svelte-17zgfxi">${escape_html(relation().detail)}</p></div> <div class="relation__mode svelte-17zgfxi"><label class="relation__mode-label svelte-17zgfxi" for="compare-best-mode">${escape_html(t("compare.policy_preview_label"))}</label> `);
			$$renderer.select({
				id: "compare-best-mode",
				class: "input relation__mode-select",
				value: activeMode(),
				onchange: (e) => handleModeChange(e.currentTarget.value)
			}, ($$renderer) => {
				$$renderer.push(`<!--[-->`);
				const each_array = ensure_array_like(BEST_COPY_MODE_OPTIONS);
				for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
					let opt = each_array[$$index];
					$$renderer.option({ value: opt.value }, ($$renderer) => {
						$$renderer.push(`${escape_html(t(opt.labelKey))}`);
					});
				}
				$$renderer.push(`<!--]-->`);
			}, "svelte-17zgfxi");
			$$renderer.push(` `);
			if (previewMode !== null) $$renderer.push(`<!--[0--><p class="relation__mode-note svelte-17zgfxi" role="status" data-testid="best-mode-preview-hint">${escape_html(t("compare.policy_preview_hint", { defaultLabel: defaultModeLabel() }))}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (manualSelectionKeptNotice) $$renderer.push(`<!--[0--><div class="relation__mode-manual svelte-17zgfxi" role="status" data-testid="policy-manual-notice"><span>${escape_html(t("compare.policy_manual_kept"))}</span> <button type="button" class="chip-btn" data-testid="policy-reapply-selection">${escape_html(t("compare.policy_reapply_btn"))}</button></div>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div></div> `);
			if (ondecide) {
				$$renderer.push(`<!--[0--><div class="decide svelte-17zgfxi" role="group"${attr("aria-label", t("compare.decide_aria"))} data-testid="review-decision"><!--[-->`);
				const each_array_1 = ensure_array_like(DECISIONS);
				for (let $$index_1 = 0, $$length = each_array_1.length; $$index_1 < $$length; $$index_1++) {
					let d = each_array_1[$$index_1];
					$$renderer.push(`<button class="btn btn--outline" type="button"${attr("title", d.title())}${attr("aria-keyshortcuts", bulkSelectionCount > 0 ? void 0 : d.key)}${attr("disabled", deciding, true)}>${escape_html(d.value === "keep_both" && group.members.length === 2 ? t("compare.decide_keep_both_two") : d.label())} `);
					if (bulkSelectionCount === 0) $$renderer.push(`<!--[0--><kbd class="decide__key svelte-17zgfxi" aria-hidden="true">${escape_html(d.key)}</kbd>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--></button>`);
				}
				$$renderer.push(`<!--]--> `);
				if (cluster?.reviewStatus && cluster.reviewStatus !== "UNREVIEWED") $$renderer.push(`<!--[0--><button class="btn btn--ghost" type="button"${attr("disabled", deciding, true)}>${escape_html(t("compare.decide_reset_unreviewed"))}</button>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></div> `);
				if (bulkSelectionCount > 0) $$renderer.push(`<!--[0--><p class="compare__shortcut-scope svelte-17zgfxi" data-testid="compare-shortcut-scope">${escape_html(t("compare.shortcut_scope_bulk", { count: formatNumber(bulkSelectionCount) }))}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]-->`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div> `);
			IntroOutroToggleBar($$renderer, { hiddenCount: introOutroPartition().hidden.length });
			$$renderer.push(`<!----> `);
			if (perspective()) {
				$$renderer.push("<!--[0-->");
				OverlapTimeline($$renderer, {
					sourceDurationMs: perspective().durationMs,
					overlaps: perspective().overlaps,
					sourceLabel: perspective().label,
					headingLabel: overlaps.length ? t("compare.timeline_partial_overlap") : t("compare.timeline_unknown"),
					notice: overlaps.length ? void 0 : t("compare.timeline_no_data"),
					clipLabels: memberLabels(),
					onselectclip: (id) => selectMember(id),
					selectedClipId: selectedMemberId
				});
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (evidenceLeftMember() && comparisonMember()) {
				$$renderer.push(`<!--[0--><section class="evidence svelte-17zgfxi"${attr("aria-label", t("compare.evidence_heading"))} data-testid="comparison-evidence"${attr("aria-busy", evidencePending)}>`);
				if (exactGroup()) $$renderer.push(`<!--[0--><p>${escape_html(t("compare.evidence_exact"))}</p>`);
				else {
					$$renderer.push(`<!--[-1--><div class="evidence__status svelte-17zgfxi" aria-live="polite"><span>`);
					if (evidenceLoading.current) $$renderer.push(`<!--[0-->${escape_html(t("compare.evidence_loading"))}`);
					else $$renderer.push(`<!--[1--><span${attr_class("svelte-17zgfxi", void 0, { "evidence__error": evidenceError })}>${escape_html(t("compare.evidence_none"))}</span>`);
					$$renderer.push(`<!--]--></span> `);
					$$renderer.push(`<!--[0--><button class="btn btn--ghost evidence__retry svelte-17zgfxi" type="button"${attr("disabled", evidencePending, true)}${attr("aria-busy", evidencePending)}>${escape_html(t("app_shell.retry"))}</button>`);
					$$renderer.push(`<!--]--></div> `);
					$$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					$$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					$$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> <div class="evidence__frames svelte-17zgfxi"><!--[-->`);
					const each_array_2 = ensure_array_like([{
						member: evidenceLeftMember(),
						side: displayLeftSide(),
						name: "left"
					}, {
						member: comparisonMember(),
						side: displayRightSide(),
						name: "right"
					}]);
					for (let $$index_2 = 0, $$length = each_array_2.length; $$index_2 < $$length; $$index_2++) {
						let item = each_array_2[$$index_2];
						$$renderer.push(`<figure${attr("data-testid", `comparison-frame-${item.name}`)} class="svelte-17zgfxi">`);
						$$renderer.push(`<!--[-1--><button type="button" class="evidence__frame-btn svelte-17zgfxi"${attr("data-testid", `evidence-zoom-${item.name}`)}${attr("title", t("compare.evidence_zoom_title"))}${attr("aria-label", t("compare.evidence_zoom_aria", { name: fileName(item.member.path) }))}><!---->`);
						Thumbnail($$renderer, {
							src: item.side ? null : item.member.thumbnailUrl,
							fileId: item.member.fileId,
							revision: item.side ? item.side.thumbnailRevision : item.member.thumbnailRevision,
							timestampMs: item.side?.timestampMs,
							resolveThumbnailUrl,
							fetchThumbnail,
							failureText: item.side ? t("compare.evidence_image_error") : void 0,
							onfail: () => true,
							alt: t("compare.thumb_alt", { fileId: item.member.fileId })
						});
						$$renderer.push(`<!----></button>`);
						$$renderer.push(`<!--]--> <figcaption class="svelte-17zgfxi"><span class="evidence__filename svelte-17zgfxi" translate="no"${attr("title", item.member.path)}>${escape_html(fileName(item.member.path))}</span> `);
						if (item.side) {
							$$renderer.push(`<!--[0--><span class="evidence__time svelte-17zgfxi">${escape_html(sceneTime(item.side.timestampMs))}`);
							$$renderer.push("<!--[-1-->");
							$$renderer.push(`<!--]--></span>`);
						} else $$renderer.push(`<!--[1--><span>${escape_html(t("compare.representative_image"))}</span>`);
						$$renderer.push(`<!--]--></figcaption></figure>`);
					}
					$$renderer.push(`<!--]--></div>`);
				}
				$$renderer.push(`<!--]--></section>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (ordered().length > MEMBER_PAGE_SIZE) $$renderer.push(`<!--[0--><div class="compare__pager svelte-17zgfxi" data-testid="compare-member-pager"><button class="btn btn--outline" type="button"${attr("disabled", true, true)}>${escape_html(t("compare.members_previous"))}</button> <span class="compare__page-range svelte-17zgfxi" aria-live="polite">${escape_html(t("compare.members_page_range", {
				first: 1,
				last: memberOffset + pagedMembers().length,
				total: ordered().length
			}))}</span> <button class="btn btn--outline" type="button"${attr("disabled", memberOffset + pagedMembers().length >= ordered().length, true)}>${escape_html(t("compare.members_next"))}</button></div>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <div class="compare__grid svelte-17zgfxi"><!--[-->`);
			const each_array_3 = ensure_array_like(pagedMembers());
			for (let $$index_5 = 0, $$length = each_array_3.length; $$index_5 < $$length; $$index_5++) {
				let member = each_array_3[$$index_5];
				const isBest = !isPossibleOnly() && member.fileId === bestId();
				const altBadges = isPossibleOnly() ? [] : getAltBadges(member.fileId);
				const isFocused = hasOverlapPerspective() && member.fileId === selectedMemberId;
				const isComparingRight = !exactGroup() && comparisonMember()?.fileId === member.fileId;
				const canFocusOverlap = hasOverlapPerspective();
				const canSwitchCompare = canSwitchSceneTarget() && member.fileId !== evidenceLeftMember()?.fileId;
				const isInteractiveMedia = canFocusOverlap || canSwitchCompare;
				const fileConflict = conflictsByFileId().get(member.fileId);
				const ownGroupId = cluster ? clusterGroupByFileId().get(member.fileId) ?? group.groupId : group.groupId;
				const extraSimilarCount = extraSimilarByFileId().get(member.fileId) ?? 0;
				const otherBestRole = fileConflict?.memberships.find((m) => m.isBest && m.groupId !== ownGroupId);
				const specDiff = isPossibleOnly() ? null : computeSpecDiff(bestMember(), member);
				const memberNameParts = splitFileName(fileName(member.path));
				$$renderer.push(`<article${attr_class("member svelte-17zgfxi", void 0, {
					"member--best": isBest,
					"member--focused": isFocused
				})}>`);
				if (isInteractiveMedia) {
					$$renderer.push(`<!--[0--><button type="button" class="member__focus svelte-17zgfxi"${attr("aria-pressed", canFocusOverlap ? isFocused : isComparingRight)}${attr("title", canFocusOverlap ? t("compare.focus_title") : t("compare.compare_scene_title"))}><span class="sr-only">${escape_html(canFocusOverlap ? t("compare.focus_aria", { name: fileName(member.path) }) : t("compare.compare_scene_aria", { name: fileName(member.path) }))}</span> <span class="member__thumb svelte-17zgfxi">`);
					Thumbnail($$renderer, {
						src: member.thumbnailUrl,
						fileId: member.fileId,
						revision: member.thumbnailRevision,
						resolveThumbnailUrl,
						fetchThumbnail,
						alt: t("compare.thumb_alt", { fileId: member.fileId })
					});
					$$renderer.push(`<!----> `);
					if (isBest) $$renderer.push(`<!--[0--><span class="member__bestflag svelte-17zgfxi">${escape_html(t("compare.best_badge"))}</span>`);
					else if (altBadges.length > 0) {
						$$renderer.push(`<!--[1--><span class="member__altbadges svelte-17zgfxi"><!--[-->`);
						const each_array_4 = ensure_array_like(altBadges);
						for (let $$index_3 = 0, $$length = each_array_4.length; $$index_3 < $$length; $$index_3++) {
							let badge = each_array_4[$$index_3];
							$$renderer.push(`<span class="member__altbestflag svelte-17zgfxi">${escape_html(badge)}</span>`);
						}
						$$renderer.push(`<!--]--></span>`);
					} else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (isComparingRight) $$renderer.push(`<!--[0--><span class="member__comparing-flag svelte-17zgfxi" data-testid="member-comparing-badge">${escape_html(t("compare.comparing_badge"))}</span>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--></span></button>`);
				} else {
					$$renderer.push(`<!--[-1--><div class="member__media svelte-17zgfxi"><span class="member__thumb svelte-17zgfxi">`);
					Thumbnail($$renderer, {
						src: member.thumbnailUrl,
						fileId: member.fileId,
						revision: member.thumbnailRevision,
						resolveThumbnailUrl,
						fetchThumbnail,
						alt: t("compare.thumb_alt", { fileId: member.fileId })
					});
					$$renderer.push(`<!----> `);
					if (isBest) $$renderer.push(`<!--[0--><span class="member__bestflag svelte-17zgfxi">${escape_html(t("compare.best_badge"))}</span>`);
					else if (altBadges.length > 0) {
						$$renderer.push(`<!--[1--><span class="member__altbadges svelte-17zgfxi"><!--[-->`);
						const each_array_5 = ensure_array_like(altBadges);
						for (let $$index_4 = 0, $$length = each_array_5.length; $$index_4 < $$length; $$index_4++) {
							let badge = each_array_5[$$index_4];
							$$renderer.push(`<span class="member__altbestflag svelte-17zgfxi">${escape_html(badge)}</span>`);
						}
						$$renderer.push(`<!--]--></span>`);
					} else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (isComparingRight) $$renderer.push(`<!--[0--><span class="member__comparing-flag svelte-17zgfxi" data-testid="member-comparing-badge">${escape_html(t("compare.comparing_badge"))}</span>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--></span></div>`);
				}
				$$renderer.push(`<!--]--> <p class="member__preview-label svelte-17zgfxi" data-testid="representative-thumbnail-label">${escape_html(t("compare.representative_image"))}</p> <h3 class="member__name filename-ellipsis svelte-17zgfxi" translate="no"${attr("title", member.path)}><span class="filename-ellipsis__stem">${escape_html(memberNameParts.stem)}</span>${escape_html(memberNameParts.ext)}</h3> <p${attr_class("member__path svelte-17zgfxi", void 0, { "member__path--diff": diffs().has("folder") })} translate="no"${attr("title", member.path)}>${escape_html(shortParentDir(member.path, memberPaths()))}</p> `);
				if (isBest && keep()) $$renderer.push(`<!--[0--><p class="member__reason svelte-17zgfxi" data-testid="keep-reason">${escape_html(keep())}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <dl class="member__specs svelte-17zgfxi"><div${attr_class("svelte-17zgfxi", void 0, {
					"diff": diffs().has("resolution"),
					"member__spec--hidden": hideSameSpecs() && !diffs().has("resolution")
				})}><dt class="svelte-17zgfxi">${escape_html(t("compare.spec_resolution"))}</dt> <dd class="svelte-17zgfxi">${escape_html(formatResolution(member.width, member.height))} `);
				if (specDiff && !specDiff.isBest && specDiff.resolutionDiffText !== t("common.same")) $$renderer.push(`<!--[0--><span class="spec-delta svelte-17zgfxi" data-testid="diff-resolution">(${escape_html(specDiff.resolutionDiffText)})</span>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></dd></div> <div${attr_class("svelte-17zgfxi", void 0, {
					"diff": diffs().has("duration"),
					"member__spec--hidden": hideSameSpecs() && !diffs().has("duration")
				})}><dt class="svelte-17zgfxi">${escape_html(t("compare.spec_duration"))}</dt> <dd class="svelte-17zgfxi">${escape_html(formatDuration(member.durationMs))} `);
				if (specDiff && !specDiff.isBest && specDiff.durationDiffText !== t("common.same")) $$renderer.push(`<!--[0--><span class="spec-delta svelte-17zgfxi" data-testid="diff-duration">(${escape_html(specDiff.durationDiffText)})</span>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></dd></div> <div${attr_class("svelte-17zgfxi", void 0, {
					"diff": diffs().has("size"),
					"member__spec--hidden": hideSameSpecs() && !diffs().has("size")
				})}><dt class="svelte-17zgfxi">${escape_html(t("compare.spec_size"))}</dt> <dd class="svelte-17zgfxi"><span class="num-unit">${escape_html(formatBytes(member.sizeBytes))}</span> `);
				if (specDiff && !specDiff.isBest && specDiff.sizeDiffText !== t("common.same")) $$renderer.push(`<!--[0--><span class="spec-delta svelte-17zgfxi" data-testid="diff-size">(${escape_html(specDiff.sizeDiffText)})</span>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></dd></div> <div${attr_class("svelte-17zgfxi", void 0, {
					"diff": diffs().has("bitrate"),
					"member__spec--hidden": hideSameSpecs() && !diffs().has("bitrate")
				})}><dt class="svelte-17zgfxi">${escape_html(t("compare.spec_bitrate"))}</dt> <dd class="svelte-17zgfxi"><span class="num-unit">${escape_html(formatBitrate(member.bitrateBps))}</span> `);
				if (specDiff && !specDiff.isBest && specDiff.bitrateDiffText !== t("common.same")) $$renderer.push(`<!--[0--><span class="spec-delta svelte-17zgfxi" data-testid="diff-bitrate">(${escape_html(specDiff.bitrateDiffText)})</span>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></dd></div> <div${attr_class("svelte-17zgfxi", void 0, {
					"diff": diffs().has("codec"),
					"member__spec--hidden": hideSameSpecs() && !diffs().has("codec")
				})}><dt class="svelte-17zgfxi">${escape_html(t("compare.spec_codec"))}</dt><dd class="svelte-17zgfxi">${escape_html(member.codec)} · ${escape_html(member.container)}</dd></div></dl> `);
				if (extraSimilarCount > 0) $$renderer.push(`<!--[0--><p class="member__extra-similar svelte-17zgfxi" data-testid="member-extra-similar">${escape_html(t("compare.extra_similar_others", { count: formatNumber(extraSimilarCount) }))}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> `);
				if (otherBestRole) {
					$$renderer.push(`<!--[0--><div class="member__conflict-warn svelte-17zgfxi" data-testid="cross-group-conflict-warn"><span class="member__conflict-text svelte-17zgfxi">${escape_html(t("compare.conflict_notice", { groupId: otherBestRole.groupId }))}</span> `);
					if (onnavigategroup) $$renderer.push(`<!--[0--><button type="button" class="btn btn--ghost">${escape_html(t("compare.conflict_goto"))}</button>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--></div>`);
				} else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <div class="member__actions svelte-17zgfxi"><label class="member__select svelte-17zgfxi"><input type="checkbox"${attr("checked", selected.has(member.fileId), true)}/> ${escape_html(t("compare.delete_select"))}</label> <div class="member__btns svelte-17zgfxi">`);
				if (group.members.length > 1) $$renderer.push(`<!--[0--><button class="btn btn--outline member__keep-only svelte-17zgfxi" type="button" data-testid="keep-only-this"${attr("title", t("compare.keep_only_this_title"))}>${escape_html(t("compare.keep_only_this"))}</button>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <button class="btn btn--ghost" type="button"${attr("title", t("compare.copy_path_title"))}${attr("aria-label", pathCopy.copiedId === member.fileId ? t("compare.path_copied_text") : t("compare.copy_path"))} data-testid="copy-member-path">`);
				Icon($$renderer, {
					name: "copy",
					class: "cmp__icon"
				});
				$$renderer.push(`<!----> <span class="cmp__label svelte-17zgfxi">${escape_html(pathCopy.copiedId === member.fileId ? t("compare.path_copied_text") : t("compare.copy_path"))}</span></button> <button class="btn btn--ghost" type="button"${attr("title", t("compare.open_folder_title"))}${attr("aria-label", t("compare.open_folder"))}>`);
				Icon($$renderer, {
					name: "folder",
					class: "cmp__icon"
				});
				$$renderer.push(`<!----> <span class="cmp__label svelte-17zgfxi">${escape_html(t("compare.open_folder"))}</span></button></div></div></article>`);
			}
			$$renderer.push(`<!--]--></div></div> <footer class="compare__foot svelte-17zgfxi">`);
			$$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <div class="compare__summary svelte-17zgfxi">`);
			if (assessment().plan) {
				$$renderer.push(`<!--[0--><span class="svelte-17zgfxi">${escape_html(t("compare.summary_selected", { count: assessment().plan.toDelete.length }))} `);
				if (mode === "permanent") $$renderer.push(`<!--[0-->${escape_html(t("compare.summary_permanent_reclaim", { size: formatBytes(assessment().plan.reclaimedBytes) }))}`);
				else $$renderer.push(`<!--[-1-->${escape_html(t("compare.summary_trash_reclaim", { size: formatBytes(assessment().plan.reclaimedBytes) }))} <span class="compare__hint svelte-17zgfxi">${escape_html(t("compare.trash_hint"))}</span>`);
				$$renderer.push(`<!--]--></span>`);
			} else if (blockingError()) $$renderer.push(`<!--[1--><span class="compare__blocked svelte-17zgfxi" data-testid="compare-blocked-error">${escape_html(blockingError().message)}</span>`);
			else $$renderer.push(`<!--[-1--><span class="compare__hint svelte-17zgfxi" data-testid="compare-selection-hint">${escape_html(blockingHint()?.message ?? rejectMessage("NONE_SELECTED"))}</span>`);
			$$renderer.push(`<!--]--> <button${attr_class(`btn compare__delete-btn ${mode === "permanent" ? "btn--danger" : "btn--caution"}`, "svelte-17zgfxi")} type="button" data-testid="compare-delete-trigger"${attr("aria-keyshortcuts", bulkSelectionCount > 0 ? void 0 : "Delete")}${attr("disabled", busy || !assessment().canProceed, true)}${attr("title", mode === "permanent" ? t("compare.btn_permanent") : mode === "hard_link" || mode === "symbolic_link" ? t("compare.btn_link") : t("compare.btn_trash"))}${attr("aria-label", deleteModeActionLabel(mode))}>`);
			Icon($$renderer, {
				name: "trash",
				class: "cmp__icon"
			});
			$$renderer.push(`<!----> <span class="cmp__label">${escape_html(deleteModeActionLabel(mode))}</span></button></div></footer> `);
			if (evidenceLeftMember() && comparisonMember() && !exactGroup()) {
				$$renderer.push("<!--[0-->");
				const leftFrame = {
					member: evidenceLeftMember(),
					side: displayLeftSide(),
					name: "left"
				};
				const rightFrame = {
					member: comparisonMember(),
					side: displayRightSide(),
					name: "right"
				};
				const visibleLightboxFrames = lightboxView === "side-by-side" ? [leftFrame, rightFrame] : [lightboxSide === "left" ? leftFrame : rightFrame];
				ModalDialog($$renderer, {
					titleId: "evidence-lightbox-title",
					class: "evidence-lightbox",
					testId: "evidence-lightbox",
					onkeydown: handleLightboxKeydown,
					get open() {
						return lightboxOpen;
					},
					set open($$value) {
						lightboxOpen = $$value;
						$$settled = false;
					},
					children: ($$renderer) => {
						$$renderer.push(`<div class="lightbox__head svelte-17zgfxi"><h2 id="evidence-lightbox-title" class="lightbox__title svelte-17zgfxi">${escape_html(t("compare.evidence_heading"))}</h2> <div class="lightbox__controls svelte-17zgfxi"><div class="lightbox__modes svelte-17zgfxi" role="group"${attr("aria-label", t("compare.evidence_heading"))}><button type="button"${attr_class("btn btn--outline lightbox__mode-btn svelte-17zgfxi", void 0, { "lightbox__mode-btn--active": lightboxView === "side-by-side" })}${attr("aria-pressed", lightboxView === "side-by-side")} data-testid="lightbox-mode-side">${escape_html(t("compare.lightbox_side_by_side"))}</button> <button type="button"${attr_class("btn btn--outline lightbox__mode-btn svelte-17zgfxi", void 0, { "lightbox__mode-btn--active": lightboxView === "single" })}${attr("aria-pressed", lightboxView === "single")} data-testid="lightbox-mode-single">${escape_html(t("compare.lightbox_single"))}</button></div> <button type="button" class="btn btn--outline lightbox__flip-btn svelte-17zgfxi" data-initial-focus="" data-testid="lightbox-flip">`);
						Icon($$renderer, { name: "chevron-left" });
						$$renderer.push(`<!----> <span>${escape_html(t("compare.lightbox_flip"))}</span> `);
						Icon($$renderer, { name: "chevron-right" });
						$$renderer.push(`<!----></button> <button type="button" class="btn btn--ghost" data-testid="lightbox-close">${escape_html(t("compare.close_btn"))}</button></div></div> <div${attr_class("lightbox__stage svelte-17zgfxi", void 0, { "lightbox__stage--single": lightboxView === "single" })} data-testid="lightbox-stage"><!--[-->`);
						const each_array_6 = ensure_array_like(visibleLightboxFrames);
						for (let $$index_6 = 0, $$length = each_array_6.length; $$index_6 < $$length; $$index_6++) {
							let item = each_array_6[$$index_6];
							$$renderer.push(`<figure class="lightbox__figure svelte-17zgfxi"${attr("data-testid", `lightbox-frame-${item.name}`)}><!---->`);
							Thumbnail($$renderer, {
								src: item.side ? null : item.member.thumbnailUrl,
								fileId: item.member.fileId,
								revision: item.side ? item.side.thumbnailRevision : item.member.thumbnailRevision,
								timestampMs: item.side?.timestampMs,
								resolveThumbnailUrl,
								fetchThumbnail,
								failureText: item.side ? t("compare.evidence_image_error") : void 0,
								alt: t("compare.thumb_alt", { fileId: item.member.fileId })
							});
							$$renderer.push(`<!----> <figcaption class="lightbox__caption svelte-17zgfxi"><span class="lightbox__badge svelte-17zgfxi">${escape_html(item.name === "left" ? t("compare.lightbox_prev") : t("compare.lightbox_next"))}</span> <span class="lightbox__filename svelte-17zgfxi" translate="no"${attr("title", item.member.path)}>${escape_html(fileName(item.member.path))}</span> `);
							if (item.side) {
								$$renderer.push(`<!--[0--><span class="evidence__time svelte-17zgfxi">${escape_html(sceneTime(item.side.timestampMs))}`);
								$$renderer.push("<!--[-1-->");
								$$renderer.push(`<!--]--></span>`);
							} else $$renderer.push(`<!--[-1--><span>${escape_html(t("compare.representative_image"))}</span>`);
							$$renderer.push(`<!--]--></figcaption></figure>`);
						}
						$$renderer.push(`<!--]--></div> <p class="lightbox__hint svelte-17zgfxi">${escape_html(t("compare.lightbox_hint"))}</p>`);
					},
					$$slots: { default: true }
				});
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			DeleteDialog($$renderer, {
				recommendation: keep() && bestId() != null ? {
					fileId: bestId(),
					text: keep()
				} : null,
				assessment: assessment(),
				busy,
				error: deleteError,
				onconfirm: confirmDelete,
				onnavigategroup,
				get open() {
					return dialogOpen;
				},
				set open($$value) {
					dialogOpen = $$value;
					$$settled = false;
				},
				get mode() {
					return mode;
				},
				set mode($$value) {
					mode = $$value;
					$$settled = false;
				}
			});
			$$renderer.push(`<!----></section>`);
		}
		do {
			$$settled = true;
			$$inner_renderer = $$renderer.copy();
			$$render_inner($$inner_renderer);
		} while (!$$settled);
		$$renderer.subsume($$inner_renderer);
		bind_props($$props, { openDeleteDialog });
	});
}
export { CompareView as default };

//# sourceMappingURL=CompareView.js.map