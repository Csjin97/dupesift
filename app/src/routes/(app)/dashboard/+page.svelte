<script lang="ts">
  import { t, translateServerError } from "#lib/i18n/index.ts";
  import DataFreshness from "#lib/components/DataFreshness.svelte";
  import { onMount, tick } from "svelte";
  import FailureAccordion from "#lib/components/FailureAccordion.svelte";
  import Icon from "#lib/components/Icon.svelte";
  import ProgressSparkline from "#lib/components/ProgressSparkline.svelte";
  import RelocateFolderDialog from "#lib/components/RelocateFolderDialog.svelte";
  import RelocateSuggestionDialog from "#lib/components/RelocateSuggestionDialog.svelte";
  import { loadMissingHoldsDialog } from "#lib/components/lazy-shell.ts";
  import { createLazyComponent } from "#lib/util/lazy-component.svelte.ts";
  import { dataSource } from "#lib/app-data.ts";
  import { engineStatusLabel } from "#lib/model/engine-status.ts";
  import {
    DASHBOARD_POLL_OPTIONS,
    loadDashboardPollMs,
    saveDashboardPollMs,
  } from "#lib/data/dashboard-prefs.ts";
  import { addScanFolder, loadSettings } from "#lib/data/settings.ts";
  import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
  import { fileName, formatBytes, formatNumber } from "#lib/model/format.ts";
  import {
    EtaEstimator,
    PROGRESS_HISTORY_CAPACITY,
    ProgressHistory,
    drainBytesPerSec,
    formatEta,
    formatRelativeActivity,
    isDrainStalled,
    isScanning,
    nextActivityMs,
    dashboardPercent,
    isPassOpen,
    lastPassLabel,
    isFolderScanning,
    partialFailedTotal,
    partialOutstanding,
    partialSkippedTotal,
    partialSkippedBreakdown,
    remaining,
    totalTasks,
  } from "#lib/model/progress.ts";
  import type { FailedTask, FolderStat, ProgressSnapshot } from "#lib/model/types.ts";
  import {
    runCommand as invokeRunCommand,
    forceRescanPaths,
    pickFolder,
    rescanDirectory,
  } from "#lib/ipc/rpc.ts";
  import { IpcValidationError } from "#lib/ipc/validate.ts";
  import { errorStore } from "#lib/stores/errorStore.svelte.ts";
  import { warnCode } from "#lib/errors/logCode.ts";
  import { progressStore } from "#lib/stores/progressStore.svelte.ts";

  const FAILED_TASKS_LIMIT = 100;
  const AUXILIARY_STATS_MIN_INTERVAL_MS = 10_000;

  const snapshot = $derived(progressStore.snapshot);
  let throughput = $state<number[]>([]);
  let eta = $state<number | null>(null);
  let speedBytesPerSec = $state(0);
  let speedKnown = $state(false);
  let stalled = $state(false);
  let reclaimable = $state(0);
  let folders = $state<FolderStat[]>([]);
  let scanFolderCount = $state<number | null>(null);
  let learnedAnalysisEnabled = $state(false);
  let redownloadCount = $state(0);
  let missingHoldsOpen = $state(false);
  const missingHoldsLoader = createLazyComponent(() => loadMissingHoldsDialog());
  const LoadedMissingHoldsDialog = $derived(missingHoldsLoader.component);
  $effect(() => {
    if (missingHoldsOpen && !LoadedMissingHoldsDialog) {
      void missingHoldsLoader.ensure().catch((err) => {
        missingHoldsOpen = false;
        errorStore.reportError(err);
      });
    }
  });
  const missingHoldCount = $derived(snapshot?.missingHolds ?? 0);
  let failedTasks = $state<FailedTask[]>([]);
  let failedTasksLimit = $state(FAILED_TASKS_LIMIT);
  let failureHasMore = $state(false);
  let failuresLoading = $state(false);
  let failuresError = $state("");
  let retryingFailures = $state(false);
  let retryMessage = $state("");
  let failuresOpen = $state(false);
  let failuresWrapEl = $state<HTMLDivElement | null>(null);
  let refreshing = $state(false);
  let activeControl = $state<"start" | "pause" | "stop" | null>(null);
  const controlBusy = $derived(activeControl !== null);
  let mounted = true;
  let rescanningFolder = $state<string | null>(null);
  let addingFolder = $state(false);
  let folderActionMessage = $state("");
  let lastActivityMs = $state<number | null>(null);
  let nowMs = $state(Date.now());
  /** null이면 기존 자동 주기를 쓴다. */
  let pollMs = $state<number | null>(null);

  const history = new ProgressHistory(PROGRESS_HISTORY_CAPACITY);
  const etaEstimator = new EtaEstimator();
  let prevDone: number | null = null;
  let prevRemainingForEta = 0;
  let failedTasksLoaded = false;
  let failedTasksInFlight: Promise<void> | null = null;
  let failedTasksRequestId = 0;
  let failedTasksRequestedCount: number | null = null;
  let failedTasksRefreshQueued = false;
  let folderStatsRequestId = 0;
  let reclaimableRequestId = 0;
  let redownloadRequestId = 0;
  let redownloadRevision: number | null | undefined;
  let lastFolderStatsMs = 0;
  let lastReclaimableMs = 0;
  let lastRedownloadsMs = 0;
  let prevRevision: number | null = null;
  let prevFolderStatsKey: string | null = null;
  let previousFailedCount: number | null = null;
  let lastProcessedSnapshot: ProgressSnapshot | null = null;
  let skippedBreakdownOpen = $state(false);
  const skippedBreakdown = $derived(snapshot ? partialSkippedBreakdown(snapshot) : "");

  const failedCount = $derived(Math.max(snapshot?.failed ?? 0, failedTasks.length));
  const totalFolderBytes = $derived(folders.reduce((sum, f) => sum + Math.max(0, f.bytesSeen), 0));
  const lastActivityLabel = $derived(formatRelativeActivity(lastActivityMs, nowMs));
  const view = $derived.by(() => ({
    total: snapshot ? totalTasks(snapshot) : 0,
    remaining: snapshot ? remaining(snapshot) : 0,
    scanning: snapshot ? isScanning(snapshot) : false,
    folderScanning: snapshot ? isFolderScanning(snapshot) : false,
    pending: snapshot?.pending ?? 0,
    running: snapshot?.running ?? 0,
    done: snapshot?.done ?? 0,
    failed: snapshot?.failed ?? 0,
    cpuPermille: snapshot?.cpuUsagePermille ?? 0,
    rssBytes: snapshot?.rssBytes ?? 0,
    scanDiscovered: snapshot?.scanDiscovered ?? 0,
    currentFiles: snapshot?.currentFiles ?? [],
    pendingBytes: snapshot?.pendingBytes ?? 0,
    partialOutstanding: snapshot ? partialOutstanding(snapshot) : 0,
    partialSkipped: snapshot ? partialSkippedTotal(snapshot) : 0,
    partialFailed: snapshot ? partialFailedTotal(snapshot) : 0,
    runState: snapshot?.runState ?? "idle",
    passOpen: snapshot ? isPassOpen(snapshot) : false,
    passDone: snapshot?.passDone ?? 0,
    passTotal: snapshot?.passTotal ?? 0,
    lastPass: snapshot ? lastPassLabel(snapshot) : null,
    precisePhase: snapshot?.precisePhase ?? "idle",
    precisePending: snapshot?.precisePending ?? 0,
    preciseDone: snapshot?.preciseDone ?? 0,
    preciseFailed: snapshot?.preciseFailed ?? 0,
    preciseUnavailableReason: snapshot?.preciseUnavailableReason ?? null,
    gpuInferenceFallbackReason: snapshot?.gpuInferenceFallbackReason ?? null,
  }));
  const preciseTotal = $derived(view.preciseDone + view.precisePending + view.preciseFailed);
  const showLearnedSubphase = $derived(
    learnedAnalysisEnabled || preciseTotal > 0 || view.precisePhase !== "idle",
  );
  const learnedSubphaseLabel = $derived.by(() => {
    switch (view.precisePhase) {
      case "extracting": return t("dashboard.learned_subphase_extracting");
      case "verifying": return t("dashboard.learned_subphase_verifying");
      case "unavailable": return t("dashboard.learned_subphase_unavailable");
      default: return t("dashboard.learned_subphase_idle");
    }
  });
  const idle = $derived(
    !view.scanning &&
      !view.folderScanning &&
      !progressStore.engine?.matching &&
      view.precisePhase !== "verifying",
  );
  const engineBlocked = $derived(progressStore.engineErrors > 0 || (progressStore.engine !== null && progressStore.engine.state !== "running"));
  const status = $derived.by(() => {
    if (progressStore.engineErrors > 0) return { label: t("dashboard.status_engine_failed"), tone: "warn" };
    const engineLabel = progressStore.engine && engineStatusLabel(progressStore.engine);
    if (engineLabel) return { label: engineLabel, tone: "warn" };
    if (snapshot === null) return { label: t("dashboard.status_connecting"), tone: "muted" };
    if (progressStore.consecutiveErrors > 0) return { label: t("dashboard.status_reconnecting"), tone: "warn" };
    // 일시정지·정지는 사용자가 고른 정상 상태다. 경보색(빨강) 대신 중립색으로 둔다(DESIGN.md "색").
    if (view.runState === "stopping") return { label: t("dashboard.status_stopping"), tone: "muted" };
    if (view.runState === "paused") return { label: t("dashboard.status_paused"), tone: "muted" };
    if (view.runState === "idle") return { label: t("dashboard.status_idle"), tone: "muted" };
    if (progressStore.engine?.matching) return { label: t("dashboard.status_matching"), tone: "active" };
    if (view.folderScanning) return { label: t("dashboard.status_folder_scanning"), tone: "active" };
    if (stalled) return { label: t("dashboard.status_stalled"), tone: "warn" };
    if (view.scanning) return { label: t("dashboard.status_indexing"), tone: "active" };
    if (view.partialOutstanding > 0) return { label: t("dashboard.status_partial"), tone: "active" };
    if (view.precisePhase === "verifying") return { label: t("dashboard.status_verifying"), tone: "active" };
    return { label: t("dashboard.status_complete_idle"), tone: "idle" };
  });
  // 큰 퍼센트는 현재 검사 회차의 비율이다. 라이브러리 누적은 아래 보조 줄에 둔다.
  const percent = $derived(snapshot ? dashboardPercent(snapshot, view.scanning || view.folderScanning || !!progressStore.engine?.matching) : 0);
  const percentLabel = $derived(String(percent));
  const etaText = $derived(eta !== null ? formatEta(eta) : view.scanning && !speedKnown ? t("dashboard.eta_measuring") : "—");
  const speedText = $derived(speedKnown ? `${formatBytes(speedBytesPerSec)}/s` : view.scanning ? t("dashboard.eta_measuring") : "—");
  const activityText = $derived(lastActivityLabel ?? "—");
  const tiles = $derived([
    { key: "pending", label: t("dashboard.tile_pending"), value: view.pending, icon: "pending", alert: false },
    { key: "running", label: t("dashboard.tile_running"), value: view.running, icon: "running", alert: false },
    { key: "done", label: t("dashboard.tile_done"), value: view.done, icon: "done", alert: false },
    { key: "failed", label: t("dashboard.tile_failed"), value: view.failed, icon: "failed", alert: view.failed > 0 },
  ]);

  async function runControl(command: "start" | "pause" | "stop"): Promise<void> {
    if (controlBusy || snapshot === null) return;
    if (command === "start" && engineBlocked) return;
    // No confirmation for stop: queued work is kept and Start resumes it (DESIGN.md: undo, not confirm).
    activeControl = command;
    try {
      await invokeRunCommand(command);
      await progressStore.refreshAfterControl();
    } catch (err) {
      errorStore.reportError(err);
    } finally {
      activeControl = null;
    }
  }

  async function refreshFailedTasks(): Promise<void> {
    const currentFailedCount = snapshot?.failed ?? 0;
    if (failedTasksInFlight) {
      if (currentFailedCount !== failedTasksRequestedCount) {
        failedTasksRefreshQueued = true;
      }
      return failedTasksInFlight;
    }

    const requestId = failedTasksRequestId;
    failuresLoading = true;
    failuresError = "";
    failedTasksRequestedCount = currentFailedCount;
    const request = (async () => {
      try {
        const result = await dataSource.failedTasks(failedTasksLimit);
        if (requestId !== failedTasksRequestId) return;
        if ((snapshot?.failed ?? 0) !== failedTasksRequestedCount) {
          failedTasksRefreshQueued = failuresOpen;
          return;
        }
        if (result.length === 0) {
          failedTasksLimit = FAILED_TASKS_LIMIT;
        } else if (result.length <= failedTasksLimit - FAILED_TASKS_LIMIT) {
          failedTasksLimit = Math.max(
            FAILED_TASKS_LIMIT,
            Math.ceil(result.length / FAILED_TASKS_LIMIT) * FAILED_TASKS_LIMIT,
          );
        }
        failedTasks = result.slice(failedTasksLimit - FAILED_TASKS_LIMIT, failedTasksLimit);
        failureHasMore = result.length >= failedTasksLimit && currentFailedCount > result.length;
        failedTasksLoaded = true;
      } catch (err) {
        if (requestId === failedTasksRequestId) {
          failuresError = t("dashboard.failures_load_error");
          throw err;
        }
      }
    })();
    failedTasksInFlight = request;
    try {
      await request;
    } finally {
      if (failedTasksInFlight === request) {
        failuresLoading = false;
        failedTasksInFlight = null;
        if (failedTasksRefreshQueued && failuresOpen) {
          failedTasksRefreshQueued = false;
          void refreshFailedTasks().catch((err) => errorStore.reportError(err));
        }
      }
    }
  }

  async function toggleFailures(): Promise<void> {
    failuresOpen = !failuresOpen;
    if (failuresOpen) {
      try {
        await refreshFailedTasks();
      } catch (err) {
        errorStore.reportError(err);
      }
    } else {
      failedTasksRefreshQueued = false;
    }
  }

  async function openFailuresAndScroll(): Promise<void> {
    if (!failuresOpen) {
      failuresOpen = true;
      try {
        await refreshFailedTasks();
      } catch (err) {
        errorStore.reportError(err);
      }
    }
    await tick();
    const reduced =
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    failuresWrapEl?.scrollIntoView?.({
      behavior: reduced ? "auto" : "smooth",
      block: "start",
    });
  }

  async function loadMoreFailures(): Promise<void> {
    if (failuresLoading) return;
    failedTasksLimit += FAILED_TASKS_LIMIT;
    try { await refreshFailedTasks(); } catch (err) { errorStore.reportError(err); }
  }

  async function loadPreviousFailures(): Promise<void> {
    if (failuresLoading || failedTasksLimit <= FAILED_TASKS_LIMIT) return;
    failedTasksLimit -= FAILED_TASKS_LIMIT;
    try { await refreshFailedTasks(); } catch (err) { errorStore.reportError(err); }
  }

  async function retryFailures(tasks: FailedTask[]): Promise<void> {
    if (retryingFailures || tasks.length === 0) return;
    const uniquePaths = [...new Set(tasks.map((task) => task.path).filter(Boolean))];
    if (uniquePaths.length === 0) return;
    retryingFailures = true;
    retryMessage = t("dashboard.retry_requesting");
    let accepted = 0;
    const errors: string[] = [];
    try {
      const results = await forceRescanPaths(uniquePaths);
      if (!mounted) return;
      if (results.length !== uniquePaths.length) {
        throw new IpcValidationError("force_rescan_paths", "length", results.length);
      }
      for (let i = 0; i < uniquePaths.length; i += 1) {
        const path = uniquePaths[i];
        const result = results[i];
        if (result.accepted) {
          accepted += 1;
        } else {
          const reason = translateServerError(result.code, result.params) ?? result.detail;
          errors.push(`${path}: ${reason}`);
        }
      }
      retryMessage = t("dashboard.retry_accepted", { accepted });
      if (errors.length) retryMessage += t("dashboard.retry_failures", { errors: errors.join(" / ") });
      await progressStore.refreshAfterControl();
      if (!mounted) return;
      await refreshFailedTasks();
    } catch (err) {
      if (mounted) {
        retryMessage = "";
        errorStore.reportError(err);
      }
    } finally {
      retryingFailures = false;
    }
  }

  async function refreshRedownloads(
    revision: number | null = snapshot?.groupsRevision ?? null,
    timestampMs: number = Date.now(),
  ): Promise<void> {
    const requestId = ++redownloadRequestId;
    redownloadRevision = revision;
    lastRedownloadsMs = timestampMs;
    try {
      const count = await dataSource.countRedownloads();
      if (requestId === redownloadRequestId) redownloadCount = count;
    } catch (err) {
      if (requestId === redownloadRequestId) {
        warnCode("redownload count refresh failed", err);
      }
    }
  }

  function folderStatsKeyFor(s: ProgressSnapshot): string {
    return `${s.groupsRevision ?? "null"}:${s.lastPassFinishedAt ?? "null"}`;
  }

  function processSnapshot(next: ProgressSnapshot): void {
    if (next === lastProcessedSnapshot) return;
    const failedCountChanged = !failedTasksLoaded || next.failed !== previousFailedCount;
    lastProcessedSnapshot = next;
    previousFailedCount = next.failed;
    nowMs = Date.now();
    history.push({ timestampMs: nowMs, snapshot: next });
    lastActivityMs = nextActivityMs(prevDone, next.done, lastActivityMs, nowMs);
    prevDone = next.done;

    const samples = history.samples();
    throughput = history.bytesThroughput();
    const rate = drainBytesPerSec(samples);
    speedBytesPerSec = rate ?? 0;
    speedKnown = rate !== null;
    const remainingNow = remaining(next);
    if (prevRemainingForEta === 0 && remainingNow > 0) etaEstimator.reset();
    etaEstimator.push(
      { timestampMs: nowMs, snapshot: next },
      { paused: next.runState === "paused" && isScanning(next) },
    );
    prevRemainingForEta = remainingNow;
    eta = etaEstimator.displayEta();
    stalled = isDrainStalled(samples);

    const folderStatsKey = folderStatsKeyFor(next);
    if (
      folderStatsKey !== prevFolderStatsKey &&
      nowMs - lastFolderStatsMs >= AUXILIARY_STATS_MIN_INTERVAL_MS
    ) {
      lastFolderStatsMs = nowMs;
      const requestId = ++folderStatsRequestId;
      void dataSource.folderStats().then((value) => {
        if (requestId === folderStatsRequestId) {
          folders = value;
          prevFolderStatsKey = folderStatsKey;
        }
      })
        .catch((err) => {
          if (requestId === folderStatsRequestId) {
            warnCode("folder stats refresh failed", err);
          }
        });
    }
    if (failedCountChanged) {
      failedTasks = [];
      failedTasksLoaded = false;
      if (failuresOpen) {
        void refreshFailedTasks().catch((err) => warnCode("failed tasks refresh failed", err));
      } else {
        // The count is in the progress snapshot; defer the potentially larger
        // detail list until the user opens the accordion.
        failedTasksRefreshQueued = false;
      }
    }

    const revision = next.groupsRevision ?? null;
    if (
      revision !== redownloadRevision &&
      nowMs - lastRedownloadsMs >= AUXILIARY_STATS_MIN_INTERVAL_MS
    ) {
      void refreshRedownloads(revision, nowMs);
    }
    if (revision !== prevRevision && nowMs - lastReclaimableMs >= AUXILIARY_STATS_MIN_INTERVAL_MS) {
      lastReclaimableMs = nowMs;
      const requestId = ++reclaimableRequestId;
      void dataSource.clusterReclaimableBytes().then((value) => {
        if (
          requestId === reclaimableRequestId &&
          (progressStore.snapshot?.groupsRevision ?? null) === revision
        ) {
          reclaimable = value;
          prevRevision = revision;
        }
      })
        .catch((err) => {
          if (requestId === reclaimableRequestId) {
            warnCode("reclaimable stats refresh failed", err);
          }
        });
    }
  }

  $effect(() => {
    const current = snapshot;
    if (current) void processSnapshot(current);
  });

  async function manualRefresh(): Promise<void> {
    if (refreshing) return;
    refreshing = true;
    lastFolderStatsMs = 0;
    prevFolderStatsKey = null;
    folderStatsRequestId += 1;
    lastReclaimableMs = 0;
    prevRevision = null;
    try {
      await Promise.all([
        progressStore.refresh(),
        refreshRedownloads(),
        ...(failuresOpen ? [refreshFailedTasks()] : []),
      ]);
    } catch (err) {
      errorStore.reportError(err);
    } finally {
      refreshing = false;
    }
  }

  let suggestOpen = $state(false);
  let suggestOldPath = $state("");
  let suggestNewPath = $state("");
  let suggestMatched = $state(0);
  let suggestSampled = $state(0);
  let relocateOpen = $state(false);
  let relocateOldPath = $state("");
  let relocateInitialNewPath = $state("");
  let relocateFromSuggestion = $state(false);

  async function commitDashboardAddFolder(picked: string): Promise<void> {
    const updated = await addScanFolder(picked);
    settingsStore.update(updated);
    scanFolderCount = updated.scanFolders.length;
    folderActionMessage = t("dashboard.folder_added_msg", { path: picked });
    lastFolderStatsMs = 0;
    prevFolderStatsKey = null;
    folderStatsRequestId += 1;
    await progressStore.refreshAfterControl();
  }

  async function addFolderFromDashboard(): Promise<void> {
    if (addingFolder) return;
    addingFolder = true;
    folderActionMessage = "";
    try {
      const picked = await pickFolder();
      if (!picked) return;
      let suggested = false;
      try {
        const res =
          typeof dataSource.suggestRelocation === "function"
            ? await dataSource.suggestRelocation(picked)
            : { suggested: false as const };
        if (res.suggested) {
          suggestOldPath = res.oldPath;
          suggestNewPath = picked;
          suggestMatched = res.matched;
          suggestSampled = res.sampled;
          suggestOpen = true;
          suggested = true;
        }
      } catch {
        // Fall back to plain add on suggestion failure.
      }
      if (!suggested) {
        await commitDashboardAddFolder(picked);
      }
    } catch (err) {
      errorStore.reportError(err);
    } finally {
      addingFolder = false;
    }
  }

  function handleDashboardSuggestionYes(): void {
    relocateOldPath = suggestOldPath;
    relocateInitialNewPath = suggestNewPath;
    relocateFromSuggestion = true;
    relocateOpen = true;
  }

  $effect(() => {
    if (!relocateOpen && relocateFromSuggestion) {
      relocateFromSuggestion = false;
      suggestOpen = true;
    }
  });

  async function handleDashboardSuggestionNo(): Promise<void> {
    if (addingFolder) return;
    addingFolder = true;
    folderActionMessage = "";
    try {
      await commitDashboardAddFolder(suggestNewPath);
    } catch (err) {
      errorStore.reportError(err);
    } finally {
      addingFolder = false;
    }
  }

  async function handleDashboardRelocated(result: {
    oldPath: string;
    newPath: string;
    files: number;
    staging: number;
  }): Promise<void> {
    relocateFromSuggestion = false;
    try {
      const updated = await loadSettings();
      settingsStore.update(updated);
      scanFolderCount = updated.scanFolders.length;
      folderActionMessage = t("options.relocate_applied_notice", {
        count: formatNumber(result.files),
      });
      lastFolderStatsMs = 0;
      prevFolderStatsKey = null;
      folderStatsRequestId += 1;
      await progressStore.refreshAfterControl();
    } catch (err) {
      errorStore.reportError(err);
    }
  }

  async function rescanFolderFromDashboard(path: string): Promise<void> {
    if (rescanningFolder) return;
    rescanningFolder = path;
    folderActionMessage = "";
    try {
      await rescanDirectory(path);
      folderActionMessage = t("dashboard.folder_rescan_msg", { path });
      await progressStore.refreshAfterControl();
    } catch (err) {
      errorStore.reportError(err);
    } finally {
      rescanningFolder = null;
    }
  }

  function onPollChange(event: Event): void {
    const raw = (event.currentTarget as HTMLSelectElement).value;
    pollMs = raw === "auto" ? null : Number(raw);
    saveDashboardPollMs(pollMs);
    progressStore.setIntervalOverride(pollMs);
  }

  onMount(() => {
    pollMs = loadDashboardPollMs();
    void settingsStore.load()
      .then((settings) => {
        scanFolderCount = settings.scanFolders.length;
        learnedAnalysisEnabled = settings.learnedAnalysisEnabled;
      })
      .catch((err) => {
        scanFolderCount = 0;
        warnCode("dashboard settings load failed", err);
      });
    progressStore.setIntervalOverride(pollMs);
    if (redownloadRevision === undefined) void refreshRedownloads();

    return () => {
      mounted = false;
      redownloadRequestId += 1;
      failedTasksRequestId += 1;
      failedTasksInFlight = null;
      failedTasksRefreshQueued = false;
      folderStatsRequestId += 1;
      reclaimableRequestId += 1;
      progressStore.setIntervalOverride(null);
    };
  });
