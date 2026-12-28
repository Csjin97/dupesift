<script module lang="ts">
  export function isStaleError(err: unknown): boolean {
    return (
      typeof err === "object" &&
      err !== null &&
      (err as { code?: unknown }).code === "MISSING_HOLD_STALE"
    );
  }
</script>

<script lang="ts">
  import ModalDialog from "./ModalDialog.svelte";
  import { dataSource } from "#lib/app-data.ts";
  import { normalizeError } from "#lib/errors/normalizeError.ts";
  import { delayedFlag } from "#lib/model/delayed-flag.svelte.ts";
  import { formatDate, formatTime, t } from "#lib/i18n/index.ts";
  import type { MissingHold, MissingHoldAction } from "#lib/model/types.ts";

  let {
    open = $bindable(false),
    onresolved,
  }: {
    open?: boolean;
    onresolved?: () => void;
  } = $props();

  const uid = $props.id();
  const titleId = `${uid}-title`;
  const descId = `${uid}-desc`;

  let holds = $state<MissingHold[]>([]);
  let loading = $state(false);
  const showLoading = delayedFlag(() => loading);
  let resolvingKey = $state<string | null>(null);
  let resolvingAction = $state<MissingHoldAction | null>(null);
  let staleNotice = $state("");
  let errorMessage = $state("");
  let refreshSeq = 0;

  function formatTimestamp(sec: number | null | undefined): string {
    if (!sec || sec <= 0) return t("missing_holds.last_online_unknown");
    const ms = sec * 1000;
    return `${formatDate(ms)} ${formatTime(ms)}`;
  }

  async function refresh(): Promise<void> {
    const seq = ++refreshSeq;
    loading = true;
    errorMessage = "";
    try {
      const next = await dataSource.listMissingHolds();
      if (seq !== refreshSeq) return;
      holds = next;
    } catch (err) {
      if (seq !== refreshSeq) return;
      errorMessage = normalizeError(err).message;
    } finally {
      if (seq === refreshSeq) {
        loading = false;
      }
    }
  }

  $effect(() => {
    if (open) {
      staleNotice = "";
      errorMessage = "";
      void refresh();
    }
  });

  async function resolve(hold: MissingHold, action: MissingHoldAction): Promise<void> {
    resolvingKey = hold.dirKey;
    resolvingAction = action;
    errorMessage = "";
    staleNotice = "";
    try {
      await dataSource.resolveMissingHold(hold.dirKey, hold.revision, action);
      holds = holds.filter((h) => h.dirKey !== hold.dirKey);
      onresolved?.();
    } catch (err) {
      if (isStaleError(err)) {
        staleNotice = t("server_errors.missing_hold_stale");
        await refresh();
        onresolved?.();
      } else {
        errorMessage = normalizeError(err).message;
      }
    } finally {
      resolvingKey = null;
      resolvingAction = null;
    }
  }
</script>

<ModalDialog
  bind:open
  busy={resolvingKey !== null}
  {titleId}
  {descId}
  class="missing-holds-dialog"
  testId="missing-holds-dialog"
