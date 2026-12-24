<script lang="ts">
  import { formatDuration } from "#lib/model/format.ts";
  import { coverageFraction, DEFAULT_MAX_SEGMENTS, laneCount, layoutOverlaps } from "#lib/model/timeline.ts";
  import type { ClipOverlap } from "#lib/model/types.ts";
  import { t } from "#lib/i18n/index.ts";

  let {
    sourceDurationMs,
    overlaps,
    sourceLabel = t("timeline.source"),
    headingLabel = t("timeline.heading_partial"),
    notice = undefined,
    clipLabels = undefined,
    onselectclip = undefined,
    selectedClipId = null,
  }: {
    sourceDurationMs: number;
    overlaps: ClipOverlap[];
    sourceLabel?: string;

    headingLabel?: string;

    notice?: string;
    clipLabels?: ReadonlyMap<number, string>;
    onselectclip?: (clipFileId: number) => void;
    selectedClipId?: number | null;
  } = $props();

  function formatClipLabel(clipFileId: number): string {
    const name = clipLabels?.get(clipFileId);
    return name ? name : t("timeline.video_label", { id: clipFileId });
  }

  const LANE_HEIGHT = 18; 

  const sortedRows = $derived(
    notice || sourceDurationMs <= 0
      ? []
      : overlaps.toSorted(
          (a, b) => a.startMs - b.startMs || a.endMs - b.endMs || a.clipFileId - b.clipFileId,
        ),
  );
  let offset = $state(0);
  $effect.pre(() => {
    // A new source or filter starts at its first range.
    sortedRows;
    offset = 0;
  });
  const pageRows = $derived(sortedRows.slice(offset, offset + DEFAULT_MAX_SEGMENTS));
  const segments = $derived(layoutOverlaps(sourceDurationMs, notice ? overlaps : pageRows));
  const lanes = $derived(laneCount(segments));
  const ticks = $derived(
    [0, 0.25, 0.5, 0.75, 1].map((f) => ({
      fraction: f,
      label: formatDuration(sourceDurationMs * f),
    })),
  );
</script>

