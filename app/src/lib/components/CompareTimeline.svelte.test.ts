// @vitest-environment jsdom
import { fireEvent, render, screen } from "@testing-library/svelte";
import { describe, expect, it, vi } from "vitest";
import CompareTimeline from "./CompareTimeline.svelte";
import type {
  ComparisonEvidenceSummary,
  ComparisonSceneSample,
  ComparisonSegment,
} from "#lib/model/types.ts";

const baseSegments: ComparisonSegment[] = [
  {
    leftStartMs: 10_000,
    leftEndMs: 30_000,
    rightStartMs: 0,
    rightEndMs: 20_000,
    matchedScenes: 5,
    totalScenes: 6,
    introOutro: false,
  },
  {
    leftStartMs: 50_000,
    leftEndMs: 70_000,
    rightStartMs: 40_000,
    rightEndMs: 60_000,
    matchedScenes: 4,
    totalScenes: 4,
    introOutro: false,
  },
];

const baseSummary: ComparisonEvidenceSummary = {
  pictureSource: "both",
  matchedScenes: 9,
  totalScenes: 10,
  audioStatus: "confirmed",
  audioSimilarityX1000: 880,
  continuity: "fragmented",
  maxGapMs: 20_000,
  staticBackgroundCaution: false,
};

describe("CompareTimeline", () => {
  it("renders 5-item evidence summary, dual tracks with unmatched spans, and jump buttons", async () => {
    const onjump = vi.fn();
    render(CompareTimeline, {
      props: {
        leftLabel: "master.mp4",
        rightLabel: "copy.mp4",
        leftDurationMs: 100_000,
        rightDurationMs: 80_000,
        segments: baseSegments,
        summary: baseSummary,
        keepReasonText: "보관 기준(아카이브): 해상도가 높습니다.",
        activeLeftMs: 10_000,
        activeRightMs: 0,
        onjump,
      },
    });

    expect(screen.getByTestId("evidence-fact-picture")).toHaveTextContent("9/10");
    expect(screen.getByTestId("evidence-fact-audio")).toHaveTextContent("88%");
    expect(screen.getByTestId("evidence-fact-continuity")).toHaveTextContent("2");
    expect(screen.getByTestId("evidence-fact-static")).toHaveTextContent("정상");
    expect(screen.getByTestId("evidence-fact-keep")).toHaveTextContent("해상도가 높습니다.");

    expect(screen.getAllByTestId("timeline-matched-a")).toHaveLength(2);
    expect(screen.getAllByTestId("timeline-matched-b")).toHaveLength(2);
    expect(screen.getAllByTestId("timeline-unmatched-a").length).toBeGreaterThan(0);
    expect(screen.getAllByTestId("timeline-unmatched-b").length).toBeGreaterThan(0);
    expect(screen.getByTestId("timeline-track-a")).toHaveTextContent("일치 40%");
    expect(screen.getByTestId("timeline-track-b")).toHaveTextContent("일치 50%");

    await fireEvent.click(screen.getByTestId("segment-jump-1"));
    expect(onjump).toHaveBeenCalledWith(50_000, 40_000, 1);

    await fireEvent.click(screen.getByTestId("scrub-next-5s"));
    expect(onjump).toHaveBeenCalledWith(15_000, 5_000, 0);

    await fireEvent.click(screen.getByTestId("scrub-seg-mid"));
    expect(onjump).toHaveBeenCalledWith(20_000, 10_000, 0);
  });

  it("shows static-background caution banner and differing-scene buttons first", async () => {
    const onjump = vi.fn();
    const onselectdiffering = vi.fn();
    const differingScenes: ComparisonSceneSample[] = [
      {
        leftTimestampMs: 35_000,
        rightTimestampMs: 25_000,
        leftThumbnailRevision: "dl0",
        rightThumbnailRevision: "dr0",
      },
      {
        leftTimestampMs: 85_000,
        rightTimestampMs: 75_000,
        leftThumbnailRevision: "dl1",
        rightThumbnailRevision: "dr1",
      },
    ];

    render(CompareTimeline, {
      props: {
        leftLabel: "cam_a.mp4",
        rightLabel: "cam_b.mp4",
        leftDurationMs: 100_000,
        rightDurationMs: 100_000,
        segments: baseSegments,
        summary: {
          ...baseSummary,
          audioStatus: "mismatch",
          audioSimilarityX1000: 120,
          staticBackgroundCaution: true,
        },
        differingScenes,
        activeLeftMs: 35_000,
        activeRightMs: 25_000,
        activeDifferingIndex: 0,
        onjump,
        onselectdiffering,
      },
    });

    const caution = screen.getByTestId("static-background-caution");
    const summary = screen.getByTestId("evidence-summary");
    expect(
      Boolean(caution.compareDocumentPosition(summary) & Node.DOCUMENT_POSITION_FOLLOWING),
    ).toBe(true);
    expect(screen.getByTestId("evidence-fact-static")).toHaveTextContent("주의 · 다른 장면 우선 확인");
    expect(screen.getByTestId("evidence-fact-audio")).toHaveTextContent("불일치");

    const diffBtn1 = screen.getByTestId("differing-scene-btn-1");
    await fireEvent.click(diffBtn1);
    expect(onselectdiffering).toHaveBeenCalledWith(1);
  });

  it("maps unsorted segments to their original index and clears active segment outside all segments", async () => {
    const onjump = vi.fn();
    const unsorted: ComparisonSegment[] = [baseSegments[1], baseSegments[0]];
    render(CompareTimeline, {
      props: {
        leftLabel: "master.mp4",
        rightLabel: "copy.mp4",
        leftDurationMs: 100_000,
        rightDurationMs: 80_000,
        segments: unsorted,
        summary: baseSummary,
        // 40_000ms lies in the unmatched gap between 30_000 and 50_000.
        activeLeftMs: 40_000,
        activeRightMs: 30_000,
        onjump,
      },
    });

    const jump0 = screen.getByTestId("segment-jump-0");
    const jump1 = screen.getByTestId("segment-jump-1");
    expect(jump0).toHaveAttribute("aria-pressed", "false");
    expect(jump1).toHaveAttribute("aria-pressed", "false");

    // Chronologically first segment is original index 1 (10_000..30_000).
    await fireEvent.click(jump1);
    expect(onjump).toHaveBeenCalledWith(10_000, 0, 1);

    // Second segment is original index 0 (50_000..70_000).
    await fireEvent.click(jump0);
    expect(onjump).toHaveBeenCalledWith(50_000, 40_000, 0);
  });

  it("debounces slider oninput calls and flushes immediately on onchange", async () => {
    vi.useFakeTimers();
    try {
      const onjump = vi.fn();
      render(CompareTimeline, {
        props: {
          leftLabel: "master.mp4",
          rightLabel: "copy.mp4",
          leftDurationMs: 100_000,
          rightDurationMs: 80_000,
          segments: baseSegments,
          summary: baseSummary,
          activeLeftMs: 10_000,
          activeRightMs: 0,
          onjump,
        },
      });

      const slider = screen.getByTestId("synced-scrub-slider") as HTMLInputElement;
      await fireEvent.input(slider, { target: { value: "14000" } });
      await fireEvent.input(slider, { target: { value: "18000" } });
      expect(onjump).not.toHaveBeenCalled();

      vi.advanceTimersByTime(100);
      expect(onjump).toHaveBeenCalledTimes(1);
      expect(onjump).toHaveBeenCalledWith(18_000, 8_000, 0);

      // Immediate flush on onchange cancels pending debounce.
      await fireEvent.input(slider, { target: { value: "55000" } });
      expect(onjump).toHaveBeenCalledTimes(1);
      await fireEvent.change(slider, { target: { value: "60000" } });
      expect(onjump).toHaveBeenCalledTimes(2);
      expect(onjump).toHaveBeenLastCalledWith(60_000, 50_000, 1);

      vi.advanceTimersByTime(200);
      expect(onjump).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });
});
