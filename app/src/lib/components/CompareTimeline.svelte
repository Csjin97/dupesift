<script lang="ts">
  import { formatDuration, formatNumber } from "#lib/model/format.ts";
  import {
    buildDualTimeline,
    mapLeftToRightTimestamp,
    segmentScrubStops,
  } from "#lib/model/compare-timeline.ts";
  import type {
    ComparisonEvidenceSummary,
    ComparisonSceneSample,
    ComparisonSegment,
  } from "#lib/model/types.ts";
  import { t } from "#lib/i18n/index.ts";

  const SEGMENTS_PAGE_SIZE = 20;
  const SCRUB_STEP_MS = 5_000;
  const SLIDER_DEBOUNCE_MS = 100;

  let {
    leftLabel,
    rightLabel,
    leftDurationMs,
    rightDurationMs,
    segments,
    summary,
    differingScenes = [],
    keepReasonText = null,
    activeLeftMs,
    activeRightMs,
    activeDifferingIndex = null,
    onjump,
    onselectdiffering,
  }: {
    leftLabel: string;
    rightLabel: string;
    leftDurationMs: number;
    rightDurationMs: number;
    segments: readonly ComparisonSegment[];
    summary: ComparisonEvidenceSummary;
    differingScenes?: readonly ComparisonSceneSample[];
    keepReasonText?: string | null;
    activeLeftMs: number;
    activeRightMs: number;
    activeDifferingIndex?: number | null;
    onjump: (leftMs: number, rightMs: number, segmentIndex: number | null) => void;
    onselectdiffering?: (index: number) => void;
  } = $props();

  const layout = $derived(buildDualTimeline(segments, leftDurationMs, rightDurationMs));
  let segmentOffset = $state(0);
  let sliderDraftLeftMs = $state<number | null>(null);
  let sliderTimer: ReturnType<typeof setTimeout> | null = null;

  function cancelSliderTimer(): void {
    if (sliderTimer !== null) {
      clearTimeout(sliderTimer);
      sliderTimer = null;
    }
  }

  $effect(() => {
    return () => {
      cancelSliderTimer();
    };
  });

  $effect.pre(() => {
    segments;
    segmentOffset = 0;
  });

  $effect.pre(() => {
    activeLeftMs;
    if (sliderTimer === null) {
      sliderDraftLeftMs = null;
    }
  });

  const pagedRows = $derived(
    layout.rows.length <= SEGMENTS_PAGE_SIZE
      ? layout.rows
      : layout.rows.slice(segmentOffset, segmentOffset + SEGMENTS_PAGE_SIZE),
  );

  const fallbackOffsetMs = $derived(activeRightMs - activeLeftMs);
  const displayedLeftMs = $derived(sliderDraftLeftMs ?? activeLeftMs);
  const displayedRightMs = $derived(
    sliderDraftLeftMs !== null
      ? mapLeftToRightTimestamp(sliderDraftLeftMs, segments, layout.rightDurationMs, fallbackOffsetMs)
      : activeRightMs,
  );

  const activeSegmentIndex = $derived.by(() => {
    if (activeDifferingIndex !== null) return null;
    for (const row of layout.rows) {
      if (displayedLeftMs >= row.left.startMs && displayedLeftMs <= row.left.endMs) {
        return row.index;
      }
    }
    return null;
  });

  const activeSegment = $derived(
    activeSegmentIndex !== null ? segments[activeSegmentIndex] ?? null : null,
  );

  const leftPlayheadPct = $derived(
    layout.leftDurationMs > 0
      ? Math.max(0, Math.min(100, (displayedLeftMs / layout.leftDurationMs) * 100))
      : 0,
  );
  const rightPlayheadPct = $derived(
    layout.rightDurationMs > 0
      ? Math.max(0, Math.min(100, (displayedRightMs / layout.rightDurationMs) * 100))
      : 0,
  );

  const leftTicks = $derived(
    [0, 0.25, 0.5, 0.75, 1].map((f) => ({
      fraction: f,
      label: formatDuration(layout.leftDurationMs * f),
    })),
  );

  const pictureText = $derived.by(() => {
    const params = {
      matched: formatNumber(summary.matchedScenes),
      total: formatNumber(summary.totalScenes),
    };
    if (summary.pictureSource === "both") return t("compare.evidence_picture_both", params);
    if (summary.pictureSource === "learned") return t("compare.evidence_picture_learned", params);
    return t("compare.evidence_picture_phash", params);
  });

  const audioText = $derived.by(() => {
    const pct =
      summary.audioSimilarityX1000 !== undefined
        ? Math.round(summary.audioSimilarityX1000 / 10)
        : null;
    if (summary.audioStatus === "confirmed") {
      return pct !== null
        ? t("compare.evidence_audio_confirmed", { percent: pct })
        : t("compare.evidence_audio_confirmed_plain");
    }
    if (summary.audioStatus === "mismatch") {
      return pct !== null
        ? t("compare.evidence_audio_mismatch", { percent: pct })
        : t("compare.evidence_audio_mismatch_plain");
    }
    return t("compare.evidence_audio_unavailable");
  });

  const continuityText = $derived.by(() => {
    if (summary.continuity === "continuous") {
      return t("compare.evidence_continuity_continuous");
    }
    if (summary.continuity === "fragmented") {
      return t("compare.evidence_continuity_fragmented", {
        count: formatNumber(Math.max(1, segments.length)),
      });
    }
    return t("compare.evidence_continuity_none");
  });

  function jumpToSegment(index: number): void {
    cancelSliderTimer();
    sliderDraftLeftMs = null;
    const seg = segments[index];
    if (!seg) return;
    onjump(seg.leftStartMs, seg.rightStartMs, index);
  }

  function scrubToLeft(nextLeftMs: number): void {
    const clampedLeft = Math.max(0, Math.min(layout.leftDurationMs, Math.round(nextLeftMs)));
    const syncedRight = mapLeftToRightTimestamp(
      clampedLeft,
      segments,
      layout.rightDurationMs,
      fallbackOffsetMs,
    );
    const containing = layout.rows.find(
      (r) => clampedLeft >= r.left.startMs && clampedLeft <= r.left.endMs,
    );
    onjump(clampedLeft, syncedRight, containing ? containing.index : null);
  }

  function handleSliderInput(nextLeftMs: number): void {
    const clamped = Math.max(0, Math.min(layout.leftDurationMs, Math.round(nextLeftMs)));
    sliderDraftLeftMs = clamped;
    cancelSliderTimer();
    sliderTimer = setTimeout(() => {
      sliderTimer = null;
      const target = sliderDraftLeftMs ?? clamped;
      sliderDraftLeftMs = null;
      scrubToLeft(target);
    }, SLIDER_DEBOUNCE_MS);
  }

  function handleSliderChange(nextLeftMs: number): void {
    cancelSliderTimer();
    sliderDraftLeftMs = null;
    scrubToLeft(nextLeftMs);
  }

  function stepScrub(deltaMs: number): void {
    cancelSliderTimer();
    sliderDraftLeftMs = null;
    scrubToLeft(activeLeftMs + deltaMs);
  }

  function jumpStop(kind: "start" | "mid" | "end"): void {
    cancelSliderTimer();
    sliderDraftLeftMs = null;
    const fallbackRow = layout.rows[0];
    const seg = activeSegment ?? (fallbackRow ? segments[fallbackRow.index] : undefined);
    if (!seg) return;
    const stops = segmentScrubStops(seg);
    const pt = stops[kind];
    onjump(pt.leftMs, pt.rightMs, activeSegmentIndex ?? fallbackRow?.index ?? null);
  }

  function selectDiffering(index: number): void {
    cancelSliderTimer();
    sliderDraftLeftMs = null;
    onselectdiffering?.(index);
  }
