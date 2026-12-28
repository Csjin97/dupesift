<script lang="ts">
  import { goto } from "$app/navigation";
  import { page } from "$app/state";
  import { tick } from "svelte";
  import ModalDialog from "./ModalDialog.svelte";
  import Icon from "./Icon.svelte";
  import {
    BEST_COPY_MODE_OPTIONS,
    updateSettings,
    type BestCopyMode,
  } from "#lib/data/settings.ts";
  import { rescanDirectory, runCommand } from "#lib/ipc/rpc.ts";
  import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
  import { progressStore } from "#lib/stores/progressStore.svelte.ts";
  import { errorStore } from "#lib/stores/errorStore.svelte.ts";
  import { reviewBannerStore } from "#lib/stores/reviewBannerStore.ts";
  import { formatNumber } from "#lib/model/format.ts";
  import { t } from "#lib/i18n/index.ts";

  type CommandCategory = "search" | "navigate" | "actions" | "policy";

  interface CommandItem {
    id: string;
    category: CommandCategory;
    label: string;
    keywords: string;
    icon: string;
    badge?: string;
    run: () => void | Promise<void>;
  }

  let {
    open = $bindable(false),
  }: {
    open?: boolean;
  } = $props();

  const uid = $props.id();
  const titleId = `${uid}-title`;
  const listboxId = `${uid}-listbox`;

  let query = $state("");
  let activeIndex = $state(0);
  let busy = $state(false);
  let listEl = $state<HTMLDivElement | null>(null);

  const isRunning = $derived(progressStore.snapshot?.runState === "running");
  const activePolicy = $derived(settingsStore.current.bestCopyMode);

  $effect.pre(() => {
    if (open) {
      query = "";
      activeIndex = 0;
    }
  });

  async function runRescanAll(): Promise<void> {
    let folders = settingsStore.current.scanFolders;
    if (folders.length === 0) {
      await settingsStore.load();
      folders = settingsStore.current.scanFolders;
    }
    if (folders.length === 0) {
      await goto("/options");
      return;
    }
    for (const folder of folders) {
      await rescanDirectory(folder);
    }
    void progressStore.refreshAfterControl();
    errorStore.notify(
      { key: "cmd_palette.toast_rescan_all", params: { count: folders.length } },
      { severity: "success" },
    );
  }

  async function runToggleIndexing(): Promise<void> {
    const wasRunning = isRunning;
    await runCommand(wasRunning ? "pause" : "start");
    void progressStore.refreshAfterControl();
    errorStore.notify(
      { key: wasRunning ? "cmd_palette.toast_paused" : "cmd_palette.toast_resumed" },
      { severity: "success" },
    );
  }

  async function runOpenPolicyCleanup(): Promise<void> {
    if (page.url.pathname !== "/") {
      await goto("/");
      await tick();
    }
    if (typeof window !== "undefined") {
      const notHandled = window.dispatchEvent(
        new CustomEvent("dupesift:open-policy-cleanup", { cancelable: true }),
      );
      if (notHandled) {
        reviewBannerStore.requestPolicyCleanup();
      }
    }
  }

  async function runSwitchPolicy(mode: BestCopyMode): Promise<void> {
    const prev = settingsStore.current;
    const opt = BEST_COPY_MODE_OPTIONS.find((o) => o.value === mode);
    const label = opt ? t(opt.labelKey) : mode;
    if (prev.bestCopyMode === mode) {
      errorStore.notify(
        { key: "cmd_palette.toast_policy_already", params: { label } },
        { severity: "info" },
      );
      return;
    }
    settingsStore.update({ ...prev, bestCopyMode: mode });
    try {
      const saved = await updateSettings((current) => ({ ...current, bestCopyMode: mode }));
      settingsStore.update(saved);
      errorStore.notify(
        { key: "cmd_palette.toast_policy_changed", params: { label } },
        { severity: "success" },
      );
    } catch (err) {
      settingsStore.update(prev);
      throw err;
    }
  }

  const baseCommands = $derived.by((): CommandItem[] => {
    const items: CommandItem[] = [
      {
        id: "nav-dashboard",
        category: "navigate",
        label: t("cmd_palette.nav_dashboard"),
        keywords: t("cmd_palette.kw_dashboard"),
        icon: "all",
        run: () => goto("/dashboard"),
      },
      {
        id: "nav-review",
        category: "navigate",
        label: t("cmd_palette.nav_review"),
        keywords: t("cmd_palette.kw_review"),
        icon: "review",
        run: () => goto("/"),
      },
      {
        id: "nav-review-exact",
        category: "navigate",
        label: t("cmd_palette.nav_review_exact"),
        keywords: t("cmd_palette.kw_review_exact"),
        icon: "exact",
        run: () => goto("/?trust=EXACT"),
      },
      {
        id: "nav-review-reencode",
        category: "navigate",
        label: t("cmd_palette.nav_review_reencode"),
        keywords: t("cmd_palette.kw_review_reencode"),
        icon: "reencode",
        run: () => goto("/?trust=VERY_LIKELY"),
      },
      {
        id: "nav-review-possible",
        category: "navigate",
        label: t("cmd_palette.nav_review_possible"),
        keywords: t("cmd_palette.kw_review_possible"),
        icon: "possible",
        run: () => goto("/?trust=POSSIBLE"),
      },
      {
        id: "nav-redownloads",
        category: "navigate",
        label: t("cmd_palette.nav_redownloads"),
        keywords: t("cmd_palette.kw_redownloads"),
        icon: "trash",
        run: () => goto("/redownloads"),
      },
      {
        id: "nav-options",
        category: "navigate",
        label: t("cmd_palette.nav_options"),
        keywords: t("cmd_palette.kw_options"),
        icon: "options",
        run: () => goto("/options"),
      },
      {
        id: "action-policy-cleanup",
        category: "actions",
        label: t("cmd_palette.action_policy_cleanup"),
        keywords: t("cmd_palette.kw_policy_cleanup"),
        icon: "sliders",
        run: runOpenPolicyCleanup,
      },
      {
        id: "action-rescan-all",
        category: "actions",
        label: t("cmd_palette.action_rescan_all"),
        keywords: t("cmd_palette.kw_rescan_all"),
        icon: "reencode",
        run: runRescanAll,
      },
      {
        id: "action-toggle-indexing",
        category: "actions",
        label: isRunning ? t("cmd_palette.action_pause") : t("cmd_palette.action_resume"),
        keywords: t("cmd_palette.kw_toggle_indexing"),
        icon: isRunning ? "pause" : "play",
        run: runToggleIndexing,
      },
    ];

    const policyKw = t("cmd_palette.kw_policy");
    for (const opt of BEST_COPY_MODE_OPTIONS) {
      const modeLabel = t(opt.labelKey);
      items.push({
        id: `policy-${opt.value}`,
        category: "policy",
        label: t("cmd_palette.policy_prefix", { label: modeLabel }),
        keywords: `${policyKw} ${opt.value} ${modeLabel}`,
        icon: "sliders",
        badge: activePolicy === opt.value ? t("cmd_palette.active_badge") : undefined,
        run: () => runSwitchPolicy(opt.value),
      });
    }

    return items;
  });

  const filteredItems = $derived.by((): CommandItem[] => {
    const trimmed = query.trim();
    if (!trimmed) return baseCommands;
    const tokens = trimmed.toLowerCase().split(/\s+/).filter(Boolean);
    const matched = baseCommands.filter((item) => {
      const hay = `${item.label} ${item.keywords}`.toLowerCase();
      return tokens.every((tok) => hay.includes(tok));
    });
    const searchAction: CommandItem = {
      id: "search-review-query",
      category: "search",
      label: t("cmd_palette.search_in_review", { query: trimmed }),
      keywords: trimmed,
      icon: "search",
      run: () => goto(`/?q=${encodeURIComponent(trimmed)}&review=ALL`),
    };
    return [searchAction, ...matched];
  });

  const CATEGORY_ORDER: readonly CommandCategory[] = ["search", "navigate", "actions", "policy"];

  function categoryLabel(category: CommandCategory): string {
    switch (category) {
      case "search": return t("cmd_palette.group_search");
      case "navigate": return t("cmd_palette.group_navigate");
      case "actions": return t("cmd_palette.group_actions");
      case "policy": return t("cmd_palette.group_policy");
    }
  }

  const groupedItems = $derived.by(() => {
    const groups: Array<{
      category: CommandCategory;
      label: string;
      entries: Array<{ item: CommandItem; flatIndex: number }>;
    }> = [];
    for (const category of CATEGORY_ORDER) {
      const entries: Array<{ item: CommandItem; flatIndex: number }> = [];
      for (let i = 0; i < filteredItems.length; i += 1) {
        if (filteredItems[i].category === category) {
          entries.push({ item: filteredItems[i], flatIndex: i });
        }
      }
      if (entries.length > 0) {
        groups.push({ category, label: categoryLabel(category), entries });
      }
    }
    return groups;
  });

  $effect.pre(() => {
    if (activeIndex >= filteredItems.length) {
      activeIndex = Math.max(0, filteredItems.length - 1);
    }
  });

  function optionDomId(id: string): string {
    return `${uid}-opt-${id}`;
  }

  const activeOptionId = $derived(
    filteredItems[activeIndex] ? optionDomId(filteredItems[activeIndex].id) : undefined,
  );

  function scrollActiveIntoView(): void {
    const activeId = activeOptionId;
    if (!activeId || !listEl) return;
    const node = listEl.querySelector<HTMLElement>(`#${CSS.escape(activeId)}`);
    node?.scrollIntoView?.({ block: "nearest" });
  }

  async function executeItem(item: CommandItem): Promise<void> {
    if (busy) return;
    busy = true;
    open = false;
    try {
      await item.run();
    } catch (err) {
      errorStore.reportError(err);
    } finally {
      busy = false;
    }
  }

  function handleInputKeydown(event: KeyboardEvent): void {
    const len = filteredItems.length;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      if (len > 0) {
        activeIndex = (activeIndex + 1) % len;
        void tick().then(scrollActiveIntoView);
      }
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      if (len > 0) {
        activeIndex = (activeIndex - 1 + len) % len;
        void tick().then(scrollActiveIntoView);
      }
      return;
    }
    if (event.key === "Home") {
      event.preventDefault();
      activeIndex = 0;
      void tick().then(scrollActiveIntoView);
      return;
    }
    if (event.key === "End") {
      event.preventDefault();
      if (len > 0) {
        activeIndex = len - 1;
        void tick().then(scrollActiveIntoView);
      }
      return;
    }
    if (event.key === "Enter" && !event.isComposing) {
      const target = filteredItems[activeIndex];
      if (target) {
        event.preventDefault();
        void executeItem(target);
      }
    }
  }
