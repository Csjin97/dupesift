import type { BestCopyMode } from "../data/settings";
import { codecEfficiency, compatibilityScore, effectiveBitrate, pixelCount } from "./best-copy";
import { fileName, formatByteMagnitude, formatDuration, formatNumber } from "./format";
import type { ClipOverlap, DuplicateGroup, FileEntry, TrustLevel } from "./types";
import { t } from "../i18n";

/** 비교 화면 맨 위에 보여 줄 두 파일(또는 그룹)의 관계. `detail`은 확인할 점이다. */
export interface RelationSummary {
  headline: string;
  detail: string;
}

/**
 * 그룹의 관계를 한 문장으로 설명한다. 부분 클립은 관측된 일치 구간(첫·끝 일치 장면)과 그 사이를 구분한다:
 * 처음과 끝이 맞았다고 사이 전체가 같다고 말하지 않는다.
 */
export function describeRelation(
  group: DuplicateGroup,
  overlaps: readonly ClipOverlap[],
  memberTrusts: readonly TrustLevel[] = [group.trust],
): RelationSummary {
  const base = describeBaseRelation(group, overlaps, memberTrusts);
  if (group.origin === "learned") {
    return {
      headline: base.headline,
      detail: `${base.detail} · ${t("relation.found_by_precise_scan")}`,
    };
  }
  return base;
}

function describeBaseRelation(
  group: DuplicateGroup,
  overlaps: readonly ClipOverlap[],
  memberTrusts: readonly TrustLevel[],
): RelationSummary {
  // 묶음(cluster)은 대표 등급만 보면 재인코딩본이 섞여도 "바이트 단위로 같다"고 말하게 된다.
  if (memberTrusts.includes("EXACT") && memberTrusts.includes("VERY_LIKELY")) {
    return {
      headline: t("relation.mixed_copies_headline"),
      detail: t("relation.mixed_copies_detail"),
    };
  }
  switch (group.trust) {
    case "EXACT":
      return {
        headline: t("relation.exact_headline"),
        detail: t("relation.exact_detail"),
      };
    case "VERY_LIKELY":
      return {
        headline: t("relation.very_likely_headline"),
        detail: t("relation.very_likely_detail"),
      };
    case "POSSIBLE":
      return describePartial(group, overlaps);
  }
}

function describePartial(group: DuplicateGroup, overlaps: readonly ClipOverlap[]): RelationSummary {
  const first = overlaps[0];
  if (!first) {
    return {
      headline: t("relation.partial_fallback_headline"),
      detail: t("relation.partial_fallback_detail"),
    };
  }
  const name = (id: number) => {
    const member = group.members.find((m) => m.fileId === id);
    return member ? fileName(member.path) : t("relation.file_label", { id });
  };
  const span = (start: number, end: number) => `${formatDuration(start)}–${formatDuration(end)}`;
  const more = overlaps.length > 1 ? t("relation.partial_more_overlaps", { count: overlaps.length }) : "";
  if (first.introOutro) {
    return {
      headline: t("relation.partial_intro_outro_headline"),
      detail: t("relation.partial_intro_outro_detail", {
        clip: name(first.clipFileId),
        clipSpan: span(first.clipStartMs, first.clipEndMs),
        source: name(first.sourceFileId),
        sourceSpan: span(first.startMs, first.endMs),
        more,
      }),
    };
  }
  return {
    headline: t("relation.partial_match_headline", {
      clip: name(first.clipFileId),
      source: name(first.sourceFileId),
      sourceSpan: span(first.startMs, first.endMs),
    }),
    detail: t("relation.partial_match_detail", {
      clipScenes: first.clipScenes,
      matchedScenes: first.matchedScenes,
      more,
    }),
  };
}

/** 보관 추천 파일이 추천된 이유. 판정 순서(`compareQuality`)에서 처음 갈린 기준을 말한다. */
export function keepReason(best: FileEntry, others: readonly FileEntry[], mode: BestCopyMode): string {
  if (others.length === 0) return t("relation.keep_single_copy");
  if (mode === "min_size") {
    return others.every((o) => o.sizeBytes > best.sizeBytes)
      ? t("relation.keep_smaller_size")
      : t("relation.keep_first_found_size");
  }
  // The server can prefer an original over an enlarged or sharpened copy.
  // The per-frame measurements are not included in FileEntry.
  if (mode === "archival" && others.some((o) =>
    pixelCount(o) > pixelCount(best) ||
    (pixelCount(o) === pixelCount(best) && o.bitrateBps > best.bitrateBps)
  )) return t("relation.keep_likely_original");
  if (others.every((o) => pixelCount(o) < pixelCount(best))) return t("relation.keep_higher_res");
  if (others.some((o) => pixelCount(o) !== pixelCount(best))) return t("relation.keep_highest_res_candidate");
  if (mode === "compatible" && others.every((o) => compatibilityScore(o) < compatibilityScore(best))) {
    return t("relation.keep_compatible");
  }
  if (others.every((o) => effectiveBitrate(o, mode) < effectiveBitrate(best, mode))) {
    return effectiveBitrate(best, mode) === best.bitrateBps
      ? t("relation.keep_higher_bitrate")
      : t("relation.keep_higher_effective_bitrate", { codec: codecLabel(best) });
  }
  if (others.every((o) => o.sizeBytes < best.sizeBytes)) return t("relation.keep_larger_size");
  return t("relation.keep_first_found_specs");
}

