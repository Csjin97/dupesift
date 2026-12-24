<script lang="ts">
  import ModalDialog from "./ModalDialog.svelte";
  import DeleteModeSelect from "./DeleteModeSelect.svelte";
  import { fileName, formatBytes, shortParentDir } from "#lib/model/format.ts";
  import { deleteModeConfirmLabel, type DeleteMode, type DeletionAssessment } from "#lib/model/safe-delete.ts";
  import { t } from "#lib/i18n/index.ts";

  let {
    open = $bindable(false),
    assessment,
    recommendation = null,
    mode = $bindable(),
    busy = false,
    error = null,
    onconfirm,
    onnavigategroup,
  }: {
    open?: boolean;
    assessment: DeletionAssessment;
    recommendation?: { fileId: number; text: string } | null;
    mode: DeleteMode;
    busy?: boolean;
    error?: string | null;
    onconfirm: () => void;
    onnavigategroup?: (groupId: number) => void;
  } = $props();

  const uid = $props.id();
  const titleId = `${uid}-title`;
  const descId = `${uid}-desc`;

  let acknowledged = $state(false);

  $effect.pre(() => {
    // Acknowledgement applies only to the currently selected operation.
    mode;
    if (open) acknowledged = false;
  });

  const errors = $derived(assessment.issues.filter((i) => i.level === "error"));
  const hints = $derived(assessment.issues.filter((i) => i.level === "hint"));
  const warnings = $derived(
    assessment.issues.filter((i) => i.level === "warning"),
  );
  const confirmLabel = $derived(deleteModeConfirmLabel(mode));
  const confirmDisabled = $derived(
    busy ||
      !assessment.canProceed ||
      (assessment.requiresExtraConfirm && !acknowledged),
  );
  const dialogPaths = $derived(
    assessment.plan
      ? [...assessment.plan.toDelete, ...assessment.plan.kept].map((f) => f.path)
      : [],
  );
</script>

<ModalDialog bind:open {busy} {titleId} {descId}>
      <h2 id={titleId} class="dlg__title">{t("delete_dialog.confirm_title", { label: confirmLabel })}</h2>
      <p id={descId} class="dlg__desc">
        {t("delete_dialog.desc_proceed", { toDelete: assessment.plan?.toDelete.length ?? 0, kept: assessment.plan?.kept.length ?? 0 })}
      </p>

      <DeleteModeSelect bind:mode {busy} testId="delete-mode" />

      {#if assessment.plan}
        <div class="dlg__reclaim">
          {t("delete_dialog.reclaim_available")} <span class="num-unit">{formatBytes(assessment.plan.reclaimedBytes)}</span>
        </div>
        <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
        <ul class="dlg__list" tabindex="0" aria-label={t("delete_dialog.list_aria")}>
          {#each assessment.plan.toDelete as f (f.fileId)}
            <li class="dlg__row dlg__row--del">
              <div class="dlg__file-info">
                <span class="dlg__badge dlg__badge--del">{t("delete_dialog.badge_delete")}</span>
                <span class="dlg__file-name" translate="no" title={f.path}>{fileName(f.path)}</span>
                <span class="dlg__file-path" translate="no" title={f.path}>{shortParentDir(f.path, dialogPaths)}</span>
              </div>
              <span class="dlg__size num-unit">{formatBytes(f.sizeBytes)}</span>
            </li>
          {/each}
          {#each assessment.plan.kept as f (f.fileId)}
            <li class="dlg__row dlg__row--keep">
              <div class="dlg__file-info">
                <span class="dlg__badge dlg__badge--keep">{t("delete_dialog.badge_keep")}</span>
                <span class="dlg__file-name" translate="no" title={f.path}>{fileName(f.path)}</span>
                <span class="dlg__file-path" translate="no" title={f.path}>{shortParentDir(f.path, dialogPaths)}</span>
                {#if recommendation?.fileId === f.fileId}
                  <span class="dlg__reason">{recommendation.text}</span>
                {/if}
              </div>
              <span class="dlg__size num-unit">{formatBytes(f.sizeBytes)}</span>
            </li>
          {/each}
        </ul>
      {/if}

      {#each errors as issue (issue.code)}
        <p class="dlg__issue dlg__issue--error">{issue.message}</p>
      {/each}
      {#each hints as issue (issue.code)}
        <p class="dlg__issue dlg__issue--hint">{issue.message}</p>
      {/each}
      {#each warnings as issue (issue.code + (issue.conflictGroupId ? `-${issue.conflictGroupId}` : ""))}
        <div class="dlg__issue-container">
          <p class="dlg__issue {issue.code === 'PERMANENT' ? 'dlg__issue--error' : 'dlg__issue--warn'}">⚠ {issue.message}</p>
          {#if issue.conflictGroupId && onnavigategroup}
            <button
              type="button"
              class="btn btn--ghost dlg__goto-btn"
              onclick={() => {
                open = false;
                onnavigategroup(issue.conflictGroupId!);
              }}
            >
              {t("delete_dialog.goto_group", { groupId: issue.conflictGroupId })}
            </button>
          {/if}
        </div>
      {/each}

      {#if assessment.requiresExtraConfirm && assessment.canProceed}
        <label class="dlg__ack">
          <input type="checkbox" bind:checked={acknowledged} />
          {t("bulk_dialog.ack_danger")}
        </label>
      {/if}

      {#if error}
        <p class="dlg__issue dlg__issue--error" role="alert" data-testid="delete-error">{error}</p>
      {/if}

      <div class="dlg__actions">
        <button type="button" class="btn btn--outline" data-initial-focus disabled={busy} onclick={() => { if (!busy) open = false; }}>{t("common.cancel")}</button>
        <button
          type="button"
          class="btn {mode === 'permanent' ? 'btn--danger' : 'btn--primary'}"
          disabled={confirmDisabled}
          aria-busy={busy}
          onclick={onconfirm}
        >
          {confirmLabel}
        </button>
      </div>
</ModalDialog>

<style>
  .dlg__reason {
    flex-basis: 100%;
    overflow-wrap: anywhere;
    color: var(--color-body);
    font-size: var(--type-body-sm-size);
  }
  .dlg__reclaim span {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
  }
  .dlg__issue-container {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    flex-wrap: wrap;
    flex-shrink: 0;
    gap: var(--space-xxs) var(--space-xs);
  }
  .dlg__issue-container .dlg__issue {
    flex: 1 1 min(200px, 100%);
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .dlg__goto-btn {
    flex-shrink: 0;
    white-space: nowrap;
    padding: var(--space-xxxs) var(--space-xxs);
  }
</style>
