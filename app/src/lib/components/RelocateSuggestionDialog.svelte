<script lang="ts">
  import ModalDialog from "./ModalDialog.svelte";
  import { t } from "#lib/i18n/index.ts";
  import { formatNumber } from "#lib/model/format.ts";

  let {
    open = $bindable(false),
    oldPath,
    newPath,
    matched,
    sampled,
    onyes,
    onno,
  }: {
    open?: boolean;
    oldPath: string;
    newPath: string;
    matched: number;
    sampled: number;
    onyes: () => void;
    onno: () => void;
  } = $props();

  const uid = $props.id();
  const titleId = `${uid}-title`;
  const descId = `${uid}-desc`;

  const OLD_SENTINEL = "\u0001";
  const NEW_SENTINEL = "\u0002";

  const questionParts = $derived.by(() => {
    const rendered = t("relocate.suggest_question", {
      old: OLD_SENTINEL,
      new: NEW_SENTINEL,
    });
    const out: Array<{ kind: "text" | "old" | "new"; text: string }> = [];
    let cursor = 0;
    while (cursor < rendered.length) {
      const nextOld = rendered.indexOf(OLD_SENTINEL, cursor);
      const nextNew = rendered.indexOf(NEW_SENTINEL, cursor);
      let nextIdx = -1;
      let kind: "old" | "new" = "old";
      if (nextOld >= 0 && (nextNew < 0 || nextOld < nextNew)) {
        nextIdx = nextOld;
        kind = "old";
      } else if (nextNew >= 0) {
        nextIdx = nextNew;
        kind = "new";
      }
      if (nextIdx < 0) {
        out.push({ kind: "text", text: rendered.slice(cursor) });
        break;
      }
      if (nextIdx > cursor) {
        out.push({ kind: "text", text: rendered.slice(cursor, nextIdx) });
      }
      out.push({ kind, text: kind === "old" ? oldPath : newPath });
      cursor = nextIdx + 1;
    }
    return out;
  });

  function chooseYes(): void {
    open = false;
    onyes();
  }

  function chooseNo(): void {
    open = false;
    onno();
  }
</script>

<ModalDialog
  bind:open
  {titleId}
  {descId}
  class="suggest-relocate-dialog"
  testId="relocate-suggestion-dialog"
>
  <h2 id={titleId} class="dlg__title">{t("relocate.suggest_title")}</h2>
  <p id={descId} class="suggest-question" data-testid="relocate-suggest-question">
    {#each questionParts as part, i (i)}
      {#if part.kind === "text"}
        {part.text}
      {:else}
        <span class="suggest-path" translate="no" title={part.text}>{part.text}</span>
      {/if}
    {/each}
  </p>
  <p class="suggest-evidence" data-testid="relocate-suggest-evidence">
    {t("relocate.suggest_evidence", {
      matched: formatNumber(matched),
      sampled: formatNumber(sampled),
    })}
  </p>
  <div class="dlg__actions">
    <button
      type="button"
      class="btn btn--ghost"
      onclick={() => (open = false)}
    >
      {t("common.cancel")}
    </button>
    <button
      type="button"
      class="btn btn--outline"
      data-testid="relocate-suggest-no"
      onclick={chooseNo}
    >
      {t("relocate.suggest_no_btn")}
    </button>
    <button
      type="button"
      class="btn btn--emphasis"
      data-initial-focus
      data-testid="relocate-suggest-yes"
      onclick={chooseYes}
    >
      {t("relocate.suggest_yes_btn")}
    </button>
  </div>
</ModalDialog>

<style>
  :global(.suggest-relocate-dialog) {
    width: min(560px, calc(100% - var(--space-lg) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
  }

  .suggest-question {
    margin: 0;
    color: var(--color-ink);
    font-size: var(--type-body-md-size);
    line-height: 1.6;
    overflow-wrap: anywhere;
  }

  .suggest-path {
    font-family: var(--font-mono);
    font-size: var(--type-body-sm-size);
    padding: 1px 6px;
    border-radius: var(--radius-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    color: var(--color-ink);
    overflow-wrap: anywhere;
  }

  .suggest-evidence {
    margin: 0;
    color: var(--color-muted);
    font-size: var(--type-body-sm-size);
    line-height: 1.5;
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
  }

  @media (max-width: 720px) {
    :global(.suggest-relocate-dialog) {
      width: min(560px, calc(100% - var(--space-sm) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
    }

    :global(.suggest-relocate-dialog) .dlg__actions :global(.btn) {
      min-height: 44px;
    }
  }

  @media (pointer: coarse) {
    :global(.suggest-relocate-dialog) .dlg__actions :global(.btn) {
      min-height: 44px;
    }
  }
</style>
