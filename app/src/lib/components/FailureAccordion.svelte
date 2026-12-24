<script lang="ts">
  import { untrack } from "svelte";
  import type { FailedTask } from "#lib/model/types.ts";
  import { createCopyFeedback } from "#lib/model/copyFeedback.svelte.ts";
  import { fileName as baseFileName } from "#lib/model/format.ts";
  import { t } from "#lib/i18n/index.ts";
  import { delayedFlag } from "#lib/model/delayed-flag.svelte.ts";

  let {
    tasks,
    failedCount = 0,
    open = false,
    ontoggle,
    loading = false,
    error = "",
    retrying = false,
    message = "",
    hasMore = false,
    page = 1,
    onprevious,
    onmore,
    onreload,
    onretry,
  }: {
    tasks: FailedTask[];
    failedCount?: number;
    open?: boolean;
    ontoggle?: () => void;
    loading?: boolean;
    error?: string;
    retrying?: boolean;
    message?: string;
    hasMore?: boolean;
    page?: number;
    onprevious?: () => void;
    onmore?: () => void;
    onreload?: () => void;
    onretry?: (tasks: FailedTask[]) => void;
  } = $props();
  const showLoading = delayedFlag(() => loading);

  const count = $derived(Math.max(failedCount, tasks.length));
  let selected = $state.raw<ReadonlySet<number>>(new Set());
  const selectedTasks = $derived(tasks.filter((task) => selected.has(task.taskId)));
  const retryableTasks = $derived(tasks.filter((task) => Boolean(task.path)));
  const allSelected = $derived(
    retryableTasks.length > 0 && retryableTasks.every((task) => selected.has(task.taskId)),
  );

  function selectTask(id: number): void {
    const next = new Set(selected);
    if (next.has(id)) next.delete(id); else next.add(id);
    selected = next;
  }

  function toggleSelectAll(): void {
    if (allSelected) {
      selected = new Set();
    } else {
      selected = new Set(retryableTasks.map((task) => task.taskId));
    }
  }


  function fileName(path: string): string {
    return baseFileName(path) || t("failure_accordion.unknown_path");
  }

  let expandedTasks = $state.raw<ReadonlySet<number>>(new Set());
  const copyFeedback = createCopyFeedback();
  const pathCopyFeedback = createCopyFeedback();

  $effect.pre(() => {
    const validIds = new Set(tasks.map((task) => task.taskId));
    untrack(() => {
      for (const id of selected) {
        if (!validIds.has(id)) {
          selected = new Set([...selected].filter((item) => validIds.has(item)));
          break;
        }
      }
      for (const id of expandedTasks) {
        if (!validIds.has(id)) {
          expandedTasks = new Set([...expandedTasks].filter((item) => validIds.has(item)));
          break;
        }
      }
    });
  });

  function toggleExpand(taskId: number): void {
    const next = new Set(expandedTasks);
    if (next.has(taskId)) {
      next.delete(taskId);
    } else {
      next.add(taskId);
    }
    expandedTasks = next;
  }
</script>