</script>

<div class="ctimeline" data-testid="compare-timeline">
  {#if summary.staticBackgroundCaution}
    <div class="ctimeline__caution" role="status" data-testid="static-background-caution">
      <p class="ctimeline__caution-title">{t("compare.static_caution_title")}</p>
      <p class="ctimeline__caution-desc">{t("compare.static_caution_desc")}</p>
      {#if differingScenes.length > 0 && onselectdiffering}
        <div class="ctimeline__diff-list" role="group" aria-label={t("compare.differing_scenes_heading")}>
          {#each differingScenes as sample, idx (`${sample.leftTimestampMs}:${sample.rightTimestampMs}:${idx}`)}
            <button
              type="button"
              class="btn btn--outline ctimeline__diff-btn"
              class:ctimeline__diff-btn--active={activeDifferingIndex === idx}
              aria-pressed={activeDifferingIndex === idx}
              data-testid={`differing-scene-btn-${idx}`}
              onclick={() => selectDiffering(idx)}
            >
              <span>{t("compare.differing_scene_btn", { index: idx + 1 })}</span>
              <span class="ctimeline__mono">{formatDuration(sample.leftTimestampMs)} / {formatDuration(sample.rightTimestampMs)}</span>
            </button>
          {/each}
        </div>
      {/if}
    </div>
  {/if}

  <dl class="ctimeline__summary" aria-label={t("compare.evidence_summary_aria")} data-testid="evidence-summary">
    <div class="ctimeline__fact">
      <dt>{t("compare.evidence_picture_label")}</dt>
      <dd class="ctimeline__fact-val ctimeline__fact-val--info" data-testid="evidence-fact-picture">{pictureText}</dd>
    </div>
    <div class="ctimeline__fact">
      <dt>{t("compare.evidence_audio_label")}</dt>
      <dd
        class="ctimeline__fact-val"
        class:ctimeline__fact-val--ok={summary.audioStatus === "confirmed"}
        class:ctimeline__fact-val--warn={summary.audioStatus === "mismatch"}
        class:ctimeline__fact-val--muted={summary.audioStatus === "unavailable"}
        data-testid="evidence-fact-audio"
      >
        {audioText}
      </dd>
    </div>
    <div class="ctimeline__fact">
      <dt>{t("compare.evidence_continuity_label")}</dt>
      <dd
        class="ctimeline__fact-val"
        class:ctimeline__fact-val--ok={summary.continuity === "continuous"}
        class:ctimeline__fact-val--info={summary.continuity === "fragmented"}
        class:ctimeline__fact-val--muted={summary.continuity === "none"}
        data-testid="evidence-fact-continuity"
      >
        {continuityText}
      </dd>
    </div>
    <div class="ctimeline__fact">
      <dt>{t("compare.evidence_static_label")}</dt>
      <dd
        class="ctimeline__fact-val"
        class:ctimeline__fact-val--warn={summary.staticBackgroundCaution}
        class:ctimeline__fact-val--ok={!summary.staticBackgroundCaution}
        data-testid="evidence-fact-static"
      >
        {summary.staticBackgroundCaution ? t("compare.evidence_static_caution") : t("compare.evidence_static_normal")}
      </dd>
    </div>
    <div class="ctimeline__fact ctimeline__fact--wide">
      <dt>{t("compare.evidence_keep_label")}</dt>
      <dd class="ctimeline__fact-val" data-testid="evidence-fact-keep">
        {keepReasonText ?? t("compare.evidence_keep_none")}
      </dd>
    </div>
  </dl>

  {#if layout.rows.length > 0 && (layout.leftDurationMs > 0 || layout.rightDurationMs > 0)}
    <div class="ctimeline__tracks" data-testid="dual-time-axis">
      <div class="ctimeline__tracks-head">
        <span class="ctimeline__eyebrow">{t("compare.timeline_heading")}</span>
        <div class="ctimeline__legend" aria-hidden="true">
          <span class="ctimeline__legend-item">
            <span class="ctimeline__swatch ctimeline__swatch--matched"></span>
            {t("compare.timeline_legend_matched")}
          </span>
          <span class="ctimeline__legend-item">
            <span class="ctimeline__swatch ctimeline__swatch--unmatched"></span>
            {t("compare.timeline_legend_unmatched")}
          </span>
          {#if summary.staticBackgroundCaution && differingScenes.length > 0}
            <span class="ctimeline__legend-item">
              <span class="ctimeline__swatch ctimeline__swatch--diff"></span>
              {t("compare.timeline_legend_differing")}
            </span>
          {/if}
        </div>
      </div>

      <!-- Track A -->
      <div class="ctimeline__track-row" data-testid="timeline-track-a">
        <div class="ctimeline__track-meta">
          <span class="ctimeline__track-tag">{t("compare.timeline_track_a")}</span>
          <span class="ctimeline__track-name" translate="no" title={leftLabel}>{leftLabel}</span>
          <span class="ctimeline__track-cov">
            {t("compare.timeline_track_coverage", {
              matched: layout.leftCoveragePercent,
              unmatched: Math.max(0, 100 - layout.leftCoveragePercent),
            })}
          </span>
        </div>
        <div class="ctimeline__bar-rail">
          {#each layout.leftUnmatched as gap, idx (`lu:${idx}`)}
            <span
              class="ctimeline__unmatched"
              data-testid="timeline-unmatched-a"
              style="left: {gap.startFraction * 100}%; width: {Math.max(0.5, (gap.endFraction - gap.startFraction) * 100)}%;"
              title={t("compare.timeline_unmatched_title", {
                start: formatDuration(gap.startMs),
                end: formatDuration(gap.endMs),
                length: formatDuration(gap.lengthMs),
              })}
            ></span>
          {/each}
          {#each layout.rows as row, displayIdx (`la:${row.index}`)}
            <div
              class="ctimeline__seg-bar"
              class:ctimeline__seg-bar--intro={row.introOutro}
              class:ctimeline__seg-bar--active={activeSegmentIndex === row.index}
              data-testid="timeline-matched-a"
              style="left: {row.left.startFraction * 100}%; width: {Math.max(1.2, (row.left.endFraction - row.left.startFraction) * 100)}%;"
              title={t("compare.timeline_matched_title", {
                index: displayIdx + 1,
                start: formatDuration(row.left.startMs),
                end: formatDuration(row.left.endMs),
                length: formatDuration(row.left.lengthMs),
                percent: row.left.coveragePercent,
              })}
            ></div>
          {/each}
          {#if summary.staticBackgroundCaution}
            {#each differingScenes as sample, idx (`da:${idx}`)}
              {#if layout.leftDurationMs > 0}
                <span
                  class="ctimeline__diff-pin"
                  style="left: {Math.max(0, Math.min(100, (sample.leftTimestampMs / layout.leftDurationMs) * 100))}%;"
                  aria-hidden="true"
                ></span>
              {/if}
            {/each}
          {/if}
          <span class="ctimeline__playhead" style="left: {leftPlayheadPct}%;" aria-hidden="true"></span>
        </div>
      </div>

      <!-- Track B -->
      <div class="ctimeline__track-row" data-testid="timeline-track-b">
        <div class="ctimeline__track-meta">
          <span class="ctimeline__track-tag">{t("compare.timeline_track_b")}</span>
          <span class="ctimeline__track-name" translate="no" title={rightLabel}>{rightLabel}</span>
          <span class="ctimeline__track-cov">
            {t("compare.timeline_track_coverage", {
              matched: layout.rightCoveragePercent,
              unmatched: Math.max(0, 100 - layout.rightCoveragePercent),
            })}
          </span>
        </div>
        <div class="ctimeline__bar-rail">
          {#each layout.rightUnmatched as gap, idx (`ru:${idx}`)}
            <span
              class="ctimeline__unmatched"
              data-testid="timeline-unmatched-b"
              style="left: {gap.startFraction * 100}%; width: {Math.max(0.5, (gap.endFraction - gap.startFraction) * 100)}%;"
              title={t("compare.timeline_unmatched_title", {
                start: formatDuration(gap.startMs),
                end: formatDuration(gap.endMs),
                length: formatDuration(gap.lengthMs),
              })}
            ></span>
          {/each}
          {#each layout.rows as row, displayIdx (`rb:${row.index}`)}
            <div
              class="ctimeline__seg-bar"
              class:ctimeline__seg-bar--intro={row.introOutro}
              class:ctimeline__seg-bar--active={activeSegmentIndex === row.index}
              data-testid="timeline-matched-b"
              style="left: {row.right.startFraction * 100}%; width: {Math.max(1.2, (row.right.endFraction - row.right.startFraction) * 100)}%;"
              title={t("compare.timeline_matched_title", {
                index: displayIdx + 1,
                start: formatDuration(row.right.startMs),
                end: formatDuration(row.right.endMs),
                length: formatDuration(row.right.lengthMs),
                percent: row.right.coveragePercent,
              })}
            ></div>
          {/each}
          {#if summary.staticBackgroundCaution}
            {#each differingScenes as sample, idx (`db:${idx}`)}
              {#if layout.rightDurationMs > 0}
                <span
                  class="ctimeline__diff-pin"
                  style="left: {Math.max(0, Math.min(100, (sample.rightTimestampMs / layout.rightDurationMs) * 100))}%;"
                  aria-hidden="true"
                ></span>
              {/if}
            {/each}
          {/if}
          <span class="ctimeline__playhead" style="left: {rightPlayheadPct}%;" aria-hidden="true"></span>
        </div>
      </div>

      <div class="ctimeline__ruler" aria-hidden="true">
        {#each leftTicks as tick (tick.fraction)}
          <span class="ctimeline__tick" class:ctimeline__tick--end={tick.fraction === 1}>{tick.label}</span>
        {/each}
      </div>

      <!-- Synced thumbnail scrubbing controls -->
      <div class="ctimeline__scrub" role="group" aria-label={t("compare.scrub_aria")} data-testid="synced-scrub-controls">
        <div class="ctimeline__scrub-btns">
          <button type="button" class="btn btn--ghost ctimeline__scrub-btn" data-testid="scrub-prev-5s" onclick={() => stepScrub(-SCRUB_STEP_MS)}>
            {t("compare.scrub_prev_step")}
          </button>
          <button type="button" class="btn btn--ghost ctimeline__scrub-btn" data-testid="scrub-seg-start" onclick={() => jumpStop("start")}>
            {t("compare.scrub_seg_start")}
          </button>
          <button type="button" class="btn btn--ghost ctimeline__scrub-btn" data-testid="scrub-seg-mid" onclick={() => jumpStop("mid")}>
            {t("compare.scrub_seg_mid")}
          </button>
          <button type="button" class="btn btn--ghost ctimeline__scrub-btn" data-testid="scrub-seg-end" onclick={() => jumpStop("end")}>
            {t("compare.scrub_seg_end")}
          </button>
          <button type="button" class="btn btn--ghost ctimeline__scrub-btn" data-testid="scrub-next-5s" onclick={() => stepScrub(SCRUB_STEP_MS)}>
            {t("compare.scrub_next_step")}
          </button>
        </div>
        {#if layout.leftDurationMs > 0}
          <div class="ctimeline__slider-wrap">
            <input
              type="range"
              class="ctimeline__slider"
              min="0"
              max={layout.leftDurationMs}
              step="1000"
              value={Math.min(layout.leftDurationMs, displayedLeftMs)}
              aria-label={t("compare.scrub_slider_aria")}
              aria-valuetext={`${formatDuration(displayedLeftMs)} / ${formatDuration(displayedRightMs)}`}
              data-testid="synced-scrub-slider"
              oninput={(e) => handleSliderInput(Number(e.currentTarget.value))}
              onchange={(e) => handleSliderChange(Number(e.currentTarget.value))}
            />
            <span class="ctimeline__scrub-hint">{t("compare.scrub_hint")}</span>
          </div>
        {/if}
      </div>

      <!-- Segment jump buttons -->
      {#if layout.rows.length > SEGMENTS_PAGE_SIZE}
        <div class="ctimeline__pager">
          <button type="button" class="btn btn--outline" disabled={segmentOffset === 0} onclick={() => (segmentOffset = Math.max(0, segmentOffset - SEGMENTS_PAGE_SIZE))}>
            {t("timeline.previous")}
          </button>
          <span class="ctimeline__page-range" aria-live="polite">
            {t("timeline.page_range", {
              first: segmentOffset + 1,
              last: segmentOffset + pagedRows.length,
              total: layout.rows.length,
            })}
          </span>
          <button type="button" class="btn btn--outline" disabled={segmentOffset + pagedRows.length >= layout.rows.length} onclick={() => (segmentOffset += SEGMENTS_PAGE_SIZE)}>
            {t("timeline.next")}
          </button>
        </div>
      {/if}
      <ul class="ctimeline__seg-list" aria-label={t("compare.timeline_segments_aria")} data-testid="segment-jump-list">
        {#each pagedRows as row, displayIdx (`seg:${row.index}`)}
          <li class="ctimeline__seg-item">
            <button
              type="button"
              class="ctimeline__seg-jump"
              class:ctimeline__seg-jump--active={activeSegmentIndex === row.index}
              aria-pressed={activeSegmentIndex === row.index}
              data-testid={`segment-jump-${row.index}`}
              onclick={() => jumpToSegment(row.index)}
            >
              <span class="ctimeline__seg-title">
                {t("compare.timeline_segment_label", { index: segmentOffset + displayIdx + 1 })}
              </span>
              <span class="ctimeline__seg-ranges ctimeline__mono">
                A {formatDuration(row.left.startMs)}–{formatDuration(row.left.endMs)} · B {formatDuration(row.right.startMs)}–{formatDuration(row.right.endMs)}
              </span>
              <span class="ctimeline__seg-meta">
                {t("compare.timeline_segment_meta", {
                  length: formatDuration(row.left.lengthMs),
                  leftPct: row.left.coveragePercent,
                  rightPct: row.right.coveragePercent,
                })}
              </span>
            </button>
          </li>
        {/each}
      </ul>
    </div>
  {/if}
</div>

<style>
  .ctimeline {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxs);
    min-width: 0;
    margin-bottom: var(--space-xxs);
    container-type: inline-size;
  }
  .ctimeline__caution {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    padding: 10px 12px;
    background: var(--color-warning-bg);
    border: 1px solid var(--color-warning-border);
    border-radius: var(--radius-lg);
  }
  .ctimeline__caution-title {
    margin: 0;
    color: var(--color-warning-text);
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-strong);
  }
  .ctimeline__caution-desc {
    margin: 0;
    color: var(--color-body);
    font-size: var(--type-caption-size);
    line-height: 1.45;
  }
  .ctimeline__diff-list {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-xxxs);
    margin-top: var(--space-xxxs);
  }
  .ctimeline__diff-btn {
    min-height: 30px;
    padding: 4px 10px;
    font-size: var(--type-caption-size);
    gap: 6px;
  }
  .ctimeline__diff-btn--active {
    background: var(--color-canvas-elevated);
    box-shadow: inset 0 0 0 2px var(--color-selection-ring);
    border-color: transparent;
  }
  .ctimeline__summary {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 140px), 1fr));
    gap: 6px var(--space-xs);
    margin: 0;
    padding: 8px 10px;
    background: var(--color-canvas-soft);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
  }
  .ctimeline__fact {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .ctimeline__fact--wide {
    grid-column: 1 / -1;
    padding-top: 4px;
    border-top: 1px solid var(--color-hairline);
  }
  .ctimeline__fact dt {
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--type-caption-uppercase-weight);
    letter-spacing: var(--type-caption-uppercase-tracking);
    text-transform: var(--type-caption-uppercase-transform);
    color: var(--color-muted-soft);
  }
  .ctimeline__fact dd {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-display);
    color: var(--color-ink);
  }
  .ctimeline__fact-val--ok {
    color: var(--color-success-text);
  }
  .ctimeline__fact-val--warn {
    color: var(--color-warning-text);
  }
  .ctimeline__fact-val--info {
    color: var(--color-info-text);
  }
  .ctimeline__fact-val--muted {
    color: var(--color-muted);
  }
  .ctimeline__tracks {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px 10px;
    background: var(--color-canvas-soft);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
    min-width: 0;
  }
  .ctimeline__tracks-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xxxs) var(--space-xs);
  }
  .ctimeline__eyebrow {
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--type-caption-uppercase-weight);
    letter-spacing: var(--type-caption-uppercase-tracking);
    text-transform: var(--type-caption-uppercase-transform);
    color: var(--color-muted-soft);
  }
  .ctimeline__legend {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-xxs);
    font-size: var(--type-caption-size);
    color: var(--color-muted);
  }
  .ctimeline__legend-item {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .ctimeline__swatch {
    width: 10px;
    height: 10px;
    border-radius: 2px;
    display: inline-block;
  }
  .ctimeline__swatch--matched {
    background: var(--color-info-icon);
  }
  .ctimeline__swatch--unmatched {
    background: var(--color-canvas);
    border: 1px dashed var(--color-hairline-strong);
  }
  .ctimeline__swatch--diff {
    background: var(--color-warning-icon);
  }
  .ctimeline__track-row {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  .ctimeline__track-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px var(--space-xxs);
    font-size: var(--type-caption-size);
    min-width: 0;
  }
  .ctimeline__track-tag {
    color: var(--color-ink);
    font-weight: var(--font-weight-strong);
    flex-shrink: 0;
  }
  .ctimeline__track-name {
    flex: 1 1 120px;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--color-body);
  }
  .ctimeline__track-cov {
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted);
    white-space: nowrap;
  }
  .ctimeline__bar-rail {
    position: relative;
    height: 22px;
    background: var(--color-canvas);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-xs);
    overflow: hidden;
  }
  .ctimeline__unmatched {
    position: absolute;
    top: 3px;
    bottom: 3px;
    background: var(--color-canvas-soft);
    border: 1px dashed var(--color-hairline-strong);
    border-radius: 2px;
    pointer-events: none;
  }
  .ctimeline__seg-bar {
    position: absolute;
    top: 2px;
    bottom: 2px;
    min-width: 4px;
    background: var(--color-info-icon);
    border: 1px solid transparent;
    border-radius: 2px;
  }
  .ctimeline__seg-bar--intro {
    background: var(--color-accent-yellow);
  }
  .ctimeline__seg-bar--active {
    box-shadow: inset 0 0 0 2px var(--color-selection-ring);
  }
  .ctimeline__diff-pin {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 3px;
    background: var(--color-warning-icon);
    pointer-events: none;
  }
  .ctimeline__playhead {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 2px;
    background: var(--color-ink);
    pointer-events: none;
  }
  .ctimeline__ruler {
    display: flex;
    justify-content: space-between;
    gap: var(--space-xxxs);
  }
  @container (max-width: 340px) {
    .ctimeline__tick:nth-child(2),
    .ctimeline__tick:nth-child(4) {
      display: none;
    }
  }
  .ctimeline__tick {
    font-family: var(--font-mono);
    font-size: var(--type-caption-size);
    color: var(--color-muted);
    font-variant-numeric: tabular-nums;
  }
  .ctimeline__tick--end {
    text-align: right;
  }
  .ctimeline__scrub {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-top: 6px;
    border-top: 1px solid var(--color-hairline);
  }
  .ctimeline__scrub-btns {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .ctimeline__scrub-btn {
    min-height: 28px;
    padding: 3px 8px;
    font-size: var(--type-caption-size);
  }
  .ctimeline__slider-wrap {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .ctimeline__slider {
    width: 100%;
    accent-color: var(--color-info-icon);
    cursor: pointer;
  }
  .ctimeline__scrub-hint {
    font-size: var(--type-caption-size);
    color: var(--color-muted-soft);
  }
  .ctimeline__pager {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xxs);
  }
  .ctimeline__page-range {
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-caption-size);
    color: var(--color-muted);
  }
  .ctimeline__seg-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    max-height: min(200px, 28dvh);
    overflow-y: auto;
    overscroll-behavior: contain;
  }
  .ctimeline__seg-item {
    min-width: 0;
  }
  .ctimeline__seg-jump {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    justify-content: space-between;
    gap: 2px var(--space-xs);
    width: 100%;
    min-height: 28px;
    padding: 4px 8px;
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-sm);
    color: var(--color-body);
    font: inherit;
    font-size: var(--type-caption-size);
    text-align: left;
    cursor: pointer;
    transition: background-color 150ms ease-out, border-color 150ms ease-out;
  }
  .ctimeline__seg-jump:hover {
    background: var(--color-surface-hover);
    border-color: var(--color-hairline-strong);
  }
  .ctimeline__seg-jump--active {
    background: var(--color-canvas-elevated);
    box-shadow: inset 0 0 0 2px var(--color-selection-ring);
    border-color: transparent;
    color: var(--color-ink);
  }
  .ctimeline__seg-title {
    font-weight: var(--font-weight-strong);
    color: var(--color-ink);
  }
  .ctimeline__seg-ranges {
    color: var(--color-body);
  }
  .ctimeline__seg-meta {
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted);
    margin-left: auto;
  }
  .ctimeline__mono {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
  }
  @media (pointer: coarse), (max-width: 720px) {
    .ctimeline__diff-btn,
    .ctimeline__scrub-btn,
    .ctimeline__seg-jump,
    .ctimeline__slider {
      min-block-size: 44px;
    }
  }
</style>
