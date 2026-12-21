<script lang="ts" generics="T">  import type { Snippet } from "svelte";
  import { computeWindow, isNearEnd } from "#lib/virtual/window.ts";

  let {
    items,
    rowHeight,
    overscan = 4,
    onreachend,
    onscroll,
    initialScrollTop = 0,
    row,
    key,
  }: {
    items: T[];
    rowHeight: number;
    overscan?: number;
    onreachend?: () => void;

    onscroll?: (scrollTop: number) => void;

    initialScrollTop?: number;
    row: Snippet<[T, number]>;

    key?: (item: T, index: number) => string | number;
  } = $props();

  let viewport = $state<HTMLDivElement | null>(null);
  let scrollTop = $state(0);
  let viewportHeight = $state(0);
  let pendingScrollFrame: number | null = null;

  const win = $derived(
    computeWindow({
      scrollTop,
      viewportHeight,
      rowHeight,
      count: items.length,
      overscan,
    }),
  );

  function applyLatestScroll(): void {
    pendingScrollFrame = null;
    if (!viewport) return;
    onscroll?.(scrollTop);
    if (
      onreachend &&
      isNearEnd({ scrollTop, viewportHeight, rowHeight, count: items.length })
    ) {
      onreachend();
    }
  }

  function handleScroll(): void {
    if (!viewport) return;

    scrollTop = viewport.scrollTop;
    if (pendingScrollFrame !== null) return;
    pendingScrollFrame = requestAnimationFrame(applyLatestScroll);
  }

  export function scrollToIndex(index: number): void {
    if (!viewport || index < 0 || index >= items.length) return;
    const rowTop = index * rowHeight;
    const rowBottom = rowTop + rowHeight;
    const viewTop = viewport.scrollTop;
    const viewHeight = viewportHeight || viewport.clientHeight;
    if (viewHeight <= 0) {
      viewport.scrollTop = rowTop;
    } else if (rowTop < viewTop) {
      viewport.scrollTop = rowTop;
    } else if (rowBottom > viewTop + viewHeight) {
      viewport.scrollTop = Math.max(0, rowBottom - viewHeight);
    } else {
      return;
    }
    handleScroll();
  }

  let restorePending = false;
  let restoredRows = 0;
  let restoreTarget = 0;
  $effect(() => {

    if (initialScrollTop !== restoreTarget) {
      restoreTarget = initialScrollTop;
      restorePending = initialScrollTop > 0;
      restoredRows = 0;
    }
    const count = items.length;
    if (!restorePending || !viewport || count === 0) return;
    if (count <= restoredRows) {
      restorePending = false;
      return;
    }
    restoredRows = count;
    viewport.scrollTop = Math.min(initialScrollTop, count * rowHeight);
    handleScroll();
    if (viewport.scrollTop >= initialScrollTop - 1) restorePending = false;
  });

  $effect(() => {
    if (!viewport) return;
    viewportHeight = viewport.clientHeight;
    const ro = new ResizeObserver(() => {
      if (viewport) viewportHeight = viewport.clientHeight;
    });
    ro.observe(viewport);
    return () => {
      ro.disconnect();
      if (pendingScrollFrame !== null) {
        cancelAnimationFrame(pendingScrollFrame);
        pendingScrollFrame = null;
      }
    };
  });
</script>

<div class="vlist" bind:this={viewport} onscroll={handleScroll}>
  <div class="vlist__sizer" style="height: {win.totalHeight}px">
    <div class="vlist__window" role="list" style="transform: translateY({win.offsetY}px)">
      {#each items.slice(win.startIndex, win.endIndex) as item, i (key ? key(item, win.startIndex + i) : win.startIndex + i)}
        <div class="vlist__row" role="listitem" aria-posinset={win.startIndex + i + 1} aria-setsize={items.length} style="height: {rowHeight}px">
          {@render row(item, win.startIndex + i)}
        </div>
      {/each}
    </div>
  </div>
</div>

<style>  .vlist {
    height: 100%;
    overflow-y: auto;
    overflow-x: hidden;
  }
  .vlist__sizer {
    position: relative;
    width: 100%;
  }
  .vlist__window {
    position: absolute;
    top: 0;
    left: 0;
    width: 100%;
    contain: layout style;
  }
  .vlist__row {
    width: 100%;
    contain: layout size style;
  }
</style>
