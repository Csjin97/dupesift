<script lang="ts">  import AppShell from "#lib/components/AppShell.svelte";
  import ThrowingChild from "./throwing-child.fixture.svelte";

  let { shouldThrow = false }: { shouldThrow?: boolean } = $props();
</script>

<AppShell>
  {#if shouldThrow}
    <ThrowingChild />
  {:else}
    <div data-testid="boundary-content">정상 콘텐츠</div>
  {/if}
</AppShell>
