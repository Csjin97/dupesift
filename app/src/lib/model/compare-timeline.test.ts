import { describe, expect, it } from "vitest";
import {
  buildDualTimeline,
  mapLeftToRightTimestamp,
  segmentScrubStops,
} from "./compare-timeline";
import type { ComparisonSegment } from "./types";

function seg(
  leftStartMs: number,
  leftEndMs: number,
  rightStartMs: number,
  rightEndMs: number,
  introOutro = false,
): ComparisonSegment {
  return {
    leftStartMs,
    leftEndMs,
    rightStartMs,
    rightEndMs,
    matchedScenes: 4,
    totalScenes: 4,
    introOutro,
  };
}

describe("buildDualTimeline", () => {
  it("computes lengths, A/B coverage %, and unmatched complements around two segments", () => {
    const segments = [
      seg(10_000, 30_000, 0, 20_000),
      seg(60_000, 80_000, 40_000, 60_000),
    ];
    const layout = buildDualTimeline(segments, 100_000, 80_000);

    expect(layout.rows).toHaveLength(2);
    expect(layout.rows[0].left.lengthMs).toBe(20_000);
    expect(layout.rows[0].left.coveragePercent).toBe(20);
    expect(layout.rows[0].right.coveragePercent).toBe(25);
    expect(layout.leftCoveragePercent).toBe(40);
    expect(layout.rightCoveragePercent).toBe(50);

    expect(layout.leftUnmatched).toEqual([
      expect.objectContaining({ startMs: 0, endMs: 10_000, lengthMs: 10_000 }),
      expect.objectContaining({ startMs: 30_000, endMs: 60_000, lengthMs: 30_000 }),
      expect.objectContaining({ startMs: 80_000, endMs: 100_000, lengthMs: 20_000 }),
    ]);
    expect(layout.rightUnmatched).toEqual([
      expect.objectContaining({ startMs: 20_000, endMs: 40_000, lengthMs: 20_000 }),
      expect.objectContaining({ startMs: 60_000, endMs: 80_000, lengthMs: 20_000 }),
    ]);
  });

  it("handles 100% coverage with no unmatched gaps and merges overlapping segments", () => {
    const segments = [seg(0, 40_000, 0, 40_000), seg(30_000, 60_000, 30_000, 60_000)];
    const layout = buildDualTimeline(segments, 60_000, 60_000);
    expect(layout.leftCoveragePercent).toBe(100);
    expect(layout.rightCoveragePercent).toBe(100);
    expect(layout.leftUnmatched).toEqual([]);
    expect(layout.rightUnmatched).toEqual([]);
  });

  it("returns 0% coverage and full unmatched span when segments are empty", () => {
    const layout = buildDualTimeline([], 50_000, 50_000);
    expect(layout.rows).toEqual([]);
    expect(layout.leftCoveragePercent).toBe(0);
    expect(layout.leftUnmatched).toEqual([
      expect.objectContaining({ startMs: 0, endMs: 50_000, lengthMs: 50_000 }),
    ]);
  });

  it("preserves original segment indices when sorting unsorted input segments", () => {
    const unsorted = [
      seg(60_000, 80_000, 40_000, 60_000),
      seg(10_000, 30_000, 0, 20_000),
    ];
    const layout = buildDualTimeline(unsorted, 100_000, 80_000);
    expect(layout.rows.map((r) => r.index)).toEqual([1, 0]);
    expect(layout.rows[0].left.startMs).toBe(10_000);
    expect(layout.rows[1].left.startMs).toBe(60_000);
  });
});

describe("mapLeftToRightTimestamp & segmentScrubStops", () => {
  it("interpolates inside a matching segment and extrapolates from the nearest segment", () => {
    const segments = [
      seg(10_000, 30_000, 20_000, 40_000),
      seg(60_000, 80_000, 50_000, 70_000),
    ];
    expect(mapLeftToRightTimestamp(20_000, segments, 100_000)).toBe(30_000);
    expect(mapLeftToRightTimestamp(70_000, segments, 100_000)).toBe(60_000);
    // Near first segment (+10s offset)
    expect(mapLeftToRightTimestamp(5_000, segments, 100_000)).toBe(15_000);
    // Clamped to right duration
    expect(mapLeftToRightTimestamp(95_000, segments, 80_000)).toBe(80_000);
  });

  it("uses fallback offset when no segments exist", () => {
    expect(mapLeftToRightTimestamp(15_000, [], 60_000, 5_000)).toBe(20_000);
    expect(mapLeftToRightTimestamp(2_000, [], 60_000, -5_000)).toBe(0);
  });

  it("produces start, mid, and end scrub stops for a segment", () => {
    const stops = segmentScrubStops(seg(10_000, 30_000, 5_000, 25_000));
    expect(stops).toEqual({
      start: { leftMs: 10_000, rightMs: 5_000 },
      mid: { leftMs: 20_000, rightMs: 15_000 },
      end: { leftMs: 30_000, rightMs: 25_000 },
    });
  });
});
