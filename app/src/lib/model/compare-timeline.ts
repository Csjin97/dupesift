import type { ComparisonSegment } from "./types";

export interface TimeSpanBar {
  startMs: number;
  endMs: number;
  lengthMs: number;
  startFraction: number;
  endFraction: number;
}

export interface DualSegmentRow {
  index: number;
  left: TimeSpanBar & { coveragePercent: number };
  right: TimeSpanBar & { coveragePercent: number };
  matchedScenes: number;
  totalScenes: number;
  introOutro: boolean;
}

export interface DualTimelineLayout {
  leftDurationMs: number;
  rightDurationMs: number;
  rows: DualSegmentRow[];
  leftUnmatched: TimeSpanBar[];
  rightUnmatched: TimeSpanBar[];
  leftMatchedMs: number;
  rightMatchedMs: number;
  leftCoveragePercent: number;
  rightCoveragePercent: number;
}

function clamp(n: number, min: number, max: number): number {
  if (n < min) return min;
  if (n > max) return max;
  return n;
}

function mergeIntervals(intervals: ReadonlyArray<readonly [number, number]>): Array<[number, number]> {
  if (intervals.length === 0) return [];
  const sorted = [...intervals].sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  const out: Array<[number, number]> = [[sorted[0][0], sorted[0][1]]];
  for (let i = 1; i < sorted.length; i += 1) {
    const [start, end] = sorted[i];
    const last = out[out.length - 1];
    if (start <= last[1]) {
      if (end > last[1]) last[1] = end;
    } else {
      out.push([start, end]);
    }
  }
  return out;
}

function computeUnmatched(
  durationMs: number,
  mergedMatched: ReadonlyArray<readonly [number, number]>,
): TimeSpanBar[] {
  if (durationMs <= 0) return [];
  const out: TimeSpanBar[] = [];
  let cursor = 0;
  for (const [start, end] of mergedMatched) {
    const s = clamp(start, 0, durationMs);
    const e = clamp(end, s, durationMs);
    if (s > cursor) {
      out.push({
        startMs: cursor,
        endMs: s,
        lengthMs: s - cursor,
        startFraction: cursor / durationMs,
        endFraction: s / durationMs,
      });
    }
    if (e > cursor) cursor = e;
  }
  if (cursor < durationMs) {
    out.push({
      startMs: cursor,
      endMs: durationMs,
      lengthMs: durationMs - cursor,
      startFraction: cursor / durationMs,
      endFraction: 1,
    });
  }
  return out;
}

function toSpanBar(startMs: number, endMs: number, durationMs: number): TimeSpanBar & { coveragePercent: number } {
  const safeDur = Math.max(0, durationMs);
  const s = safeDur > 0 ? clamp(startMs, 0, safeDur) : Math.max(0, startMs);
  const e = safeDur > 0 ? clamp(Math.max(startMs, endMs), s, safeDur) : Math.max(s, endMs);
  const lengthMs = e - s;
  const startFraction = safeDur > 0 ? s / safeDur : 0;
  const endFraction = safeDur > 0 ? e / safeDur : 0;
  const coveragePercent = safeDur > 0 ? Math.round((lengthMs / safeDur) * 100) : 0;
  return {
    startMs: s,
    endMs: e,
    lengthMs,
    startFraction,
    endFraction,
    coveragePercent,
  };
}

/**
 * Builds A/B dual-track bar geometry, per-segment lengths/coverage %, and exact
 * unmatched regions on [0, durationMs] for both files.
 */
