<script lang="ts">
  import ModalDialog from "./ModalDialog.svelte";
  import { dataSource } from "#lib/app-data.ts";
  import { BootstrapError } from "#lib/ipc/bootstrap.ts";
  import { restoreRefusalMessage } from "#lib/data/rpc-datasource.ts";
  import { t } from "#lib/i18n/index.ts";
  import { formatBytes, formatDate, formatNumber } from "#lib/model/format.ts";
  import type {
    BackupEntry,
    BackupKind,
    RestorePreview,
    RestoreRequestResult,
  } from "#lib/model/types.ts";

  let {
    open = $bindable(false),
    backup,
    onrestored,
    onauthrequired,
  }: {
    open?: boolean;
    backup: BackupEntry | null;
    onrestored: (result: RestoreRequestResult) => void;
    onauthrequired?: () => void;
  } = $props();

  const uid = $props.id();
  const titleId = `${uid}-title`;
  const descId = `${uid}-desc`;

  let loading = $state(false);
  let applying = $state(false);
  let preview = $state<RestorePreview | null>(null);
  let applied = $state<RestoreRequestResult | null>(null);
  let acceptLostUndo = $state(false);
  let errorText = $state("");
  let requestSeq = 0;

  const busy = $derived(loading || applying);
  const canApply = $derived(
    !busy &&
      preview !== null &&
      applied === null &&
      preview.refusal === null &&
      (preview.undoableDeletes === 0 || acceptLostUndo),
  );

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

  async function loadPreview(target: BackupEntry, seq: number): Promise<void> {
    loading = true;
    errorText = "";
    preview = null;
    applied = null;
    acceptLostUndo = false;
    try {
      const result = await dataSource.previewRestore(target.name);
      if (!open || seq !== requestSeq) return;
      preview = result;
    } catch (cause) {
      if (!open || seq !== requestSeq) return;
      if (cause instanceof BootstrapError && cause.status === 401) {
        open = false;
        onauthrequired?.();
        return;
      }
      if (cause instanceof BootstrapError && cause.code) {
        errorText = restoreRefusalMessage(cause.code, cause.params);
      } else {
        errorText = t("backups.request_failed");
      }
    } finally {
      if (seq === requestSeq) {
        loading = false;
      }
    }
  }

  $effect.pre(() => {
    const target = backup;
    if (open && target) {
      const seq = ++requestSeq;
      void loadPreview(target, seq);
    } else {
      requestSeq += 1;
      loading = false;
      applying = false;
      preview = null;
      applied = null;
      acceptLostUndo = false;
      errorText = "";
    }
  });

  async function applyRestore(): Promise<void> {
    const target = backup;
    if (!target || !canApply || !preview) return;
    const seq = ++requestSeq;
    applying = true;
    errorText = "";
    try {
      const result = await dataSource.requestRestore(
        target.name,
        preview.undoableDeletes > 0 ? acceptLostUndo : false,
      );
      if (!open || seq !== requestSeq) return;
      applied = result;
      onrestored(result);
    } catch (cause) {
      if (!open || seq !== requestSeq) return;
      if (cause instanceof BootstrapError && cause.status === 401) {
        open = false;
        onauthrequired?.();
        return;
      }
      if (cause instanceof BootstrapError && cause.code) {
        errorText = restoreRefusalMessage(cause.code, cause.params);
      } else {
        errorText = t("backups.request_failed");
      }
    } finally {
      if (seq === requestSeq) {
        applying = false;
      }
    }
  }
</script>

<ModalDialog
  bind:open
  {busy}
  {titleId}
  {descId}
  class="restore-dialog"
  testId="restore-preview-dialog"