<section class="timeline" data-testid="overlap-timeline">
  <header class="timeline__head">
    <span class="eyebrow">{headingLabel}</span>
    <span class="timeline__source" translate="no" title={sourceLabel}>{sourceLabel}</span>
  </header>

  {#if notice}
    <p class="timeline__notice" data-testid="overlap-notice">{notice}</p>
  {/if}

  {#if segments.length === 0}
    {#if !notice}
      <p class="timeline__empty">{t("timeline.empty_overlaps")}</p>
    {/if}
  {:else}
    {#if sortedRows.length > DEFAULT_MAX_SEGMENTS}
      <div class="timeline__controls">
        <button class="btn btn--outline" type="button" disabled={offset === 0}
          onclick={() => offset -= DEFAULT_MAX_SEGMENTS}>{t("timeline.previous")}</button>
        <span class="timeline__page-range" aria-live="polite">{t("timeline.page_range", {
          first: offset + 1, last: offset + pageRows.length, total: sortedRows.length,
        })}</span>
        <button class="btn btn--outline" type="button" disabled={offset + pageRows.length >= sortedRows.length}
          onclick={() => offset += DEFAULT_MAX_SEGMENTS}>{t("timeline.next")}</button>
      </div>
    {/if}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div
      class="timeline__lanes-scroll"
      role={Math.max(1, lanes) * LANE_HEIGHT > 240 ? "region" : undefined}
      aria-label={Math.max(1, lanes) * LANE_HEIGHT > 240 ? headingLabel : undefined}
      tabindex={Math.max(1, lanes) * LANE_HEIGHT > 240 ? 0 : undefined}
    >
      <div
        class="timeline__lanes"
        style="height: {Math.max(1, lanes) * LANE_HEIGHT}px"
      >
        {#each ticks as tick (tick.fraction)}
          <span class="timeline__grid" style="left: {tick.fraction * 100}%"></span>
        {/each}
        {#each segments as seg, i (`${seg.clipFileId}:${seg.startMs}:${seg.endMs}:${i}`)}
          <div
            class="timeline__bar"
            class:timeline__bar--intro-outro={seg.introOutro}
            class:timeline__bar--active={selectedClipId === seg.clipFileId}
            data-testid="overlap-bar"
            style="
              left: {seg.startFraction * 100}%;
              width: {Math.max(0.6, (seg.endFraction - seg.startFraction) * 100)}%;
              top: {seg.lane * LANE_HEIGHT}px;
              opacity: {0.4 + seg.coverage * 0.6};
            "
            title={`${formatClipLabel(seg.clipFileId)} · ${formatDuration(seg.startMs)}–${formatDuration(seg.endMs)} · ${t("timeline.match_rate", { percent: Math.round(seg.coverage * 100) })}${seg.introOutro ? t("timeline.intro_outro_suspect_suffix") : ""}`}
          ></div>
        {/each}
      </div>
    </div>

    <div class="timeline__ruler">
      {#each ticks as tick (tick.fraction)}
        <span
          class="timeline__tick"
          class:timeline__tick--end={tick.fraction === 1}>{tick.label}</span
        >
      {/each}
    </div>

    {#if !notice}
      {#snippet overlapItem(seg: (typeof pageRows)[number])}
        <span class="timeline__list-id" translate="no" title={formatClipLabel(seg.clipFileId)}
          >{formatClipLabel(seg.clipFileId)}</span
        >
        <span class="timeline__list-range"
          >{formatDuration(seg.startMs)}–{formatDuration(seg.endMs)}</span
        >
        {#if seg.introOutro}
          <span class="timeline__list-badge" data-testid="overlap-intro-outro-badge"
            >{t("timeline.intro_outro_suspect")}</span
          >
        {/if}
        <span class="timeline__list-coverage"
          >{t("timeline.match_rate", { percent: Math.round(coverageFraction(seg) * 100) })}</span
        >
      {/snippet}

      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <ul
        class="timeline__list"
        aria-label={t("timeline.overlaps_list_aria")}
        tabindex={!onselectclip && pageRows.length > 6 ? 0 : undefined}
      >
        {#each pageRows as seg, i (`${seg.clipFileId}:${seg.startMs}:${seg.endMs}:${i}`)}
          <li class="timeline__list-item" data-testid="overlap-range">
            {#if onselectclip}
              <button
                type="button"
                class="timeline__list-btn"
                class:timeline__list-btn--active={selectedClipId === seg.clipFileId}
                aria-pressed={selectedClipId === seg.clipFileId}
                title={t("timeline.select_clip_title")}
                onclick={() => onselectclip(seg.clipFileId)}
              >
                {@render overlapItem(seg)}
              </button>
            {:else}
              {@render overlapItem(seg)}
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  {/if}
</section>

<style>
  .timeline {
    display: flex;
    flex-direction: column;
    min-width: 0;
    gap: var(--space-xxs);
    padding: var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
    container-type: inline-size;
  }
  .timeline__head {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    justify-content: space-between;
    gap: var(--space-xxxs) var(--space-xs);
    min-width: 0;
  }
  .timeline__source {
    min-width: 0;
    max-width: 100%;
    font-size: var(--type-caption-size);
    color: var(--color-body);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .timeline__empty {
    margin: 0;
    color: var(--color-muted);
    font-size: var(--type-body-sm-size);
  }
  .timeline__notice {
    margin: 0;
    color: var(--color-muted);
    font-size: var(--type-caption-size);
  }
  .timeline__lanes-scroll {
    max-height: min(240px, 35dvh);
    overflow-y: auto;
    overscroll-behavior: contain;
    background: var(--color-canvas-soft);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-sm);
  }
  .timeline__lanes {
    position: relative;
    width: 100%;
    overflow: hidden;
  }
  .timeline__grid {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 1px;
    background: var(--color-hairline);
    opacity: 0.5;
  }
  .timeline__bar {
    position: absolute;
    height: 12px;
    margin-top: 3px;
    background: var(--color-info-icon);
    border-radius: var(--radius-xs);
  }
  


  .timeline__bar--intro-outro {
    background: var(--color-accent-yellow);
  }
  .timeline__bar--active {
    box-shadow: inset 0 0 0 1px var(--color-ink);
  }
  .timeline__ruler {
    display: flex;
    justify-content: space-between;
    gap: var(--space-xxxs);
  }
  @container (max-width: 340px) {
    .timeline__tick:nth-child(2),
    .timeline__tick:nth-child(4) {
      display: none;
    }
  }
  .timeline__tick {
    font-family: var(--font-mono);
    font-size: var(--type-caption-size);
    color: var(--color-muted);
    font-variant-numeric: tabular-nums;
  }
  .timeline__tick--end {
    text-align: right;
  }
  .timeline__controls {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xs);
  }
  .timeline__page-range {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
  }
  .timeline__list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--space-xxs);
    max-height: min(240px, 32dvh);
    overflow-y: auto;
    overscroll-behavior: contain;
  }
  .timeline__list-item {
    display: flex;
    flex-wrap: wrap;
    flex-shrink: 0;
    align-items: baseline;
    gap: 2px var(--space-xs);
    font-size: var(--type-caption-size);
    font-variant-numeric: tabular-nums;
    min-width: 0;
  }
  .timeline__list-btn {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 2px var(--space-xs);
    width: 100%;
    min-width: 0;
    max-width: 100%;
    padding: var(--space-xxxs) var(--space-xxs);
    margin: 0;
    background: transparent;
    border: 1px solid transparent;
    border-radius: var(--radius-sm);
    font: inherit;
    color: inherit;
    text-align: left;
    cursor: pointer;
    transition: background-color 150ms ease-out, border-color 150ms ease-out;
  }
  .timeline__list-btn:hover {
    background: var(--color-surface-hover);
    border-color: var(--color-hairline-strong);
  }
  .timeline__list-btn--active {
    background: var(--color-surface-hover);
    border-color: var(--color-info-border);
  }
  .timeline__list-id {
    color: var(--color-muted);
    flex: 1 1 120px;
    min-width: 0;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .timeline__list-range {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    color: var(--color-body);
    font-weight: var(--font-weight-display);
    flex-shrink: 0;
  }
  .timeline__list-coverage {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted);
    margin-left: auto;
    flex-shrink: 0;
  }
  


  .timeline__list-badge {
    padding: 0 var(--space-xxs);
    color: var(--color-muted-soft);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-sm);
    background: var(--color-canvas-soft);
    font-size: var(--type-caption-size);
    white-space: nowrap;
  }
</style>
