<script lang="ts">
  import VirtualList from "./VirtualList.svelte";

  let {
    items,
    onscroll,
    onreachend,
    initialScrollTop = 0,
  }: {
    items: number[];
    onscroll?: (scrollTop: number) => void;
    onreachend?: () => void;
    initialScrollTop?: number;
  } = $props();

  let listRef = $state<{ scrollToIndex?: (index: number) => void } | null>(null);

  export function scrollToIndex(index: number): void {
    listRef?.scrollToIndex?.(index);
  }
</script>

<VirtualList bind:this={listRef} {items} rowHeight={100} {onscroll} {onreachend} {initialScrollTop}>
  {#snippet row(item: number)}
    <span>{item}</span>
  {/snippet}
</VirtualList>