export function buildDualTimeline(
  segments: readonly ComparisonSegment[],
  leftDurationMs: number,
  rightDurationMs: number,
): DualTimelineLayout {
  const effectiveLeftDur = Math.max(
    leftDurationMs,
    ...segments.map((s) => s.leftEndMs),
    0,
  );
  const effectiveRightDur = Math.max(
    rightDurationMs,
    ...segments.map((s) => s.rightEndMs),
    0,
  );

  const ordered = segments
    .map((seg, originalIndex) => ({ seg, originalIndex }))
    .sort(
      (a, b) =>
        a.seg.leftStartMs - b.seg.leftStartMs ||
        a.seg.leftEndMs - b.seg.leftEndMs ||
        a.seg.rightStartMs - b.seg.rightStartMs ||
        a.originalIndex - b.originalIndex,
    );

  const rows: DualSegmentRow[] = ordered.map(({ seg, originalIndex }) => ({
    index: originalIndex,
    left: toSpanBar(seg.leftStartMs, seg.leftEndMs, effectiveLeftDur),
    right: toSpanBar(seg.rightStartMs, seg.rightEndMs, effectiveRightDur),
    matchedScenes: seg.matchedScenes,
    totalScenes: seg.totalScenes,
    introOutro: seg.introOutro,
  }));

  const leftMerged = mergeIntervals(rows.map((r) => [r.left.startMs, r.left.endMs]));
  const rightMerged = mergeIntervals(rows.map((r) => [r.right.startMs, r.right.endMs]));

  const leftMatchedMs = leftMerged.reduce((sum, [s, e]) => sum + (e - s), 0);
  const rightMatchedMs = rightMerged.reduce((sum, [s, e]) => sum + (e - s), 0);

  return {
    leftDurationMs: effectiveLeftDur,
    rightDurationMs: effectiveRightDur,
    rows,
    leftUnmatched: computeUnmatched(effectiveLeftDur, leftMerged),
    rightUnmatched: computeUnmatched(effectiveRightDur, rightMerged),
    leftMatchedMs,
    rightMatchedMs,
    leftCoveragePercent:
      effectiveLeftDur > 0 ? Math.min(100, Math.round((leftMatchedMs / effectiveLeftDur) * 100)) : 0,
    rightCoveragePercent:
      effectiveRightDur > 0 ? Math.min(100, Math.round((rightMatchedMs / effectiveRightDur) * 100)) : 0,
  };
}

/**
 * Maps a scrubbed timestamp on Track A to the synced timestamp on Track B using the
 * containing (or nearest) matched segment's time offset, clamped to [0, rightDurationMs].
 */
export function mapLeftToRightTimestamp(
  leftMs: number,
  segments: readonly ComparisonSegment[],
  rightDurationMs: number,
  fallbackOffsetMs = 0,
): number {
  const safeRight = Math.max(0, rightDurationMs);
  if (segments.length === 0) {
    return clamp(Math.round(leftMs + fallbackOffsetMs), 0, safeRight);
  }
  let bestSeg = segments[0];
  let bestDist = Number.POSITIVE_INFINITY;
  for (const seg of segments) {
    if (leftMs >= seg.leftStartMs && leftMs <= seg.leftEndMs) {
      bestSeg = seg;
      bestDist = 0;
      break;
    }
    const dist =
      leftMs < seg.leftStartMs ? seg.leftStartMs - leftMs : leftMs - seg.leftEndMs;
    if (dist < bestDist) {
      bestDist = dist;
      bestSeg = seg;
    }
  }
  const offset = bestSeg.rightStartMs - bestSeg.leftStartMs;
  return clamp(Math.round(leftMs + offset), 0, safeRight);
}

/**
 * Computes synced [start, midpoint, end] timestamp pairs for thumbnail scrubbing of a segment.
 */
export function segmentScrubStops(seg: ComparisonSegment): {
  start: { leftMs: number; rightMs: number };
  mid: { leftMs: number; rightMs: number };
  end: { leftMs: number; rightMs: number };
} {
  return {
    start: { leftMs: seg.leftStartMs, rightMs: seg.rightStartMs },
    mid: {
      leftMs: Math.round((seg.leftStartMs + seg.leftEndMs) / 2),
      rightMs: Math.round((seg.rightStartMs + seg.rightEndMs) / 2),
    },
    end: { leftMs: seg.leftEndMs, rightMs: seg.rightEndMs },
  };
}
