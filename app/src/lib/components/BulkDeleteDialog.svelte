<script lang="ts">
  import ModalDialog from "./ModalDialog.svelte";
  import DeleteModeSelect from "./DeleteModeSelect.svelte";
  import { BEST_COPY_MODE_OPTIONS, type BestCopyMode } from "#lib/data/settings.ts";
  import { fileName, formatBytes, formatNumber, shortParentDir } from "#lib/model/format.ts";
  import type { CrossGroupConflict, FileEntry } from "#lib/model/types.ts";
  import { deleteModeConfirmLabel, needsModeAcknowledgement, type BulkDeletionPlan, type DeleteMode } from "#lib/model/safe-delete.ts";
  import { t } from "#lib/i18n/index.ts";

  const PREVIEW_PAGE_SIZE = 50;

  let {
    open = $bindable(false),
    plan,
    mode = $bindable(),
    policy,
    defaultPolicy,
    recomputing = false,
    busy = false,
    conflicts = [],
    notice = "",
    progress = null,
    onpolicychange,
    onconfirm,
  }: {
    open?: boolean;
    plan: BulkDeletionPlan;
    mode: DeleteMode;
    policy?: BestCopyMode;
    defaultPolicy?: BestCopyMode;
    recomputing?: boolean;
    busy?: boolean;
    conflicts?: CrossGroupConflict[];
    notice?: string;
    /** Groups finished out of the groups sent while a confirmed delete runs. */
    progress?: { done: number; total: number } | null;
    onpolicychange?: (nextPolicy: BestCopyMode) => void;
    onconfirm: (excludedClusterIds?: ReadonlySet<number>) => void;
  } = $props();

  const uid = $props.id();
  const titleId = `${uid}-title`;
  const descId = `${uid}-desc`;
  const policySelectId = `${uid}-policy`;

  let acknowledged = $state(false);
  let showDetails = $state(false);
  let previewOffset = $state(0);
  let excludeConflicts = $state(false);
  let manualExcludedIds = $state.raw<ReadonlySet<number>>(new Set());
  let wasOpen = false;

  $effect.pre(() => {
    // Acknowledgement applies only to the currently selected operation and plan snapshot.
    mode;
    plan;
    if (open) {
      acknowledged = false;
      if (!wasOpen) {
        previewOffset = 0;
        excludeConflicts = false;
        manualExcludedIds = new Set();
      }
      // Permanent deletion cannot be undone, so its file list starts open.
      showDetails = mode === "permanent";
    }
    wasOpen = open;
  });

  function toggleManualExclude(clusterId: number): void {
    const next = new Set(manualExcludedIds);
    if (next.has(clusterId)) next.delete(clusterId);
    else next.add(clusterId);
    manualExcludedIds = next;
    acknowledged = false;
  }

  function restoreAllManualExcluded(): void {
    if (manualExcludedIds.size > 0) {
      manualExcludedIds = new Set();
      acknowledged = false;
    }
  }

  const defaultPolicyLabel = $derived.by(() => {
    if (!defaultPolicy) return "";
    const opt = BEST_COPY_MODE_OPTIONS.find((o) => o.value === defaultPolicy);
    return opt ? t(opt.labelKey) : defaultPolicy;
  });

  const confirmLabel = $derived(deleteModeConfirmLabel(mode));
  const allDeleteFileIds = $derived(new Set(plan.toDelete.map((item) => item.fileId)));
  const allDeleteConflicts = $derived(
    conflicts.filter((conflict) => allDeleteFileIds.has(conflict.fileId)),
  );
  const conflictFileIds = $derived(new Set(allDeleteConflicts.map((c) => c.fileId)));
  const conflictingClusterIds = $derived.by(() => {
    const ids = new Set<number>();
    if (conflictFileIds.size === 0) return ids;
    for (const entry of plan.perCluster) {
      for (const fid of entry.selected) {
        if (conflictFileIds.has(fid)) {
          ids.add(entry.cluster.clusterId);
          break;
        }
      }
    }
    return ids;
  });

  const planClusterIdSet = $derived(new Set(plan.perCluster.map((entry) => entry.cluster.clusterId)));
  const activeManualExcludedIds = $derived.by(() => {
    if (manualExcludedIds.size === 0) return new Set<number>();
    const ids = new Set<number>();
    for (const id of manualExcludedIds) {
      if (planClusterIdSet.has(id)) ids.add(id);
    }
    return ids;
  });

  const allExcludedClusterIds = $derived.by(() => {
    const ids = new Set<number>(activeManualExcludedIds);
    if (excludeConflicts) {
      for (const id of conflictingClusterIds) ids.add(id);
    }
    return ids;
  });

  const previewClusters = $derived(
    excludeConflicts && conflictingClusterIds.size > 0
      ? plan.perCluster.filter((entry) => !conflictingClusterIds.has(entry.cluster.clusterId))
      : plan.perCluster,
  );

  const effectivePerCluster = $derived(
    allExcludedClusterIds.size > 0
      ? plan.perCluster.filter((entry) => !allExcludedClusterIds.has(entry.cluster.clusterId))
      : plan.perCluster,
  );

  const effectiveCounts = $derived.by(() => {
    if (allExcludedClusterIds.size === 0) {
      return {
        toDeleteCount: plan.toDelete.length,
        keptCount: plan.kept.length,
        reclaimedBytes: plan.reclaimedBytes,
      };
    }
    const delById = new Map<number, FileEntry>();
    const keptById = new Map<number, FileEntry>();
    const planDelLookup = new Map(plan.toDelete.map((f) => [f.fileId, f]));
    for (const entry of effectivePerCluster) {
      const members = entry.cluster.members;
      if (Array.isArray(members)) {
        for (const m of members) {
          if (entry.selected.has(m.fileId)) {
            if (!delById.has(m.fileId)) delById.set(m.fileId, m);
          } else if (!keptById.has(m.fileId)) {
            keptById.set(m.fileId, m);
          }
        }
      } else {
        for (const fid of entry.selected) {
          const hit = planDelLookup.get(fid);
          if (hit && !delById.has(fid)) delById.set(fid, hit);
        }
      }
    }
    let reclaimedBytes = 0;
    for (const f of delById.values()) reclaimedBytes += f.sizeBytes;
    return {
      toDeleteCount: delById.size,
      keptCount: keptById.size,
      reclaimedBytes,
    };
  });

  const canProceed = $derived(effectivePerCluster.length > 0);
  const effectiveDeleteFileIds = $derived.by(() => {
    if (allExcludedClusterIds.size === 0) return allDeleteFileIds;
    const ids = new Set<number>();
    for (const entry of effectivePerCluster) {
      for (const fid of entry.selected) ids.add(fid);
    }
    return ids;
  });
  const deleteConflicts = $derived(
    excludeConflicts && conflictingClusterIds.size > 0
      ? []
      : allDeleteConflicts.filter((conflict) => effectiveDeleteFileIds.has(conflict.fileId)),
  );
  const requiresAck = $derived(
    canProceed && (needsModeAcknowledgement(mode) || deleteConflicts.length > 0),
  );
  const confirmDisabled = $derived(
    busy || recomputing || !canProceed || (requiresAck && !acknowledged),
  );

  $effect.pre(() => {
    const count = previewClusters.length;
    if (count === 0) {
      previewOffset = 0;
    } else if (previewOffset >= count) {
      previewOffset = Math.floor((count - 1) / PREVIEW_PAGE_SIZE) * PREVIEW_PAGE_SIZE;
    }
  });

  const pageEntries = $derived.by(() => {
    if (!showDetails) return [];
    const slice = previewClusters.slice(previewOffset, previewOffset + PREVIEW_PAGE_SIZE);
    const delLookup = new Map<number, FileEntry>();
    for (const f of plan.toDelete) delLookup.set(f.fileId, f);
    return slice.map((entry) => {
      const members = Array.isArray(entry.cluster.members) ? entry.cluster.members : null;
      const toDelete = members
        ? members.filter((m) => entry.selected.has(m.fileId))
        : [...entry.selected].map((fid) => delLookup.get(fid)).filter((f): f is FileEntry => Boolean(f));
      const kept = members
        ? members.filter((m) => !entry.selected.has(m.fileId))
        : plan.kept;
      const peerPaths = [...kept, ...toDelete].map((f) => f.path);
      return {
        clusterId: entry.cluster.clusterId,
        excluded: activeManualExcludedIds.has(entry.cluster.clusterId),
        toDelete,
        kept,
        peerPaths,
      };
    });
  });
