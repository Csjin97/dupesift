<script lang="ts">
  import { introOutroVisibilityStore } from "#lib/stores/introOutroVisibilityStore.svelte.ts";
  import { shouldShowIntroOutroBar } from "#lib/model/cluster.ts";
  import { t } from "#lib/i18n/index.ts";

  let { hiddenCount }: { hiddenCount: number } = $props();
</script>

{#if shouldShowIntroOutroBar(hiddenCount)}
  <div class="intro-outro-bar">
    <label class="intro-outro-bar__toggle">
      <input
        type="checkbox"
        aria-label={t("intro_outro_bar.label")}
        checked={introOutroVisibilityStore.shown}
        onchange={() => introOutroVisibilityStore.toggle()}
      />
      {t("intro_outro_bar.label")}
    </label>
    {#if !introOutroVisibilityStore.shown}
      <span class="intro-outro-bar__count" data-testid="intro-outro-hidden-count">
        {t("intro_outro_bar.hidden_count", { count: hiddenCount })}
      </span>
    {/if}
  </div>
{/if}

<style>
  .intro-outro-bar {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--space-xxs) var(--space-sm);
    padding: var(--space-xxs) clamp(var(--space-xs), 3.2cqi, var(--space-md));
    border-bottom: 1px solid var(--color-hairline);
    font-size: var(--type-body-sm-size);
    color: var(--color-body);
  }
  .intro-outro-bar__toggle {
    display: flex;
    align-items: center;
    gap: var(--space-xxxs);
    cursor: pointer;
  }
  .intro-outro-bar__count {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted);
  }
</style>