</script>

<svelte:head><title>{t("nav.dashboard")} · dupesift</title></svelte:head>
<section class="dash" data-testid="dashboard">
  <h1 class="page-title">{t("nav.dashboard")}</h1>
  {#if redownloadCount > 0}
    <a class="redownload-notice" href="/redownloads" data-testid="redownload-notice">
      {t("dashboard.redownload_banner", { count: redownloadCount })}
    </a>
  {/if}
  {#if missingHoldCount > 0}
    <button
      type="button"
      class="missing-hold-notice"
      onclick={() => (missingHoldsOpen = true)}
      data-testid="missing-hold-notice"
    >
      <span>{t("dashboard.missing_hold_banner", { count: missingHoldCount })}</span>
    </button>
  {/if}
  <div class="dash__bento-hero">
  <header class="dash__hero">
    <div class="dash__headline">
      <DataFreshness />
      <span class="dash__status dash__status--{status.tone}" role="status" data-testid="dashboard-status">
        <span class="dash__dot"></span>{status.label}
      </span>
      {#if view.passOpen}
        <p class="dash__caption dash__caption--count" data-testid="dashboard-pass">
          {t("dashboard.pass_progress", { done: formatNumber(view.passDone), total: formatNumber(view.passTotal) })}{#if view.folderScanning}{t("dashboard.pass_folder_scanning")}{/if}
        </p>
      {:else if view.lastPass}
        <p class="dash__caption" data-testid="dashboard-pass">{view.lastPass}</p>
      {/if}
      <p class="dash__caption dash__caption--count">
        {#if view.total > 0}{t("dashboard.library_progress", { done: formatNumber(view.done + view.failed), total: formatNumber(view.total) })}{:else}{t("dashboard.no_registered_tasks")}{/if}
      </p>
      {#if engineBlocked && progressStore.engine?.message}
        <p class="dash__caption" role="status">{progressStore.engine.message}</p>
      {/if}
    </div>
    <div class="dash__eta">
      <dl><dt>{t("dashboard.eta_label")}</dt><dd>{etaText}</dd></dl>
      <dl><dt>{t("dashboard.remaining_tasks")}</dt><dd>{t("dashboard.count_items", { count: formatNumber(view.remaining) })}</dd></dl>
    </div>
    <div class="dash__percent"><strong data-testid="dashboard-percent">{percentLabel}</strong><span>%</span></div>
    <progress
      class="dash__bar"
      class:dash__bar--done={view.remaining === 0 && view.precisePhase !== "verifying"}
      value={percent}
      max="100"
      aria-label={t("dashboard.progressbar_aria")}
    ></progress>
    {#if showLearnedSubphase}
      <div class="dash__subphase" data-testid="dashboard-learned-subphase">
        <div class="dash__subphase-head">
          <span class="dash__subphase-label">{t("dashboard.learned_subphase_title")}</span>
          <span
            class="dash__subphase-badge dash__subphase-badge--{view.precisePhase}"
            data-testid={`dashboard-learned-phase-${view.precisePhase}`}
          >
            {learnedSubphaseLabel}
          </span>
        </div>
        <div class="dash__subphase-stats">
          {#if preciseTotal > 0}
            <span class="dash__subphase-count" data-testid="dashboard-learned-count">
              {t("dashboard.learned_subphase_count", {
                done: formatNumber(view.preciseDone),
                total: formatNumber(preciseTotal),
              })}
            </span>
          {/if}
          {#if view.preciseFailed > 0}
            <span class="dash__subphase-failed" data-testid="dashboard-learned-failed">
              {t("dashboard.learned_subphase_failed", {
                failed: formatNumber(view.preciseFailed),
              })}
            </span>
          {/if}
        </div>
        {#if view.precisePhase === "unavailable" && view.preciseUnavailableReason}
          <p class="dash__subphase-reason" role="status" data-testid="dashboard-learned-unavailable-reason">
            {view.preciseUnavailableReason}
          </p>
        {/if}
        {#if view.gpuInferenceFallbackReason}
          <p class="dash__subphase-reason" role="status" data-testid="dashboard-gpu-inference-fallback">
            {t("dashboard.gpu_inference_fallback", { reason: view.gpuInferenceFallbackReason })}
          </p>
        {/if}
      </div>
    {/if}
    <div class="dash__hero-foot">
      {#if view.runState === "running" || view.runState === "paused"}
        <p class="dash__caption dash__stop-hint">{t("dashboard.stop_hint")}</p>
      {/if}
      <div class="dash__tools">
        <div class="dash__tools-poll">
          <label class="dash__poll">
            <span>{t("dashboard.poll_interval")}</span>
            <select
              value={pollMs === null ? "auto" : String(pollMs)}
              onchange={onPollChange}
              data-testid="dashboard-poll-select"
            >
              {#each DASHBOARD_POLL_OPTIONS as option (option.value ?? "auto")}
                <option value={option.value === null ? "auto" : String(option.value)}>
                  {t(option.labelKey, option.labelParams)}
                </option>
              {/each}
            </select>
          </label>
          <button class="btn btn--ghost" type="button" disabled={refreshing} aria-busy={refreshing} onclick={() => void manualRefresh()}>{t("dashboard.btn_refresh")}</button>
        </div>
        <div class="dash__tools-run">
          {#if view.runState === "running"}
            <button class="btn btn--outline" type="button" disabled={controlBusy} aria-busy={activeControl === "pause"} onclick={() => void runControl("pause")}>{t("dashboard.btn_pause")}</button>
          {:else}
            {@const noFoldersToStart = scanFolderCount === 0 && view.total === 0 && view.runState === "idle"}
            <button
              class="btn btn--outline"
              type="button"
              disabled={snapshot === null || engineBlocked || controlBusy || view.runState === "stopping" || noFoldersToStart}
              title={noFoldersToStart ? t("dashboard.start_no_folders_title") : undefined}
              aria-busy={activeControl === "start"}
              onclick={() => void runControl("start")}
            >{view.runState === "paused" ? t("dashboard.btn_resume") : view.runState === "stopping" ? t("dashboard.btn_stopping") : t("dashboard.btn_start")}</button>
            {#if noFoldersToStart}<span class="dash__caption dash__tools-note">{t("dashboard.start_no_folders_title")}</span>{/if}
          {/if}
          <button class="btn btn--ghost dash__stop-btn" type="button" disabled={snapshot === null || controlBusy || view.runState === "idle" || view.runState === "stopping"} aria-busy={activeControl === "stop"} onclick={() => void runControl("stop")}>{t("dashboard.btn_stop_all")}</button>
        </div>
      </div>
    </div>
  </header>

  <section class="panel dash__queue">
    <h2 class="panel__title">{t("dashboard.panel_queue")}</h2>
    <div class="dash__tiles">
      {#each tiles as tile (tile.key)}
        {#if tile.key === "failed" && tile.value > 0}
          <button
            type="button"
            class="tile tile--{tile.key} tile--action"
            class:tile--alert={tile.alert}
            class:tile--nonzero={tile.value > 0}
            aria-controls="dashboard-failures"
            aria-expanded={failuresOpen}
            title={t("dashboard.tile_failed_jump_title")}
            data-testid="dashboard-tile-{tile.key}"
            onclick={() => void openFailuresAndScroll()}
          >
            <Icon name={tile.icon} class="tile__icon" />
            <span class="tile__label">{tile.label}</span>
            <span
              class="tile__value"
              class:tile__value--compact={tile.value >= 100_000 && tile.value < 10_000_000}
              class:tile__value--dense={tile.value >= 10_000_000}
              title={formatNumber(tile.value)}
            >{formatNumber(tile.value)}</span>
            <span class="tile__jump">{t("dashboard.tile_failed_view_hint")}</span>
          </button>
        {:else}
          <div
            class="tile tile--{tile.key}"
            class:tile--alert={tile.alert}
            class:tile--nonzero={tile.value > 0}
            data-testid="dashboard-tile-{tile.key}"
          >
            <Icon name={tile.icon} class="tile__icon" />
            <span class="tile__label">{tile.label}</span>
            <span
              class="tile__value"
              class:tile__value--compact={tile.value >= 100_000 && tile.value < 10_000_000}
              class:tile__value--dense={tile.value >= 10_000_000}
              title={formatNumber(tile.value)}
            >{formatNumber(tile.value)}</span>
          </div>
        {/if}
      {/each}
    </div>
    <div class="dash__queue-foot">
      <div class="dash__queue-reclaim">
        <span class="dash__queue-reclaim-label">{t("dashboard.panel_reclaimable")}</span>
        <strong class="dash__queue-reclaim-val num-unit" data-testid="dashboard-reclaimable">{formatBytes(reclaimable)}</strong>
      </div>
      <a class="panel__link" href="/">{t("dashboard.goto_review")}</a>
    </div>
  </section>
  </div>

  <div id="dashboard-failures" bind:this={failuresWrapEl}>
  <FailureAccordion
    tasks={failedTasks}
    loading={failuresLoading}
    error={failuresError}
    retrying={retryingFailures}
    message={retryMessage}
    hasMore={failureHasMore}
    page={failedTasksLimit / FAILED_TASKS_LIMIT}
    onprevious={failedTasksLimit > FAILED_TASKS_LIMIT ? () => void loadPreviousFailures() : undefined}
    onmore={() => void loadMoreFailures()}
    onreload={() => void refreshFailedTasks().catch((err) => errorStore.reportError(err))}
    onretry={(tasks) => void retryFailures(tasks)}
    {failedCount}
    open={failuresOpen}
    ontoggle={() => void toggleFailures()}
  />
  </div>

  {#if folders.length > 0}
    <section class="panel folders" data-testid="dashboard-folders">
      <div class="folders__head">
        <h2 class="panel__title">{t("dashboard.folders_title", { count: folders.length })}</h2>
        <button
          class="chip-btn"
          type="button"
          disabled={addingFolder}
          aria-busy={addingFolder}
          onclick={() => void addFolderFromDashboard()}
        >
          {t("dashboard.folders_add")}
        </button>
      </div>
      {#if folderActionMessage}
        <p class="folders__empty" role="status">{folderActionMessage}</p>
      {/if}
      <dl class="folders__rows">
        {#each folders as folder (folder.rootPath)}
          <div class="folders__row">
            <dt class="folders__path" translate="no" title={folder.rootPath}>{folder.rootPath}</dt>
            <dd class="folders__files num-unit">{t("dashboard.count_items", { count: formatNumber(folder.filesSeen) })}</dd>
            <dd class="folders__bytes num-unit">{formatBytes(folder.bytesSeen)}</dd>
            <dd class="folders__seen">
              {(folder.lastScanAt > 0 ? formatRelativeActivity(folder.lastScanAt * 1000, nowMs) : null) ?? "—"}
            </dd>
            <dd class="folders__actions">
              <button
                class="chip-btn"
                type="button"
                disabled={rescanningFolder !== null}
                aria-busy={rescanningFolder === folder.rootPath}
                onclick={() => void rescanFolderFromDashboard(folder.rootPath)}
              >
                {t("dashboard.folders_rescan")}
              </button>
            </dd>
            {#if totalFolderBytes > 0}
              <dd class="folders__bar" aria-hidden="true">
                <span class="folders__bar-fill" style:width={`${Math.max(2, Math.round((folder.bytesSeen / totalFolderBytes) * 100))}%`}></span>
              </dd>
            {/if}
          </div>
        {/each}
      </dl>
    </section>
  {:else if scanFolderCount === 0}
    <section class="panel folders" data-testid="dashboard-folders-empty">
      <div class="folders__head">
        <h2 class="panel__title">{t("dashboard.folders_title_empty")}</h2>
        <button
          class="btn btn--emphasis"
          type="button"
          disabled={addingFolder}
          aria-busy={addingFolder}
          onclick={() => void addFolderFromDashboard()}
        >
          {t("dashboard.folders_add")}
        </button>
      </div>
      <p class="folders__empty">{t("dashboard.folders_empty")}</p>
      {#if folderActionMessage}
        <p class="folders__empty" role="status">{folderActionMessage}</p>
      {/if}
    </section>
  {/if}

  <div class="dash__grid">
    <section class="panel"><h2 class="panel__title">{t("dashboard.panel_throughput")}</h2><p class="panel__value" class:panel__value--text={!speedKnown} data-testid="dashboard-speed">{speedText}</p><ProgressSparkline values={throughput} width={480} height={72} label={t("dashboard.sparkline_label")} /></section>
    <section class="panel"><h2 class="panel__title">{t("dashboard.panel_resources")}</h2><dl class="panel__rows"><div><dt>{t("dashboard.cpu")}</dt><dd class="panel__mono" class:panel__idle={idle && view.cpuPermille === 0}>{formatNumber(view.cpuPermille / 10, { minimumFractionDigits: 1, maximumFractionDigits: 1 })}%</dd></div><div><dt>{t("dashboard.memory")}</dt><dd class="panel__mono num-unit">{formatBytes(view.rssBytes)}</dd></div><div><dt>{t("dashboard.last_activity")}</dt><dd>{activityText}</dd></div>{#if view.pendingBytes > 0}<div><dt>{t("dashboard.pending_bytes")}</dt><dd class="panel__mono num-unit">{formatBytes(view.pendingBytes)}</dd></div>{/if}</dl></section>
    <section class="panel">
      <h2 class="panel__title">{t("dashboard.panel_scan")}</h2>
      <dl class="panel__rows">
        <div><dt>{t("dashboard.scan_discovered")}</dt><dd>{t("dashboard.count_items", { count: formatNumber(view.scanDiscovered) })}</dd></div>
        {#if folders.length === 0}
          {#each snapshot?.roots ?? [] as root (root.root)}
            <div class="panel__root" title={root.root}>
              <dt translate="no">{root.root}</dt>
              <dd>{t("dashboard.scan_root_stats", { pending: formatNumber(root.pending), done: formatNumber(root.done), failed: formatNumber(root.failed) })}</dd>
            </div>
          {/each}
        {/if}
        {#if view.currentFiles.length > 0}
          <div class="panel__row--current" title={view.currentFiles.join(", ")}>
            <dt>{t("dashboard.current_analyzing")}</dt>
            <dd>{t("dashboard.files_count", { count: view.currentFiles.length })}</dd>
            <dd class="panel__current-files" translate="no" data-testid="dashboard-current-files">
              {view.currentFiles.map((p) => fileName(p)).join(", ")}
            </dd>
          </div>
        {/if}
        <div><dt>{t("dashboard.partial_outstanding")}</dt><dd>{t("dashboard.count_items", { count: formatNumber(view.partialOutstanding) })}</dd></div><div class="panel__row--expandable">
            <dt class="panel__dt-toggle">
              <span>{t("dashboard.partial_skipped")}</span>
              {#if skippedBreakdown}
                <button
                  type="button"
                  class="dash__breakdown-btn"
                  aria-expanded={skippedBreakdownOpen}
                  title={t("dashboard.partial_skipped_details_aria")}
                  aria-label={`${t("dashboard.partial_skipped")} ${skippedBreakdownOpen ? t("dashboard.partial_details_close") : t("dashboard.partial_details_open")}`}
                  data-testid="partial-skipped-toggle"
                  onclick={() => (skippedBreakdownOpen = !skippedBreakdownOpen)}
                >
                  {skippedBreakdownOpen ? t("dashboard.partial_details_close") : t("dashboard.partial_details_open")}
                </button>
              {/if}
            </dt>
            <dd>{t("dashboard.count_items", { count: formatNumber(view.partialSkipped) })}</dd>
            {#if skippedBreakdownOpen && skippedBreakdown}
              <dd class="panel__breakdown" data-testid="partial-skipped-breakdown">
                {skippedBreakdown}
              </dd>
            {/if}
          </div><div><dt>{t("dashboard.partial_failed")}</dt><dd class:panel__warn={view.partialFailed > 0}>{t("dashboard.count_items", { count: formatNumber(view.partialFailed) })}</dd></div></dl></section>
  </div>
  {#if LoadedMissingHoldsDialog}
    <LoadedMissingHoldsDialog bind:open={missingHoldsOpen} onresolved={() => void progressStore.refresh()} />
  {/if}
  <RelocateSuggestionDialog
    bind:open={suggestOpen}
    oldPath={suggestOldPath}
    newPath={suggestNewPath}
    matched={suggestMatched}
    sampled={suggestSampled}
    onyes={handleDashboardSuggestionYes}
    onno={() => void handleDashboardSuggestionNo()}
  />
  <RelocateFolderDialog
    bind:open={relocateOpen}
    oldPath={relocateOldPath}
    initialNewPath={relocateInitialNewPath}
    onrelocated={(result) => void handleDashboardRelocated(result)}
  />
</section>

<style>
  .redownload-notice {
    display: flex;
    align-items: center;
    min-block-size: 44px;
    padding: 10px var(--space-xs);
    border: 1px solid var(--color-info-border);
    border-radius: var(--radius-lg);
    color: var(--color-body-strong);
    background: var(--color-info-bg);
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-display);
    text-decoration: none;
    transition: border-color 150ms ease-out;
  }
  .redownload-notice:hover { border-color: var(--color-ink); }

  .missing-hold-notice {
    display: flex;
    align-items: center;
    justify-content: space-between;
    width: 100%;
    min-block-size: 44px;
    padding: 10px var(--space-xs);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-lg);
    color: var(--color-body-strong);
    background: var(--color-surface-card);
    text-align: left;
    font: inherit;
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-display);
    cursor: pointer;
    transition: border-color 150ms ease-out;
  }
  .missing-hold-notice:hover {
    border-color: var(--color-ink);
  }

  .dash {
    display: flex;
    flex-direction: column;
    gap: clamp(var(--space-xs), 2.5cqi, var(--space-sm));
    padding: clamp(var(--space-xs), 2.5cqi, var(--space-sm));
    padding-bottom: max(clamp(var(--space-xs), 2.5cqi, var(--space-sm)), env(safe-area-inset-bottom, 0px));
    min-width: 0;
    /* 바깥 영역은 넘치는 내용을 숨기므로 대시보드가 스스로 스크롤한다. 없으면 아래쪽이 잘린다. */
    height: 100%;
    overflow-y: auto;
    container-type: inline-size;
  }

  .dash > * {
    flex-shrink: 0;
  }

  .dash__bento-hero {
    display: grid;
    grid-template-columns: minmax(0, 1.45fr) minmax(0, 1fr);
    gap: clamp(var(--space-xs), 2cqi, 18px);
    align-items: stretch;
    min-width: 0;
  }

  .dash__queue {
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    gap: 12px;
    padding: clamp(14px, 2.2cqi, 20px);
    border-radius: var(--radius-xl);
  }

  .dash__queue-foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xxs) var(--space-xs);
    padding-top: 10px;
    border-top: 1px solid var(--color-hairline);
  }

  .dash__queue-reclaim {
    display: flex;
    align-items: baseline;
    gap: var(--space-xxs);
    min-width: 0;
  }

  .dash__queue-reclaim-label {
    font-size: var(--type-caption-size);
    color: var(--color-muted);
  }

  .dash__queue-reclaim-val {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-title-sm-size);
    font-weight: var(--font-weight-strong);
    color: var(--color-success-text);
  }

  .dash__hero {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto auto;
    align-items: end;
    gap: 12px clamp(var(--space-xs), 2.5cqi, var(--space-sm));
    padding: clamp(14px, 2.2cqi, 20px);
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-xl);
    min-width: 0;
    container-type: inline-size;
  }

  .dash__headline {
    min-width: 0;
    align-self: start;
  }

  .dash__status { display: inline-flex; align-items: center; gap: var(--space-xxs); font-size: var(--type-caption-uppercase-size); font-weight: var(--type-caption-uppercase-weight); letter-spacing: var(--type-caption-uppercase-tracking); text-transform: var(--type-caption-uppercase-transform); color: var(--color-body-strong); word-break: keep-all; }
  .dash__dot { width: 8px; height: 8px; flex-shrink: 0; border-radius: var(--radius-full); background: var(--color-muted); }
  .dash__status--active { color: var(--color-info-text); }
  .dash__status--active .dash__dot { background: var(--color-info-icon); }
  .dash__status--idle { color: var(--color-success-text); }
  .dash__status--idle .dash__dot { background: var(--color-success-icon); }
  .dash__status--warn { color: var(--color-warning-text); }
  .dash__status--warn .dash__dot { background: var(--color-warning-icon); }
  .dash__caption { margin: var(--space-xxxs) 0 0; min-width: 0; color: var(--color-body); font-size: var(--type-body-sm-size); font-variant-numeric: tabular-nums; word-break: keep-all; overflow-wrap: anywhere; }
  /* 갱신되는 "N / M" 카운터 줄. 한글 자간이 벌어지지 않게 본문 서체 + tabular-nums를 쓴다(DESIGN.md "타이포"). */
  .dash__caption--count { font-family: var(--font-sans); font-variant-numeric: tabular-nums; }
  .dash__percent { display: flex; align-items: baseline; gap: 2px; color: var(--color-ink); }
  .dash__percent strong { font-family: var(--font-mono); font-size: clamp(2rem, 7cqi, 3rem); font-weight: var(--type-number-display-weight); line-height: 1; letter-spacing: -0.03em; font-variant-numeric: tabular-nums; }
  .dash__percent span { font-size: var(--type-title-md-size); color: var(--color-muted); }
  .dash__eta { display: flex; flex-wrap: wrap; min-width: 0; gap: var(--space-xs) 20px; }
  .dash__eta dl { margin: 0; min-width: 0; }
  .dash__eta dt { font-size: var(--type-caption-uppercase-size); font-weight: var(--type-caption-uppercase-weight); letter-spacing: var(--type-caption-uppercase-tracking); text-transform: var(--type-caption-uppercase-transform); color: var(--color-muted-soft); }
  .dash__eta dd { margin: 2px 0 0; min-width: 0; overflow-wrap: anywhere; font-family: var(--font-sans); font-size: var(--type-title-sm-size); font-weight: var(--font-weight-strong); color: var(--color-body-strong); font-variant-numeric: tabular-nums; }
  /* 진행은 info, 완료는 success. 빨강은 경보로 읽히므로 쓰지 않는다(DESIGN.md "색"). */
  .dash__bar {
    grid-column: 1 / -1;
    appearance: none;
    -webkit-appearance: none;
    border: 0 solid;
    overflow: clip;
    width: 100%;
    height: 7px;
    border-radius: var(--radius-full);
    background: var(--color-canvas);
    --dash-bar-fill: var(--color-info-icon);
  }
  .dash__bar--done {
    --dash-bar-fill: var(--color-success-icon);
  }
  .dash__bar::-webkit-progress-bar {
    background: transparent;
  }
  .dash__bar::-webkit-progress-value {
    background: var(--dash-bar-fill);
    border-radius: var(--radius-full);
    transition: inline-size 240ms ease-out;
  }
  .dash__bar::-moz-progress-bar {
    background: var(--dash-bar-fill);
    border-radius: var(--radius-full);
    transition: inline-size 240ms ease-out;
  }
  .dash__subphase {
    grid-column: 1 / -1;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xxs) var(--space-sm);
    padding: 8px 12px;
    background: var(--color-canvas-soft);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-md);
    min-width: 0;
  }
  .dash__subphase-head,
  .dash__subphase-stats {
    display: inline-flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--space-xxs);
    min-width: 0;
  }
  .dash__subphase-label {
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--type-caption-uppercase-weight);
    letter-spacing: var(--type-caption-uppercase-tracking);
    text-transform: var(--type-caption-uppercase-transform);
    color: var(--color-body-strong);
  }
  .dash__subphase-badge {
    display: inline-flex;
    align-items: center;
    padding: 2px 8px;
    border-radius: var(--radius-full);
    border: 1px solid var(--color-hairline);
    background: var(--color-surface-card);
    color: var(--color-muted-soft);
    font-size: var(--type-caption-size);
    font-weight: var(--font-weight-strong);
  }
  .dash__subphase-badge--extracting,
  .dash__subphase-badge--verifying {
    border-color: var(--color-info-border);
    color: var(--color-info-text);
  }
  .dash__subphase-badge--unavailable {
    border-color: var(--color-warning-border);
    color: var(--color-warning-text);
  }
  .dash__subphase-count {
    font-family: var(--font-mono);
    font-size: var(--type-body-sm-size);
    font-variant-numeric: tabular-nums;
    color: var(--color-body-strong);
  }
  .dash__subphase-failed {
    font-family: var(--font-sans);
    font-size: var(--type-caption-size);
    font-variant-numeric: tabular-nums;
    color: var(--color-warning-text);
  }
  .dash__subphase-reason {
    flex: 1 0 100%;
    min-width: 0;
    max-width: 100%;
    margin: 0;
    font-size: var(--type-caption-size);
    color: var(--color-warning-text);
    word-break: keep-all;
    overflow-wrap: anywhere;
  }
  .dash__tiles { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; }
  .tile { display: grid; grid-template-columns: auto minmax(0, 1fr); grid-template-rows: auto auto; align-items: center; column-gap: var(--space-xxs); padding: 12px 14px; background: var(--color-canvas-soft); border: 1px solid var(--color-hairline); border-radius: var(--radius-lg); min-width: 0; text-align: left; }
  .tile--action { cursor: pointer; font: inherit; color: inherit; transition: border-color 150ms ease-out, background-color 150ms ease-out; }
  .tile--action:hover { border-color: var(--color-warning-text); background: var(--color-surface-hover); }
  .tile__jump { grid-column: 2; font-size: var(--type-caption-size); color: var(--color-warning-text); margin-top: 2px; }
  .tile--running.tile--nonzero .tile__value { color: var(--color-info-text); }
  .tile--done.tile--nonzero .tile__value { color: var(--color-success-text); }
  .tile--alert { background: var(--color-warning-bg); border-color: var(--color-warning-border); }
  .tile--alert .tile__value { color: var(--color-warning-text); }
  .tile :global(.tile__icon) { grid-row: 1 / span 2; font-size: 1.25rem; color: var(--color-muted-soft); }
  .tile--running :global(.tile__icon) { color: var(--color-info-icon); }
  .tile--done :global(.tile__icon) { color: var(--color-success-icon); }
  .tile--alert :global(.tile__icon) { color: var(--color-warning-icon); }
  .tile__label { min-width: 0; font-size: var(--type-caption-uppercase-size); font-weight: var(--type-caption-uppercase-weight); letter-spacing: var(--type-caption-uppercase-tracking); text-transform: var(--type-caption-uppercase-transform); color: var(--color-muted-soft); }
  .tile__value { margin: 0; min-width: 0; overflow-wrap: anywhere; font-family: var(--font-mono); font-size: clamp(1.5rem, 5cqi, var(--type-display-lg-size)); font-weight: var(--font-weight-strong); line-height: 1.1; color: var(--color-ink); font-variant-numeric: tabular-nums; }
  .tile__value--compact { font-size: clamp(1rem, 2.8cqi, 1.375rem); }
  .tile__value--dense { font-size: clamp(0.875rem, 2cqi, 1.0625rem); }
  .dash__grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 280px), 1fr)); gap: var(--space-xs); }
  .panel__value { margin: 0; min-width: 0; overflow-wrap: anywhere; font-family: var(--font-mono); font-size: var(--type-display-md-size); font-weight: var(--font-weight-strong); color: var(--color-ink); font-variant-numeric: tabular-nums; }
  .panel__value--text { font-family: var(--font-sans); }
  .panel__rows { display: flex; flex-direction: column; gap: var(--space-xxs); margin: 0; }
  .panel__rows > div { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: baseline; gap: 2px var(--space-xs); }
  .panel__rows dt { font-size: var(--type-body-sm-size); color: var(--color-body); min-width: 0; }
  .panel__rows dd { margin: 0; font-family: var(--font-sans); font-size: var(--type-title-sm-size); color: var(--color-body-strong); font-variant-numeric: tabular-nums; min-width: 0; overflow-wrap: anywhere; }
  .panel__rows dd.panel__mono { font-family: var(--font-mono); }
  .panel__rows > .panel__root { flex-wrap: wrap; }
  .panel__rows > .panel__row--current { flex-wrap: wrap; row-gap: 2px; }
  .panel__rows .panel__current-files {
    flex: 1 0 100%;
    font-family: var(--font-mono);
    font-size: var(--type-caption-size);
    color: var(--color-muted);
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .panel__root dt { min-width: 0; overflow-wrap: anywhere; }
  .panel__root dd { min-width: 0; overflow-wrap: anywhere; font-size: var(--type-body-sm-size); }
  .panel__rows .panel__idle { color: var(--color-success-text); }
  .panel__rows .panel__warn { color: var(--color-warning-text); }
  .panel__dt-toggle {
    display: inline-flex;
    align-items: center;
    gap: var(--space-xs);
  }
  .dash__breakdown-btn {
    min-height: 28px;
    font-size: var(--type-caption-size);
    padding: var(--space-xxxs) var(--space-xxs);
    background: transparent;
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-md);
    color: var(--color-body);
    cursor: pointer;
  }
  .dash__breakdown-btn:hover {
    background: var(--color-surface-hover);
  }
  .panel__rows > .panel__row--expandable {
    flex-wrap: wrap;
    row-gap: var(--space-xxs);
  }
  .panel__rows .panel__breakdown {
    flex: 1 0 100%;
    font-family: var(--font-sans);
    font-size: var(--type-caption-size);
    color: var(--color-body);
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-sm);
    padding: var(--space-xxs) var(--space-xs);
    word-break: keep-all;
  }
  .panel__link { display: inline-flex; align-items: center; min-block-size: 28px; color: var(--color-info-text); font-size: var(--type-body-sm-size); text-decoration: none; font-weight: var(--font-weight-display); transition: color 150ms ease-out; white-space: nowrap; }
  .panel__link:hover { color: var(--color-ink); text-decoration: underline; }

  .dash__hero-foot {
    grid-column: 1 / -1;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 10px var(--space-xs);
    padding-top: 12px;
    border-top: 1px solid var(--color-hairline);
    min-width: 0;
  }
  .dash__stop-hint {
    margin: 0;
    flex: 1 1 240px;
    color: var(--color-muted);
    font-size: var(--type-caption-size);
  }
  .dash__tools {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: 6px var(--space-xxs);
    margin-left: auto;
    min-width: 0;
  }
  .dash__tools-poll,
  .dash__tools-run {
    display: inline-flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px var(--space-xxs);
    min-width: 0;
  }
  .dash__tools :global(.btn) { min-height: 34px; }

  .dash__poll {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--type-caption-size);
    color: var(--color-muted);
  }

  .dash__poll select {
    min-height: 34px;
    padding: 5px var(--space-xxs);
    background: var(--color-canvas-soft);
    color: var(--color-body-strong);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-md);
    font: inherit;
    font-size: var(--control-font-size);
  }

  .folders {
    container-type: inline-size;
  }

  .folders__head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xs);
  }

  .folders__rows {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    margin: 0;
  }

  .folders__row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto auto auto auto;
    align-items: center;
    gap: var(--space-xs);
    padding: var(--space-xxxs) 0;
    border-bottom: 1px solid var(--color-hairline);
  }

  .folders__row:last-child {
    border-bottom: none;
  }

  .folders__path {
    min-width: 0;
    white-space: normal;
    overflow-wrap: anywhere;
    font-family: var(--font-mono);
    font-size: var(--type-body-sm-size);
    color: var(--color-body-strong);
  }

  .folders__row dd {
    margin: 0;
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-body-sm-size);
    color: var(--color-body);
    white-space: nowrap;
    text-align: right;
  }

  .folders__files,
  .folders__bytes {
    min-width: 88px;
  }

  .folders__bytes {
    font-family: var(--font-mono);
  }

  .folders__seen {
    min-width: 72px;
    font-family: var(--font-sans);
    color: var(--color-muted-soft);
  }

  .folders__bar {
    grid-column: 1 / -1;
    width: 100%;
    height: 5px;
    border-radius: var(--radius-full);
    background: var(--color-canvas);
    overflow: hidden;
    text-align: left;
  }

  .folders__bar-fill {
    display: block;
    height: 100%;
    border-radius: var(--radius-full);
    background: var(--color-success-icon);
  }

  /* 좁은 패널에서는 표 형식을 카드 목록으로 접어 메타·버튼이 잘리지 않게 한다(DESIGN.md "반응형"). */
  @container (max-width: 560px) {
    .folders__row {
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      gap: var(--space-xxxs) var(--space-xs);
      padding: var(--space-xxs) 0;
    }
    .folders__path,
    .folders__bar {
      flex: 1 0 100%;
    }
    .folders__row dd {
      min-width: 0;
      text-align: left;
    }
    .folders__actions {
      margin-left: auto;
    }
  }

  .panel {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxs);
    padding: var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
    min-width: 0;
  }

  .panel__title {
    margin: 0;
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--type-caption-uppercase-weight);
    letter-spacing: var(--type-caption-uppercase-tracking);
    text-transform: var(--type-caption-uppercase-transform);
    color: var(--color-muted-soft);
  }

  .folders__empty {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
    color: var(--color-muted-soft);
    font-size: var(--type-body-sm-size);
  }

  @container (max-width: 760px) {
    .dash__bento-hero {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  @container (max-width: 580px) {
    .dash__hero {
      align-items: flex-start;
      grid-template-columns: minmax(0, 1fr) auto;
    }
    .dash__percent {
      grid-column: 2;
      grid-row: 1;
      justify-self: end;
    }
    .dash__eta {
      grid-column: 1 / -1;
      grid-row: 2;
    }
    .dash__tools {
      flex-direction: column;
      align-items: stretch;
      gap: var(--space-xxs);
      width: 100%;
      margin-left: 0;
    }
    .dash__tools-poll {
      display: flex;
      justify-content: space-between;
      width: 100%;
    }
    .dash__tools-run {
      display: grid;
      grid-template-columns: repeat(2, minmax(0, 1fr));
      width: 100%;
      gap: var(--space-xxs);
    }
    .dash__tools-run .dash__stop-btn {
      border-color: var(--color-hairline-strong);
      background: var(--color-canvas-soft);
    }
    .dash__tools-note {
      grid-column: 1 / -1;
      order: 1;
    }
  }
  @media (max-width: 720px) {
    .dash {
      padding-bottom: var(--space-xs);
    }
  }
  @media (pointer: coarse), (max-width: 720px) {
    .dash__tools :global(.btn),
    .dash__poll select,
    .dash__breakdown-btn {
      min-block-size: 44px;
    }
    .panel__link {
      display: inline-flex;
      align-items: center;
      align-self: flex-start;
      min-block-size: 44px;
    }
  }
  @media (pointer: coarse) {
    .dash__breakdown-btn,
    .panel__link {
      min-inline-size: 44px;
    }
  }
</style>
