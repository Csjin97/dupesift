<script lang="ts">
  import { progressStore } from "#lib/stores/progressStore.svelte.ts";
  import { t, formatTime } from "#lib/i18n/index.ts";
</script>

{#if progressStore.lastSuccessAt}
  <p class="freshness" data-testid="data-freshness" role={progressStore.consecutiveErrors > 0 ? "status" : undefined}>
    {t("freshness.last_success")} <time class="freshness__time" datetime={new Date(progressStore.lastSuccessAt).toISOString()}>{formatTime(progressStore.lastSuccessAt)}</time>
    {#if progressStore.consecutiveErrors > 0} · <span class="freshness__stale">{t("freshness.stale_warning")}</span>{/if}
  </p>
{/if}

<style>
  .freshness {
    color: var(--color-muted-soft);
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-caption-size);
    margin: var(--space-xxxs) 0;
  }
  .freshness__time {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
  }
  .freshness__stale {
    color: var(--color-warning-text);
  }
</style>