</script>

<ModalDialog bind:open {busy} {titleId} {descId}>
      <h2 id={titleId} class="dlg__title">{t("bulk_dialog.title_confirm", { label: confirmLabel })}</h2>
      <p id={descId} class="dlg__desc">
        {#if canProceed}
          {t("bulk_dialog.desc_proceed", { toDelete: formatNumber(effectiveCounts.toDeleteCount), kept: formatNumber(effectiveCounts.keptCount) })}
        {:else}
          {t("bulk_dialog.desc_empty")}
        {/if}
      </p>

      <div class="dlg__controls-row">
        <DeleteModeSelect bind:mode {busy} testId="bulk-delete-mode" />
        {#if policy && onpolicychange}
          <label class="dlg__field" for={policySelectId}>
            <span>{t("bulk_dialog.policy_label")}</span>
            <select
              id={policySelectId}
              class="input"
              data-testid="bulk-policy-select"
              value={policy}
              disabled={busy || recomputing}
              onchange={(e) => onpolicychange(e.currentTarget.value as BestCopyMode)}
            >
              {#each BEST_COPY_MODE_OPTIONS as opt (opt.value)}
                <option value={opt.value}>{t(opt.labelKey)}</option>
              {/each}
            </select>
          </label>
        {/if}
      </div>

      {#if policy && defaultPolicy && policy !== defaultPolicy}
        <p class="dlg__policy-hint" data-testid="bulk-policy-custom-hint">
          {t("bulk_dialog.policy_custom_hint", { defaultLabel: defaultPolicyLabel })}
        </p>
      {/if}

      {#if recomputing}
        <p class="dlg__progress" role="status" aria-live="polite">
          {t("bulk_dialog.policy_recomputing")}
        </p>
      {/if}

      {#if previewClusters.length > 0}
        <div class="dlg__reclaim">
          <span>{t("bulk_dialog.reclaim_only")} <strong class="dlg__reclaim-val num-unit">{formatBytes(effectiveCounts.reclaimedBytes)}</strong></span>
          <div class="dlg__reclaim-actions">
            {#if activeManualExcludedIds.size > 0}
              <span class="dlg__manual-note" data-testid="bulk-manual-excluded-note">
                {t("bulk_dialog.queue_manual_excluded_note", { count: formatNumber(activeManualExcludedIds.size) })}
              </span>
              <button
                type="button"
                class="btn btn--ghost dlg__toggle-btn"
                disabled={busy}
                onclick={restoreAllManualExcluded}
              >
                {t("bulk_dialog.queue_restore_all")}
              </button>
            {/if}
            <button
              type="button"
              class="btn btn--ghost dlg__toggle-btn"
              onclick={() => (showDetails = !showDetails)}
            >
              {showDetails ? t("bulk_dialog.toggle_details_collapse") : t("bulk_dialog.toggle_details_expand")}
            </button>
          </div>
        </div>
        {#if showDetails}
          {#if previewClusters.length > PREVIEW_PAGE_SIZE}
            <div class="dlg__preview-pager" data-testid="bulk-preview-pager">
              <button
                type="button"
                class="btn btn--outline dlg__pager-btn"
                disabled={previewOffset === 0}
                onclick={() => (previewOffset = Math.max(0, previewOffset - PREVIEW_PAGE_SIZE))}
              >{t("bulk_dialog.preview_previous")}</button>
              <span class="dlg__pager-range" aria-live="polite">
                {t("bulk_dialog.preview_page_range", {
                  first: formatNumber(previewOffset + 1),
                  last: formatNumber(previewOffset + pageEntries.length),
                  total: formatNumber(previewClusters.length),
                })}
              </span>
              <button
                type="button"
                class="btn btn--outline dlg__pager-btn"
                disabled={previewOffset + pageEntries.length >= previewClusters.length}
                onclick={() => (previewOffset += PREVIEW_PAGE_SIZE)}
              >{t("bulk_dialog.preview_next")}</button>
            </div>
          {/if}
          <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
          <div class="dlg__bulk-preview" role="region" aria-label={t("bulk_dialog.toggle_details_expand")} tabindex="0">
            <ul class="dlg__bulk-groups">
              {#each pageEntries as group (group.clusterId)}
                <li class="dlg__bulk-group" class:dlg__bulk-group--excluded={group.excluded}>
                  <div class="dlg__bulk-group-head">
                    <span>
                      {t("bulk_dialog.preview_group_heading", { groupId: group.clusterId })}
                      {#if group.excluded}
                        <span class="dlg__bulk-excluded-tag">{t("bulk_dialog.queue_excluded_badge")}</span>
                      {/if}
                    </span>
                    {#if previewClusters.length > 1}
                      <button
                        type="button"
                        class="btn btn--ghost dlg__group-toggle"
                        aria-pressed={group.excluded}
                        disabled={busy}
                        data-testid={`bulk-toggle-cluster-${group.clusterId}`}
                        onclick={() => toggleManualExclude(group.clusterId)}
                      >
                        {group.excluded ? t("bulk_dialog.queue_include_btn") : t("bulk_dialog.queue_exclude_btn")}
                      </button>
                    {/if}
                  </div>
                  <div class="dlg__bulk-group-rows">
                    {#each group.kept as f, idx (`keep-${group.clusterId}-${f.fileId}-${idx}`)}
                      <div class="dlg__bulk-item" title={f.path}>
                        <span class="dlg__bulk-pill dlg__bulk-pill--keep">{t("delete_dialog.badge_keep")}</span>
                        <span class="dlg__bulk-name" translate="no" title={f.path}>{fileName(f.path)}</span>
                        <span class="dlg__bulk-path" translate="no" title={f.path}>{shortParentDir(f.path, group.peerPaths)}</span>
                      </div>
                    {/each}
                    {#each group.toDelete as f, idx (`del-${group.clusterId}-${f.fileId}-${idx}`)}
                      <div class="dlg__bulk-item" title={f.path}>
                        <span class="dlg__bulk-pill dlg__bulk-pill--del">{t("delete_dialog.badge_delete")}</span>
                        <span class="dlg__bulk-name" translate="no" title={f.path}>{fileName(f.path)}</span>
                        <span class="dlg__bulk-path" translate="no" title={f.path}>{shortParentDir(f.path, group.peerPaths)}</span>
                      </div>
                    {/each}
                  </div>
                </li>
              {/each}
            </ul>
          </div>
        {/if}
      {/if}

      {#if notice}
        <p class="dlg__issue dlg__issue--warn" role="alert" data-testid="bulk-plan-changed-notice">
          {notice}
        </p>
      {/if}

      {#if plan.skippedClusterIds.length > 0}
        <p class="dlg__issue dlg__issue--warn">
          {t("bulk_dialog.skipped_clusters_warn", { count: formatNumber(plan.skippedClusterIds.length) })}

        </p>
      {/if}

      {#if allDeleteConflicts.length > 0}
        <div class="dlg__issue dlg__issue--warn" data-testid="bulk-cross-group-conflicts">
          <div class="dlg__conflict-head">
            <span>
              {#if excludeConflicts}
                {t("bulk_dialog.excluded_conflicts_note", {
                  count: formatNumber(conflictingClusterIds.size),
                  remaining: formatNumber(effectivePerCluster.length),
                })}
              {:else}
                {t("bulk_dialog.conflict_warn", { count: formatNumber(allDeleteConflicts.length) })}
              {/if}
            </span>
            {#if conflictingClusterIds.size > 0}
              <button
                type="button"
                class="btn btn--outline dlg__exclude-btn"
                aria-pressed={excludeConflicts}
                disabled={busy}
                data-testid="bulk-exclude-conflicts"
                onclick={() => {
                  excludeConflicts = !excludeConflicts;
                  acknowledged = false;
                }}
              >
                {excludeConflicts
                  ? t("bulk_dialog.include_conflicts_btn", { count: formatNumber(conflictingClusterIds.size) })
                  : t("bulk_dialog.exclude_conflicts_btn", { count: formatNumber(conflictingClusterIds.size) })}
              </button>
            {/if}
          </div>
          {#if !excludeConflicts}
            <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
            <ul
              class="dlg__conflict-list"
              tabindex="0"
              aria-label={t("bulk_dialog.conflict_warn", { count: formatNumber(allDeleteConflicts.length) })}
            >
              {#each allDeleteConflicts as conflict (conflict.fileId)}
                <li translate="no">
                  {t("bulk_dialog.conflict_item", { name: fileName(conflict.path), groups: conflict.memberships.filter((m) => m.isBest).map((m) => m.groupId).join(", #") })}
                </li>
              {/each}
            </ul>
          {/if}
        </div>
      {/if}

      {#if mode === "permanent"}
        <p class="dlg__issue dlg__issue--error">
          {t("delete_messages.permanent")}
        </p>
      {/if}

      {#if requiresAck}
        <label class="dlg__ack">
          <input type="checkbox" bind:checked={acknowledged} />
          {#if deleteConflicts.length > 0 && mode === "permanent"}
            {t("bulk_dialog.ack_both")}
          {:else if deleteConflicts.length > 0}
            {t("bulk_dialog.ack_conflict")}
          {:else}
            {t("bulk_dialog.ack_danger")}
          {/if}
        </label>
      {/if}

      {#if busy && progress}
        <p class="dlg__progress" role="status" aria-live="polite" data-testid="bulk-delete-progress">
          {t("bulk_dialog.progress", { done: formatNumber(progress.done), total: formatNumber(progress.total) })}
        </p>
      {/if}

      <div class="dlg__actions">
        <button type="button" class="btn btn--outline" data-initial-focus disabled={busy} onclick={() => { if (!busy) open = false; }}>{t("common.cancel")}</button>
        <button
          type="button"
          class="btn {mode === 'permanent' ? 'btn--danger' : 'btn--primary'}"
          disabled={confirmDisabled}
          aria-busy={busy || recomputing}
          onclick={() => onconfirm(allExcludedClusterIds.size > 0 ? allExcludedClusterIds : undefined)}
        >
          {t("bulk_dialog.btn_confirm_groups", { label: confirmLabel, count: formatNumber(effectivePerCluster.length) })}
        </button>
      </div>
</ModalDialog>

<style>
  .dlg__controls-row {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 190px), 1fr));
    gap: var(--space-xs);
    align-items: end;
    flex-shrink: 0;
  }
  .dlg__policy-hint {
    margin: 0;
    flex-shrink: 0;
    min-width: 0;
    overflow-wrap: anywhere;
    padding: 6px 10px;
    border-radius: var(--radius-md);
    background: var(--color-info-bg);
    border: 1px solid var(--color-info-border);
    color: var(--color-info-text);
    font-size: var(--type-caption-size);
  }
  .dlg__reclaim {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    flex-shrink: 0;
    gap: var(--space-xs);
  }
  .dlg__reclaim-actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--space-xxs);
  }
  .dlg__manual-note {
    font-size: var(--type-caption-size);
    color: var(--color-info-text);
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
  }
  .dlg__reclaim-val {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
  }
  .dlg__progress {
    margin: 0;
    flex-shrink: 0;
    min-width: 0;
    overflow-wrap: anywhere;
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted);
    font-size: var(--type-caption-size);
  }
  .dlg__toggle-btn {
    font-size: var(--type-caption-size);
    padding: 4px var(--space-xxs);
  }
  .dlg__preview-pager {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-shrink: 0;
    gap: var(--space-xs);
    flex-wrap: wrap;
  }
  .dlg__pager-btn {
    min-height: 28px;
    padding: 4px var(--space-xs);
    font-size: var(--type-caption-size);
  }
  .dlg__pager-range {
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-caption-size);
    color: var(--color-body);
  }
  .dlg__bulk-preview {
    flex: 0 0 auto;
    min-height: 0;
    max-height: min(240px, 40dvh);
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: var(--space-xxs);
    background: var(--color-canvas-soft);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
  }
  .dlg__conflict-list {
    margin: var(--space-xxs) 0 0;
    padding-left: 1.25rem;
    max-height: min(160px, 28dvh);
    overflow-y: auto;
    overscroll-behavior: contain;
  }
  .dlg__bulk-groups {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--space-xxs);
  }
  .dlg__bulk-group {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: var(--space-xxs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-md);
    transition: opacity 150ms ease-out;
  }
  .dlg__bulk-group--excluded {
    opacity: 0.5;
  }
  .dlg__bulk-group-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xxs);
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--font-weight-strong);
    color: var(--color-muted);
  }
  .dlg__bulk-excluded-tag {
    margin-left: 6px;
    padding: 1px 6px;
    border-radius: var(--radius-xs);
    background: var(--color-canvas-elevated);
    color: var(--color-muted);
    font-family: var(--font-sans);
    font-weight: var(--font-weight-display);
  }
  .dlg__group-toggle {
    min-height: 28px;
    padding: 4px 10px;
    font-size: var(--type-caption-uppercase-size);
  }
  @media (pointer: coarse), (max-width: 720px) {
    .dlg__group-toggle {
      min-block-size: 44px;
      min-inline-size: 44px;
    }
  }
  .dlg__bulk-group-rows {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .dlg__bulk-item {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 2px var(--space-xxs);
    min-width: 0;
  }
  .dlg__bulk-pill {
    padding: 1px 6px;
    border-radius: var(--radius-xs);
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--font-weight-strong);
    flex-shrink: 0;
  }
  .dlg__bulk-pill--del {
    background: var(--color-warning-fill);
    color: var(--color-on-primary);
  }
  .dlg__bulk-pill--keep {
    background: var(--color-success-fill);
    color: var(--color-on-primary);
  }
  .dlg__bulk-name {
    color: var(--color-ink);
    font-size: var(--type-caption-size);
    font-weight: var(--font-weight-display);
    min-width: 0;
    max-width: 100%;
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .dlg__bulk-path {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted);
    font-size: var(--type-caption-uppercase-size);
    min-width: 0;
    max-width: 100%;
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .dlg__conflict-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xxs) var(--space-xs);
  }
  .dlg__exclude-btn {
    min-height: 28px;
    padding: 4px var(--space-xs);
    font-size: var(--type-caption-size);
  }
  @media (pointer: coarse) {
    .dlg__pager-btn,
    .dlg__exclude-btn,
    .dlg__group-toggle {
      min-block-size: 44px;
      min-inline-size: 44px;
    }
  }
</style>
