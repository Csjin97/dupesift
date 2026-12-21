import { f as attr, g as escape_html, i as derived, l as stringify, t as attr_class } from "./server2.js";
import { E as trustShortLabel, T as trustLabel, g as formatByteMagnitude, m as fileName, o as t, r as formatNumber, v as formatDuration, w as trustClass } from "./i18n.js";
import { C as effectiveBitrate, S as compatibilityScore, T as pixelCount, b as shouldShowIntroOutroBar, x as codecEfficiency } from "./safe-delete.js";
// src/lib/components/TrustBadge.svelte
function TrustBadge($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { trust, collapseAt } = $$props;
		const full = derived(() => trustLabel(trust));
		const short = derived(() => trustShortLabel(trust));
		if (derived(() => collapseAt !== void 0 && short() !== full())()) $$renderer.push(`<!--[0--><span${attr_class(`badge badge--${stringify(trustClass(trust))}`, "svelte-115hvdj", {
			"badge--at470": collapseAt === 470,
			"badge--at428": collapseAt === 428
		})}><span class="badge__full svelte-115hvdj">${escape_html(full())}</span> <span class="badge__short svelte-115hvdj">${escape_html(short())}</span></span>`);
		else $$renderer.push(`<!--[-1--><span${attr_class(`badge badge--${stringify(trustClass(trust))}`, "svelte-115hvdj")}>${escape_html(full())}</span>`);
		$$renderer.push(`<!--]-->`);
	});
}
// src/lib/model/relation.ts
function describeRelation(group, overlaps, memberTrusts = [group.trust]) {
	const base = describeBaseRelation(group, overlaps, memberTrusts);
	if (group.origin === "learned") return {
		headline: base.headline,
		detail: `${base.detail} · ${t("relation.found_by_precise_scan")}`
	};
	return base;
}
function describeBaseRelation(group, overlaps, memberTrusts) {
	if (memberTrusts.includes("EXACT") && memberTrusts.includes("VERY_LIKELY")) return {
		headline: t("relation.mixed_copies_headline"),
		detail: t("relation.mixed_copies_detail")
	};
	switch (group.trust) {
		case "EXACT": return {
			headline: t("relation.exact_headline"),
			detail: t("relation.exact_detail")
		};
		case "VERY_LIKELY": return {
			headline: t("relation.very_likely_headline"),
			detail: t("relation.very_likely_detail")
		};
		case "POSSIBLE": return describePartial(group, overlaps);
	}
}
function describePartial(group, overlaps) {
	const first = overlaps[0];
	if (!first) return {
		headline: t("relation.partial_fallback_headline"),
		detail: t("relation.partial_fallback_detail")
	};
	const name = (id) => {
		const member = group.members.find((m) => m.fileId === id);
		return member ? fileName(member.path) : t("relation.file_label", { id });
	};
	const span = (start, end) => `${formatDuration(start)}–${formatDuration(end)}`;
	const more = overlaps.length > 1 ? t("relation.partial_more_overlaps", { count: overlaps.length }) : "";
	if (first.introOutro) return {
		headline: t("relation.partial_intro_outro_headline"),
		detail: t("relation.partial_intro_outro_detail", {
			clip: name(first.clipFileId),
			clipSpan: span(first.clipStartMs, first.clipEndMs),
			source: name(first.sourceFileId),
			sourceSpan: span(first.startMs, first.endMs),
			more
		})
	};
	return {
		headline: t("relation.partial_match_headline", {
			clip: name(first.clipFileId),
			source: name(first.sourceFileId),
			sourceSpan: span(first.startMs, first.endMs)
		}),
		detail: t("relation.partial_match_detail", {
			clipScenes: first.clipScenes,
			matchedScenes: first.matchedScenes,
			more
		})
	};
}
function keepReason(best, others, mode) {
	if (others.length === 0) return t("relation.keep_single_copy");
	if (mode === "min_size") return others.every((o) => o.sizeBytes > best.sizeBytes) ? t("relation.keep_smaller_size") : t("relation.keep_first_found_size");
	if (mode === "archival" && others.some((o) => pixelCount(o) > pixelCount(best) || pixelCount(o) === pixelCount(best) && o.bitrateBps > best.bitrateBps)) return t("relation.keep_likely_original");
	if (others.every((o) => pixelCount(o) < pixelCount(best))) return t("relation.keep_higher_res");
	if (others.some((o) => pixelCount(o) !== pixelCount(best))) return t("relation.keep_highest_res_candidate");
	if (mode === "compatible" && others.every((o) => compatibilityScore(o) < compatibilityScore(best))) return t("relation.keep_compatible");
	if (others.every((o) => effectiveBitrate(o, mode) < effectiveBitrate(best, mode))) return effectiveBitrate(best, mode) === best.bitrateBps ? t("relation.keep_higher_bitrate") : t("relation.keep_higher_effective_bitrate", { codec: codecLabel(best) });
	if (others.every((o) => o.sizeBytes < best.sizeBytes)) return t("relation.keep_larger_size");
	return t("relation.keep_first_found_specs");
}
function codecLabel(file) {
	return codecEfficiency(file.codec) > 200 ? file.codec ?? t("relation.codec_unknown") : t("relation.codec_h264_or_lower");
}
var DURATION_TOLERANCE_MS = 1e3;
function differingSpecs(members, folderOf) {
	const out = /* @__PURE__ */ new Set();
	if (members.length < 2) return out;
	const first = members[0];
	const firstW = first.width;
	const firstH = first.height;
	let minDur = first.durationMs;
	let maxDur = first.durationMs;
	const firstSize = first.sizeBytes;
	const firstBitrate = first.bitrateBps;
	const firstCodec = first.codec;
	const firstContainer = first.container;
	const firstFolder = folderOf(first.path);
	for (let i = 1; i < members.length; i += 1) {
		const f = members[i];
		if (!out.has("resolution") && (f.width !== firstW || f.height !== firstH)) out.add("resolution");
		if (!out.has("duration")) {
			const d = f.durationMs;
			if (d < minDur) minDur = d;
			if (d > maxDur) maxDur = d;
			if (maxDur - minDur > DURATION_TOLERANCE_MS) out.add("duration");
		}
		if (!out.has("size") && f.sizeBytes !== firstSize) out.add("size");
		if (!out.has("bitrate") && f.bitrateBps !== firstBitrate) out.add("bitrate");
		if (!out.has("codec") && (f.codec !== firstCodec || f.container !== firstContainer)) out.add("codec");
		if (!out.has("folder") && folderOf(f.path) !== firstFolder) out.add("folder");
		if (out.size === 6) break;
	}
	return out;
}
function formatBytesDiff(diffBytes) {
	if (diffBytes === 0) return t("common.same");
	return `${diffBytes > 0 ? "+" : "-"}${formatByteMagnitude(Math.abs(diffBytes), { dropWholeDecimal: true })}`;
}
function formatBitrateDiff(diffBps) {
	if (diffBps === 0) return t("common.same");
	const sign = diffBps > 0 ? "+" : "-";
	const abs = Math.abs(diffBps);
	if (abs >= 1e6) {
		const mbps = abs / 1e6;
		return `${sign}${mbps % 1 === 0 ? formatNumber(mbps, { maximumFractionDigits: 0 }) : formatNumber(mbps, {
			minimumFractionDigits: 1,
			maximumFractionDigits: 1
		})} Mbps`;
	}
	const kbps = Math.round(abs / 1e3);
	return `${sign}${formatNumber(kbps, { maximumFractionDigits: 0 })} kbps`;
}
function formatDurationDiff(diffMs) {
	const sec = Math.round(diffMs / 1e3);
	if (Math.abs(diffMs) <= DURATION_TOLERANCE_MS || sec === 0) return t("common.same");
	const sign = sec > 0 ? "+" : "-";
	const absSec = Math.abs(sec);
	if (absSec < 60) return `${sign}${t("common.seconds", { count: absSec })}`;
	const min = Math.floor(absSec / 60);
	const remSec = absSec % 60;
	return remSec > 0 ? `${sign}${t("common.minutes", { count: min })} ${t("common.seconds", { count: remSec })}` : `${sign}${t("common.minutes", { count: min })}`;
}
function formatResolutionDiff(best, target) {
	const pBest = best.width * best.height;
	const pTarget = target.width * target.height;
	if (pBest <= 0 || pTarget <= 0 || pBest === pTarget) return t("common.same");
	const pct = Math.round((pTarget - pBest) / pBest * 100);
	if (pct === 0) return t("common.same");
	return `${pct > 0 ? "+" : ""}${pct}%`;
}
function computeSpecDiff(best, target) {
	const sameText = t("common.same");
	if (!best || best.fileId === target.fileId) return {
		isBest: true,
		sizeBytesDiff: 0,
		sizeDiffText: sameText,
		bitrateBpsDiff: 0,
		bitrateDiffText: sameText,
		durationMsDiff: 0,
		durationDiffText: sameText,
		resolutionDiffText: sameText,
		summaryDiffText: t("relation.diff_summary_best")
	};
	const sizeBytesDiff = target.sizeBytes - best.sizeBytes;
	const sizeDiffText = formatBytesDiff(sizeBytesDiff);
	const bitrateBpsDiff = target.bitrateBps - best.bitrateBps;
	const bitrateDiffText = formatBitrateDiff(bitrateBpsDiff);
	const durationMsDiff = target.durationMs - best.durationMs;
	const durationDiffText = formatDurationDiff(durationMsDiff);
	const resolutionDiffText = formatResolutionDiff(best, target);
	const parts = [];
	if (sizeDiffText !== sameText) parts.push(sizeDiffText);
	if (resolutionDiffText !== sameText) parts.push(resolutionDiffText);
	if (bitrateDiffText !== sameText) parts.push(bitrateDiffText);
	if (durationDiffText !== sameText) parts.push(durationDiffText);
	return {
		isBest: false,
		sizeBytesDiff,
		sizeDiffText,
		bitrateBpsDiff,
		bitrateDiffText,
		durationMsDiff,
		durationDiffText,
		resolutionDiffText,
		summaryDiffText: parts.length > 0 ? parts.join(" · ") : t("relation.diff_summary_same")
	};
}
// src/lib/stores/introOutroVisibilityStore.svelte.ts
var shown = false;
var introOutroVisibilityStore = {
	get shown() {
		return shown;
	},
	set(next) {
		shown = next;
	},
	toggle() {
		shown = !shown;
	}
};
// src/lib/components/IntroOutroToggleBar.svelte
function IntroOutroToggleBar($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { hiddenCount } = $$props;
		if (shouldShowIntroOutroBar(hiddenCount)) {
			$$renderer.push(`<!--[0--><div class="intro-outro-bar svelte-9nxxei"><label class="intro-outro-bar__toggle svelte-9nxxei"><input type="checkbox"${attr("aria-label", t("intro_outro_bar.label"))}${attr("checked", introOutroVisibilityStore.shown, true)}/> ${escape_html(t("intro_outro_bar.label"))}</label> `);
			if (!introOutroVisibilityStore.shown) $$renderer.push(`<!--[0--><span class="intro-outro-bar__count svelte-9nxxei" data-testid="intro-outro-hidden-count">${escape_html(t("intro_outro_bar.hidden_count", { count: hiddenCount }))}</span>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div>`);
		} else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]-->`);
	});
}
export { differingSpecs as a, describeRelation as i, introOutroVisibilityStore as n, keepReason as o, computeSpecDiff as r, TrustBadge as s, IntroOutroToggleBar as t };

//# sourceMappingURL=IntroOutroToggleBar.js.map