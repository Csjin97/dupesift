<script lang="ts">
  import { delayedFlag } from "#lib/model/delayed-flag.svelte.ts";
  import { onMount } from "svelte";
  import ModalDialog from "#lib/components/ModalDialog.svelte";
  import Thumbnail from "#lib/components/Thumbnail.svelte";
  import VirtualList from "#lib/components/VirtualList.svelte";
  import { dataSource } from "#lib/app-data.ts";
  import { undoOutcomeEndsBatch, undoableBatchId } from "#lib/data/delete-execution.ts";
  import { normalizeError } from "#lib/errors/normalizeError.ts";
  import { fileName, formatBytes, formatDate, formatTime, parentDir } from "#lib/model/format.ts";
  import { formatRelativeActivity } from "#lib/model/progress.ts";
  import { createCopyFeedback } from "#lib/model/copyFeedback.svelte.ts";
  import { revealInFolder } from "#lib/ipc/rpc.ts";
  import { t } from "#lib/i18n/index.ts";
  import type { Redownload } from "#lib/model/types.ts";

  let items = $state<Redownload[]>([]);
  let loading = $state(true);
  const showLoading = delayedFlag(() => loading);
  let loadFailed = $state(false);
  let error = $state("");
  let statusMessage = $state("");
  let undoBatchId = $state<number | null>(null);
  const canUndo = $derived(undoBatchId !== null);
  let undoBusy = $state(false);
  let dialogError = $state("");
  let deleting = $state(false);
  let keeping = $state.raw<ReadonlySet<number>>(new Set());
  let keepingSelection = $state(false);
  let keepToken = $state("");
  let keepMessage = $state("");
  const busy = $derived(deleting || keeping.size > 0 || undoBusy);
  let refreshGeneration = 0;
  let mounted = true;
  /** Files the open confirmation dialog deletes (one row or the checked set). */
  let pending = $state<Redownload[] | null>(null);
  let confirmOpen = $state(false);
  let permanent = $state(false);
  let acknowledged = $state(false);
  let selected = $state.raw<ReadonlySet<number>>(new Set());
  const pathCopy = createCopyFeedback();

  const BASE_ROW_HEIGHT_WIDE = 208;
  const BASE_ROW_HEIGHT_NARROW = 276;
  const NARROW_LIST_BREAKPOINT_PX = 760;
  let listWrapEl = $state<HTMLDivElement | null>(null);
  let remProbeEl = $state<HTMLSpanElement | null>(null);
  let listWidth = $state(900);
  let rootFontPx = $state(16);
  let coarsePointer = $state(false);
  let measuredRowHeight = $state(0);
  const estimatedRowHeight = $derived.by(() => {
    const isNarrow = listWidth < NARROW_LIST_BREAKPOINT_PX;
    const base = isNarrow
      ? BASE_ROW_HEIGHT_NARROW
      : coarsePointer
        ? BASE_ROW_HEIGHT_WIDE + 24
        : BASE_ROW_HEIGHT_WIDE;
    return Math.max(base, Math.round(base * (rootFontPx / 16)));
  });
  const rowHeight = $derived(Math.max(estimatedRowHeight, measuredRowHeight));

  $effect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(pointer: coarse)");
    coarsePointer = mq.matches;
    const onChange = (event: MediaQueryListEvent): void => {
      coarsePointer = event.matches;
    };
    mq.addEventListener?.("change", onChange);
    return () => mq.removeEventListener?.("change", onChange);
  });

  $effect(() => {
    listWidth;
    rootFontPx;
    coarsePointer;
    measuredRowHeight = 0;
  });

  function measureRow(node: HTMLElement): { destroy: () => void } {
    const sync = (): void => {
      const pad = node.parentElement;
      const gap = pad ? parseFloat(getComputedStyle(pad).paddingBottom) || 12 : 12;
      const needed = Math.ceil(node.offsetHeight + gap);
      if (needed > rowHeight) {
        measuredRowHeight = needed;
      }
    };
    sync();
    if (typeof ResizeObserver === "undefined") return { destroy: () => {} };
    const observer = new ResizeObserver(() => sync());
    observer.observe(node);
    return { destroy: () => observer.disconnect() };
  }

  $effect(() => {
    const probe = remProbeEl;
    const syncRootFont = (): void => {
      if (typeof window === "undefined") return;
      const measured =
        probe?.getBoundingClientRect().width ||
        parseFloat(getComputedStyle(document.documentElement).fontSize);
      if (Number.isFinite(measured) && measured > 0) rootFontPx = measured;
    };
    syncRootFont();
    if (!probe || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => syncRootFont());
    observer.observe(probe);
    return () => observer.disconnect();
  });

  $effect(() => {
    const el = listWrapEl;
    if (!el) return;
    const initialWidth = el.clientWidth || el.getBoundingClientRect().width;
    if (initialWidth > 0) listWidth = initialWidth;
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver((entries) => {
      const nextWidth = entries[0]?.contentRect.width ?? el.clientWidth;
      if (nextWidth > 0) listWidth = nextWidth;
    });
    observer.observe(el);
    return () => observer.disconnect();
  });

  const resolveThumbnailUrl = dataSource.thumbnailUrl
    ? (fileId: number, revision?: string, timestampMs?: number): string | null =>
        dataSource.thumbnailUrl!(fileId, revision, timestampMs)
    : undefined;

  function loadThumbnail(
    fileId: number,
    signal?: AbortSignal,
    revision?: string,
    timestampMs?: number,
  ): Promise<string | null> {
    return dataSource.fetchThumbnail(fileId, signal, revision, timestampMs);
  }

  function formatDeletedAt(sec: number): string {
    if (!sec || sec <= 0) return "";
    const ms = sec * 1000;
    const rel = formatRelativeActivity(ms, Date.now());
    const stamp = `${formatDate(ms)} ${formatTime(ms)}`;
    return rel ? `${stamp} (${rel})` : stamp;
  }

  async function openItemFolder(path: string): Promise<void> {
    try {
      await revealInFolder(path);
    } catch (cause) {
      error = normalizeError(cause).message;
    }
  }

  const selectedItems = $derived(items.filter((item) => selected.has(item.fileId)));
  const selectedBytes = $derived(selectedItems.reduce((sum, item) => sum + item.sizeBytes, 0));
  const allSelected = $derived(items.length > 0 && selectedItems.length === items.length);
  const someSelected = $derived(selectedItems.length > 0 && !allSelected);
  const pendingBytes = $derived((pending ?? []).reduce((sum, item) => sum + item.sizeBytes, 0));

  async function refresh(): Promise<void> {
    const gen = ++refreshGeneration;
    loading = true;
    loadFailed = false;
    try {
      const nextItems = await dataSource.listRedownloads();
      if (!mounted || gen !== refreshGeneration) return;
      items = nextItems;
      error = "";
      // Files that left the list (deleted, moved, changed) cannot stay selected.
      const validIds = new Set(items.map((item) => item.fileId));
      const nextSelected = new Set<number>();
      for (const id of selected) {
        if (validIds.has(id)) nextSelected.add(id);
      }
      selected = nextSelected;
    }
    catch (cause) {
      if (!mounted || gen !== refreshGeneration) return;
      loadFailed = true;
      error = normalizeError(cause).message || t("redownloads.load_error");
    }
    finally {
      if (mounted && gen === refreshGeneration) {
        loading = false;
      }
    }
  }

  function toggle(fileId: number, checked: boolean): void {
    const next = new Set(selected);
    if (checked) next.add(fileId);
    else next.delete(fileId);
    selected = next;
  }

  function toggleAll(checked: boolean): void {
    selected = checked ? new Set(items.map((item) => item.fileId)) : new Set();
  }

  function ask(targets: Redownload[]): void {
    if (targets.length === 0 || busy) return;
    pending = targets;
    confirmOpen = true;
    permanent = false;
    acknowledged = false;
    dialogError = "";
  }

  async function keepItems(targets: Redownload[], selection = false): Promise<void> {
    if (targets.length === 0 || busy) return;
    const requested = targets.map((item) => item.fileId);
    keeping = new Set(requested);
    keepingSelection = selection;
    error = "";
    keepMessage = "";
    keepToken = "";
    try {
      const result = await dataSource.keepRedownloads(requested);
      keepToken = result.files ? result.token : "";
      keepMessage = t("redownloads.kept_status", { count: result.files });
      const nextSelected = new Set<number>();
      for (const id of selected) {
        if (!keeping.has(id)) nextSelected.add(id);
      }
      selected = nextSelected;
      await refresh();
    } catch (cause) {
      error = normalizeError(cause).message || t("redownloads.keep_failed");
    } finally {
      keeping = new Set();
      keepingSelection = false;
    }
  }

  async function undoKeep(): Promise<void> {
    if (busy || !keepToken) return;
    undoBusy = true;
    error = "";
    try {
      await dataSource.undoKeepRedownloads(keepToken);
      keepMessage = t("redownloads.keep_undone");
      await refresh();
    } catch {
      keepMessage = "";
      error = t("redownloads.keep_undo_failed");
    } finally {
      keepToken = "";
      undoBusy = false;
    }
  }

  async function confirmDelete(): Promise<void> {
    if (!pending || deleting || (permanent && !acknowledged)) return;
    const requested = pending.map((item) => item.fileId);
    const wasPermanent = permanent;
    keepMessage = keepToken = "";
    deleting = true;
    dialogError = "";
    // Any new delete attempt invalidates the previous batch's undo handle so
    // an error or uncertain write can never leave Undo pointing at another batch.
    undoBatchId = null;
    statusMessage = "";
    let errorMessage = "";
    let nextStatus = "";
    let createdUndoBatchId: number | null = null;
    try {
      const result = await dataSource.deleteRedownloaded(requested, wasPermanent);
      const batchId = undoableBatchId(result, wasPermanent ? "permanent" : "trash");
      if (!result.ok) {
        errorMessage = result.detail || t("redownloads.delete_rejected");
      } else if (result.removedFileIds.length < requested.length) {
        errorMessage = t("redownloads.delete_partial", {
          requested: requested.length,
          removed: result.removedFileIds.length,
        });
        createdUndoBatchId = batchId;
      } else if (result.removedFileIds.length > 0) {
        nextStatus = wasPermanent
          ? t("redownloads.deleted_permanent", {
              count: result.removedFileIds.length,
              size: formatBytes(result.reclaimedBytes),
            })
          : t("redownloads.deleted_trash", {
              count: result.removedFileIds.length,
              size: formatBytes(result.reclaimedBytes),
            });
        createdUndoBatchId = batchId;
      }
      const removedIds = new Set(result.removedFileIds);
      const nextSelected = new Set<number>();
      for (const id of selected) {
        if (!removedIds.has(id)) nextSelected.add(id);
      }
      selected = nextSelected;
      confirmOpen = false;
      pending = null;
      await refresh();
      if (errorMessage) error = errorMessage;
      statusMessage = nextStatus;
      undoBatchId = createdUndoBatchId;
    } catch (cause) {
      undoBatchId = null;
      statusMessage = "";
      dialogError = normalizeError(cause).message || t("redownloads.delete_failed");
    } finally {
      deleting = false;
    }
  }

  async function undoLast(): Promise<void> {
    if (undoBusy || undoBatchId === null) return;
    const batchId = undoBatchId;
    keepMessage = keepToken = "";
    undoBusy = true;
    // Consume the undo handle before the request so a thrown or timed-out undo
    // cannot be retried blindly; restore it below only if the server kept the
    // same journal batch for retry.
    undoBatchId = null;
    try {
      const outcome = await dataSource.undoLastDelete(batchId);
      const retryBatchId = undoOutcomeEndsBatch(outcome) ? null : batchId;
      let errorMessage = "";
      let nextStatus = "";
      if (outcome.ok) {
        nextStatus = outcome.detail || t("review.undo_restored_single");
      } else {
        errorMessage = outcome.detail || t("redownloads.delete_failed");
      }
      await refresh();
      if (!mounted) return;
      if (errorMessage) error = errorMessage;
      statusMessage = nextStatus;
      undoBatchId = retryBatchId;
    } catch (cause) {
      statusMessage = "";
      error = normalizeError(cause).message;
    } finally {
      undoBusy = false;
    }
  }

  onMount(() => {
    mounted = true;
    void refresh();
    return () => {
      mounted = false;
      refreshGeneration += 1;
    };
  });
