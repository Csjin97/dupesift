<script lang="ts">
  import { onMount } from "svelte";
  import { dataSource } from "#lib/app-data.ts";
  import { BootstrapError } from "#lib/ipc/bootstrap.ts";
  import { restoreRefusalMessage } from "#lib/data/rpc-datasource.ts";
  import { delayedFlag } from "#lib/model/delayed-flag.svelte.ts";
  import { formatBytes, formatDate } from "#lib/model/format.ts";
  import { t } from "#lib/i18n/index.ts";
  import type {
    BackupEntry,
    BackupKind,
    BackupListState,
    RestoreRequestResult,
  } from "#lib/model/types.ts";
  import RestorePreviewDialog from "./RestorePreviewDialog.svelte";

  let {
    compact = false,
    onauthrequired,
    onstatus,
  }: {
    compact?: boolean;
    onauthrequired?: () => void;
    onstatus?: (message: string) => void;
  } = $props();

  let listState = $state<BackupListState | null>(null);
  let loaded = $state(false);
  let loading = $state(false);
  let loadError = $state("");
  let cancelling = $state(false);
  let statusMessage = $state("");
  let statusError = $state(false);

  let previewOpen = $state(false);
  let selectedBackup = $state<BackupEntry | null>(null);

  const showLoading = delayedFlag(() => loading && !loaded);
  let mounted = true;
  let loadGen = 0;

  function kindLabel(kind: BackupKind): string {
    switch (kind) {
      case "after_delete":
        return t("backups.kind_after_delete");
      case "before_update":
        return t("backups.kind_before_update");
      case "before_rebuild":
        return t("backups.kind_before_rebuild");
      case "before_restore":
        return t("backups.kind_before_restore");
    }
  }

  function formatBackupTimestamp(unixSeconds: number): string {
    return formatDate(unixSeconds * 1000, {
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
    });
  }

  async function loadBackups(): Promise<void> {
    const gen = ++loadGen;
    loading = true;
    loadError = "";
    try {
      const next = await dataSource.listBackups();
      if (!mounted || gen !== loadGen) return;
      listState = next;
      loaded = true;
    } catch (cause) {
      if (!mounted || gen !== loadGen) return;
      if (cause instanceof BootstrapError && cause.status === 401) {
        onauthrequired?.();
        return;
      }
      if (cause instanceof BootstrapError && cause.code) {
        loadError = restoreRefusalMessage(cause.code, cause.params);
      } else {
        loadError = t("backups.load_failed");
      }
    } finally {
      if (mounted && gen === loadGen) {
        loading = false;
      }
    }
  }

  function openPreview(entry: BackupEntry): void {
    if (!entry.restorable || cancelling) return;
    selectedBackup = entry;
    previewOpen = true;
  }

  function handleRestored(_result: RestoreRequestResult): void {
    statusError = false;
    statusMessage = t("backups.saved_pill");
    onstatus?.(t("backups.saved_pill"));
    void loadBackups();
  }

  async function cancelPendingRestore(): Promise<void> {
    if (cancelling) return;
    cancelling = true;
    statusMessage = "";
    statusError = false;
    try {
      const result = await dataSource.cancelRestore();
      if (!mounted) return;
      statusMessage = result.cancelled
        ? t("backups.cancel_done")
        : t("backups.cancel_not_pending");
      if (result.cancelled) {
        onstatus?.(t("backups.cancel_done"));
      }
      await loadBackups();
    } catch (cause) {
      if (!mounted) return;
      if (cause instanceof BootstrapError && cause.status === 401) {
        onauthrequired?.();
        return;
      }
      statusError = true;
      statusMessage =
        cause instanceof BootstrapError && cause.code
          ? restoreRefusalMessage(cause.code, cause.params)
          : t("backups.cancel_failed");
    } finally {
      if (mounted) {
        cancelling = false;
      }
    }
  }

  onMount(() => {
    mounted = true;
    void loadBackups();
    return () => {
      mounted = false;
      loadGen += 1;
    };
  });
</script>