{#if count > 0 || message}
  <section class="failures" class:failures--open={open} class:failures--alert={count > 0}>
    <button
      class="failures__toggle"
      type="button"
      aria-expanded={open}
      title={open ? t("failure_accordion.toggle_collapse") : t("failure_accordion.toggle_expand")}
      onclick={() => ontoggle?.()}
    >
      <span class="failures__chevron" class:failures__chevron--alert={count > 0} aria-hidden="true">{open ? "▾" : "▸"}</span>
      <span class="failures__title" class:failures__title--alert={count > 0}>{t("failure_accordion.title_count", { count })}</span>
      <span class="failures__hint">{t("failure_accordion.hint")}</span>
    </button>

    {#if open}
      {#if error}
        <p class="failures__notice failures__notice--error" role="alert">{error}</p>
      {/if}
      {#if message}<p class="failures__notice" role="status">{message}</p>{/if}
      <div class="failures__controls">
        {#if onreload}<button class="chip-btn" type="button" disabled={loading || retrying} onclick={onreload}>{t("failure_accordion.reload_list")}</button>{/if}
        {#if onretry}
          {#if retryableTasks.length > 0}
            <label class="failures__select-all">
              <input
                type="checkbox"
                checked={allSelected}
                disabled={retrying}
                onchange={toggleSelectAll}
              />
              {t("failure_accordion.select_all", { count: retryableTasks.length })}
            </label>
          {/if}
          <button class="chip-btn" type="button" disabled={retrying || selectedTasks.length === 0} aria-busy={retrying} onclick={() => onretry?.(selectedTasks)}>{t("failure_accordion.retry_selected", { count: selectedTasks.length })}</button>
          {#if retryableTasks.length > 0}
            <button class="chip-btn" type="button" disabled={retrying} onclick={() => onretry?.(retryableTasks)}>{t("failure_accordion.retry_page_all")}</button>
          {/if}
        {/if}
      </div>
      {#if tasks.length > 0}
        <ul class="failures__list">
          {#each tasks as task (task.taskId)}
            <li class="failures__row">
              <div class="failures__summary">
                {#if onretry}
                  <label>
                    <input type="checkbox" aria-label={t("failure_accordion.retry_task_aria", { name: fileName(task.path) })} checked={selected.has(task.taskId)} disabled={retrying || !task.path} onchange={() => selectTask(task.taskId)} />
                  </label>
                  <button class="chip-btn" type="button" disabled={retrying || !task.path} onclick={() => onretry?.([task])}>{t("failure_accordion.retry_single")}</button>
                {/if}
                <span class="failures__name" translate="no" title={task.path}>{fileName(task.path)}</span>
                {#if task.path}
                  <button
                    class="chip-btn"
                    type="button"
                    class:chip-btn--success={pathCopyFeedback.copiedId === task.taskId}
                    onclick={() => pathCopyFeedback.copy(task.taskId, task.path)}
                  >
                    {pathCopyFeedback.copiedId === task.taskId ? t("failure_accordion.path_copied") : t("failure_accordion.path_copy")}
                  </button>
                {/if}
                <span class="failures__attempts">{t("failure_accordion.attempts_count", { count: task.attempts })}</span>
                <button
                  class="chip-btn"
                  type="button"
                  aria-expanded={expandedTasks.has(task.taskId)}
                  onclick={() => toggleExpand(task.taskId)}
                >
                  {expandedTasks.has(task.taskId) ? t("failure_accordion.close_detail") : t("failure_accordion.view_detail")}
                </button>
                <!-- 사유는 다음 줄에 두 줄까지 보이고, 전체는 상세보기·title에서 본다. -->
                <span class="failures__reason-summary" title={task.reason}>{task.reason}</span>
              </div>

              {#if expandedTasks.has(task.taskId)}
                <div class="failures__detail">
                  <div class="failures__detail-header">
                    <span class="failures__detail-title">{t("failure_accordion.full_error_log")}</span>
                    <button
                      class="chip-btn"
                      type="button"
                      aria-label={copyFeedback.copiedId === task.taskId
                        ? t("failure_accordion.copied_log")
                        : t("failure_accordion.copy_log_aria", { name: fileName(task.path) })}
                      class:chip-btn--success={copyFeedback.copiedId === task.taskId}
                      onclick={() => copyFeedback.copy(task.taskId, task.reason)}
                    >
                      {copyFeedback.copiedId === task.taskId ? t("failure_accordion.copied_log") : t("failure_accordion.copy_log")}
                    </button>
                  </div>
                  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
                  <pre class="failures__log" tabindex="0" aria-label={t("failure_accordion.full_error_log")} title={t("failure_accordion.detail_log_title")}>{task.reason}</pre>
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      {:else if showLoading.current}
        <p class="failures__pending">{t("failure_accordion.loading_list")}</p>
      {:else if !error}
        <p class="failures__pending">{t("failure_accordion.empty_files")}</p>
      {/if}
      <div class="failures__controls">
        {#if onprevious}<button class="chip-btn" type="button" disabled={loading || retrying} onclick={onprevious}>{t("failure_accordion.prev_100")}</button>{/if}
        <span class="failures__page-info" aria-live="polite">{t("failure_accordion.page_info", { page, count: tasks.length })}</span>
        {#if hasMore && onmore}<button class="chip-btn" type="button" disabled={loading || retrying} aria-busy={loading} onclick={onmore}>{t("failure_accordion.next_100")}</button>{/if}
      </div>
    {/if}
  </section>
{/if}

<style>
  .failures__notice {
    margin: 0;
    padding: var(--space-xxs) var(--space-sm) 0;
    min-width: 0;
    overflow-wrap: anywhere;
    font-size: var(--type-body-sm-size);
    color: var(--color-body);
  }
  .failures__notice--error {
    color: var(--color-warning-text);
  }
  .failures__controls {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xxs) var(--space-xs);
    padding: var(--space-xs) var(--space-sm);
  }
  .failures__select-all {
    display: inline-flex;
    align-items: center;
    gap: var(--space-xxxs);
    font-size: var(--type-body-sm-size);
    color: var(--color-body);
    cursor: pointer;
  }
  .failures {
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
    background: var(--color-surface-card);
    position: relative;
    z-index: 1;
  }
  .failures--alert {
    border-color: var(--color-warning-border);
  }
  

  .failures--open {
    /* 대시보드가 스크롤하므로 줄어들지 않고, 목록 높이는 .failures__list가 정한다. */
    flex: none;
    display: flex;
    flex-direction: column;
  }
  .failures__toggle {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: var(--space-xxxs) var(--space-xs);
    width: 100%;
    padding: var(--space-xs) var(--space-sm);
    background: transparent;
    border: none;
    color: var(--color-ink);
    font-family: var(--font-sans);
    font-size: var(--type-title-sm-size);
    cursor: pointer;
    text-align: left;
  }
  .failures__chevron {
    color: var(--color-muted);
  }
  .failures__chevron--alert {
    color: var(--color-warning-text);
  }
  .failures__title {
    min-width: 0;
    overflow-wrap: anywhere;
    font-weight: var(--font-weight-strong);
    font-variant-numeric: tabular-nums;
    color: var(--color-body-strong);
  }
  .failures__title--alert {
    color: var(--color-warning-text);
  }
  .failures__hint {
    min-width: 0;
    overflow-wrap: anywhere;
    color: var(--color-muted);
    font-size: var(--type-body-sm-size);
  }
  .failures__list {
    list-style: none;
    margin: 0;
    padding: 0 var(--space-sm) var(--space-xs);
    flex: 1;
    min-height: 0;
    /* 기록이 많아도 대시보드 밖으로 밀려 잘리지 않게 목록 안에서 스크롤한다. */
    max-height: min(60dvh, 36rem);
    overflow-y: auto;
  }
  .failures__row {
    padding: var(--space-xs) 0;
    border-top: 1px solid var(--color-hairline);
    font-size: var(--type-body-sm-size);
    content-visibility: auto;
    contain-intrinsic-size: auto none auto 64px;
  }
  .failures__summary {
    display: flex;
    flex-wrap: wrap;
    min-width: 0;
    gap: var(--space-xs);
    align-items: baseline;
    width: 100%;
  }
  .failures__name {
    flex: 1 1 min(200px, 100%);
    min-width: 0;
    color: var(--color-ink);
    font-weight: var(--font-weight-strong);
    overflow-wrap: anywhere;
    user-select: text;
    -webkit-user-select: text;
  }
  .failures__reason-summary {
    flex: 1 1 100%;
    min-width: 0;
    color: var(--color-body);
    overflow-wrap: anywhere;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .failures__attempts {
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted);
    white-space: nowrap;
  }
  .failures__detail {
    margin-top: var(--space-xs);
    min-width: 0;
    padding: var(--space-xs);
    background: var(--color-canvas-soft);
    border-radius: var(--radius-md);
    border: 1px solid var(--color-hairline);
    user-select: text;
    -webkit-user-select: text;
  }
  .failures__detail-header {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    align-items: center;
    gap: var(--space-xs);
    margin-bottom: var(--space-xs);
    font-size: var(--type-body-sm-size);
  }
  .failures__detail-title {
    font-weight: var(--font-weight-strong);
    color: var(--color-muted);
  }
  .failures__log {
    margin: 0;
    max-height: min(40dvh, 24rem);
    overflow: auto;
    font-family: var(--font-mono);
    font-size: var(--type-caption-size);
    color: var(--color-ink);
    white-space: pre-wrap;
    word-break: break-all;
    user-select: text;
    -webkit-user-select: text;
  }
  .failures__pending {
    margin: 0;
    padding: var(--space-xxs) var(--space-sm) var(--space-xs);
    color: var(--color-muted);
    font-size: var(--type-body-sm-size);
  }
  .failures__page-info {
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-caption-size);
    color: var(--color-muted);
  }
</style>
