<script lang="ts">
  import { tick } from "svelte";
  import { errorStore } from "../stores/errorStore.svelte";
  import { lockStore } from "../stores/lockStore.svelte";
  import { createCopyFeedback } from "#lib/model/copyFeedback.svelte.ts";
  import { t } from "#lib/i18n/index.ts";

  const copyFeedback = createCopyFeedback();
  let stackEl: HTMLDivElement | null = $state(null);

  function supportsManualPopover(): boolean {
    return (
      typeof HTMLElement !== "undefined" &&
      typeof HTMLElement.prototype.showPopover === "function"
    );
  }

  $effect(() => {
    if (!stackEl) return;
    if (lockStore.isLocked || errorStore.errors.length === 0) {
      if (typeof stackEl.hidePopover === "function") {
        try {
          if (stackEl.matches(":popover-open")) {
            stackEl.hidePopover();
          }
        } catch {
          // Ignore if popover was not open.
        }
      }
      return;
    }
    if (typeof stackEl.showPopover === "function") {
      try {
        if (!stackEl.matches(":popover-open")) {
          stackEl.showPopover();
        }
      } catch {
        // Fallback to fixed z-index layering if top-layer promotion is unavailable.
      }
    }
  });

  async function dismissToast(id: number, index: number): Promise<void> {
    const activeInStack =
      typeof document !== "undefined" &&
      stackEl !== null &&
      document.activeElement instanceof HTMLElement &&
      stackEl.contains(document.activeElement);
    errorStore.dismiss(id);
    if (!activeInStack) return;
    await tick();
    if (!stackEl) return;
    const buttons = stackEl.querySelectorAll<HTMLButtonElement>(".toast__dismiss");
    if (buttons.length > 0) {
      const next = buttons[Math.min(index, buttons.length - 1)];
      next?.focus();
    }
  }
</script>

<div
  bind:this={stackEl}
  popover={supportsManualPopover() ? "manual" : undefined}
  class="toast-stack"
  role="status"
  aria-live="polite"
  aria-label={t("toast.aria_stack")}
>
  {#if !lockStore.isLocked && errorStore.errors.length > 0}
    {#each errorStore.errors as entry, index (entry.id)}
      <div
        class="toast"
        class:toast--error={entry.severity === "error"}
        class:toast--warning={entry.severity === "warning"}
        class:toast--info={entry.severity === "info"}
        data-testid="error-toast"
      >
        <span class="toast__msg">{entry.message}</span>
        {#if entry.count > 1}
          <span class="toast__count" aria-label={t("toast.repeat_count", { count: entry.count })}>×{entry.count}</span>
        {/if}
        <div class="toast__actions">
          <button
            class="chip-btn"
            class:chip-btn--success={copyFeedback.copiedId === entry.id}
            type="button"
            aria-label={t("toast.copy_aria")}
            onclick={() => copyFeedback.copy(entry.id, entry.message)}
          >
            {copyFeedback.copiedId === entry.id ? t("toast.copied") : t("toast.copy_log")}
          </button>
          <button
            class="chip-btn toast__dismiss"
            type="button"
            aria-label={t("toast.dismiss_aria")}
            onclick={() => void dismissToast(entry.id, index)}
          >
            ✕
          </button>
        </div>
      </div>
    {/each}
  {/if}
</div>

<style>
  .toast-stack {
    position: fixed;
    inset: auto max(clamp(var(--space-xs), 3vw, var(--space-md)), env(safe-area-inset-right, 0px)) max(clamp(var(--space-xs), 3vw, var(--space-md)), env(safe-area-inset-bottom, 0px)) max(clamp(var(--space-xs), 3vw, var(--space-md)), env(safe-area-inset-left, 0px));
    margin: 0 0 0 auto;
    padding: 0;
    border: 0;
    background: transparent;
    color: inherit;
    max-height: calc(100dvh - clamp(var(--space-xs), 3vw, var(--space-md)) * 2 - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px));
    overflow-y: auto;
    overscroll-behavior: contain;
    z-index: 200;
    display: flex;
    flex-direction: column;
    gap: var(--space-xs);
    max-width: min(28rem, calc(100dvw - var(--space-sm) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
    pointer-events: auto;
  }
  .toast {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: var(--space-xxs) var(--space-xs);
    padding: var(--space-xs) clamp(var(--space-xs), 3vw, var(--space-sm));
    background: var(--color-canvas-elevated);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
    box-shadow: var(--shadow-float);
    pointer-events: auto;
  }
  .toast--error {
    border-color: var(--color-warning-border);
  }
  .toast--warning {
    border-color: var(--color-warning-border);
  }
  .toast--info {
    border-color: var(--color-info-border);
  }
  .toast__msg {
    flex: 1 1 160px;
    min-width: 0;
    color: var(--color-ink);
    font-family: var(--font-sans);
    font-size: var(--type-body-sm-size);
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .toast__count {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    white-space: nowrap;
    align-self: center;
    flex-shrink: 0;
  }
  .toast__actions {
    display: flex;
    gap: var(--space-xxs);
    align-items: flex-start;
    margin-left: auto;
    flex-shrink: 0;
  }
  .toast__dismiss {
    padding: 2px 6px;
  }
  @media (max-width: 720px) {
    .toast-stack {
      inset-block-end: calc(var(--mobile-nav-clearance, 0px) + var(--space-xxs));
      max-height: calc(100dvh - var(--space-sm) - env(safe-area-inset-top, 0px) - var(--mobile-nav-clearance, 0px));
    }
  }
</style>