<div class="backups" class:backups--compact={compact} data-testid="backups-section">
  <div class="backups__header">
    <h3 class="backups__title" tabindex="-1">{t("backups.section_title")}</h3>
    <button
      type="button"
      class="btn btn--outline backups__refresh"
      data-testid="backups-refresh-btn"
      disabled={loading || cancelling}
      aria-busy={loading}
      onclick={() => void loadBackups()}
    >
      {t("backups.refresh_btn")}
    </button>
  </div>
  <p class="backups__desc">{t("backups.section_desc")}</p>

  {#if listState?.pendingRestore}
    {@const pending = listState.pendingRestore}
    <div class="backups__pending" role="status" data-testid="pending-restore-banner">
      <div class="backups__pending-copy">
        <strong class="backups__pending-title">{t("backups.pending_title")}</strong>
        <p class="backups__pending-desc">{t("backups.pending_desc")}</p>
        <div class="backups__pending-meta">
          <span class="backups__mono" translate="no" title={pending.name}>{pending.name}</span>
          <span aria-hidden="true">·</span>
          <span>
            {t("backups.pending_requested_at")}
            <time
              datetime={new Date(pending.requestedAt * 1000).toISOString()}
              class="backups__mono"
            >{formatBackupTimestamp(pending.requestedAt)}</time>
          </span>
        </div>
      </div>
      <button
        type="button"
        class="btn btn--outline backups__cancel-btn"
        data-testid="cancel-restore-btn"
        disabled={cancelling || loading}
        aria-busy={cancelling}
        onclick={() => void cancelPendingRestore()}
      >
        {t("backups.cancel_restore_btn")}
      </button>
    </div>
  {/if}

  {#if statusMessage}
    <p
      class="backups__status"
      class:backups__status--error={statusError}
      role={statusError ? "alert" : "status"}
      data-testid="backups-status"
    >
      {statusMessage}
    </p>
  {/if}

  {#if listState?.lastRestore}
    {@const last = listState.lastRestore}
    <div
      class="backups__last"
      class:backups__last--ok={last.ok}
      class:backups__last--failed={!last.ok}
      data-testid="last-restore-result"
    >
      <div class="backups__last-top">
        <span class="backups__last-label">{t("backups.last_title")}</span>
        <strong
          class="backups__last-outcome"
          class:backups__last-outcome--ok={last.ok}
          class:backups__last-outcome--failed={!last.ok}
        >
          {last.ok ? t("backups.last_ok") : t("backups.last_failed")}
        </strong>
      </div>
      <div class="backups__last-meta">
        {#if last.name}
          <span class="backups__mono" translate="no" title={last.name}>{last.name}</span>
          <span aria-hidden="true">·</span>
        {/if}
        <span>
          {t("backups.last_finished_at")}
          <time
            datetime={new Date(last.finishedAt * 1000).toISOString()}
            class="backups__mono"
          >{formatBackupTimestamp(last.finishedAt)}</time>
        </span>
      </div>
      {#if last.ok && last.beforeRestore}
        <p class="backups__last-detail">
          {t("backups.last_before_restore", { name: last.beforeRestore })}
        </p>
      {:else if !last.ok}
        <p class="backups__last-detail backups__last-detail--failed">
          {restoreRefusalMessage(last.code)}
        </p>
      {/if}
    </div>
  {/if}

  {#if loadError}
    <div class="backups__error" role="alert" data-testid="backups-error">
      <p>{loadError}</p>
      <button
        type="button"
        class="btn btn--outline"
        onclick={() => void loadBackups()}
      >
        {t("backups.retry_btn")}
      </button>
    </div>
  {:else if !loaded && showLoading.current}
    <p class="backups__empty" role="status" data-testid="backups-loading">
      {t("backups.loading")}
    </p>
  {:else if listState && listState.backups.length === 0}
    <p class="backups__empty" data-testid="backups-empty">{t("backups.empty")}</p>
  {:else if listState}
    <ul class="backup-list" data-testid="backup-list">
      {#each listState.backups as entry (entry.name)}
        {@const isPending = listState.pendingRestore?.name === entry.name}
        <li class="backup-row" data-testid="backup-row">
          <div class="backup-row__info">
            <div class="backup-row__head">
              <strong class="backup-row__kind">{kindLabel(entry.kind)}</strong>
              {#if isPending}
                <span class="backup-badge backup-badge--info" data-testid="backup-pending-badge">
                  {t("backups.pending_badge")}
                </span>
              {/if}
              {#if !entry.restorable}
                <span class="backup-badge" data-testid="backup-unrestorable-badge">
                  {t("backups.not_restorable")}
                </span>
              {/if}
            </div>
            <div class="backup-row__meta">
              <time
                datetime={new Date(entry.createdAt * 1000).toISOString()}
                class="backups__mono"
              >{formatBackupTimestamp(entry.createdAt)}</time>
              <span aria-hidden="true">·</span>
              <span class="backups__mono num-unit">{formatBytes(entry.sizeBytes)}</span>
              {#if entry.schemaVersion !== null}
                <span aria-hidden="true">·</span>
                <span class="backups__mono">
                  {t("backups.schema_version", { version: entry.schemaVersion })}
                </span>
              {/if}
            </div>
            <span class="backup-row__name backups__mono" translate="no" title={entry.name}>
              {entry.name}
            </span>
          </div>
          <div class="backup-row__actions">
            <button
              type="button"
              class="btn btn--outline"
              data-testid="backup-restore-btn"
              disabled={!entry.restorable || cancelling}
              onclick={() => openPreview(entry)}
            >
              {t("backups.preview_restore_btn")}
            </button>
          </div>
        </li>
      {/each}
    </ul>
  {/if}
</div>

<RestorePreviewDialog
  bind:open={previewOpen}
  backup={selectedBackup}
  onrestored={handleRestored}
  {onauthrequired}
/>

<style>
  .backups {
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-width: 0;
  }

  .backups--compact {
    margin-top: var(--space-sm);
    padding-top: var(--space-sm);
    border-top: 1px solid var(--color-hairline);
  }

  .backups__header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xxs) var(--space-xs);
    min-width: 0;
  }

  .backups__title {
    margin: 0;
    font-size: var(--type-body-md-size);
    font-weight: var(--font-weight-strong);
    color: var(--color-ink);
  }

  .backups__desc {
    margin: 0;
    min-width: 0;
    max-width: 72ch;
    overflow-wrap: anywhere;
    color: var(--color-body);
    font-size: var(--type-body-sm-size);
    line-height: 1.6;
  }

  .backups__mono {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
  }

  .backups__pending {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xs);
    min-width: 0;
    padding: 12px 14px;
    background: var(--color-canvas-soft);
    border: 1px solid var(--color-info-border);
    border-radius: var(--radius-lg);
  }

  .backups__pending-copy {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    flex: 1 1 220px;
    min-width: 0;
  }

  .backups__pending-title {
    color: var(--color-info-text);
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-strong);
  }

  .backups__pending-desc {
    margin: 0;
    color: var(--color-body);
    font-size: var(--type-caption-size);
    line-height: 1.5;
  }

  .backups__pending-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--type-caption-size);
    color: var(--color-muted);
    overflow-wrap: anywhere;
  }

  .backups__status {
    margin: 0;
    font-size: var(--type-body-sm-size);
    color: var(--color-body);
    overflow-wrap: anywhere;
  }

  .backups__status--error {
    color: var(--color-warning-text);
  }

  .backups__last {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    min-width: 0;
    padding: 12px 14px;
    background: var(--color-canvas-soft);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
  }

  .backups__last--ok {
    border-color: var(--color-success-border);
  }

  .backups__last--failed {
    border-color: var(--color-warning-border);
  }

  .backups__last-top {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xxxs) var(--space-xs);
  }

  .backups__last-label {
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--type-caption-uppercase-weight);
    letter-spacing: var(--type-caption-uppercase-tracking);
    text-transform: var(--type-caption-uppercase-transform);
    color: var(--color-muted-soft);
  }

  .backups__last-outcome {
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-strong);
  }

  .backups__last-outcome--ok {
    color: var(--color-success-text);
  }

  .backups__last-outcome--failed {
    color: var(--color-warning-text);
  }

  .backups__last-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--type-caption-size);
    color: var(--color-muted);
    overflow-wrap: anywhere;
  }

  .backups__last-detail {
    margin: var(--space-xxxs) 0 0;
    font-size: var(--type-caption-size);
    color: var(--color-body);
    line-height: 1.5;
    overflow-wrap: anywhere;
  }

  .backups__last-detail--failed {
    color: var(--color-warning-text);
  }

  .backups__error {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xs);
    padding: 12px 14px;
    background: var(--color-canvas-soft);
    border: 1px solid var(--color-warning-border);
    border-radius: var(--radius-lg);
    color: var(--color-warning-text);
    font-size: var(--type-body-sm-size);
  }

  .backups__error p {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .backups__empty {
    margin: 0;
    color: var(--color-muted);
    font-size: var(--type-body-sm-size);
    line-height: 1.5;
  }

  .backup-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--space-xxs);
  }

  .backup-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xxs) var(--space-xs);
    min-width: 0;
    padding: 10px 14px;
    background: var(--color-canvas-soft);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
  }

  .backup-row__info {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    flex: 1 1 200px;
    min-width: 0;
  }

  .backup-row__head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xxs);
  }

  .backup-row__kind {
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-strong);
    color: var(--color-ink);
  }

  .backup-badge {
    display: inline-flex;
    align-items: center;
    padding: 2px 8px;
    border-radius: var(--radius-full);
    border: 1px solid var(--color-hairline-strong);
    background: var(--color-canvas);
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    font-weight: var(--font-weight-strong);
    white-space: nowrap;
  }

  .backup-badge--info {
    border-color: var(--color-info-border);
    color: var(--color-info-text);
  }

  .backup-row__meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--type-caption-size);
    color: var(--color-body);
  }

  .backup-row__name {
    font-size: var(--type-caption-size);
    color: var(--color-muted-soft);
    overflow-wrap: anywhere;
  }

  .backup-row__actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-xxs);
    flex: none;
  }

  @media (max-width: 720px) {
    .backups__refresh,
    .backups__cancel-btn,
    .backup-row__actions :global(.btn) {
      min-height: 44px;
    }

    .backups__cancel-btn,
    .backup-row__actions {
      width: 100%;
    }

    .backup-row__actions :global(.btn) {
      width: 100%;
    }
  }

  @media (pointer: coarse) {
    .backups__refresh,
    .backups__cancel-btn,
    .backup-row__actions :global(.btn) {
      min-height: 44px;
    }
  }
</style>