>
      <h2 id={titleId} class="dlg__title">{t("missing_holds.dialog_title")}</h2>
      <p id={descId} class="dlg__desc">{t("missing_holds.dialog_desc")}</p>

      {#if staleNotice}
        <p class="dlg__issue dlg__issue--warn" role="status" data-testid="missing-hold-stale-notice">
          {staleNotice}
        </p>
      {/if}
      {#if errorMessage}
        <p class="dlg__issue dlg__issue--error" role="alert" data-testid="missing-hold-error">
          {errorMessage}
        </p>
      {/if}

      {#if loading}
        {#if showLoading.current}
          <p class="dlg__empty" role="status">{t("missing_holds.loading")}</p>
        {/if}
      {:else if holds.length === 0}
        <p class="dlg__empty" data-testid="missing-holds-empty">{t("missing_holds.empty")}</p>
      {:else}
        <ul class="missing-holds-list" data-testid="missing-holds-list">
          {#each holds as hold (hold.dirKey)}
            <li class="missing-hold-item" data-testid="missing-hold-item">
              <div class="missing-hold__path-wrap">
                <span class="missing-hold__path" title={hold.dirPath} translate="no">{hold.dirPath}</span>
              </div>
              <div class="missing-hold__meta">
                <div class="missing-hold__meta-item">
                  <span class="missing-hold__label">{t("missing_holds.col_files")}</span>
                  <span class="missing-hold__val num-unit">{t("missing_holds.files_count", { count: hold.fileCount })}</span>
                </div>
                <div class="missing-hold__meta-item">
                  <span class="missing-hold__label">{t("missing_holds.col_first_seen")}</span>
                  <span class="missing-hold__val">{formatTimestamp(hold.firstSeenAt)}</span>
                </div>
                <div class="missing-hold__meta-item">
                  <span class="missing-hold__label">{t("missing_holds.col_last_online")}</span>
                  <span class="missing-hold__val">{formatTimestamp(hold.lastOnlineAt)}</span>
                </div>
              </div>
              <div class="missing-hold__actions">
                <div class="missing-hold__action-col">
                  <button
                    type="button"
                    class="btn btn--outline"
                    disabled={resolvingKey !== null}
                    aria-busy={resolvingKey === hold.dirKey && resolvingAction === "confirm_removed"}
                    onclick={() => void resolve(hold, "confirm_removed")}
                    data-testid="missing-hold-confirm-removed"
                  >
                    {t("missing_holds.action_confirm_removed")}
                  </button>
                  <span class="missing-hold__action-hint">{t("missing_holds.action_confirm_removed_hint")}</span>
                </div>
                <div class="missing-hold__action-col">
                  <button
                    type="button"
                    class="btn btn--emphasis"
                    disabled={resolvingKey !== null}
                    aria-busy={resolvingKey === hold.dirKey && resolvingAction === "keep"}
                    onclick={() => void resolve(hold, "keep")}
                    data-testid="missing-hold-keep"
                  >
                    {t("missing_holds.action_keep")}
                  </button>
                  <span class="missing-hold__action-hint">{t("missing_holds.action_keep_hint")}</span>
                </div>
              </div>
            </li>
          {/each}
        </ul>
      {/if}

      <div class="dlg__actions">
        <button type="button" class="btn btn--outline" disabled={resolvingKey !== null} onclick={() => { if (resolvingKey === null) open = false; }}>{t("common.close")}</button>
      </div>
</ModalDialog>

<style>
  :global(.missing-holds-dialog) {
    width: min(680px, calc(100% - var(--space-lg) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
    max-height: calc(100dvh - var(--space-lg) - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px));
  }

  .dlg__empty {
    margin: var(--space-md) 0;
    color: var(--color-muted-soft);
    font-size: var(--type-body-sm-size);
    text-align: center;
  }

  .missing-holds-list {
    list-style: none;
    margin: var(--space-sm) 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--space-sm);
  }

  .missing-hold-item {
    display: flex;
    flex-direction: column;
    min-width: 0;
    gap: var(--space-xs);
    padding: clamp(var(--space-xs), 3vw, var(--space-sm)) clamp(var(--space-xs), 3.5vw, var(--space-md));
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
  }

  .missing-hold__path-wrap {
    min-width: 0;
  }

  .missing-hold__path {
    font-family: var(--font-mono);
    font-weight: var(--font-weight-display);
    color: var(--color-ink);
    font-size: var(--type-body-sm-size);
    overflow-wrap: anywhere;
  }

  .missing-hold__meta {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 140px), 1fr));
    gap: var(--space-xs) var(--space-sm);
  }

  .missing-hold__meta-item {
    display: flex;
    flex-direction: column;
    min-width: 0;
    gap: 2px;
  }

  .missing-hold__label {
    font-size: var(--type-caption-uppercase-size);
    letter-spacing: var(--type-caption-uppercase-tracking);
    text-transform: uppercase;
    color: var(--color-muted-soft);
  }

  .missing-hold__val {
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-body-sm-size);
    color: var(--color-body);
    overflow-wrap: anywhere;
  }

  .missing-hold__actions {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 200px), 1fr));
    align-items: start;
    gap: var(--space-xs);
    margin-top: var(--space-xs);
    padding-top: var(--space-xs);
    border-top: 1px solid var(--color-hairline);
  }

  .missing-hold__action-col {
    display: flex;
    flex-direction: column;
    min-width: 0;
    gap: var(--space-xxxs);
  }

  .missing-hold__action-hint {
    font-size: var(--type-caption-size);
    color: var(--color-muted);
    line-height: 1.4;
    overflow-wrap: anywhere;
  }

  @media (max-width: 720px) {
    :global(.missing-holds-dialog) {
      width: min(680px, calc(100% - var(--space-sm) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
    }
    .missing-hold__actions {
      grid-template-columns: 1fr;
      align-items: stretch;
    }

    .missing-hold__actions :global(button) {
      width: 100%;
      min-height: 44px;
    }
  }
</style>
