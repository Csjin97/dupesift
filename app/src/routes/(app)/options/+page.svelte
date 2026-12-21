<script lang="ts">
  import { isPlainEnter } from "#lib/model/keyboard.ts";
  import { t, localeStore, type Locale } from "#lib/i18n/index.ts";
  import { onMount } from "svelte";
  import { delayedFlag } from "#lib/model/delayed-flag.svelte.ts";
  import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
  import {
    loadSettings,
    updateSettings,
    defaultLogFilterStatus,
    CPU_THROTTLE_OPTIONS,
    BEST_COPY_MODE_OPTIONS,
    DEFAULT_DECODE_FILE_BUDGET_MINUTES,
    DECODE_FILE_BUDGET_MINUTES_MAX,
    type Settings,
    type CpuThrottle,
    type BestCopyMode,
    type LogLevel,
    type LogFilterStatus,
    type HwaccelDevice,
    addScanFolder,
    removeScanFolder,
    listHwaccelDevices,
  } from "#lib/data/settings.ts";
  import {
    pickFolder,
    rescanDirectory,
    forceRescanDirectory,
    runCommand as invokeRunCommand,
    setPrecisePaused,
  } from "#lib/ipc/rpc.ts";
  import { shutdownStore } from "#lib/stores/shutdownStore.svelte.ts";
  import { progressStore } from "#lib/stores/progressStore.svelte.ts";
  import { normalizeError } from "#lib/errors/normalizeError.ts";
  import { formatNumber } from "#lib/model/format.ts";
  import ConfirmDialog from "#lib/components/ConfirmDialog.svelte";
  import "#lib/components/options/options-shared.css";
  import OptionsSecuritySection from "#lib/components/options/OptionsSecuritySection.svelte";
  import OptionsInfoSection from "#lib/components/options/OptionsInfoSection.svelte";

  let folders = $state<string[]>([]);
  let newFolder = $state("");
  let excludePattern = $state("");
  let excludes = $state<string[]>([]);
  let autoIndex = $state(true);
  let startOnBoot = $state(false);
  let cpuThrottle = $state<CpuThrottle>("balanced");
  let bestCopyMode = $state<BestCopyMode>("archival");
  let folderMatchMode = $state<"all" | "across_roots_only">("all");
  let workerCount = $state<number | null>(null);
  let cpuCores = $state(1);

  let learnedAnalysisEnabled = $state(false);
  let decodeFileBudgetMinutes = $state(DEFAULT_DECODE_FILE_BUDGET_MINUTES);
  let indexingEnabled = $state(true);
  let hwaccelDecode = $state(false);
  let gpuInference = $state(false);
  /** null is automatic (the system default adapter / first render node). */
  let hwaccelDevice = $state<string | null>(null);
  let hwaccelDevices = $state<HwaccelDevice[]>([]);
  let hwaccelDevicesLoaded = $state(false);
  let logLevel = $state<LogLevel | null>(null);
  let logFilter = $state<LogFilterStatus>(defaultLogFilterStatus());

  let loaded = $state(false);
  let loadFailed = $state(false);
  // 빠른 조회에 "불러오는 중"이 깜빡이지 않게 늦게 띄운다(DESIGN.md "상태 화면").
  const showLoading = delayedFlag(() => !loaded && !loadFailed);
  let saveState = $state<"idle" | "saving" | "saved" | "error">("idle");
  let saveNotice = $state("");
  let saveError = $state("");
  let pendingSaveCount = $state(0);
  const saving = $derived(pendingSaveCount > 0);
  let saveGeneration = 0;
  let persistRequestId = 0;
  let settingsLoadGen = 0;
  let rescanBusy = $state(false);
  let rescanMessage = $state("");

  // Precise scan progress & pause/resume
  const isPrecisePaused = $derived(progressStore.snapshot?.precisePaused ?? false);
  let pauseBusy = $state(false);
  let precisePauseError = $state("");

  const precisePending = $derived(progressStore.snapshot?.precisePending ?? 0);
  const preciseDone = $derived(progressStore.snapshot?.preciseDone ?? 0);
  const preciseFailed = $derived(progressStore.snapshot?.preciseFailed ?? 0);
  const preciseTotal = $derived(preciseDone + precisePending + preciseFailed);
  const precisePhase = $derived(progressStore.snapshot?.precisePhase ?? "idle");
  const preciseUnavailableReason = $derived(
    progressStore.snapshot?.preciseUnavailableReason ?? null,
  );
  const gpuInferenceFallbackReason = $derived(
    progressStore.snapshot?.gpuInferenceFallbackReason ?? null,
  );

  async function togglePause(): Promise<void> {
    if (pauseBusy) return;
    pauseBusy = true;
    precisePauseError = "";
    try {
      await setPrecisePaused(!isPrecisePaused);
      await progressStore.refreshAfterControl();
    } catch (err) {
      precisePauseError = t("options.precise_pause_failed", { error: normalizeError(err).message });
    } finally {
      pauseBusy = false;
    }
  }

  let confirmedSettings: Settings | null = null;
  const fieldPersistGen = new Map<keyof Settings, number>();

  function applyField(field: keyof Settings, settings: Settings): void {
    switch (field) {
      case "scanFolders": folders = settings.scanFolders; break;
      case "excludeRules": excludes = settings.excludeRules; break;
      case "autoIndex": autoIndex = settings.autoIndex; break;
      case "runOnBoot": startOnBoot = settings.runOnBoot; break;
      case "cpuThrottle": cpuThrottle = settings.cpuThrottle; break;
      case "bestCopyMode": bestCopyMode = settings.bestCopyMode; break;
      case "folderMatchMode": folderMatchMode = settings.folderMatchMode; break;
      case "workerCount": workerCount = settings.workerCount; break;
      case "cpuCores": cpuCores = settings.cpuCores; break;
      case "learnedAnalysisEnabled":
        learnedAnalysisEnabled = settings.learnedAnalysisEnabled;
        break;
      case "decodeFileBudgetMinutes": decodeFileBudgetMinutes = settings.decodeFileBudgetMinutes; break;
      case "indexingEnabled": indexingEnabled = settings.indexingEnabled; break;
      case "hwaccelDecode": hwaccelDecode = settings.hwaccelDecode; break;
      case "gpuInference": gpuInference = settings.gpuInference; break;
      case "hwaccelDevice": hwaccelDevice = settings.hwaccelDevice; break;
      case "logLevel": logLevel = settings.logLevel; break;
      case "logFilter": logFilter = settings.logFilter; break;
    }
  }

  function applyLocal(settings: Settings): void {
    folders = settings.scanFolders;
    excludes = settings.excludeRules;
    autoIndex = settings.autoIndex;
    startOnBoot = settings.runOnBoot;
    cpuThrottle = settings.cpuThrottle;
    bestCopyMode = settings.bestCopyMode;
    folderMatchMode = settings.folderMatchMode;
    workerCount = settings.workerCount;
    cpuCores = settings.cpuCores;
    learnedAnalysisEnabled = settings.learnedAnalysisEnabled;
    decodeFileBudgetMinutes = settings.decodeFileBudgetMinutes;
    indexingEnabled = settings.indexingEnabled;
    hwaccelDecode = settings.hwaccelDecode;
    gpuInference = settings.gpuInference;
    hwaccelDevice = settings.hwaccelDevice;
    logLevel = settings.logLevel;
    logFilter = settings.logFilter;
  }

  function apply(settings: Settings): void {
    fieldPersistGen.clear();
    confirmedSettings = settings;
    settingsStore.update(settings);
    applyLocal(settings);
  }

  function current(): Settings {
    return {
      scanFolders: folders,
      excludeRules: excludes,
      autoIndex,
      runOnBoot: startOnBoot,
      cpuThrottle,
      bestCopyMode,
      folderMatchMode,
      workerCount,
      cpuCores,
      learnedAnalysisEnabled,
      decodeFileBudgetMinutes,
      indexingEnabled,
      hwaccelDecode,
      gpuInference,
      hwaccelDevice,
      logLevel,
      logFilter,
    };
  }

  function onFileBudgetChange(e: Event): void {
    decodeFileBudgetMinutes = Number((e.currentTarget as HTMLInputElement).value);
    void persist("decodeFileBudgetMinutes");
  }

  function onLearnedAnalysisChange(): void {
    void persist("learnedAnalysisEnabled");
  }

  function autoWorkerCount(): number {
    return Math.max(1, cpuCores);
  }

  function onWorkerAutoToggle(e: Event): void {
    const auto = (e.currentTarget as HTMLInputElement).checked;
    workerCount = auto ? null : autoWorkerCount();
    void persist("workerCount");
  }

  function onWorkerCountInput(e: Event): void {
    const n = Number((e.currentTarget as HTMLInputElement).value);
    workerCount = Math.min(cpuCores, Math.max(1, Math.round(n)));
  }

  function onWorkerCountChange(e: Event): void {
    const n = Number((e.currentTarget as HTMLInputElement).value);
    workerCount = Math.min(cpuCores, Math.max(1, Math.round(n)));
    void persist("workerCount");
  }

  async function reloadSettings(): Promise<void> {
    const gen = ++settingsLoadGen;
    loaded = false;
    loadFailed = false;
    try {
      const next = await loadSettings();
      if (!mounted || gen !== settingsLoadGen) return;
      apply(next);
      saveState = "idle";
      saveNotice = "";
      saveError = "";
    } catch (err) {
      if (!mounted || gen !== settingsLoadGen) return;
      loadFailed = true;
      saveState = "error";
      saveNotice = "";
      saveError = t("options.load_error", { error: normalizeError(err).message });
      applyLocal(confirmedSettings ?? settingsStore.current);
    } finally {
      if (mounted && gen === settingsLoadGen) {
        loaded = true;
      }
    }
  }

  let mounted = true;
  onMount(() => {
    mounted = true;
    void reloadSettings();
    void loadHwaccelDevices();
    return () => {
      mounted = false;
      settingsLoadGen += 1;
    };
  });

  function beginSave(): number {
    pendingSaveCount += 1;
    saveState = "saving";
    saveNotice = "";
    saveError = "";
    return ++saveGeneration;
  }

  function finishSaveSuccess(gen: number): void {
    pendingSaveCount = Math.max(0, pendingSaveCount - 1);
    if (pendingSaveCount === 0 && gen === saveGeneration) {
      saveState = "saved";
    }
  }

  function finishSaveError(gen: number, message: string): void {
    pendingSaveCount = Math.max(0, pendingSaveCount - 1);
    saveState = "error";
    saveError = message;
    if (gen === saveGeneration) {
      saveNotice = "";
    }
  }

  async function persist(field: keyof Settings): Promise<void> {
    if (!loaded || loadFailed) return;
    const requestId = ++persistRequestId;
    fieldPersistGen.set(field, requestId);
    const value = current()[field];
    const gen = beginSave();
    try {
      const saved = await updateSettings((fresh) => ({
        ...fresh,
        [field]: value,
      }));
      confirmedSettings = saved;
      settingsStore.update(saved);
      if (fieldPersistGen.get(field) === requestId) {
        fieldPersistGen.delete(field);
        applyField(field, saved);
      }
      cpuCores = saved.cpuCores;
      finishSaveSuccess(gen);
    } catch (err) {
      if (fieldPersistGen.get(field) === requestId) {
        fieldPersistGen.delete(field);
        if (confirmedSettings !== null) {
          applyField(field, confirmedSettings);
        }
      }
      finishSaveError(gen, t("options.save_error", { error: normalizeError(err).message }));
    }
  }

  async function addFolderPath(path: string): Promise<boolean> {
    if (resettingLibrary || !path.trim()) return false;
    const gen = beginSave();
    try {
      const saved = await addScanFolder(path);
      folders = saved.scanFolders;
      confirmedSettings = saved;
      settingsStore.update(saved);
      loadFailed = false;
      rescanMessage = t("options.folder_added_notice");
      finishSaveSuccess(gen);
      return true;
    } catch (err) {
      finishSaveError(gen, t("options.save_error", { error: normalizeError(err).message }));
      return false;
    }
  }

  async function addFolder(): Promise<void> {
    const trimmed = newFolder.trim();
    if (!trimmed) return;
    if (await addFolderPath(trimmed)) {
      newFolder = "";
    }
  }

  async function browseFolder(): Promise<void> {
    if (resettingLibrary) return;
    let picked: string | null = null;
    try {
      picked = await pickFolder(newFolder || undefined);
    } catch (err) {
      saveState = "error";
      saveNotice = "";
      saveError = t("options.browse_folder_error", { error: normalizeError(err).message });
      return;
    }
    if (picked && (await addFolderPath(picked))) {
      newFolder = "";
    }
  }

  let removeOpen = $state(false);
  let removeTarget = $state("");
  async function removeFolder(path: string): Promise<void> {
    if (resettingLibrary || !folders.includes(path)) return;
    const gen = beginSave();
    try {
      const saved = await removeScanFolder(path);
      folders = saved.scanFolders;
      confirmedSettings = saved;
      settingsStore.update(saved);
      loadFailed = false;
      finishSaveSuccess(gen);
    } catch (err) {
      finishSaveError(gen, t("options.save_error", { error: normalizeError(err).message }));
    }
  }

  let forceRescanTargets = $state<string[]>([]);
  let forceRescanOpen = $state(false);

  async function requestRescan(paths: string[], force: boolean): Promise<void> {
    if (rescanBusy || saving || loadFailed || paths.length === 0) return;
    const targets = [...new Set(paths)];
    if (force) {
      forceRescanTargets = targets;
      forceRescanOpen = true;
      return;
    }
    await runRescan(targets, false);
  }

  async function runRescan(targets: string[], force: boolean): Promise<void> {
    if (rescanBusy || saving || loadFailed || targets.length === 0) return;
    rescanBusy = true;
    rescanMessage = t("options.rescan_requesting");
    const failures: string[] = [];
    let accepted = 0;
    try {
      for (const path of targets) {
        if (!mounted) return;
        if (!folders.includes(path)) continue;
        try {
          await (force ? forceRescanDirectory(path) : rescanDirectory(path));
          accepted += 1;
        } catch (err) {
          failures.push(`${path}: ${normalizeError(err).message}`);
        }
      }
      if (!mounted) return;
      rescanMessage = t("options.rescan_accepted", { accepted });
      if (failures.length > 0) rescanMessage += t("options.rescan_failures", { errors: failures.join(" / ") });
    } finally {
      rescanBusy = false;
    }
  }

  function addExclude(): void {
    if (resettingLibrary) return;
    const trimmed = excludePattern.trim();
    if (trimmed && !excludes.includes(trimmed)) {
      excludes = [...excludes, trimmed];
      void persist("excludeRules");
    }
    excludePattern = "";
  }

  function removeExclude(pattern: string): void {
    if (resettingLibrary) return;
    excludes = excludes.filter((e) => e !== pattern);
    void persist("excludeRules");
  }

  async function loadHwaccelDevices(): Promise<void> {
    try {
      const devices = await listHwaccelDevices();
      if (!mounted) return;
      hwaccelDevices = devices;
    } catch {
      if (!mounted) return;
      hwaccelDevices = [];
    } finally {
      if (mounted) hwaccelDevicesLoaded = true;
    }
  }

  function onHwaccelDeviceChange(e: Event): void {
    const value = (e.currentTarget as HTMLSelectElement).value;
    hwaccelDevice = value === "" ? null : value;
    void persist("hwaccelDevice");
  }

  let resettingLibrary = $state(false);
  let resetOpen = $state(false);
  async function resetLibraryFromOptions(): Promise<void> {
    if (resettingLibrary || rescanBusy || saving) return;
    resettingLibrary = true;
    let paused = false;
    try {
      await progressStore.pause();
      paused = true;
      await invokeRunCommand("reset");
      progressStore.clearSnapshot();
      await reloadSettings();
      rescanMessage = t("options.reset_done");
    } catch (err) {
      saveState = "error";
      saveError = t("options.reset_error", { error: normalizeError(err).message });
    } finally {
      if (paused) await progressStore.resume();
      resettingLibrary = false;
    }
  }

  function reportSavedNotice(message: string): void {
    saveState = "saved";
    saveError = "";
    saveNotice = message;
  }

  const SETTINGS_SECTIONS = [
    { id: "library", key: "options.nav_library" as const },
    { id: "scan", key: "options.nav_scan" as const },
    { id: "performance", key: "options.nav_performance" as const },
    { id: "general", key: "options.nav_general" as const },
    { id: "security", key: "options.nav_security" as const },
    { id: "info", key: "options.nav_info" as const },
  ];
  const SECTION_ALIASES: Record<string, string> = {
    folders: "library",
    exclusions: "library",
    "folder-match": "library",
    presets: "scan",
    kinds: "scan",
    "best-copy": "scan",
    language: "general",
    background: "general",
    privacy: "security",
    auth: "security",
    learned: "info",
    "operation-artifacts": "info",
    diagnostics: "info",
    licenses: "info",
  };
  let activeSection = $state("library");
  let optionsScrollEl: HTMLDivElement | null = $state(null);

  function resolveSectionFromHash(hash: string): string | null {
    const id = hash.replace(/^#/, "");
    if (!id) return null;
    if (SETTINGS_SECTIONS.some((s) => s.id === id)) return id;
    return SECTION_ALIASES[id] ?? null;
  }

  onMount(() => {
    let hashLockUntil = 0;
    const syncHash = () => {
      const rawId = window.location.hash.replace(/^#/, "");
      const matched = resolveSectionFromHash(window.location.hash);
      if (matched) {
        activeSection = matched;
        hashLockUntil = performance.now() + 400;
      }
      if (rawId && typeof requestAnimationFrame !== "undefined") {
        requestAnimationFrame(() => {
          document.getElementById(rawId)?.scrollIntoView?.({ block: "start" });
        });
      }
    };
    syncHash();
    window.addEventListener("hashchange", syncHash);

    let observer: IntersectionObserver | null = null;
    if (typeof IntersectionObserver !== "undefined" && optionsScrollEl) {
      const targets = SETTINGS_SECTIONS.map((s) => document.getElementById(s.id)).filter(
        (el): el is HTMLElement => el !== null,
      );
      if (targets.length > 0) {
        observer = new IntersectionObserver(
          (entries) => {
            if (performance.now() < hashLockUntil) return;
            const visible = entries
              .filter((e) => e.isIntersecting)
              .sort((a, b) => a.boundingClientRect.top - b.boundingClientRect.top);
            if (visible[0]?.target.id) {
              activeSection = visible[0].target.id;
            }
          },
          { root: optionsScrollEl, rootMargin: "-10% 0px -70% 0px", threshold: 0 },
        );
        for (const target of targets) observer.observe(target);
      }
    }

    return () => {
      observer?.disconnect();
      window.removeEventListener("hashchange", syncHash);
    };
  });
</script>

<svelte:head><title>{t("nav.options")} · dupesift</title></svelte:head>
<div class="options" bind:this={optionsScrollEl}>
  <header class="options__header">
    <div>
      <h1 class="page-title">{t("options.title")}</h1>
      <p class="options__subtitle">{t("options.subtitle")}</p>
    </div>
  </header>
  <div
    class="options__save-status"
    class:options__save-status--idle={saveState === "idle"}
    role={saveState === "error" ? "alert" : "status"}
    aria-live={saveState === "error" ? "assertive" : "polite"}
    aria-atomic="true"
  >
    {#if saveState !== "idle"}
      <div class="options__save-pill" class:options__save-pill--error={saveState === "error"}>
        <span class="options__save-dot" aria-hidden="true"></span>
        {#if saveState === "saving"}
          <span data-testid="save-status">{t("options.saving")}</span>
        {:else if saveState === "saved"}
          <span data-testid="save-status">{saveNotice || t("options.saved_default")}</span>
        {:else if saveState === "error"}
          <span data-testid="save-status">{saveError}</span>
        {/if}
      </div>
    {/if}
  </div>

  <div class="settings-layout">
    <nav class="settings-nav" aria-label={t("options.nav_label")}>
      {#each SETTINGS_SECTIONS as sec (sec.id)}
        <a
          href="#{sec.id}"
          aria-current={activeSection === sec.id ? "location" : undefined}
          onclick={() => (activeSection = sec.id)}
        >{t(sec.key)}</a>
      {/each}
    </nav>
    <div class="options__content" aria-busy={!loaded}>
      {#if loadFailed}
        <div class="opt-card opt-card--error" role="alert">
          <p class="opt-error">{saveError}</p>
          <button class="btn btn--outline" type="button" onclick={() => void reloadSettings()}>
            {t("options.reload")}
          </button>
        </div>
      {:else if !loaded && showLoading.current}
        <div class="opt-card" role="status">{t("options.loading")}</div>
      {/if}
      <div class="options__cards" class:options__cards--loading={!loaded && !loadFailed} class:options__cards--disabled={loadFailed} inert={!loaded || loadFailed}>
        <!-- 1. LIBRARY -->
        <section class="opt-card" id="library">
          <div id="folders"></div>
          <h2>{t("options.folders_title")}</h2>
          <div class="opt-row">
            <label for="new-folder-input" class="sr-only">{t("options.folder_placeholder")}</label>
            <input
              id="new-folder-input"
              class="input"
              type="text"
              spellcheck="false"
              autocomplete="off"
              autocorrect="off"
              autocapitalize="none"
              enterkeyhint="done"
              bind:value={newFolder}
              placeholder={t("options.folder_placeholder")}
              onkeydown={(e) => isPlainEnter(e) && addFolder()}
            />
            <button class="btn btn--outline" type="button" disabled={resettingLibrary} onclick={browseFolder}>{t("options.browse_btn")}</button>
            <button class="btn btn--outline btn--add" type="button" disabled={resettingLibrary} onclick={() => void addFolder()}>{t("options.add_btn")}</button>
          </div>
          {#if folders.length === 0}
            <p class="opt-empty">{t("options.no_folders_hint")}</p>
          {:else}
            <ul class="opt-list">
              {#each folders as folder (folder)}
                <li>
                  <span class="opt-folder-path" translate="no" title={folder}>{folder}</span>
                  <div class="opt-list__actions">
                    <button class="btn btn--ghost" type="button" disabled={rescanBusy || saving || resettingLibrary} onclick={() => void requestRescan([folder], false)}>{t("options.rescan_btn")}</button>
                    <button class="btn btn--ghost" type="button" disabled={rescanBusy || saving || resettingLibrary} onclick={() => void requestRescan([folder], true)}>{t("options.rescan_force_btn")}</button>
                    <button class="btn btn--ghost" type="button" disabled={resettingLibrary}
                      onclick={() => { removeTarget = folder; removeOpen = true; }}>{t("options.remove_folder")}</button>
                  </div>
                </li>
              {/each}
            </ul>
            <div class="opt-row opt-row--rescan-all">
              <button class="btn btn--outline" type="button" disabled={rescanBusy || saving} onclick={() => void requestRescan(folders, false)}>{t("options.rescan_all_btn")}</button>
              <button
                class="btn btn--outline"
                type="button"
                title={t("options.rescan_force_all_title")}
                disabled={rescanBusy || saving}
                onclick={() => void requestRescan(folders, true)}
              >{t("options.rescan_force_all_btn")}</button>
            </div>
          {/if}
          <div class="opt-row opt-row--danger-zone">
            <button
              class="btn btn--caution"
              type="button"
              title={t("options.reset_library_title")}
              disabled={resettingLibrary || rescanBusy || saving}
              aria-busy={resettingLibrary}
              onclick={() => (resetOpen = true)}
            >{t("options.reset_library")}</button>
          </div>
          <ConfirmDialog
            bind:open={removeOpen}
            title={t("options.remove_folder_title")}
            description={t("options.remove_folder_detail", { path: removeTarget })}
            confirmLabel={t("options.remove_folder")}
            onconfirm={() => void removeFolder(removeTarget)}
          />
          <ConfirmDialog
            bind:open={forceRescanOpen}
            title={t("options.rescan_force_btn")}
            description={t("options.rescan_confirm", { count: forceRescanTargets.length })}
            confirmLabel={t("options.rescan_force_btn")}
            onconfirm={() => void runRescan(forceRescanTargets, true)}
          />
          <ConfirmDialog
            bind:open={resetOpen}
            title={t("options.reset_library")}
            description={t("options.reset_confirm")}
            confirmLabel={t("options.reset_library")}
            destructive
            acknowledge={t("options.reset_ack")}
            onconfirm={() => void resetLibraryFromOptions()}
          />
          {#if rescanMessage}
            <p role="status">{rescanMessage} <a href="/dashboard">{t("options.goto_dashboard")}</a></p>
          {/if}

          <!-- Exclusions subcard -->
          <div id="exclusions" class="opt-subcard">
            <h3 class="opt-subcard__title">{t("options.exclusions_title")}</h3>
            <p class="opt-empty">{t("options.exclusions_desc")}</p>
            <div class="opt-row">
              <label for="exclude-pattern-input" class="sr-only">{t("options.exclusions_placeholder")}</label>
              <input
                id="exclude-pattern-input"
                class="input"
                type="text"
                spellcheck="false"
                autocomplete="off"
                autocorrect="off"
                autocapitalize="none"
                enterkeyhint="done"
                bind:value={excludePattern}
                placeholder={t("options.exclusions_placeholder")}
                onkeydown={(e) => isPlainEnter(e) && addExclude()}
              />
              <button class="btn btn--outline btn--add" type="button" disabled={resettingLibrary} onclick={addExclude}>{t("options.add_btn")}</button>
            </div>
            {#if excludes.length === 0}
              <p class="opt-empty">{t("options.no_exclusions_hint")}</p>
            {:else}
              <ul class="opt-list">
                {#each excludes as pattern (pattern)}
                  <li>
                    <span class="opt-folder-path" translate="no" title={pattern}>{pattern}</span>
                    <div class="opt-list__actions">
                      <button class="btn btn--ghost" type="button" disabled={resettingLibrary} onclick={() => removeExclude(pattern)}>{t("options.delete_btn")}</button>
                    </div>
                  </li>
                {/each}
              </ul>
            {/if}
          </div>

          <!-- Folder match mode subcard -->
          <div id="folder-match" class="opt-subcard">
            <h3 class="opt-subcard__title">{t("options.folder_match_title")}</h3>
            <label class="opt-field opt-field--inline">
              <span class="opt-field__copy">
                <strong>{t("options.folder_match_scope")}</strong>
                <small>{folderMatchMode === "across_roots_only" ? t("options.folder_match_hint") : t("options.folder_match_hint_all")}</small>
              </span>
              <select class="input" data-testid="folder-match-mode" bind:value={folderMatchMode} onchange={() => persist("folderMatchMode")}>
                <option value="all">{t("options.folder_match_all")}</option>
                <option value="across_roots_only">{t("options.folder_match_across_only")}</option>
              </select>
            </label>
          </div>
        </section>

        <!-- 2. SCAN -->
        <section class="opt-card" id="scan">
          <div id="presets"></div>
          <div id="kinds"></div>
          <h2>{t("options.scan_title")}</h2>
          <p class="opt-empty">{t("options.scan_desc")}</p>

          <label class="opt-toggle learned-toggle">
            <input
              type="checkbox"
              data-testid="learned-analysis-toggle"
              bind:checked={learnedAnalysisEnabled}
              onchange={onLearnedAnalysisChange}
            />
            <span class="learned-toggle__copy">
              <span class="learned-toggle__top">
                <strong>{t("options.learned_analysis_title")}</strong>
                <span class="learned-toggle__badge">{t("options.learned_analysis_badge")}</span>
              </span>
              <small>{t("options.learned_analysis_desc")}</small>
              {#if !learnedAnalysisEnabled}
                <small>{t("options.learned_backfill_notice")}</small>
              {/if}
            </span>
          </label>

          <!-- Learned analysis progress & control when enabled or progress exists -->
          {#if learnedAnalysisEnabled || preciseTotal > 0}
            <div class="opt-subcard precise-progress" data-testid="precise-progress">
              <div class="precise-progress__header">
                <div class="precise-progress__title-wrap">
                  <h3 class="opt-subcard__title">{t("options.precise_progress_title")}</h3>
                  <span
                    class="precise-phase-badge precise-phase-badge--{precisePhase}"
                    data-testid={`precise-phase-${precisePhase}`}
                  >
                    {#if precisePhase === "extracting"}
                      {t("options.precise_phase_extracting")}
                    {:else if precisePhase === "verifying"}
                      {t("options.precise_phase_verifying")}
                    {:else if precisePhase === "unavailable"}
                      {t("options.precise_phase_unavailable")}
                    {:else}
                      {t("options.precise_phase_idle")}
                    {/if}
                  </span>
                </div>
                <button
                  class="btn btn--outline"
                  type="button"
                  data-testid="precise-pause-resume"
                  disabled={pauseBusy}
                  onclick={togglePause}
                >
                  {isPrecisePaused ? t("options.precise_resume") : t("options.precise_pause")}
                </button>
              </div>
              {#if precisePauseError}
                <p class="opt-error" role="alert" data-testid="precise-pause-error">{precisePauseError}</p>
              {/if}
              {#if precisePhase === "unavailable" && preciseUnavailableReason}
                <p class="opt-warning" role="status" data-testid="precise-unavailable-reason">
                  {preciseUnavailableReason}
                </p>
              {/if}
              <progress
                class="precise-progress-bar"
                max={preciseTotal > 0 ? preciseTotal : 1}
                value={preciseDone}
                aria-label={t("options.precise_progress_title")}
              ></progress>
              <p class="opt-empty opt-mono-note" data-testid="precise-progress-stats">
                {t("options.precise_progress_count", {
                  total: formatNumber(preciseTotal),
                  done: formatNumber(preciseDone),
                  pending: formatNumber(precisePending),
                  failed: formatNumber(preciseFailed),
                })}
              </p>
            </div>
          {/if}

          <!-- Best copy mode subcard -->
          <div id="best-copy" class="opt-subcard">
            <h3 id="best-copy-heading" class="opt-subcard__title">{t("options.best_copy_title")}</h3>
            <p class="opt-empty">{t("options.best_copy_desc")}</p>
            <div class="opt-field">
              <select
                class="input"
                aria-labelledby="best-copy-heading"
                data-testid="best-copy-mode"
                bind:value={bestCopyMode}
                onchange={() => persist("bestCopyMode")}
              >
                {#each BEST_COPY_MODE_OPTIONS as opt (opt.value)}
                  <option value={opt.value}>{t(opt.labelKey)}</option>
                {/each}
              </select>
              {#each BEST_COPY_MODE_OPTIONS as opt (opt.value)}
                {#if opt.value === bestCopyMode}
                  <p class="opt-hint" data-testid="best-copy-mode-hint">{t(opt.hintKey)}</p>
                {/if}
              {/each}
            </div>
          </div>
        </section>

        <!-- 3. PERFORMANCE -->
        <section class="opt-card" id="performance">
          <h2>{t("options.perf_cpu_title")}</h2>
          <p class="opt-empty">{t("options.perf_cpu_desc")}</p>

          <fieldset class="performance-picker" data-testid="cpu-throttle">
            <legend>{t("options.perf_speed_legend")}</legend>
            <div class="performance-picker__grid">
              {#each CPU_THROTTLE_OPTIONS as opt (opt.value)}
                <label class="performance-mode">
                  <input
                    type="radio"
                    name="cpu-throttle"
                    value={opt.value}
                    bind:group={cpuThrottle}
                    onchange={() => persist("cpuThrottle")}
                  />
                  <span class="performance-mode__indicator" aria-hidden="true"></span>
                  <span class="performance-mode__copy">
                    <strong>{t(opt.labelKey)}</strong>
                    <span>{t(opt.hintKey)}</span>
                  </span>
                </label>
              {/each}
            </div>
          </fieldset>

          <details class="opt-advanced">
            <summary>{t("options.perf_advanced_title")}</summary>
            <div class="opt-advanced__content">
              <label class="opt-toggle">
                <input
                  type="checkbox"
                  data-testid="worker-auto"
                  checked={workerCount === null}
                  onchange={onWorkerAutoToggle}
                />
                <span>
                  <strong>{t("options.perf_worker_auto")}</strong>
                  <small>{t("options.perf_worker_auto_hint")}</small>
                </span>
              </label>
              {#if workerCount !== null}
                <label class="opt-field">
                  <span class="opt-mono-note">{t("options.perf_worker_count", { count: workerCount, total: cpuCores })}</span>
                  <input
                    class="input"
                    type="range"
                    data-testid="worker-count"
                    min="1"
                    max={cpuCores}
                    step="1"
                    value={workerCount}
                    oninput={onWorkerCountInput}
                    onchange={onWorkerCountChange}
                  />
                </label>
                <p class="opt-empty">{t("options.perf_worker_count_desc")}</p>
              {/if}
              <label class="opt-field">
                <span>
                  <strong class="opt-mono-note">{t("options.perf_decode_budget", { minutes: decodeFileBudgetMinutes })}</strong>
                  <small>{t("options.perf_decode_budget_hint")}</small>
                </span>
                <input
                  class="input"
                  type="range"
                  min="1"
                  max={DECODE_FILE_BUDGET_MINUTES_MAX}
                  step="1"
                  value={decodeFileBudgetMinutes}
                  data-testid="decode-file-budget"
                  aria-valuetext={t("options.perf_decode_budget_valuetext", { minutes: decodeFileBudgetMinutes })}
                  oninput={(e) => (decodeFileBudgetMinutes = Number(e.currentTarget.value))}
                  onchange={onFileBudgetChange}
                />
              </label>
              <label class="opt-toggle">
                <input
                  type="checkbox"
                  data-testid="hwaccel"
                  bind:checked={hwaccelDecode}
                  onchange={() => persist("hwaccelDecode")}
                />
                <span>
                  <strong>{t("options.perf_decode_title")}</strong>
                  <small>{t("options.perf_decode_desc")}</small>
                </span>
              </label>
              <label class="opt-toggle">
                <input type="checkbox" data-testid="gpu-inference" bind:checked={gpuInference} onchange={() => persist("gpuInference")} />
                <span>
                  <strong>{t("options.perf_gpu_title")}</strong>
                  <small>{t("options.perf_gpu_desc")}</small>
                  {#if gpuInference && !learnedAnalysisEnabled}
                    <small data-testid="gpu-inference-learned-off">{t("options.perf_gpu_learned_off")}</small>
                  {:else if gpuInference && gpuInferenceFallbackReason}
                    <small role="status" data-testid="gpu-inference-fallback">
                      {t("options.perf_gpu_fallback", { reason: gpuInferenceFallbackReason })}
                    </small>
                  {/if}
                </span>
              </label>
              <label class="opt-field">
                <span>
                  <strong>{t("options.perf_hwaccel_device")}</strong>
                  <small>{t("options.perf_hwaccel_device_hint")}</small>
                </span>
                <select
                  class="input"
                  data-testid="hwaccel-device"
                  disabled={!hwaccelDecode || !hwaccelDevicesLoaded}
                  value={hwaccelDevice ?? ""}
                  onchange={onHwaccelDeviceChange}
                >
                  <option value="">{t("options.perf_hwaccel_device_auto")}</option>
                  {#each hwaccelDevices as device (device.id)}
                    <option value={device.id} disabled={!device.available}>
                      {device.available
                        ? device.label
                        : t("options.perf_hwaccel_device_unavailable", { label: device.label, reason: device.reason ?? "" })}
                    </option>
                  {/each}
                </select>
              </label>
            </div>
          </details>
        </section>

        <!-- 4. GENERAL -->
        <section class="opt-card" id="general">
          <div id="language"></div>
          <div id="background"></div>
          <h2>{t("options.general_title")}</h2>

          <label class="opt-field opt-field--inline">
            <span class="opt-field__copy">
              <strong>{t("options.language_label")}</strong>
            </span>
            <select
              class="input"
              data-testid="language-select"
              value={localeStore.current}
              onchange={(e) => {
                const select = e.currentTarget as HTMLSelectElement;
                void localeStore.set(select.value as Locale).then(() => {
                  select.value = localeStore.current;
                });
              }}
            >
              <option value="ko">{t("options.language_ko")}</option>
              <option value="en">{t("options.language_en")}</option>
            </select>
          </label>

          <label class="opt-toggle">
            <input type="checkbox" bind:checked={autoIndex} onchange={() => persist("autoIndex")} />
            <span>
              <strong>{t("options.bg_auto_indexing")}</strong>
              <small>{t("options.bg_auto_indexing_hint")}</small>
            </span>
          </label>
          <label class="opt-toggle">
            <input type="checkbox" bind:checked={startOnBoot} onchange={() => persist("runOnBoot")} />
            <span>
              <strong>{t("options.bg_start_on_boot")}</strong>
              <small>{t("options.bg_start_on_boot_hint")}</small>
            </span>
          </label>
          <div class="opt-row">
            <button
              class="btn btn--outline"
              type="button"
              data-testid="options-shutdown-server"
              onclick={() => shutdownStore.request()}
            >
              {t("options.shutdown_server_btn")}
            </button>
          </div>
        </section>

        <OptionsSecuritySection onstatus={reportSavedNotice} />

        <OptionsInfoSection
          {learnedAnalysisEnabled}
          bind:logLevel
          bind:logFilter
          onloglevelsaved={(nextLevel, nextFilter) => {
            if (confirmedSettings) {
              confirmedSettings = {
                ...confirmedSettings,
                logLevel: nextLevel,
                logFilter: nextFilter,
              };
            }
          }}
        />
      </div>
    </div>
  </div>
</div>

<style>
  .options {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: clamp(var(--space-sm), 3vw, var(--space-md));
    height: 100%;
    overflow-y: auto;
    padding: var(--space-md) clamp(var(--space-xs), 4vw, var(--space-xl)) max(var(--space-xl), env(safe-area-inset-bottom, 0px));
    background: var(--color-canvas);
    container-type: inline-size;
  }
  @media (prefers-reduced-motion: no-preference) {
    .options {
      scroll-behavior: smooth;
    }
  }
  .opt-row--rescan-all {
    margin-top: var(--space-xxs);
  }
  .opt-row--danger-zone {
    margin-top: var(--space-xxs);
    padding-top: var(--space-xs);
    border-top: 1px solid var(--color-hairline);
  }
  .opt-list__actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-xxs);
    max-width: 100%;
  }
  .opt-folder-path {
    font-family: var(--font-mono);
    white-space: normal;
    overflow-wrap: anywhere;
    min-width: 0;
    flex: 1 1 160px;
  }
  .options__header {
    display: flex;
    align-items: flex-end;
    justify-content: space-between;
    gap: var(--space-md);
    width: min(1120px, 100%);
    margin: 0 auto;
  }
  .options__subtitle {
    margin: var(--space-xxs) 0 0;
    color: var(--color-body);
    font-size: var(--type-body-sm-size);
    max-width: 68ch;
  }
  .options__save-status {
    position: sticky;
    top: var(--space-xs);
    z-index: 15;
    display: flex;
    justify-content: flex-end;
    width: min(1120px, 100%);
    margin: 0 auto;
    pointer-events: none;
  }
  .options__save-status--idle {
    margin-top: calc(-1 * clamp(var(--space-sm), 3vw, var(--space-md)));
  }
  .options__save-pill {
    pointer-events: auto;
    box-shadow: var(--shadow-float);
    display: inline-flex;
    align-items: center;
    gap: 10px;
    max-width: min(420px, 100%);
    min-height: 34px;
    padding: 6px 14px;
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-full);
    background: var(--color-canvas-soft);
    color: var(--color-body);
    font-size: var(--type-body-sm-size);
    flex-shrink: 0;
  }
  .options__save-dot {
    width: 8px;
    height: 8px;
    flex: none;
    border-radius: var(--radius-full);
    background: var(--color-success-icon);
  }
  .options__save-pill--error {
    color: var(--color-warning-text);
    border-color: var(--color-warning-border);
  }
  .options__save-pill--error .options__save-dot {
    background: var(--color-warning-icon);
  }
  .options__cards--loading {
    visibility: hidden;
  }
  .options__cards--disabled {
    opacity: 0.45;
  }
  .opt-card--error {
    border-color: var(--color-warning-border);
  }
  .settings-layout {
    display: grid;
    grid-template-columns: min(clamp(12.5rem, 18cqi, 16rem), 260px) minmax(0, 1fr);
    align-items: start;
    gap: clamp(20px, 3vw, 40px);
    width: min(1120px, 100%);
    margin: 0 auto;
  }
  .settings-nav {
    position: sticky;
    top: var(--space-sm);
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    padding: var(--space-xs);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-xl);
    background: var(--color-canvas-soft);
  }
  .settings-nav a {
    padding: 8px 12px;
    border: 1px solid transparent;
    border-radius: var(--radius-md);
    color: var(--color-body);
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-strong);
    transition: color 150ms ease-out, background-color 150ms ease-out, border-color 150ms ease-out;
  }
  .settings-nav a:hover,
  .settings-nav a:focus-visible {
    color: var(--color-ink);
    background: var(--color-surface-hover);
  }
  .settings-nav a[aria-current="location"] {
    color: var(--color-ink);
    border-color: var(--color-hairline-strong);
    background: var(--color-canvas-elevated);
  }
  .options__content,
  .options__cards {
    display: flex;
    min-width: 0;
    flex-direction: column;
    gap: var(--space-sm);
  }
  .opt-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--space-xxs);
  }
  .opt-list li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xxs);
    min-height: 42px;
    padding: var(--space-xxxs) var(--space-xs);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
    background: var(--color-canvas-soft);
    font-size: var(--type-body-sm-size);
    min-width: 0;
  }
  .opt-advanced {
    margin-top: var(--space-xxs);
    border-top: 1px solid var(--color-hairline);
    padding-top: var(--space-xs);
  }
  .opt-advanced summary {
    cursor: pointer;
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-strong);
    color: var(--color-body);
    user-select: none;
  }
  .opt-advanced summary:hover {
    color: var(--color-ink);
  }
  .opt-advanced__content {
    display: flex;
    flex-direction: column;
    gap: 14px;
    margin-top: var(--space-xs);
  }

  /* Learned Analysis Toggle */
  .learned-toggle__copy {
    flex: 1 1 auto;
    min-width: 0;
  }
  .learned-toggle__top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xs);
    flex-wrap: wrap;
  }
  .learned-toggle__badge {
    font-family: var(--font-mono);
    font-size: var(--type-caption-size);
    padding: 2px 8px;
    background: var(--color-surface-hover);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-full);
    color: var(--color-body);
    white-space: nowrap;
  }

  /* Precise Progress & Controls (modern-web-guidance progress.md) */
  .precise-progress {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .precise-progress__header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-sm);
    flex-wrap: wrap;
  }
  .precise-progress__title-wrap {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xxs) var(--space-xs);
    min-width: 0;
  }
  .precise-progress__title-wrap .opt-subcard__title {
    margin: 0;
  }
  .precise-phase-badge {
    display: inline-flex;
    padding: 2px 8px;
    border-radius: var(--radius-full);
    font-size: var(--type-caption-size);
    font-weight: var(--font-weight-strong);
    border: 1px solid var(--color-hairline);
    background: var(--color-canvas);
    color: var(--color-muted-soft);
  }
  .precise-phase-badge--extracting,
  .precise-phase-badge--verifying {
    border-color: var(--color-info-border);
    color: var(--color-info-text);
  }
  .precise-phase-badge--unavailable {
    border-color: var(--color-warning-border);
    color: var(--color-warning-text);
  }
  .precise-progress-bar {
    appearance: none;
    -webkit-appearance: none;
    border: 0 solid;
    overflow: clip;
    width: 100%;
    height: 8px;
    border-radius: var(--radius-full);
    background: var(--color-surface-hover);
  }
  .precise-progress-bar::-webkit-progress-bar {
    background: transparent;
  }
  .precise-progress-bar::-webkit-progress-value {
    background: var(--color-info-icon);
    border-radius: var(--radius-full);
    transition: inline-size 240ms ease-out;
  }
  .precise-progress-bar::-moz-progress-bar {
    background: var(--color-info-icon);
    border-radius: var(--radius-full);
    transition: inline-size 240ms ease-out;
  }

  /* Performance CPU Throttle Picker */
  .performance-picker {
    margin: 0;
    padding: 0;
    border: 0;
  }
  .performance-picker legend {
    margin-bottom: var(--space-xxs);
    color: var(--color-body-strong);
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-strong);
  }
  .performance-picker__grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 180px), 1fr));
    gap: 10px;
  }
  .performance-mode {
    position: relative;
    display: flex;
    align-items: flex-start;
    gap: 12px;
    min-height: 96px;
    padding: 14px;
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
    background: var(--color-canvas-soft);
    cursor: pointer;
    transition: border-color 150ms ease-out, background-color 150ms ease-out;
  }
  .performance-mode:hover {
    border-color: var(--color-hairline-strong);
  }
  .performance-mode:focus-within {
    outline: 2px solid var(--color-focus-ring);
    outline-offset: 2px;
  }
  .performance-mode:has(> input:checked) {
    border-color: transparent;
    box-shadow: inset 0 0 0 2px var(--color-selection-ring);
    background: var(--color-canvas-elevated);
  }
  .performance-mode input {
    position: absolute;
    opacity: 0;
    pointer-events: none;
  }
  .performance-mode__indicator {
    width: 18px;
    height: 18px;
    flex: none;
    margin-top: 1px;
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-full);
    background: var(--color-canvas);
  }
  .performance-mode:has(> input:checked) .performance-mode__indicator {
    border: 5px solid var(--color-info-icon);
    background: var(--color-ink);
  }
  .performance-mode__copy {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }
  .performance-mode__copy strong {
    color: var(--color-ink);
    font-size: var(--type-body-md-size);
  }
  .performance-mode__copy span {
    color: var(--color-muted-soft);
    font-size: var(--type-caption-size);
    line-height: 1.45;
  }

  @container (max-width: 760px) {
    .options__header {
      align-items: flex-start;
      flex-direction: column;
    }
    .settings-layout {
      grid-template-columns: 1fr;
    }
    .settings-nav {
      position: static;
      flex-direction: row;
      flex-wrap: wrap;
      gap: var(--space-xxs);
    }
    .settings-nav a {
      white-space: nowrap;
    }
  }
  @media (max-width: 720px) {
    .options {
      padding: var(--space-sm) var(--space-xs) var(--space-lg);
    }
    .performance-picker__grid {
      grid-template-columns: 1fr;
    }
    .performance-mode {
      min-height: auto;
    }
  }
</style>
