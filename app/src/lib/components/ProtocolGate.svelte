<script lang="ts">
  import { EXPECTED_PROTOCOL_VERSION, type PingResult } from "../../daemon";
  import { focusTrap } from "#lib/actions/focusTrap.ts";
  import { t } from "#lib/i18n/index.ts";

  let { ping }: { ping: PingResult } = $props();

  const mismatch = $derived(ping.ok && !ping.compatible ? ping : null);
  let dialogEl: HTMLDialogElement | null = $state(null);

  $effect(() => {
    const dialog = dialogEl;
    if (!dialog) return;
    if (mismatch) {
      if (!dialog.open) {
        if (typeof dialog.showModal === "function") dialog.showModal();
        else dialog.setAttribute("open", "");
      }
      dialog.focus();
    } else if (dialog.open) {
      if (typeof dialog.close === "function") dialog.close();
      else dialog.removeAttribute("open");
    }
  });
</script>

{#if mismatch}
  <dialog
    bind:this={dialogEl}
    class="gate"
    role="alertdialog"
    aria-modal="true"
    aria-labelledby="protocol-gate-title"
    aria-describedby="protocol-gate-body"
    closedby="none"
    oncancel={(e) => e.preventDefault()}
    tabindex="-1"
    use:focusTrap
  >
    <div class="gate__panel">
      {#if mismatch.foreignProduct !== undefined}
        <h2 id="protocol-gate-title" class="gate__title">{t("gates.foreign_product_title")}</h2>
        <p id="protocol-gate-body" class="gate__body">
          {t("gates.foreign_product_body", { product: mismatch.foreignProduct })}
        </p>
        <p class="gate__hint">
          {t("gates.foreign_product_hint")}
        </p>
      {:else}
        <h2 id="protocol-gate-title" class="gate__title">{t("gates.protocol_mismatch_title")}</h2>
        <p id="protocol-gate-body" class="gate__body">
          {t("gates.protocol_mismatch_p1")} <strong>v{mismatch.protocolVersion}</strong>, {t("gates.protocol_mismatch_p2")}
          <strong>v{EXPECTED_PROTOCOL_VERSION}</strong>{t("gates.protocol_mismatch_p3")}

        </p>
        <p class="gate__hint">
          {t("gates.protocol_mismatch_hint")}

        </p>
      {/if}
    </div>
  </dialog>
{/if}

<style>
  .gate {
    margin: 0;
    padding: 0;
    border: none;
    max-width: none;
    max-height: none;
    width: 100%;
    height: 100%;
    background: transparent;
    color: var(--color-ink);
    overscroll-behavior: contain;
  }
  .gate[open] {
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .gate::backdrop {
    background: var(--color-scrim);
  }
  .gate__panel {
    max-width: 28rem;
    max-height: calc(100dvh - var(--space-md) - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px));
    overflow-y: auto;
    margin: clamp(var(--space-xs), 4vw, var(--space-md));
    padding: clamp(var(--space-sm), 4vw, var(--space-md)) clamp(var(--space-sm), 4.5vw, var(--space-lg));
    background: var(--color-canvas-elevated);
    border: 1px solid var(--color-warning-border);
    border-radius: var(--radius-xl);
    box-shadow: var(--shadow-float);
  }
  .gate__title {
    margin: 0 0 var(--space-xs);
    font-size: var(--type-title-md-size);
    font-weight: var(--font-weight-strong);
    color: var(--color-ink);
  }
  .gate__body {
    margin: 0 0 var(--space-xs);
    color: var(--color-body);
    font-size: var(--type-body-md-size);
    line-height: 1.5;
  }
  .gate__hint {
    margin: 0;
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    line-height: 1.5;
  }
</style>