>
  <h2 id={titleId} class="dlg__title">{t("backups.preview_title")}</h2>
  <p id={descId} class="dlg__desc">{t("backups.preview_desc")}</p>

  {#if backup}
    <div class="restore-meta">
      <div class="restore-meta__top">
        <strong class="restore-meta__kind">{kindLabel(backup.kind)}</strong>
        <span class="restore-meta__stats">
          <time
            datetime={new Date(backup.createdAt * 1000).toISOString()}
            class="restore-mono"
          >{formatBackupTimestamp(backup.createdAt)}</time>
          <span aria-hidden="true">·</span>
          <span class="restore-mono num-unit">{formatBytes(backup.sizeBytes)}</span>
        </span>
      </div>
      <span class="restore-meta__name restore-mono" translate="no" title={backup.name}>
        {backup.name}
      </span>
    </div>
  {/if}

  {#if loading}
    <p class="restore-status" role="status" data-testid="restore-preview-loading">
      {t("backups.preview_loading")}
    </p>
  {:else if applied}
    <div class="restore-notice" role="status" data-testid="restore-restart-notice">
      <strong class="restore-notice__title">{t("backups.preview_restart_title")}</strong>
      <p class="restore-notice__body">
        {t("backups.preview_restart_notice", { name: applied.name })}
      </p>
      <p class="restore-notice__hint">{t("backups.preview_restart_reversible")}</p>
    </div>
    <div class="dlg__actions">
      <button
        type="button"
        class="btn btn--emphasis"
        data-initial-focus
        data-testid="restore-restart-close-btn"
        onclick={() => (open = false)}
      >
        {t("common.close")}
      </button>
    </div>
  {:else}
    {#if preview}
      {#if preview.refusal}
        <p class="restore-alert" role="alert" data-testid="restore-preview-refusal">
          {restoreRefusalMessage(preview.refusal.code, preview.refusal.params)}
        </p>
      {/if}

      <div class="restore-table-wrap" data-testid="restore-preview-counts">
        <table class="restore-table">
          <thead>
            <tr>
              <th scope="col">{t("backups.preview_col_metric")}</th>
              <th scope="col" class="restore-table__num">{t("backups.preview_col_backup")}</th>
              <th scope="col" class="restore-table__num">{t("backups.preview_col_current")}</th>
            </tr>
          </thead>
          <tbody>
            <tr>
              <th scope="row">{t("backups.preview_metric_files")}</th>
              <td class="restore-table__num restore-mono" data-testid="preview-backup-files">
                {formatNumber(preview.backup.files)}
              </td>
              <td class="restore-table__num restore-mono" data-testid="preview-current-files">
                {preview.current ? formatNumber(preview.current.files) : "—"}
              </td>
            </tr>
            <tr>
              <th scope="row">{t("backups.preview_metric_decisions")}</th>
              <td class="restore-table__num restore-mono" data-testid="preview-backup-decisions">
                {formatNumber(preview.backup.decisions)}
              </td>
              <td class="restore-table__num restore-mono" data-testid="preview-current-decisions">
                {preview.current ? formatNumber(preview.current.decisions) : "—"}
              </td>
            </tr>
            <tr>
              <th scope="row">{t("backups.preview_metric_folders")}</th>
              <td class="restore-table__num restore-mono" data-testid="preview-backup-folders">
                {formatNumber(preview.backup.folders.length)}
              </td>
              <td class="restore-table__num restore-mono" data-testid="preview-current-folders">
                {preview.current ? formatNumber(preview.current.folders.length) : "—"}
              </td>
            </tr>
            <tr>
              <th scope="row">{t("backups.preview_metric_schema")}</th>
              <td class="restore-table__num restore-mono">
                {t("backups.schema_version", { version: preview.backup.schemaVersion })}
              </td>
              <td class="restore-table__num restore-mono">
                {preview.current
                  ? t("backups.schema_version", { version: preview.current.schemaVersion })
                  : "—"}
              </td>
            </tr>
          </tbody>
        </table>
        {#if preview.current === null}
          <p class="restore-current-note" data-testid="preview-current-unreadable">
            {t("backups.preview_current_unreadable")}
          </p>
        {/if}
      </div>

      <div class="restore-folders" data-testid="restore-folders-diff">
        {#if preview.foldersAdded.length > 0}
          <div class="restore-folders__group" data-testid="restore-folders-added">
            <span class="restore-folders__label">{t("backups.preview_folders_added")}</span>
            <ul class="restore-folders__list">
              {#each preview.foldersAdded as folder (folder)}
                <li class="restore-mono" translate="no" title={folder}>+ {folder}</li>
              {/each}
            </ul>
          </div>
        {/if}
        {#if preview.foldersRemoved.length > 0}
          <div class="restore-folders__group" data-testid="restore-folders-removed">
            <span class="restore-folders__label">{t("backups.preview_folders_removed")}</span>
            <ul class="restore-folders__list">
              {#each preview.foldersRemoved as folder (folder)}
                <li class="restore-mono" translate="no" title={folder}>− {folder}</li>
              {/each}
            </ul>
          </div>
        {/if}
        {#if preview.foldersAdded.length === 0 && preview.foldersRemoved.length === 0}
          <p class="restore-folders__empty">{t("backups.preview_folders_unchanged")}</p>
        {/if}
      </div>

      {#if preview.needsUpdate}
        <p class="restore-info" role="status" data-testid="restore-needs-update">
          {t("backups.preview_needs_update")}
        </p>
      {/if}

      {#if preview.undoableDeletes > 0 && preview.refusal === null}
        <div class="restore-undoable" data-testid="restore-undoable-box">
          <label class="restore-ack">
            <input
              type="checkbox"
              bind:checked={acceptLostUndo}
              disabled={applying}
              data-testid="restore-accept-lost-undo"
            />
            <span>
              {t("backups.preview_undoable_ack", {
                count: formatNumber(preview.undoableDeletes),
              })}
            </span>
          </label>
        </div>
      {/if}
    {/if}

    {#if errorText}
      <p class="restore-alert" role="alert" data-testid="restore-preview-error">
        {errorText}
      </p>
    {/if}

    <div class="dlg__actions">
      <button
        type="button"
        class="btn btn--outline"
        data-initial-focus
        disabled={applying}
        onclick={() => {
          if (!applying) open = false;
        }}
      >
        {t("common.cancel")}
      </button>
      <button
        type="button"
        class="btn {preview && preview.undoableDeletes > 0 ? 'btn--danger' : 'btn--emphasis'}"
        data-testid="restore-apply-btn"
        disabled={!canApply}
        aria-busy={applying}
        onclick={() => void applyRestore()}
      >
        {t("backups.preview_apply_btn")}
      </button>
    </div>
  {/if}
</ModalDialog>

<style>
  :global(.restore-dialog) {
    width: min(620px, calc(100% - var(--space-lg) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
  }

  .restore-meta {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    min-width: 0;
    padding: var(--space-xxs) var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
  }

  .restore-meta__top {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xxxs) var(--space-xs);
  }

  .restore-meta__kind {
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-strong);
    color: var(--color-ink);
  }

  .restore-meta__stats {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--type-caption-size);
    color: var(--color-muted);
  }

  .restore-meta__name {
    font-size: var(--type-caption-size);
    color: var(--color-muted-soft);
    overflow-wrap: anywhere;
  }

  .restore-mono {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
  }

  .restore-status {
    margin: 0;
    color: var(--color-body);
    font-size: var(--type-body-sm-size);
  }

  .restore-table-wrap {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    min-width: 0;
    padding: var(--space-xxs) var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
  }

  .restore-table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--type-body-sm-size);
  }

  .restore-table th,
  .restore-table td {
    padding: 6px 4px;
    text-align: left;
    border-bottom: 1px solid var(--color-hairline);
  }

  .restore-table tbody tr:last-child th,
  .restore-table tbody tr:last-child td {
    border-bottom: none;
  }

  .restore-table thead th {
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--type-caption-uppercase-weight);
    letter-spacing: var(--type-caption-uppercase-tracking);
    text-transform: var(--type-caption-uppercase-transform);
    color: var(--color-muted-soft);
  }

  .restore-table tbody th {
    font-weight: var(--font-weight-body);
    color: var(--color-body);
  }

  .restore-table tbody td {
    color: var(--color-ink);
  }

  .restore-table__num {
    text-align: right;
    white-space: nowrap;
  }

  .restore-current-note {
    margin: var(--space-xxxs) 0 0;
    font-size: var(--type-caption-size);
    color: var(--color-muted-soft);
  }

  .restore-folders {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxs);
    min-width: 0;
  }

  .restore-folders__group {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    min-width: 0;
    padding: var(--space-xxs) var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
  }

  .restore-folders__label {
    font-size: var(--type-caption-size);
    font-weight: var(--font-weight-strong);
    color: var(--color-muted);
  }

  .restore-folders__list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
  }

  .restore-folders__list li {
    font-size: var(--type-caption-size);
    color: var(--color-ink);
    overflow-wrap: anywhere;
  }

  .restore-folders__empty {
    margin: 0;
    font-size: var(--type-caption-size);
    color: var(--color-muted-soft);
  }

  .restore-info {
    margin: 0;
    padding: var(--space-xxs) var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-info-border);
    border-radius: var(--radius-lg);
    color: var(--color-info-text);
    font-size: var(--type-body-sm-size);
    line-height: var(--type-body-sm-line);
    overflow-wrap: anywhere;
  }

  .restore-undoable {
    padding: var(--space-xxs) var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-warning-border);
    border-radius: var(--radius-lg);
  }

  .restore-ack {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    color: var(--color-ink);
    font-size: var(--type-body-sm-size);
    line-height: var(--type-body-sm-line);
    font-variant-numeric: tabular-nums;
    cursor: pointer;
  }

  .restore-ack input {
    width: 18px;
    height: 18px;
    flex: none;
    margin: 2px 0 0;
    accent-color: var(--color-warning-icon);
  }

  .restore-ack span {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .restore-alert {
    margin: 0;
    padding: var(--space-xxs) var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-warning-border);
    border-radius: var(--radius-lg);
    color: var(--color-warning-text);
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-strong);
    line-height: var(--type-body-sm-line);
    overflow-wrap: anywhere;
  }

  .restore-notice {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    padding: var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-info-border);
    border-radius: var(--radius-lg);
  }

  .restore-notice__title {
    color: var(--color-ink);
    font-size: var(--type-body-md-size);
    font-weight: var(--font-weight-strong);
  }

  .restore-notice__body {
    margin: 0;
    color: var(--color-body);
    font-size: var(--type-body-sm-size);
    line-height: var(--type-body-sm-line);
    overflow-wrap: anywhere;
  }

  .restore-notice__hint {
    margin: 0;
    color: var(--color-muted-soft);
    font-size: var(--type-caption-size);
    line-height: var(--type-caption-line);
  }

  @media (max-width: 720px) {
    :global(.restore-dialog) {
      width: min(620px, calc(100% - var(--space-sm) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
    }

    :global(.restore-dialog) .dlg__actions :global(.btn) {
      min-height: 44px;
    }
  }

  @media (pointer: coarse) {
    :global(.restore-dialog) .dlg__actions :global(.btn) {
      min-height: 44px;
    }
  }
</style>