function codecLabel(file: FileEntry): string {
  return codecEfficiency(file.codec) > 200 ? (file.codec ?? t("relation.codec_unknown")) : t("relation.codec_h264_or_lower");
}

/** 사본마다 값이 다른 사양. 같은 값을 반복해서 읽지 않도록 다른 항목만 강조한다. */
export type SpecKey = "resolution" | "duration" | "size" | "bitrate" | "codec" | "folder";

const DURATION_TOLERANCE_MS = 1_000;

export function differingSpecs(members: readonly FileEntry[], folderOf: (path: string) => string): Set<SpecKey> {
  const out = new Set<SpecKey>();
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
    if (!out.has("resolution") && (f.width !== firstW || f.height !== firstH)) {
      out.add("resolution");
    }
    if (!out.has("duration")) {
      const d = f.durationMs;
      if (d < minDur) minDur = d;
      if (d > maxDur) maxDur = d;
      if (maxDur - minDur > DURATION_TOLERANCE_MS) out.add("duration");
    }
    if (!out.has("size") && f.sizeBytes !== firstSize) {
      out.add("size");
    }
    if (!out.has("bitrate") && f.bitrateBps !== firstBitrate) {
      out.add("bitrate");
    }
    if (!out.has("codec") && (f.codec !== firstCodec || f.container !== firstContainer)) {
      out.add("codec");
    }
    if (!out.has("folder") && folderOf(f.path) !== firstFolder) {
      out.add("folder");
    }
    if (out.size === 6) break;
  }
  return out;
}

/** 보관 추천 파일 대비 특정 사본의 사양 델타(차이). */
export interface FileSpecDiff {
  isBest: boolean;
  sizeBytesDiff: number;
  sizeDiffText: string;
  bitrateBpsDiff: number;
  bitrateDiffText: string;
  durationMsDiff: number;
  durationDiffText: string;
  resolutionDiffText: string;
  summaryDiffText: string;
}

export function formatBytesDiff(diffBytes: number): string {
  if (diffBytes === 0) return t("common.same");
  const sign = diffBytes > 0 ? "+" : "-";
  return `${sign}${formatByteMagnitude(Math.abs(diffBytes), { dropWholeDecimal: true })}`;
}

export function formatBitrateDiff(diffBps: number): string {
  if (diffBps === 0) return t("common.same");
  const sign = diffBps > 0 ? "+" : "-";
  const abs = Math.abs(diffBps);
  if (abs >= 1_000_000) {
    const mbps = abs / 1_000_000;
    const text =
      mbps % 1 === 0
        ? formatNumber(mbps, { maximumFractionDigits: 0 })
        : formatNumber(mbps, { minimumFractionDigits: 1, maximumFractionDigits: 1 });
    return `${sign}${text} Mbps`;
  }
  const kbps = Math.round(abs / 1_000);
  return `${sign}${formatNumber(kbps, { maximumFractionDigits: 0 })} kbps`;
}

export function formatDurationDiff(diffMs: number): string {
  const sec = Math.round(diffMs / 1000);
  if (Math.abs(diffMs) <= DURATION_TOLERANCE_MS || sec === 0) return t("common.same");
  const sign = sec > 0 ? "+" : "-";
  const absSec = Math.abs(sec);
  if (absSec < 60) return `${sign}${t("common.seconds", { count: absSec })}`;
  const min = Math.floor(absSec / 60);
  const remSec = absSec % 60;
  return remSec > 0
    ? `${sign}${t("common.minutes", { count: min })} ${t("common.seconds", { count: remSec })}`
    : `${sign}${t("common.minutes", { count: min })}`;
}

export function formatResolutionDiff(best: FileEntry, target: FileEntry): string {
  const pBest = best.width * best.height;
  const pTarget = target.width * target.height;
  if (pBest <= 0 || pTarget <= 0 || pBest === pTarget) return t("common.same");
  const pct = Math.round(((pTarget - pBest) / pBest) * 100);
  if (pct === 0) return t("common.same");
  const sign = pct > 0 ? "+" : "";
  return `${sign}${pct}%`;
}

export function computeSpecDiff(best: FileEntry | undefined, target: FileEntry): FileSpecDiff {
  const sameText = t("common.same");
  if (!best || best.fileId === target.fileId) {
    return {
      isBest: true,
      sizeBytesDiff: 0,
      sizeDiffText: sameText,
      bitrateBpsDiff: 0,
      bitrateDiffText: sameText,
      durationMsDiff: 0,
      durationDiffText: sameText,
      resolutionDiffText: sameText,
      summaryDiffText: t("relation.diff_summary_best"),
    };
  }

  const sizeBytesDiff = target.sizeBytes - best.sizeBytes;
  const sizeDiffText = formatBytesDiff(sizeBytesDiff);
  const bitrateBpsDiff = target.bitrateBps - best.bitrateBps;
  const bitrateDiffText = formatBitrateDiff(bitrateBpsDiff);
  const durationMsDiff = target.durationMs - best.durationMs;
  const durationDiffText = formatDurationDiff(durationMsDiff);
  const resolutionDiffText = formatResolutionDiff(best, target);

  const parts: string[] = [];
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
    summaryDiffText: parts.length > 0 ? parts.join(" · ") : t("relation.diff_summary_same"),
  };
}