</script>

<svelte:head><title>{t("redownloads.title")}</title></svelte:head>

<section class="page" class:page--virtual={items.length > 0}>
  <span class="rem-probe" bind:this={remProbeEl} aria-hidden="true"></span>
  <header>
    <a href="/dashboard">{t("redownloads.back_to_dashboard")}</a>
    <h1 class="page-title">{t("redownloads.heading")}</h1>
    <p>{t("redownloads.desc")}</p>
    <p class="keep-hint" data-testid="redownload-keep-hint">{t("redownloads.keep_hint")}</p>
  </header>

  {#if error}
    <div class="message message--error" role="alert">
      <span>{error}</span>
      {#if loadFailed}
        <button type="button" class="btn btn--outline" disabled={loading} onclick={() => void refresh()}>
          {t("redownloads.retry_btn")}
        </button>
      {:else if canUndo && !statusMessage}
        <button type="button" class="btn btn--outline" disabled={busy} onclick={() => void undoLast()}>
          {t("review.undo")}
        </button>
      {/if}
    </div>
  {/if}
  {#if keepMessage}
    <div class="message message--status" role="status" data-testid="redownload-keep-status">
      <span>{keepMessage}</span>
      {#if keepToken}
        <button type="button" class="btn btn--outline" disabled={busy} onclick={() => void undoKeep()}>
          {t("redownloads.undo_keep")}
        </button>
      {/if}
    </div>
  {/if}
  {#if statusMessage}
    <div class="message message--status" role="status" aria-live="polite" data-testid="redownload-status">
      <span>{statusMessage}</span>
      {#if canUndo}
        <button type="button" class="btn btn--outline" disabled={busy} onclick={() => void undoLast()}>
          {t("review.undo")}
        </button>
      {/if}
    </div>
  {/if}
  {#if loading && items.length === 0}{#if showLoading.current}<p class="empty" role="status">{t("redownloads.loading")}</p>{/if}
  {:else if items.length === 0}
    <!-- On load failure the banner above gives the error and retry, so no empty-state text. -->
    {#if !loadFailed}
      <div class="empty">
        <p class="empty__text">{t("redownloads.empty")}</p>
        <div class="empty__actions">
          <a class="btn btn--outline" href="/dashboard">{t("nav.dashboard")}</a>
          <a class="btn btn--outline" href="/">{t("nav.review")}</a>
        </div>
      </div>
    {/if}
  {:else}
    <div class="toolbar">
      <label class="select-all">
        <input
          type="checkbox"
          data-testid="redownload-select-all"
          checked={allSelected}
          indeterminate={someSelected}
          disabled={busy}
          onchange={(event) => toggleAll(event.currentTarget.checked)}
        />
        {t("redownloads.select_all")}
      </label>
      <span class="selection num-unit" data-testid="redownload-selection" aria-live="polite">
        {t("redownloads.selected_count", { count: selectedItems.length, size: formatBytes(selectedBytes) })}
      </span>
      <div class="toolbar-actions">
        <button
          type="button"
          class="btn btn--outline"
          data-testid="redownload-keep-selected"
          disabled={busy || selectedItems.length === 0}
          aria-busy={keepingSelection}
          onclick={() => void keepItems(selectedItems, true)}
        >
          {t("redownloads.keep_selected_btn")}
        </button>
        <button
          type="button"
          class="btn btn--caution"
          data-testid="redownload-delete-selected"
          disabled={busy || selectedItems.length === 0}
          onclick={() => ask(selectedItems)}
        >
          {t("redownloads.delete_selected_btn")}
        </button>
      </div>
    </div>
    <div class="list-wrap" bind:this={listWrapEl}>
      <VirtualList
        {items}
        {rowHeight}
        key={(item) => item.fileId}
      >
        {#snippet row(item: Redownload)}
          <div class="row-pad">
            <div class="row-card" class:checked={selected.has(item.fileId)} use:measureRow>
              <label class="pick-label">
                <input
                  class="pick"
                  type="checkbox"
                  checked={selected.has(item.fileId)}
                  disabled={busy}
                  aria-label={t("redownloads.select_item", { name: fileName(item.path) })}
                  onchange={(event) => toggle(item.fileId, event.currentTarget.checked)}
                />
              </label>
              <div class="thumb-slot">
                <Thumbnail
                  src={null}
                  fileId={item.fileId}
                  {resolveThumbnailUrl}
                  fetchThumbnail={loadThumbnail}
                  alt={fileName(item.path)}
                />
              </div>
              <div class="details">
                <strong translate="no" title={item.path}>{fileName(item.path)}</strong>
                <span class="path" translate="no" title={item.path}>{parentDir(item.path)}</span>
                <div class="meta-line">
                  <span class="size num-unit">{formatBytes(item.sizeBytes)}</span>
                  {#if item.deletedAt > 0}
                    <span class="deleted-at" data-testid="redownload-deleted-at">
                      {t("redownloads.deleted_at", { time: formatDeletedAt(item.deletedAt) })}
                    </span>
                  {/if}
                </div>
                <span class="previous" translate="no" title={item.deletedPath}>{t("redownloads.previous_path", { path: item.deletedPath })}</span>
              </div>
              <div class="row-actions">
                <button
                  type="button"
                  class="btn btn--ghost"
                  class:chip-btn--success={pathCopy.copiedId === item.fileId}
                  data-testid="redownload-copy-path"
                  onclick={() => pathCopy.copy(item.fileId, item.path)}
                >
                  {pathCopy.copiedId === item.fileId ? t("compare.path_copied_text") : t("compare.copy_path")}
                </button>
                <button
                  type="button"
                  class="btn btn--ghost"
                  data-testid="redownload-open-folder"
                  onclick={() => void openItemFolder(item.path)}
                >
                  {t("compare.open_folder")}
                </button>
                <button
                  type="button"
                  class="btn btn--outline"
                  data-testid="redownload-keep-row"
                  disabled={busy}
                  aria-busy={keeping.has(item.fileId)}
                  onclick={() => void keepItems([item])}
                >
                  {t("redownloads.keep_btn")}
                </button>
                <button type="button" class="btn btn--caution" disabled={busy} onclick={() => ask([item])}>
                  {t("redownloads.delete_btn")}
                </button>
              </div>
            </div>
          </div>
        {/snippet}
      </VirtualList>
    </div>
  {/if}

  <ModalDialog
    bind:open={confirmOpen}
    busy={deleting}
    titleId="confirm-title"
    onclose={() => {
      if (!deleting) {
        pending = null;
        dialogError = "";
      }
    }}
  >
    {#if pending}
      <h2 id="confirm-title" class="dlg__title">{t("redownloads.confirm_title")}</h2>
      {#if pending.length === 1}
        <p>{t("redownloads.confirm_text", { name: fileName(pending[0].path) })}</p>
      {:else}
        <p>{t("redownloads.confirm_text_many", { count: pending.length, size: formatBytes(pendingBytes) })}</p>
      {/if}
      <p class="dlg__desc">{t("redownloads.confirm_desc")}</p>
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <ul class="dlg__list" tabindex="0" aria-label={t("redownloads.confirm_list_aria")} data-testid="redownload-confirm-list">
        {#each pending as target (target.fileId)}
          <li class="dlg__row dlg__row--del">
            <div class="dlg__file-info">
              <span class="dlg__file-name" translate="no" title={target.path}>{fileName(target.path)}</span>
              <span class="dlg__file-path" translate="no" title={target.path}>{parentDir(target.path)}</span>
            </div>
            <span class="dlg__size num-unit">{formatBytes(target.sizeBytes)}</span>
          </li>
        {/each}
      </ul>
      <label class="permanent"><input type="checkbox" disabled={deleting} checked={permanent} onchange={(event) => { permanent = event.currentTarget.checked; acknowledged = false; }} /> {t("redownloads.chk_permanent")}</label>
      {#if permanent}<label class="ack"><input type="checkbox" disabled={deleting} bind:checked={acknowledged} /> {t("redownloads.chk_permanent_ack")}</label>{/if}
      {#if dialogError}<p class="dialog__error" role="alert" data-testid="redownload-dialog-error">{dialogError}</p>{/if}
      <div class="dlg__actions">
        <button type="button" class="btn btn--outline" data-initial-focus disabled={deleting} onclick={() => { if (!deleting) { confirmOpen = false; pending = null; dialogError = ""; } }}>{t("common.cancel")}</button>
        <button type="button" class="btn {permanent ? 'btn--danger' : 'btn--primary'}" data-testid="redownload-confirm" disabled={deleting || (permanent && !acknowledged)} aria-busy={deleting} onclick={() => void confirmDelete()}>
          {permanent ? t("redownloads.chk_permanent") : t("delete_dialog.btn_trash")}
        </button>
      </div>
    {/if}
  </ModalDialog>
</section>

<style>
  .page { position: relative; display: flex; flex-direction: column; height: 100%; min-height: 0; overflow-y: auto; padding: clamp(var(--space-xs), 3.5vw, var(--space-lg)); padding-bottom: max(clamp(var(--space-xs), 3.5vw, var(--space-lg)), env(safe-area-inset-bottom, 0px)); color: var(--color-body); }
  .page--virtual { overflow: hidden; padding-bottom: 0; }
  .rem-probe { position: absolute; width: 1rem; height: 0; visibility: hidden; pointer-events: none; }
  header { flex-shrink: 0; width: 100%; max-width: 900px; margin: 0 auto var(--space-lg); }
  header a { display: inline-flex; align-items: center; min-height: 28px; color: var(--color-info-text); font-size: var(--type-body-sm-size); font-weight: var(--font-weight-display); transition: color 150ms ease-out; }
  header a:hover { color: var(--color-ink); text-decoration: underline; }
  h1 { margin: var(--space-sm) 0; color: var(--color-body-strong); }
  .keep-hint { margin: var(--space-xxs) 0 0; font-size: var(--type-body-sm-size); color: var(--color-muted); }
  .toolbar { flex-shrink: 0; width: 100%; max-width: 900px; margin: 0 auto var(--space-sm); display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-xs) var(--space-md); padding: var(--space-xs) var(--space-sm); border: 1px solid var(--color-hairline); border-radius: var(--radius-lg); background: var(--color-canvas-soft); }
  .toolbar-actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-xxs) var(--space-xs); }
  .select-all { display: flex; align-items: center; gap: var(--space-xs); color: var(--color-body-strong); }
  .selection { flex: 1 1 120px; min-width: 0; font-family: var(--font-sans); color: var(--color-muted); font-variant-numeric: tabular-nums; }
  .list-wrap { flex: 1 1 0%; min-height: 0; width: 100%; max-width: 900px; margin: 0 auto; display: flex; flex-direction: column; container-type: inline-size; }
  .list-wrap > :global(.vlist) { flex: 1 1 0%; height: 100%; min-height: 0; }
  .row-pad { height: 100%; padding-bottom: var(--space-sm); box-sizing: border-box; }
  .row-card { min-height: 100%; display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: var(--space-xs) var(--space-md); padding: clamp(var(--space-xs), 3vw, var(--space-md)); border: 1px solid var(--color-hairline); border-radius: var(--radius-lg); background: var(--color-surface-card); box-sizing: border-box; }
  .row-card.checked { box-shadow: inset 0 0 0 2px var(--color-selection-ring); }
  .pick-label { display: inline-flex; align-items: center; justify-content: center; flex: none; cursor: pointer; }
  .pick { flex: none; }
  .thumb-slot { flex: none; width: clamp(80px, 16cqi, 112px); }
  .details { display: grid; grid-template-columns: minmax(0, 1fr); flex: 1 1 280px; min-width: 0; gap: var(--space-xxxs); }
  .details strong { min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; line-height: 1.35; color: var(--color-ink); }
  .meta-line { display: flex; flex-wrap: wrap; align-items: baseline; gap: var(--space-xxs) var(--space-sm); min-width: 0; }
  .deleted-at { font-family: var(--font-sans); font-variant-numeric: tabular-nums; font-size: var(--type-caption-size); color: var(--color-muted-soft); }
  .row-actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: var(--space-xxs); flex-shrink: 0; margin-left: auto; max-width: 100%; }
  @container (max-width: 760px) {
    .row-card { align-content: space-between; }
    .row-actions { flex-basis: 100%; }
  }
  .path { min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; font-family: var(--font-mono); color: var(--color-muted); font-size: var(--type-caption-size); }
  .previous { min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; color: var(--color-muted-soft); font-size: var(--type-caption-size); }
  .size { font-family: var(--font-mono); font-variant-numeric: tabular-nums; }
  .empty, .message { flex-shrink: 0; width: 100%; max-width: 900px; margin: 0 auto var(--space-sm); padding: var(--space-md); border: 1px solid var(--color-hairline); border-radius: var(--radius-lg); background: var(--color-surface-card); }
  .empty { display: flex; flex-direction: column; align-items: flex-start; gap: var(--space-xs); }
  .empty__text { margin: 0; color: var(--color-body); }
  .empty__actions { display: flex; flex-wrap: wrap; gap: var(--space-xxs); }
  .message { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--space-xs); }
  .message > span { flex: 1 1 min(200px, 100%); min-width: 0; overflow-wrap: anywhere; }
  .message--error { border-color: var(--color-warning-border); color: var(--color-warning-text); }
  .message--status { border-color: var(--color-success-border); color: var(--color-body-strong); }
  .permanent, .ack { display: flex; gap: var(--space-xs); align-items: start; margin-top: var(--space-md); }
  .ack { color: var(--color-warning-text); }
  .dialog__error { margin: var(--space-md) 0 0; min-width: 0; overflow-wrap: anywhere; color: var(--color-warning-text); }
  @media (max-width: 720px) {
    .page:not(.page--virtual) { padding-bottom: var(--space-sm); }
    header a { min-block-size: 44px; }
    .toolbar { padding: var(--space-xs); }
    .toolbar-actions { flex-basis: 100%; gap: var(--space-xxs); }
    .toolbar-actions button { flex: 1 1 auto; white-space: normal; text-align: center; padding-inline: 12px; }
    .row-card { align-items: start; flex-wrap: wrap; gap: var(--space-xs); }
    .details { flex: 1 1 140px; }
    .row-actions { flex-basis: 100%; justify-content: flex-end; }
  }
  @media (max-height: 460px) {
    .page--virtual { overflow-y: auto; }
    .list-wrap { min-height: 220px; }
  }
  @media (pointer: coarse) {
    header a { min-block-size: 44px; }
  }
</style>