</script>

<ModalDialog bind:open {busy} {titleId} class="cmd-palette" testId="command-palette">
  <h2 id={titleId} class="sr-only">{t("cmd_palette.title")}</h2>
  <div class="cmd-palette__search">
    <span class="cmd-palette__search-icon" aria-hidden="true"><Icon name="search" /></span>
    <input
      type="search"
      class="cmd-palette__input"
      role="combobox"
      aria-expanded="true"
      aria-controls={listboxId}
      aria-activedescendant={activeOptionId}
      aria-autocomplete="list"
      aria-label={t("cmd_palette.search_aria")}
      placeholder={t("cmd_palette.placeholder")}
      autocomplete="off"
      spellcheck="false"
      data-initial-focus
      data-testid="command-palette-input"
      bind:value={query}
      onkeydown={handleInputKeydown}
    />
    <kbd class="cmd-palette__kbd" aria-hidden="true">Esc</kbd>
  </div>

  <div
    id={listboxId}
    class="cmd-palette__list"
    role="listbox"
    aria-label={t("cmd_palette.results_aria")}
    bind:this={listEl}
  >
    {#if groupedItems.length === 0}
      <p class="cmd-palette__empty">{t("cmd_palette.empty")}</p>
    {:else}
      {#each groupedItems as group (group.category)}
        {@const groupLabelId = `${uid}-grp-${group.category}`}
        <div class="cmd-palette__group" role="group" aria-labelledby={groupLabelId}>
          <div id={groupLabelId} class="cmd-palette__group-label" role="presentation">
            {group.label}
          </div>
          {#each group.entries as entry (entry.item.id)}
            {@const isActive = entry.flatIndex === activeIndex}
            <button
              type="button"
              role="option"
              id={optionDomId(entry.item.id)}
              class="cmd-palette__item"
              class:cmd-palette__item--active={isActive}
              aria-selected={isActive}
              tabindex="-1"
              data-testid={`cmd-item-${entry.item.id}`}
              onpointerenter={() => (activeIndex = entry.flatIndex)}
              onclick={() => void executeItem(entry.item)}
            >
              <span class="cmd-palette__item-icon" aria-hidden="true">
                <Icon name={entry.item.icon} />
              </span>
              <span class="cmd-palette__item-label" title={entry.item.label}>{entry.item.label}</span>
              {#if entry.item.badge}
                <span class="cmd-palette__item-badge">{entry.item.badge}</span>
              {/if}
            </button>
          {/each}
        </div>
      {/each}
    {/if}
  </div>

  <footer class="cmd-palette__foot">
    <span class="cmd-palette__hint">{t("cmd_palette.hint_nav")}</span>
    <span class="cmd-palette__count" role="status" aria-live="polite">
      {t("cmd_palette.results_count", { count: formatNumber(filteredItems.length) })}
    </span>
  </footer>
</ModalDialog>

<style>
  :global(dialog.cmd-palette) {
    width: min(560px, calc(100% - var(--space-sm) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
    max-height: calc(100dvh - min(12dvh, 96px) - var(--space-sm) - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px));
    padding: 0;
    gap: 0;
    overflow: hidden;
    margin: min(12dvh, 96px) auto auto;
    background: var(--color-canvas-elevated);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-xl);
    box-shadow: var(--shadow-float);
  }
  .cmd-palette__search {
    display: flex;
    align-items: center;
    flex-shrink: 0;
    gap: 10px;
    padding: 12px 16px;
    border-bottom: 1px solid var(--color-hairline);
    background: var(--color-canvas-soft);
  }
  .cmd-palette__search-icon {
    display: inline-flex;
    color: var(--color-muted);
    font-size: 1.05em;
    flex: none;
  }
  .cmd-palette__input {
    flex: 1;
    min-width: 0;
    border: 0;
    background: transparent;
    color: var(--color-ink);
    font-size: var(--control-font-size);
    line-height: 1.4;
    padding: 4px 0;
  }
  .cmd-palette__input:focus-visible {
    outline: none;
  }
  .cmd-palette__kbd {
    flex: none;
    padding: 2px 6px;
    border-radius: var(--radius-xs);
    border: 1px solid var(--color-hairline-strong);
    background: var(--color-surface-card);
    color: var(--color-muted);
    font-family: var(--font-mono);
    font-size: var(--type-caption-uppercase-size);
  }
  .cmd-palette__list {
    flex: 1 1 auto;
    min-height: 0;
    max-height: min(52dvh, 380px);
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: var(--space-xxs);
    display: flex;
    flex-direction: column;
    gap: var(--space-xxs);
  }
  .cmd-palette__group {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .cmd-palette__group-label {
    padding: 6px 10px 4px;
    color: var(--color-muted-soft);
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--font-weight-strong);
    letter-spacing: var(--type-caption-uppercase-tracking);
    text-transform: var(--type-caption-uppercase-transform);
  }
  .cmd-palette__item {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    min-height: 38px;
    padding: 8px 10px;
    border: 1px solid transparent;
    border-radius: var(--radius-md);
    background: transparent;
    color: var(--color-body);
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-display);
    text-align: left;
    cursor: pointer;
    transition: background-color 120ms ease-out, color 120ms ease-out, border-color 120ms ease-out;
  }
  .cmd-palette__item--active {
    background: var(--color-surface-hover);
    color: var(--color-ink);
    border-color: var(--color-hairline-strong);
  }
  .cmd-palette__item-icon {
    display: inline-flex;
    flex: none;
    color: var(--color-muted);
    font-size: 1.05em;
  }
  .cmd-palette__item--active .cmd-palette__item-icon {
    color: var(--color-info-text);
  }
  .cmd-palette__item-label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .cmd-palette__item-badge {
    flex: none;
    padding: 1px 8px;
    border-radius: var(--radius-full);
    background: var(--color-info-bg);
    border: 1px solid var(--color-info-border);
    color: var(--color-info-text);
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--font-weight-strong);
  }
  .cmd-palette__empty {
    margin: 0;
    padding: var(--space-sm);
    text-align: center;
    color: var(--color-muted);
    font-size: var(--type-body-sm-size);
  }
  .cmd-palette__foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-shrink: 0;
    flex-wrap: wrap;
    gap: var(--space-xxs) var(--space-xs);
    padding: 8px 14px;
    border-top: 1px solid var(--color-hairline);
    background: var(--color-canvas-soft);
    color: var(--color-muted-soft);
    font-size: var(--type-caption-size);
  }
  .cmd-palette__count {
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
  }
  @media (pointer: coarse), (max-width: 720px) {
    .cmd-palette__item {
      min-height: 44px;
    }
  }
</style>
