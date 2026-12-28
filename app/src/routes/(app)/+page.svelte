<script lang="ts">
  import { t } from "#lib/i18n/index.ts";
  import DataFreshness from "#lib/components/DataFreshness.svelte";
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import { page } from "$app/state";
  import { afterNavigate, goto, snapshot } from "$app/navigation";
  import { readReviewView, writeReviewView, type ReviewFilter, type SortMode } from "#lib/model/view-query.ts";
  import { delayedFlag } from "#lib/model/delayed-flag.svelte.ts";
  import ClusterCard from "#lib/components/ClusterCard.svelte";
  import { loadBulkDeleteDialog, loadCompareView } from "#lib/components/lazy-review.ts";
  import { createLazyComponent } from "#lib/util/lazy-component.svelte.ts";
  import Icon from "#lib/components/Icon.svelte";
  import ModalDialog from "#lib/components/ModalDialog.svelte";
  import IntroOutroToggleBar from "#lib/components/IntroOutroToggleBar.svelte";
  import VirtualList from "#lib/components/VirtualList.svelte";
  import { dataSource } from "#lib/app-data.ts";
  import { warnCode } from "#lib/errors/logCode.ts";
  import { formatBytes, formatNumber } from "#lib/model/format.ts";
  import { pickFolder } from "#lib/ipc/rpc.ts";
  import { addScanFolder, type BestCopyMode } from "#lib/data/settings.ts";
  import { safeStorageGet, safeStorageSet } from "#lib/data/safe-storage.ts";
  import {
    ClusterIdTracker,
    clusterAsGroup,
    clusterOverlapGroupIds,
    clustersEqual,
    mergeStable,
    nextClusterAfter,
    partitionClustersByIntroOutro,
  } from "#lib/model/cluster.ts";
  import { introOutroVisibilityStore } from "#lib/stores/introOutroVisibilityStore.svelte.ts";
  import type { ClusterTabCounts, ClusterView, DeleteOutcome, ServerClusterSort } from "#lib/data/datasource.ts";
  import { applyClusterChanges, readClusterPage, readClusterPrefix, sameView, type ClusterWindow } from "#lib/model/cluster-changes.ts";
  import {
    canSkipGroupRefresh,
    isScanning,
    refreshLimit,
    shouldRefreshGroups,
  } from "#lib/model/progress.ts";
  import {
    FrameTimingBuffer,
    sampleFrames,
    type FrameTimingStats,
  } from "#lib/model/frame-timing.ts";
  import {
    buildBulkDeleteRequests,
    buildClusterDeleteRequests,
    planBulkDeletion,
    type BulkDeletionPlan,
    type DeleteMode,
  } from "#lib/model/safe-delete.ts";
  import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
  import { reviewBannerStore, type ReviewBanner, type ReviewUndo } from "#lib/stores/reviewBannerStore.ts";
  import {
    fetchClusterCrossGroupConflicts,
    clearCrossGroupConflictsCache,
  } from "#lib/data/crossGroupConflictsCache.ts";
  import {
    clearPartialOverlapsCache,
    getCachedPartialOverlaps,
    getPartialOverlapsCacheGeneration,
    setCachedPartialOverlaps,
  } from "#lib/data/partialOverlapsCache.ts";
  import type { CrossGroupConflict } from "#lib/model/types.ts";
  import {
    collectUndoableBatchIds,
    executeDeleteRequests,
    executeUndoBatches,
  } from "#lib/data/delete-execution.ts";
  import type {
    ClipOverlap,
    ContentCluster,
    ReviewDecision,
    ReviewPairDecision,
    ReviewStatus,
    TrustLevel,
  } from "#lib/model/types.ts";
  import { errorStore } from "#lib/stores/errorStore.svelte.ts";
  import { lockStore } from "#lib/stores/lockStore.svelte.ts";
  import { progressStore } from "#lib/stores/progressStore.svelte.ts";
  import { exportClustersToCsv, triggerFileDownload } from "#lib/model/export.ts";
  import { filterClusters } from "#lib/model/cluster-filter.ts";

  const PAGE_SIZE = 30;
  const LOAD_ALL_PAGE_SIZE = 2000;
  const BASE_ROW_HEIGHT = 140;
  const PARTIAL_OVERLAPS_DEBOUNCE_MS = 120;

  const FRAME_TIMING_SAMPLE_CAPACITY = 120;

  const LIST_MIN_WIDTH = 300;
  const DETAIL_MIN_WIDTH = 390;
  const SPLITTER_WIDTH = 6;
  const SPLIT_MIN_WIDTH = LIST_MIN_WIDTH + SPLITTER_WIDTH + DETAIL_MIN_WIDTH;
  const SPLITTER_KEY_STEP = 24;

  type Filter = TrustLevel | "ALL";

  // Filter, review tab, search and sort live in the URL (reload and back keep them).
  const initialView = readReviewView(page.url.searchParams);
  let filter = $state<Filter>(initialView.trust ?? "ALL");

  // 마지막으로 본 검토 상태 탭을 브라우저에 기억한다(뷰어별 편의 값).
  const REVIEW_TAB_KEY = "dupesift.reviewTab";
  const reviewTabs = [
    { id: "UNREVIEWED" as ReviewStatus, key: "review.status_unreviewed" as const },
    { id: "HOLD" as ReviewStatus, key: "review.status_hold" as const },
    { id: "DONE" as ReviewStatus, key: "review.status_done" as const },
  ];
  function loadReviewTab(): ReviewStatus {
    const saved = safeStorageGet(REVIEW_TAB_KEY);
    if (reviewTabs.some((t) => t.id === saved)) return saved as ReviewStatus;
    return "UNREVIEWED";
  }

  function saveReviewTab(next: ReviewFilter): void {
    if (next !== "ALL") safeStorageSet(REVIEW_TAB_KEY, next);
  }
  let review = $state<ReviewFilter>(initialView.review ?? loadReviewTab());

  function reviewArg(rev: ReviewFilter = review): ReviewStatus | undefined {
    return rev === "ALL" ? undefined : rev;
  }

  /** 신뢰도 탭과 검토 상태 탭을 합친 현재 보기. 응답이 늦게 오면 이 값으로 버린다. */
  function viewKey(): string {
    return `${filter}|${review}|${serverSearch}|${serverSort ?? ""}`;
  }
  /** 서버가 전체 목록에 적용하는 검색·정렬. 화면 필터는 이 결과 위에 그대로 한 번 더 걸린다. */
  function listArgs(): { search?: string; sort?: ServerClusterSort } {
    return { search: serverSearch || undefined, sort: serverSort };
  }
  // 서버가 한 번에 돌려주는 묶음 수 상한(`rpc.rs` MAX_QUERY_PAGE_SIZE). 넘기면 400으로 거부된다.
  const MAX_LIST_LIMIT = 10_000;
  /** 목록 앞쪽 `count`개를 다시 받는다. "전체 불러오기"로 상한보다 많이 불러온 뒤에도 갱신이 되도록 나눠 받는다. */
  function listPrefix(trust: TrustLevel | undefined, rev: ReviewFilter, count: number) {
    return readClusterPrefix(dataSource, { trust, review: reviewArg(rev), ...listArgs() }, count, MAX_LIST_LIMIT);
  }

  // `serverWindow` holds the contiguous server prefix `0..rows.length` for `view`,
  // even when `mergeStable` keeps `clusters` in a stable display order or holds back `pendingNew`.
  let pageView: ClusterView | undefined;
  let serverWindow: ClusterWindow | undefined;

  function rememberWindow(window: ClusterWindow): void {
    const { view, rows } = window;
    const valid =
      Boolean(view) &&
      rows.length <= view!.total &&
      (rows.length === view!.total || rows.length > 0);
    pageView = valid ? view : undefined;
    serverWindow = valid ? window : undefined;
  }

  /** Returns `undefined` for a full window (omit `limit`), the held prefix size for a partial window, or `null` if delta is unsupported. */
  function clusterChangeLimit(window: ClusterWindow): number | undefined | null {
    const { view, rows } = window;
    if (!view) return null;
    if (rows.length === view.total) return undefined;
    if (rows.length > 0 && rows.length < view.total && rows.length <= MAX_LIST_LIMIT) {
      return rows.length;
    }
    return null;
  }
  // Replacement-only arrays/objects: avoid deep Svelte 5 Proxy wrapping on 10k-50k clusters.
  let clusters = $state.raw<ContentCluster[]>([]);
  const shownClusterIds = new ClusterIdTracker();

  function replaceClusters(next: ContentCluster[], generation: number): void {
    clusters = next;
    shownClusterIds.replace(next, generation);
  }

  function appendUniqueClusters(incoming: readonly ContentCluster[], generation: number): number {
    const merged = shownClusterIds.appendUnique(clusters, incoming, generation);
    if (merged.addedCount > 0) {
      clusters = merged.clusters;
    }
    return merged.addedCount;
  }
  // DESIGN.md: back navigation restores the list scroll (the list scrolls inside VirtualList, not the window).
  let listScrollTop = 0;
  let restoredListScrollTop = $state(0);
  snapshot({
    id: "review-list-scroll",
    capture: (): number => listScrollTop,
    restore: (value: number): void => {
      restoredListScrollTop = value;
    },
  });
  let total = $state(0);
  let loading = $state(false);
  /** A full reload (tab or filter switch) is replacing the list; the old cards must not be used. */
  let replacingList = $state(false);
  const showInitialLoading = delayedFlag(() => loading && total === 0);
  let trustCounts = $state<Partial<Record<Filter, number>>>({});
  let reviewCounts = $state<Partial<Record<ReviewStatus, number>>>({});
  let searchQuery = $state(initialView.query ?? "");
  let onlyWithSelected = $state(initialView.onlyWithSelected ?? false);
  let hideResolved = $state(initialView.hideResolved ?? false);
  function isClipOnlySort(mode: SortMode): boolean {
    return mode === "match_rate_desc" || mode === "match_rate_asc";
  }

  function normalizeSortForFilter(nextFilter: Filter, mode: SortMode): SortMode {
    return nextFilter !== "POSSIBLE" && isClipOnlySort(mode) ? "default" : mode;
  }

  let sortMode = $state<SortMode>(
    normalizeSortForFilter(initialView.trust ?? "ALL", initialView.sort ?? "default"),
  );
  // 검색어는 입력이 멈춘 뒤에만 서버로 보낸다. 그동안은 불러온 범위를 화면이 바로 거른다.
  const SERVER_SEARCH_DEBOUNCE_MS = 300;
  let serverSearch = $state(untrack(() => searchQuery.trim()));
  // "정리 가능 용량"을 포함한 모든 비기본 정렬은 서버가 전체 탭을 정렬한다.
  const serverSort = $derived<ServerClusterSort | undefined>(
    sortMode === "default" ? undefined : sortMode,
  );
  $effect(() => {
    const next = searchQuery.trim();
    if (next === untrack(() => serverSearch)) return;
    const timer = setTimeout(() => {
      serverSearch = next;
    }, SERVER_SEARCH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  });
  let lastServerListKey = untrack(() => `${serverSearch}|${serverSort ?? ""}`);
  $effect(() => {
    const key = `${serverSearch}|${serverSort ?? ""}`;
    if (key === lastServerListKey) return;
    lastServerListKey = key;
    untrack(() => void reload({ keepSelection: true }));
  });
  const SEARCH_URL_DEBOUNCE_MS = 150;
  let searchUrlTimer: ReturnType<typeof setTimeout> | null = null;
  let pendingSearchUrlView: {
    trust: Filter;
    review: ReviewFilter;
    query: string;
    sort: SortMode;
    onlyWithSelected: boolean;
    hideResolved: boolean;
  } | null = null;
  let lastSyncedNonQueryKey = untrack(
    () => `${filter}|${review}|${sortMode}|${onlyWithSelected}|${hideResolved}`,
  );
  let selfShallowSyncCount = 0;

  function syncReviewUrlNow(view: {
    trust: Filter;
    review: ReviewFilter;
    query: string;
    sort: SortMode;
    onlyWithSelected: boolean;
    hideResolved: boolean;
  }): void {
    const current = new URL(location.href);
    const next = writeReviewView(current.searchParams, view);
    if (next.toString() === current.searchParams.toString()) return;
    current.search = next.toString();
    selfShallowSyncCount += 1;
    try {
      // SvelteKit 3: a shallow, replacing goto updates the URL without navigating (was replaceState).
      goto(current, { state: page.state, shallow: true, replace: true }).catch(() => {
        selfShallowSyncCount = Math.max(0, selfShallowSyncCount - 1);
      });
    } catch {
      selfShallowSyncCount = Math.max(0, selfShallowSyncCount - 1);
      // Before the router starts (tests) the URL is left as is.
    }
  }

  function cancelPendingSearchUrlSync(): void {
    if (searchUrlTimer !== null) {
      clearTimeout(searchUrlTimer);
      searchUrlTimer = null;
    }
    pendingSearchUrlView = null;
  }

  function flushPendingSearchUrlSync(): void {
    if (searchUrlTimer === null || pendingSearchUrlView === null) return;
    const view = pendingSearchUrlView;
    clearTimeout(searchUrlTimer);
    searchUrlTimer = null;
    pendingSearchUrlView = null;
    if (typeof location !== "undefined" && location.pathname === "/") {
      syncReviewUrlNow(view);
    }
  }

  let stopResizeListeners: (() => void) | null = null;

  onDestroy(() => {
    groupLoadGeneration += 1;
    cancelPendingOverlapFetch();
    flushPendingSearchUrlSync();
    stopResizeListeners?.();
  });

  $effect(() => {
    const view = {
      trust: filter,
      review,
      query: searchQuery,
      sort: sortMode,
      onlyWithSelected,
      hideResolved,
    };
    const nonQueryKey = `${filter}|${review}|${sortMode}|${onlyWithSelected}|${hideResolved}`;
    // Compare with the browser URL and read page.state untracked: a shallow goto updates page.state (and
    // does not have to move page.url), so depending on either re-ran this effect in a loop (SvelteKit 3).
    untrack(() => {
      if (nonQueryKey !== lastSyncedNonQueryKey) {
        lastSyncedNonQueryKey = nonQueryKey;
        cancelPendingSearchUrlSync();
        syncReviewUrlNow(view);
        return;
      }
      const current = new URL(location.href);
      const next = writeReviewView(current.searchParams, view);
      if (next.toString() === current.searchParams.toString()) {
        cancelPendingSearchUrlSync();
        return;
      }
      if (searchUrlTimer !== null) clearTimeout(searchUrlTimer);
      pendingSearchUrlView = view;
      searchUrlTimer = setTimeout(() => {
        searchUrlTimer = null;
        const latest = pendingSearchUrlView;
        pendingSearchUrlView = null;
        if (latest) syncReviewUrlNow(latest);
      }, SEARCH_URL_DEBOUNCE_MS);
    });
  });
  // A link, history step, or external goto (e.g. CommandPalette) to this same page reuses the component:
  // read the new URL into the view. Ignore only our own shallow URL sync above.
  afterNavigate((navigation) => {
    if (navigation.type === "goto" && selfShallowSyncCount > 0) {
      selfShallowSyncCount -= 1;
      return;
    }
    if (navigation.type !== "link" && navigation.type !== "popstate" && navigation.type !== "goto") {
      return;
    }
    cancelPendingSearchUrlSync();
    const targetParams = navigation.to?.url.searchParams ?? page.url.searchParams;
    const view = readReviewView(targetParams);
    const nextQuery = view.query ?? "";
    const nextServerSearch = nextQuery.trim();
    const nextFilter = view.trust ?? "ALL";
    const nextSort = normalizeSortForFilter(nextFilter, view.sort ?? "default");
    const nextServerSort: ServerClusterSort | undefined =
      nextSort === "default" ? undefined : nextSort;
    const nextReview = view.review ?? loadReviewTab();

    const filterOrReviewChanged = nextFilter !== filter || nextReview !== review;
    const nextServerListKey = `${nextServerSearch}|${nextServerSort ?? ""}`;
    const serverListChanged = nextServerListKey !== lastServerListKey;

    searchQuery = nextQuery;
    serverSearch = nextServerSearch;
    sortMode = nextSort;
    onlyWithSelected = view.onlyWithSelected ?? false;
    hideResolved = view.hideResolved ?? false;
    filter = nextFilter;
    review = nextReview;

    lastSyncedNonQueryKey = `${nextFilter}|${nextReview}|${nextSort}|${onlyWithSelected}|${hideResolved}`;
    lastServerListKey = nextServerListKey;

    if (filterOrReviewChanged) {
      void reload();
    } else if (serverListChanged) {
      void reload({ keepSelection: true });
    }
  });
  // 백그라운드 갱신에서 받았지만 목록 순서를 지키려고 아직 끼워 넣지 않은 새 묶음 수.
  let pendingNew = $state(0);
  // 숨긴 묶음 때문에 이어 불러오는 중 아무것도 더하지 못했으면 다음 전체 갱신까지 멈춘다(무한 반복 방지).
  let autoLoadStalled = $state(false);

  const introOutroSplit = $derived(partitionClustersByIntroOutro(clusters));
  const visibleClusters = $derived(
    introOutroVisibilityStore.shown ? clusters : introOutroSplit.visible,
  );
  const activeBestCopyMode = $derived(settingsStore.current.bestCopyMode);
  const displayedClusters = $derived(
    filterClusters(visibleClusters, {
      onlyWithSelected,
      hideResolved,
      searchQuery,
      bestCopyMode: activeBestCopyMode,
    }),
  );

  function handleExportCsv(): void {
    const list = displayedClusters;
    const csv = exportClustersToCsv(list, activeBestCopyMode);
    const dateStr = new Date().toISOString().slice(0, 10);
    triggerFileDownload(csv, `dupesift-duplicates-${dateStr}.csv`, "text/csv;charset=utf-8;");
  }

  const hiddenIntroOutroCount = $derived(introOutroSplit.hidden.length);
  let selectedCluster = $state.raw<ContentCluster | null>(null);
  // Each RPC response replaces the complete list. Its entries are read-only in the comparison view.
  let selectedOverlaps = $state.raw<ClipOverlap[]>([]);
  let selectedConflicts = $state.raw<CrossGroupConflict[]>([]);

  let listWidth = $state<number | null>(null);
  let reviewEl: HTMLDivElement | undefined = $state();
  let remProbeEl: HTMLSpanElement | undefined = $state();
  let rootFontPx = $state(16);
  const rowHeight = $derived(
    Math.max(BASE_ROW_HEIGHT, Math.round(BASE_ROW_HEIGHT * (rootFontPx / 16))),
  );
  let reviewWidth = $state(SPLIT_MIN_WIDTH);
  let virtualList: { scrollToIndex?: (index: number) => void } | undefined = $state();
  let compareView: { openDeleteDialog?: () => boolean } | undefined = $state();
  const compareViewLoader = createLazyComponent(() => loadCompareView());
  const LoadedCompareView = $derived(compareViewLoader.component);

  const bulkDeleteDialogLoader = createLazyComponent(() => loadBulkDeleteDialog());
  const LoadedBulkDeleteDialog = $derived(bulkDeleteDialogLoader.component);

  $effect(() => {
    if (selectedCluster && !LoadedCompareView) {
      void compareViewLoader.ensure().catch((err) => {
        selectedCluster = null;
        selectedOverlaps = [];
        selectedConflicts = [];
        errorStore.reportError(err);
      });
    }
  });

  $effect(() => {
    if (bulkDialogOpen && !LoadedBulkDeleteDialog) {
      void bulkDeleteDialogLoader.ensure().catch((err) => {
        bulkDialogOpen = false;
        errorStore.reportError(err);
      });
    }
  });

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
    const el = reviewEl;
    if (!el) return;
    const initialWidth = el.clientWidth || el.getBoundingClientRect().width;
    if (initialWidth > 0) reviewWidth = initialWidth;
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver((entries) => {
      const nextWidth = entries[0]?.contentRect.width ?? el.clientWidth;
      if (nextWidth > 0) reviewWidth = nextWidth;
    });
    observer.observe(el);
    return () => observer.disconnect();
  });

  const listBounds = $derived({
    min: LIST_MIN_WIDTH,
    max: Math.max(LIST_MIN_WIDTH, reviewWidth - DETAIL_MIN_WIDTH - SPLITTER_WIDTH),
  });
  const effectiveListWidth = $derived(
    listWidth === null
      ? null
      : Math.min(Math.max(listWidth, listBounds.min), listBounds.max),
  );
  const isSinglePane = $derived(reviewWidth < SPLIT_MIN_WIDTH);

  function setListWidth(next: number): void {
    const { min, max } = listBounds;
    listWidth = Math.min(Math.max(next, min), max);
  }

  function startResize(event: PointerEvent): void {
    event.preventDefault();
    const container = reviewEl;
    if (!container) return;
    stopResizeListeners?.();
    const rectLeft = container.getBoundingClientRect().left;
    const onMove = (e: PointerEvent) => {
      setListWidth(e.clientX - rectLeft);
    };
    const cleanup = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", cleanup);
      window.removeEventListener("pointercancel", cleanup);
      if (stopResizeListeners === cleanup) stopResizeListeners = null;
    };
    stopResizeListeners = cleanup;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", cleanup);
    window.addEventListener("pointercancel", cleanup);
  }

  function resizeWithKeyboard(event: KeyboardEvent): void {
    const current = effectiveListWidth ?? (reviewWidth - SPLITTER_WIDTH) / 2;
    if (event.key === "ArrowLeft") setListWidth(current - SPLITTER_KEY_STEP);
    else if (event.key === "ArrowRight") setListWidth(current + SPLITTER_KEY_STEP);
    else if (event.key === "Home") setListWidth(LIST_MIN_WIDTH);
    else if (event.key === "End") setListWidth(Number.POSITIVE_INFINITY);
    else return;
    event.preventDefault();
  }

  const progressSnapshot = $derived(progressStore.snapshot);
  let lastGroupsRevision: number | null = null;

  // 배너는 다른 화면에 다녀와도 남는다(서버의 되돌리기는 그대로 유효하다).
  const savedBanner = reviewBannerStore.get();
  let undoBatchIds = $state.raw<readonly number[]>([...savedBanner.deleteBatchIds]);
  let undoBannerDetail = $state(savedBanner.detail);
  let undoBannerVisible = $state(savedBanner.visible);
  let undoBannerOk = $state(savedBanner.ok);
  let undoInProgress = $state(false);
  let decisionBanner = $state(savedBanner.decision);
  let notice = $state("");
  let shortcutsOpen = $state(false);
  let moreFiltersOpen = $state(false);
  let moreFiltersEl: HTMLDetailsElement | undefined = $state();
  let moreFiltersSummaryEl: HTMLElement | undefined = $state();

  $effect(() => {
    const el = moreFiltersEl;
    if (!el || typeof window === "undefined") return;
    const onPointerDown = (event: PointerEvent): void => {
      if ((moreFiltersOpen || el.open) && event.target instanceof Node && !el.contains(event.target)) {
        moreFiltersOpen = false;
        el.open = false;
      }
    };
    window.addEventListener("pointerdown", onPointerDown);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
    };
  });
  // 마지막 판단 직전의 쌍 판단. 배너의 되돌리기가 이 값을 그대로 다시 쓴다(판단은 파일 쌍 단위라
  // 묶음 상태만으로는 이전 판단을 알 수 없다).
  let reviewUndo = $state.raw<ReviewUndo | null>(savedBanner.reviewUndo);
  let pageDestroyed = false;
  let savingOwnBanner = false;

  function persistReviewBanner(next: ReviewBanner): void {
    savingOwnBanner = true;
    try {
      reviewBannerStore.save(next);
    } finally {
      savingOwnBanner = false;
    }
  }

  function applyDeleteBanner(next: {
    detail: string;
    ok: boolean;
    visible: boolean;
    deleteBatchIds: readonly number[];
  }): void {
    const current = reviewBannerStore.get();
    persistReviewBanner({
      ...current,
      detail: next.detail,
      ok: next.ok,
      visible: next.visible,
      deleteBatchIds: [...next.deleteBatchIds],
    });
    if (!pageDestroyed) {
      undoBatchIds = [...next.deleteBatchIds];
      undoBannerDetail = next.detail;
      undoBannerOk = next.ok;
      undoBannerVisible = next.visible;
    }
  }

  $effect(() => {
    persistReviewBanner({
      detail: undoBannerDetail,
      visible: undoBannerVisible,
      ok: undoBannerOk,
      deleteBatchIds: undoBatchIds,
      reviewUndo,
      decision: decisionBanner,
    });
  });

  const unsubscribeReviewBanner = reviewBannerStore.subscribe((external) => {
    if (savingOwnBanner || pageDestroyed) return;
    if (!undoInProgress) {
      undoBatchIds = [...external.deleteBatchIds];
      undoBannerDetail = external.detail;
      undoBannerOk = external.ok;
      undoBannerVisible = external.visible;
    }
    if (!undoingDecision) {
      reviewUndo = external.reviewUndo;
      decisionBanner = external.decision;
    }
  });

  onDestroy(() => {
    pageDestroyed = true;
    unsubscribeReviewBanner();
    // 떠날 때 되돌리기가 진행 중이면 그 결과를 이 배너가 받지 못한다. 이미 되돌린 묶음을 다시
    // 되돌리지 않도록 되돌리기 수단만 지운다.
    if (undoInProgress) {
      const saved = reviewBannerStore.get();
      reviewBannerStore.save(undoingDecision ? { ...saved, reviewUndo: null } : { ...saved, deleteBatchIds: [] });
    }
  });

  // Replacement-only selection set: avoid 46k+ per-key SvelteSet reactive signals on Select All.
  let bulkSelectedIds = $state.raw<ReadonlySet<number>>(new Set());
  let bulkTargetClusterIds = $state.raw<ReadonlySet<number>>(new Set());
  let bulkDialogOpen = $state(false);
  let bulkProgress = $state.raw<{ done: number; total: number } | null>(null);
  let bulkPlan = $state.raw<BulkDeletionPlan | null>(null);
  let bulkConflicts = $state.raw<CrossGroupConflict[]>([]);
  let bulkDialogAllConflicts: CrossGroupConflict[] = [];
  let bulkDialogGroupFingerprint = "";
  let bulkPlanChangedNotice = $state("");
  let bulkMode = $state<DeleteMode>("trash");
  let bulkPolicy = $state<BestCopyMode>("archival");
  let bulkBusy = $state(false);
  let openingBulk = $state(false);
  let deciding = $state(false);
  const EMPTY_BULK_PLAN: BulkDeletionPlan = {
    clusterCount: 0,
    skippedClusterIds: [],
    toDelete: [],
    kept: [],
    reclaimedBytes: 0,
    perCluster: [],
  };

  let reloadInFlight: Promise<void> | null = null;
  let groupRefreshInFlight: Promise<void> | null = null;
  // 판단·삭제 뒤 relistCurrentView가 목록을 다시 받는 중이면 폴링 갱신이 같은 변경을 겹쳐 받지 않는다.
  let relistInFlight = 0;
  let groupLoadGeneration = 0;
  let selectionRequestId = 0;
  let overlapDebounceTimer: ReturnType<typeof setTimeout> | null = null;
  let overlapAbortController: AbortController | null = null;

  function cancelPendingOverlapFetch(): void {
    if (overlapDebounceTimer !== null) {
      clearTimeout(overlapDebounceTimer);
      overlapDebounceTimer = null;
    }
    if (overlapAbortController !== null) {
      overlapAbortController.abort();
      overlapAbortController = null;
    }
  }

  function currentGroupsRevision(): number | null {
    const snap = progressSnapshot?.groupsRevision ?? null;
    if (lastGroupsRevision !== null && snap !== null) {
      return Math.max(lastGroupsRevision, snap);
    }
    return lastGroupsRevision ?? snap;
  }

  function clearCachesIfUnversioned(revision: number | null): void {
    if (revision === null) {
      cancelPendingOverlapFetch();
      clearCrossGroupConflictsCache();
      clearPartialOverlapsCache();
    }
  }

  const frameTimer = new FrameTimingBuffer(FRAME_TIMING_SAMPLE_CAPACITY);
  const scanningActive = $derived(progressSnapshot ? isScanning(progressSnapshot) : false);

  const FRAME_JANK_REPORT_THRESHOLD = 0.1;

  function reportFrameTimingIfJanky(scanning: boolean): void {
    if (!scanning) {
      frameTimer.clear();
      return;
    }
    const stats: FrameTimingStats = frameTimer.stats();
    if (stats.frames > 0 && stats.droppedFraction >= FRAME_JANK_REPORT_THRESHOLD) {
      console.warn(`jank ${stats.droppedFrames}/${stats.frames} p95=${stats.p95Ms.toFixed(0)}`);
    }
    frameTimer.clear();
  }

  $effect(() => {
    if (!scanningActive) {
      frameTimer.clear();
      return;
    }
    const stop = sampleFrames(frameTimer);
    return () => {
      stop();
      frameTimer.clear();
    };
  });

  let lastHandledProgressSnapshot: typeof progressStore.snapshot = null;

  $effect(() => {
    const snapshot = progressSnapshot;
    if (!snapshot || snapshot === lastHandledProgressSnapshot) return;
    lastHandledProgressSnapshot = snapshot;
    if (!loadedOk && !loading) {
      void reload();
    } else if (loadedOk && !loading) {
      void refreshGroupList();
    }
    reportFrameTimingIfJanky(isScanning(snapshot));
  });

  async function selectCluster(cluster: ContentCluster): Promise<void> {
    const requestId = ++selectionRequestId;
    cancelPendingOverlapFetch();
    selectedCluster = cluster;
    selectedOverlaps = [];
    selectedConflicts = [];
    const gids = clusterOverlapGroupIds(cluster);
    if (gids.length === 0) return;
    const revision = currentGroupsRevision();

    const cachedOverlaps = getCachedPartialOverlaps(gids, revision);
    const cacheGen = getPartialOverlapsCacheGeneration();
    if (cachedOverlaps !== undefined) {
      selectedOverlaps = cachedOverlaps;
    } else {
      overlapDebounceTimer = setTimeout(() => {
        overlapDebounceTimer = null;
        if (requestId !== selectionRequestId || cacheGen !== getPartialOverlapsCacheGeneration()) {
          return;
        }
        const controller = new AbortController();
        overlapAbortController = controller;
        void dataSource
          .partialOverlaps(gids, controller.signal)
          .then((overlaps) => {
            if (controller.signal.aborted || cacheGen !== getPartialOverlapsCacheGeneration()) {
              return;
            }
            setCachedPartialOverlaps(gids, overlaps, revision, cacheGen);
            if (requestId === selectionRequestId) {
              selectedOverlaps = overlaps;
            }
          })
          .catch((err) => {
            if (
              controller.signal.aborted ||
              requestId !== selectionRequestId ||
              cacheGen !== getPartialOverlapsCacheGeneration()
            ) {
              return;
            }
            errorStore.reportError(err);
          })
          .finally(() => {
            if (overlapAbortController === controller) {
              overlapAbortController = null;
            }
          });
      }, PARTIAL_OVERLAPS_DEBOUNCE_MS);
    }

    try {
      const conflicts = await fetchClusterCrossGroupConflicts(dataSource, gids, revision);
      if (requestId === selectionRequestId) {
        selectedConflicts = conflicts;
      }
    } catch (err) {
      if (requestId === selectionRequestId) errorStore.reportError(err);
    }
  }

  function findClusterByGroupId(
    list: readonly ContentCluster[],
    groupId: number,
  ): ContentCluster | undefined {
    return list.find(
      (c) => c.members.some((m) => m.groupId === groupId),
    );
  }

  let navigationId = 0;
  async function navigateToGroup(groupId: number): Promise<void> {
    const request = ++navigationId;
    const generation = groupLoadGeneration;
    const selection = selectionRequestId;
    const query = searchQuery;
    const stale = () => request !== navigationId || generation !== groupLoadGeneration ||
      selection !== selectionRequestId || query !== searchQuery;
    notice = "";
    const visible = findClusterByGroupId(displayedClusters, groupId);
    if (visible) {
      virtualList?.scrollToIndex?.(displayedClusters.indexOf(visible));
      await selectCluster(visible);
      return;
    }
    // Stage the prefix separately. A miss or interrupted lookup must not change the user's view.
    try {
      const orderedTabs = reviewTabs.toSorted(
        (a, b) => Number(b.id === review) - Number(a.id === review),
      );
      const reviewOrder = orderedTabs.map((tab) => tab.id);
      for (let attempt = 0; attempt < 2; attempt += 1) {
        const located = await dataSource.clusterLocate(groupId, reviewOrder);
        if (stale()) return;
        if (!located) {
          notice = t("review.goto_group_not_found", { groupId });
          return;
        }
        const tab = orderedTabs.find((entry) => entry.id === located.review);
        if (!tab) throw new Error("Unexpected review status from cluster_locate");
        const prefixCount = Math.min(located.total, Math.max(PAGE_SIZE, located.index + 1));
        const window = await readClusterPrefix(
          dataSource,
          { review: tab.id },
          prefixCount,
          MAX_LIST_LIMIT,
        );
        if (stale()) return;
        const target = findClusterByGroupId(window.rows, groupId);
        if (!target) {
          if (attempt === 0 && window.view && !sameView(located, window.view)) continue;
          notice = t("review.goto_group_not_found", { groupId });
          return;
        }
        filter = "ALL";
        review = tab.id;
        saveReviewTab(review);
        searchQuery = serverSearch = "";
        sortMode = "default";
        lastServerListKey = "|";
        hideResolved = onlyWithSelected = false;
        if (target.introOutro) introOutroVisibilityStore.set(true);
        bulkSelectedIds = new Set();
        total = window.view?.total ?? located.total;
        replaceClusters(window.rows, ++groupLoadGeneration);
        rememberWindow(window);
        lastGroupsRevision = window.view?.revision ?? located.revision;
        pendingNew = 0;
        loading = replacingList = listError = autoLoadStalled = false;
        loadedOk = true;
        clearCachesIfUnversioned(lastGroupsRevision);
        void refreshTabCounts(filter, review);
        notice = t("review.goto_found", { tab: t(tab.key) });
        await tick();
        if (request !== navigationId || generation + 1 !== groupLoadGeneration) return;
        virtualList?.scrollToIndex?.(displayedClusters.indexOf(target));
        await selectCluster(target);
        return;
      }
      notice = t("review.goto_group_not_found", { groupId });
    } catch {
      if (!stale()) notice = t("review.goto_failed");
    }
  }

  const tabs = [
    { id: "ALL" as Filter, key: "review.tab_all" as const, icon: "all" },
    { id: "EXACT" as Filter, key: "review.tab_exact" as const, icon: "exact" },
    { id: "VERY_LIKELY" as Filter, key: "review.tab_very_likely" as const, shortKey: "review.tab_very_likely_short" as const, icon: "reencode" },
    { id: "POSSIBLE" as Filter, key: "review.tab_possible" as const, shortKey: "review.tab_possible_short" as const, icon: "possible" },
  ];

  function trustArg(): TrustLevel | undefined {
    return filter === "ALL" ? undefined : filter;
  }

  const resolveThumbnailUrl = dataSource.thumbnailUrl
    ? (fileId: number, revision?: string, timestampMs?: number): string | null =>
        dataSource.thumbnailUrl!(fileId, revision, timestampMs)
    : undefined;

  function loadThumbnail(fileId: number, signal?: AbortSignal, revision?: string, timestampMs?: number): Promise<string | null> {
    return dataSource.fetchThumbnail(fileId, signal, revision, timestampMs);
  }

  function loadComparisonEvidence(left: number, right: number, signal?: AbortSignal) {
    return dataSource.comparisonEvidence(left, right, signal);
  }

  let loadedOk = $state(false);
  let listError = $state(false);
  let appendFailed = $state(false);
  let tabCountRequestId = 0;

  function applyTabCounts(counts: ClusterTabCounts): void {
    trustCounts = {
      ALL: counts.all,
      EXACT: counts.exact,
      VERY_LIKELY: counts.veryLikely,
      POSSIBLE: counts.possible,
    };
    reviewCounts = {
      UNREVIEWED: counts.unreviewed,
      HOLD: counts.hold,
      DONE: counts.done,
    };
  }

  async function refreshTabCounts(
    currentFilter: Filter,
    currentReview: ReviewFilter,
  ): Promise<void> {
    const requestId = ++tabCountRequestId;
    try {
      const trustArgForFilter = currentFilter === "ALL" ? undefined : currentFilter;
      const counts = await dataSource.clusterTabCounts(
        trustArgForFilter,
        currentReview === "ALL" ? "UNREVIEWED" : currentReview,
      );
      if (requestId === tabCountRequestId && filter === currentFilter && review === currentReview) {
        if (currentReview === "ALL") {
          trustCounts = {};
          reviewCounts = {
            UNREVIEWED: counts.unreviewed,
            HOLD: counts.hold,
            DONE: counts.done,
          };
        } else {
          applyTabCounts(counts);
        }
      }
    } catch {
      // 보조 배지 집계가 실패해도 주 목록은 막지 않는다.
    }
  }

  async function reload(options: { keepSelection?: boolean } = {}): Promise<void> {
    const generation = ++groupLoadGeneration;
    const previous = reloadInFlight;
    if (previous) await previous;
    if (generation !== groupLoadGeneration) return;

    const requestedFilter = viewKey();
    const requestedTrust = trustArg();
    const requestedRevision = progressSnapshot?.groupsRevision ?? null;
    const request = performReload(
      generation,
      requestedFilter,
      requestedTrust,
      requestedRevision,
      options.keepSelection ?? false,
    );
    reloadInFlight = request;
    try {
      await request;
    } finally {
      if (reloadInFlight === request) reloadInFlight = null;
    }
  }

  async function performReload(
    generation: number,
    requestedFilter: string,
    requestedTrust: TrustLevel | undefined,
    requestedRevision: number | null,
    // A search or sort change keeps the open comparison; a tab switch closes it.
    keepSelection: boolean,
  ): Promise<void> {
    loading = true;
    replacingList = true;
    try {
      if (!keepSelection) {
        selectionRequestId += 1;
        cancelPendingOverlapFetch();
        selectedCluster = null;
        selectedOverlaps = [];
        selectedConflicts = [];
      }
      const args = listArgs();
      const requestedReview = reviewArg();
      const nextClusters = await readClusterPage(dataSource, {
        trust: requestedTrust,
        review: requestedReview,
        limit: PAGE_SIZE,
        offset: 0,
        ...args,
      });
      if (generation !== groupLoadGeneration || requestedFilter !== viewKey()) return;
      let nextTotal: number;
      if (nextClusters.view !== undefined) {
        nextTotal = nextClusters.view.total;
      } else {
        nextTotal = await dataSource.countClusters(requestedTrust, requestedReview, args.search);
        if (generation !== groupLoadGeneration || requestedFilter !== viewKey()) return;
      }
      total = nextTotal;
      // A search total is not the tab's count; the badges keep counting the whole tab.
      if (!args.search && review !== "ALL") {
        trustCounts = { ...trustCounts, [filter]: total };
        reviewCounts = { ...reviewCounts, [review]: total };
      }
      void refreshTabCounts(filter, review);
      replaceClusters(nextClusters.rows, generation);
      rememberWindow(nextClusters);
      pendingNew = 0;
      autoLoadStalled = false;
      loadedOk = true;
      listError = false;
      lastGroupsRevision = nextClusters.view?.revision ?? requestedRevision;
      clearCachesIfUnversioned(lastGroupsRevision);
    } catch (err) {
      if (generation === groupLoadGeneration) {
        warnCode("cluster reload failed", err);
        loadedOk = false;
        appendFailed = false;
        listError = true;
      }
    } finally {
      if (generation === groupLoadGeneration) {
        loading = false;
        replacingList = false;
      }
    }
  }

  async function refreshGroupList(): Promise<void> {
    if (groupRefreshInFlight) return groupRefreshInFlight;
    if (loading || reloadInFlight || relistInFlight > 0) return;

    const request = performGroupRefresh();
    groupRefreshInFlight = request;
    try {
      await request;
    } finally {
      if (groupRefreshInFlight === request) groupRefreshInFlight = null;
    }
  }

  async function performGroupRefresh(): Promise<void> {
    const generation = groupLoadGeneration;
    const requestedFilter = viewKey();
    const requestedTrust = trustArg();

    // 데몬이 보고하는 groups_revision이 안 바뀌었으면 그룹 구성 자체가 바뀌지
    // 않았다는 뜻이다 — count/list IPC 왕복을 건너뛴다. 구버전
    // 데몬처럼 이 필드가 없으면(null) 아래 total 기반 경로로 그대로 폴백한다.
    const groupsRevision = progressSnapshot?.groupsRevision ?? null;
    if (canSkipGroupRefresh(groupsRevision, lastGroupsRevision)) {
      return;
    }
    const revisionChanged =
      groupsRevision !== null && groupsRevision !== lastGroupsRevision;
    if (!revisionChanged && selectedCluster !== null) {
      // Legacy daemon without groupsRevision: shouldRefreshGroups suppresses
      // list refreshes while a cluster is open, so skip the discarded countClusters RPC.
      return;
    }

    const stale = () => generation !== groupLoadGeneration || requestedFilter !== viewKey();
    const args = listArgs();
    const requestedReview = reviewArg();
    const baseline = serverWindow;
    const changeLimit = baseline ? clusterChangeLimit(baseline) : null;
    loading = true;
    try {
      let window: ClusterWindow | null = null;
      let counts: ClusterTabCounts | undefined;
      if (revisionChanged && baseline?.view && changeLimit !== null && requestedReview !== undefined) {
        try {
          const change = await dataSource.clusterChanges(
            { trust: requestedTrust, review: requestedReview, ...args },
            baseline.view.token,
            changeLimit,
          );
          if (stale() || baseline !== serverWindow) return;
          window = applyClusterChanges(baseline, change, changeLimit);
          if (window && change.kind === "delta") counts = change.counts;
        } catch {
          // Lost response, invalid payload or reset: retry via the full prefix below.
        }
      }
      if (stale()) return;
      if (!window) {
        const newTotal = await dataSource.countClusters(requestedTrust, requestedReview, args.search);
        if (stale()) return;
        const scanning = progressSnapshot ? isScanning(progressSnapshot) : false;
        if (!revisionChanged && !shouldRefreshGroups(total, newTotal, scanning, selectedCluster !== null, false)) {
          total = newTotal;
          return;
        }
        window = await listPrefix(requestedTrust, review, refreshLimit(PAGE_SIZE, baseline?.rows.length ?? clusters.length));
        if (stale()) return;
        total = window.view?.total ?? newTotal;
      } else {
        total = window.view?.total ?? window.rows.length;
      }
      // 보고 있는 순서를 흔들지 않는다. 새 묶음은 "새 결과 · 갱신" 버튼으로 받는다.
      const merged = mergeStable(clusters, window.rows);
      if (!clustersEqual(clusters, merged.clusters)) {
        replaceClusters(merged.clusters, generation);
      }
      rememberWindow(window);
      pruneBulkSelection(merged.clusters);
      pendingNew = merged.newCount;
      loadedOk = true;
      lastGroupsRevision = window.view?.revision ?? groupsRevision;
      clearCachesIfUnversioned(lastGroupsRevision);
      listError = false;
      if (counts) {
        tabCountRequestId++;
        applyTabCounts(counts);
      } else {
        void refreshTabCounts(filter, review);
      }
    } catch (err) {
      if (generation === groupLoadGeneration && requestedFilter === viewKey()) {
        warnCode("group list refresh failed", err);
        appendFailed = false;
        listError = true;
      }
    } finally {
      if (generation === groupLoadGeneration) {
        loading = false;
      }
    }
  }

  async function loadMore(): Promise<void> {
    const baseWindow = serverWindow;
    const canExtend = Boolean(baseWindow?.view && pageView && sameView(pageView, baseWindow.view));
    const offset = canExtend ? baseWindow!.rows.length : clusters.length;
    if (loading || offset >= total) return;
    const generation = groupLoadGeneration;
    const requestedFilter = viewKey();
    const requestedTrust = trustArg();
    loading = true;
    try {
      const page = await readClusterPage(dataSource, {
        trust: requestedTrust,
        review: reviewArg(),
        limit: PAGE_SIZE,
        offset,
        ...listArgs(),
      });
      if (generation !== groupLoadGeneration || requestedFilter !== viewKey()) return;
      // 순서를 지키느라 새 묶음을 끼워 넣지 않았으면 서버 쪽 위치가 밀려 이미 보이는 묶음이 다시 올 수 있다.
      const addedCount = appendUniqueClusters(page.rows, generation);
      const extendsWindow =
        canExtend &&
        baseWindow === serverWindow &&
        Boolean(page.view) &&
        sameView(pageView, page.view) &&
        addedCount === page.rows.length;
      if (extendsWindow) {
        rememberWindow({ view: page.view, rows: baseWindow!.rows.concat(page.rows) });
      } else {
        rememberWindow({ view: undefined, rows: clusters });
      }
      // 더한 것이 없으면(서버 순서가 밀려 이미 보이는 것만 왔음) 자동으로 이어 불러오기를 멈춘다.
      autoLoadStalled = addedCount === 0;
      listError = false;
    } catch (err) {
      if (generation === groupLoadGeneration) {
        warnCode("load more failed", err);
        // 실패를 알리고 자동 이어 불러오기를 멈춘다. 그대로 두면 loading이 풀리는 즉시 $effect가
        // 같은 요청을 대기 없이 다시 보낸다.
        appendFailed = true;
        listError = true;
      }
    } finally {
      if (generation === groupLoadGeneration) loading = false;
    }
  }

  function pruneBulkSelection(validClusters: readonly ContentCluster[]): void {
    if (bulkSelectedIds.size === 0) return;
    const validIds = new Set<number>();
    for (let i = 0; i < validClusters.length; i += 1) {
      validIds.add(validClusters[i].clusterId);
    }
    let changed = false;
    for (const id of bulkSelectedIds) {
      if (!validIds.has(id)) {
        changed = true;
        break;
      }
    }
    if (changed) {
      const next = new Set<number>();
      for (const id of bulkSelectedIds) {
        if (validIds.has(id)) next.add(id);
      }
      bulkSelectedIds = next;
    }
  }

  async function setFilter(next: Filter): Promise<void> {
    if (next === filter) return;
    filter = next;
    const normalizedSort = normalizeSortForFilter(next, sortMode);
    if (normalizedSort !== sortMode) {
      sortMode = normalizedSort;
      lastServerListKey = `${serverSearch}|`;
    }
    bulkSelectedIds = new Set();
    await reload();
  }

  async function setReview(next: ReviewFilter): Promise<void> {
    if (next === review) return;
    review = next;
    saveReviewTab(next);
    bulkSelectedIds = new Set();
    await reload();
  }

  async function resetViewFilters(): Promise<void> {
    const normalizedSort = normalizeSortForFilter("ALL", sortMode);
    const changed = filter !== "ALL" || review !== "UNREVIEWED" || normalizedSort !== sortMode;
    filter = "ALL";
    if (normalizedSort !== sortMode) {
      sortMode = normalizedSort;
      lastServerListKey = `${serverSearch}|`;
    }
    if (review !== "UNREVIEWED") {
      review = "UNREVIEWED";
      saveReviewTab("UNREVIEWED");
    }
    if (changed) {
      bulkSelectedIds = new Set();
      await reload();
    }
  }

  async function relistCurrentView(): Promise<boolean> {
    const generation = ++groupLoadGeneration;
    const requestedFilter = viewKey();
    const requestedTrust = trustArg();
    const requestedReview = review;
    const requestedReviewArg = reviewArg(requestedReview);
    const args = listArgs();
    const stale = () => generation !== groupLoadGeneration || requestedFilter !== viewKey();
    relistInFlight += 1;
    try {
      // 판단·삭제가 올린 groups_revision을 목록보다 먼저 받는다. 이 조회가 끝난 뒤 받는 목록은 그 리비전
      // 이상을 반영하므로, 다음 폴링이 같은 변경으로 목록·탭 집계를 다시 받지 않는다. 그 뒤에 생긴 변경은
      // 더 큰 리비전으로 잡힌다. 조회가 실패하면 이전 리비전이 남아 다음 폴링이 한 번 더 받는다(안전한 쪽).
      await progressStore.refreshAfterControl(false);
      if (stale()) return false;
      const requestedRevision = progressSnapshot?.groupsRevision ?? null;
      const baseline = serverWindow;
      const changeLimit = baseline ? clusterChangeLimit(baseline) : null;
      let nextClusters: ClusterWindow | null = null;
      let counts: ClusterTabCounts | undefined;
      if (baseline?.view && changeLimit !== null && requestedReviewArg !== undefined) {
        try {
          const change = await dataSource.clusterChanges(
            { trust: requestedTrust, review: requestedReviewArg, ...args },
            baseline.view.token,
            changeLimit,
          );
          if (stale()) return false;
          if (baseline === serverWindow) {
            nextClusters = applyClusterChanges(baseline, change, changeLimit);
            if (nextClusters && change.kind === "delta") counts = change.counts;
          }
        } catch {
          // Lost response, invalid payload or reset: retry via the full prefix below.
        }
      }
      if (stale()) return false;
      let nextTotal: number;
      if (!nextClusters) {
        nextClusters = await listPrefix(
          requestedTrust,
          requestedReview,
          refreshLimit(PAGE_SIZE, baseline?.rows.length ?? clusters.length),
        );
        if (stale()) return false;
        if (nextClusters.view !== undefined) {
          nextTotal = nextClusters.view.total;
        } else {
          nextTotal = await dataSource.countClusters(requestedTrust, requestedReviewArg, args.search);
          if (stale()) return false;
        }
      } else {
        nextTotal = nextClusters.view?.total ?? nextClusters.rows.length;
      }
      total = nextTotal;
      replaceClusters(nextClusters.rows, generation);
      rememberWindow(nextClusters);
      pendingNew = 0;
      autoLoadStalled = false;
      pruneBulkSelection(nextClusters.rows);
      lastGroupsRevision = nextClusters.view?.revision ?? requestedRevision;
      clearCachesIfUnversioned(lastGroupsRevision);
      if (counts) {
        tabCountRequestId++;
        applyTabCounts(counts);
      } else {
        void refreshTabCounts(filter, review);
      }
      return true;
    } finally {
      relistInFlight -= 1;
      if (generation === groupLoadGeneration) {
        loading = false;
        replacingList = false;
      }
    }
  }

  /**
   * 목록을 다시 받은 뒤 방금 처리한 묶음 자리의 다음 묶음을 고른다. 처리한 묶음이 아직
   * 목록에 있으면(부분 삭제·같은 탭 판단) 그 묶음을 그대로 둔다.
   */
  async function relistAndAdvance(target: ContentCluster, keepIfPresent: boolean): Promise<void> {
    // 키보드 이동과 같은 화면 순서(검색·정렬 반영)로 다음 묶음을 고른다.
    const before = displayedClusters;
    if (!(await relistCurrentView())) return;
    // 기다리는 사이 사용자가 다른 묶음을 골랐거나 패널을 닫았으면 선택을 바꾸지 않는다.
    if (selectedCluster?.clusterId !== target.clusterId) return;
    const same = clusters.find((c) => c.clusterId === target.clusterId);
    if (keepIfPresent && same) {
      await selectCluster(same);
      return;
    }
    const next = nextClusterAfter(before, displayedClusters, target.clusterId);
    if (next) {
      await selectCluster(next);
    } else {
      selectionRequestId += 1;
      cancelPendingOverlapFetch();
      selectedCluster = null;
      selectedOverlaps = [];
      selectedConflicts = [];
    }
  }

  function decisionLabel(decision: ReviewDecision | null): string {
    return decision === "keep_both"
      ? t("compare.mark_done")
      : decision === "hold"
        ? t("compare.mark_hold")
        : decision === "not_duplicate"
          ? t("compare.mark_not_dup")
          : t("compare.mark_unreviewed");
  }

  /** 판단 전 쌍 판단을 읽는다. 못 읽으면 판단은 그대로 하되 되돌리기만 없다. */
  async function snapshotReviewPairs(groups: number[][]): Promise<ReviewUndo | null> {
    try {
      const decisions: ReviewPairDecision[] = [];
      for (let i = 0; i < groups.length; i += BULK_DECIDE_BATCH_LIMIT) {
        decisions.push(
          ...(await dataSource.reviewPairDecisions(groups.slice(i, i + BULK_DECIDE_BATCH_LIMIT))),
        );
      }
      return { groups, decisions };
    } catch (err) {
      warnCode("review pair snapshot failed", err);
      return null;
    }
  }

  function pairInsideAny(groups: readonly number[][], pair: ReviewPairDecision): boolean {
    return groups.some((g) => g.includes(pair.fileA) && g.includes(pair.fileB));
  }

  let undoingDecision = false;
  async function undoReviewDecision(): Promise<void> {
    const undo = reviewUndo;
    if (!undo || undoInProgress) return;
    undoingDecision = true;
    undoInProgress = true;
    try {
      for (let i = 0; i < undo.groups.length; i += BULK_DECIDE_BATCH_LIMIT) {
        const groups = undo.groups.slice(i, i + BULK_DECIDE_BATCH_LIMIT);
        await dataSource.restoreReviewDecisions(
          groups,
          undo.decisions.filter((pair) => pairInsideAny(groups, pair)),
        );
      }
      reviewUndo = null;
      decisionBanner = { detail: t("review.undo_decision_done", { count: undo.groups.length }), ok: true };
      await relistCurrentView();
    } catch (err) {
      reviewUndo = null;
      decisionBanner = { detail: t("review.undo_decision_failed"), ok: false };
      errorStore.reportError(err);
    } finally {
      undoingDecision = false;
      undoInProgress = false;
    }
  }

  async function decide(decision: ReviewDecision | null): Promise<void> {
    const target = selectedCluster;
    if (!target || deciding) return;
    deciding = true;
    const fileIds = target.members.map((m) => m.fileId);
    try {
      const undo = await snapshotReviewPairs([fileIds]);
      if (decision) await dataSource.setReviewDecision(fileIds, decision);
      else await dataSource.clearReviewDecision(fileIds);
      // The group leaves this tab and the next one opens (1/2/3 keys too), so say where it went.
      reviewUndo = undo;
      decisionBanner = { detail: t("review.undo_status_change", { count: 1, status: decisionLabel(decision) }), ok: true };
      await relistAndAdvance(target, false);
    } catch (err) {
      errorStore.reportError(err);
    } finally {
      deciding = false;
    }
  }

  // buildClusterDeleteRequests는 safe-delete에서 import한다.

  async function deleteClusterFiles(
    cluster: ContentCluster,
    fileIds: readonly number[],
    mode: DeleteMode,
  ) {
    const requests = buildClusterDeleteRequests(
      cluster,
      fileIds,
      selectedConflicts,
      activeBestCopyMode,
    );

    return executeDeleteRequests(requests, mode, async (batch, deleteMode) => {
      try {
        return await dataSource.bulkDeleteFiles(batch, deleteMode);
      } finally {
        cancelPendingOverlapFetch();
        clearCrossGroupConflictsCache();
        clearPartialOverlapsCache();
      }
    });
  }

  async function execute(
    fileIds: number[],
    mode: DeleteMode,
  ): Promise<DeleteOutcome> {
    const target = selectedCluster;
    if (!target) {
      const detail = t("review.delete_none_selected");
      errorStore.reportError(new Error(detail));
      return {
        ok: false,
        removedFileIds: [],
        reclaimedBytes: 0,
        detail,
        rejectCode: null,
      };
    }

    const result = await deleteClusterFiles(target, fileIds, mode);

    if (result.removedFileIds.length > 0) {
      applyDeleteBanner({
        deleteBatchIds: result.batchIds,
        detail: result.detail || t("review.deleted_success"),
        ok: result.ok,
        visible: true,
      });
    }

    if (result.uncertainSideEffect && result.removedFileIds.length === 0) {
      applyDeleteBanner({
        deleteBatchIds: [],
        detail: result.detail || t("review.delete_error_generic"),
        ok: false,
        visible: true,
      });
    }

    if (result.removedFileIds.length > 0 || result.uncertainSideEffect) {
      try {
        // 묶음이 남아 있으면(부분 삭제) 그대로 두고, 없어졌으면 다음 묶음으로 넘어간다.
        await relistAndAdvance(target, true);
      } catch (err) {
        errorStore.reportError(err);
        return {
          ok:
            result.removedFileIds.length > 0 ||
            result.uncertainSideEffect,
          removedFileIds: result.removedFileIds,
          reclaimedBytes: result.reclaimedBytes,
          detail: result.detail.trim() || t("review.deleted_success"),
          rejectCode: null,
        };
      }
    }

    if (!result.ok && result.rejectCode === null && result.removedFileIds.length === 0) {
      errorStore.reportError(new Error(result.detail || t("review.delete_failed")));
    }

    return {
      ok:
        result.ok ||
        result.removedFileIds.length > 0 ||
        result.uncertainSideEffect,
      removedFileIds: result.removedFileIds,
      reclaimedBytes: result.reclaimedBytes,
      detail: result.detail.trim() || t("review.delete_nothing"),
      rejectCode: result.rejectCode,
    };
  }

  // "현재 표시 그룹 전체 선택"은 검색·인트로 숨김까지 반영된 현재 화면 목록(displayedClusters)에 적용한다.
  // Build the clusterId -> index lookup lazily on demand so load-all, search typing, and sorting
  // do not rebuild a 10k-entry Map when nothing reads it (e.g. bulkSelectedIds is empty).
  const displayedClusterIndexCache = new WeakMap<readonly ContentCluster[], Map<number, number>>();
  function getDisplayedClusterIndex(list: readonly ContentCluster[]): Map<number, number> {
    let map = displayedClusterIndexCache.get(list);
    if (!map) {
      map = new Map<number, number>();
      for (let i = 0; i < list.length; i += 1) {
        map.set(list[i].clusterId, i);
      }
      displayedClusterIndexCache.set(list, map);
    }
    return map;
  }
  const selectedDisplayedCount = $derived.by(() => {
    if (bulkSelectedIds.size === 0) return 0;
    const index = getDisplayedClusterIndex(displayedClusters);
    let count = 0;
    for (const clusterId of bulkSelectedIds) {
      if (index.has(clusterId)) count += 1;
    }
    return count;
  });
  const allLoadedSelected = $derived(
    displayedClusters.length > 0 && selectedDisplayedCount === displayedClusters.length,
  );

  function toggleSelectAll(): void {
    if (allLoadedSelected) {
      if (bulkSelectedIds.size === displayedClusters.length) {
        bulkSelectedIds = new Set();
      } else {
        const next = new Set(bulkSelectedIds);
        for (let i = 0; i < displayedClusters.length; i += 1) {
          next.delete(displayedClusters[i].clusterId);
        }
        bulkSelectedIds = next;
      }
    } else {
      const next = bulkSelectedIds.size === 0 ? new Set<number>() : new Set(bulkSelectedIds);
      for (let i = 0; i < displayedClusters.length; i += 1) {
        next.add(displayedClusters[i].clusterId);
      }
      bulkSelectedIds = next;
    }
  }

  const LOAD_ALL_FLUSH_INTERVAL_MS = 180;

  async function loadAllRemaining(): Promise<void> {
    const baseWindow = serverWindow;
    let serverRows: ContentCluster[] | null =
      baseWindow?.view && pageView && sameView(pageView, baseWindow.view)
        ? baseWindow.rows.slice()
        : null;
    let loadedCount = serverRows ? serverRows.length : clusters.length;
    if (loading || listError || loadedCount >= total) return;
    const generation = groupLoadGeneration;
    const requestedFilter = viewKey();
    const requestedTrust = trustArg();
    let buffered: ContentCluster[] = [];
    let lastFlushAt = performance.now();

    const flushBuffered = (): void => {
      if (buffered.length === 0) return;
      if (generation !== groupLoadGeneration || requestedFilter !== viewKey()) {
        buffered = [];
        return;
      }
      clusters = clusters.concat(buffered);
      buffered = [];
      lastFlushAt = performance.now();
    };

    loading = true;
    try {
      while (!listError && loadedCount < total) {
        const page = await readClusterPage(dataSource, {
          trust: requestedTrust,
          review: reviewArg(),
          limit: LOAD_ALL_PAGE_SIZE,
          offset: loadedCount,
          ...listArgs(),
        });
        if (generation !== groupLoadGeneration || requestedFilter !== viewKey()) return;
        if (page.view && (!pageView || !sameView(pageView, page.view))) {
          // The first page or a buffered page expired. Re-read a coherent
          // prefix, without letting the old buffer overwrite the replacement.
          const fresh = await listPrefix(requestedTrust, review, page.view.total || PAGE_SIZE);
          if (generation !== groupLoadGeneration || requestedFilter !== viewKey()) return;
          buffered = [];
          total = fresh.view?.total ?? fresh.rows.length;
          replaceClusters(fresh.rows, generation);
          rememberWindow(fresh);
          pruneBulkSelection(clusters);
          pendingNew = 0;
          if (fresh.view) lastGroupsRevision = fresh.view.revision;
          clearCachesIfUnversioned(lastGroupsRevision);
          void refreshTabCounts(filter, review);
          return;
        }
        const added = shownClusterIds.filterUnique(page.rows, generation, clusters);
        if (!page.view || added.length !== page.rows.length) {
          pageView = undefined;
          serverRows = null;
        } else if (serverRows) {
          for (let i = 0; i < page.rows.length; i += 1) {
            serverRows.push(page.rows[i]);
          }
        }
        if (added.length === 0) {
          autoLoadStalled = true;
          break;
        }
        autoLoadStalled = false;
        loadedCount += added.length;
        for (let i = 0; i < added.length; i += 1) {
          buffered.push(added[i]);
        }
        if (loadedCount < total && performance.now() - lastFlushAt >= LOAD_ALL_FLUSH_INTERVAL_MS) {
          flushBuffered();
        }
      }
      flushBuffered();
      rememberWindow({ view: pageView, rows: serverRows ?? clusters });
    } catch (err) {
      if (generation === groupLoadGeneration) {
        flushBuffered();
        rememberWindow({ view: pageView, rows: serverRows ?? clusters });
        warnCode("load more failed", err);
        appendFailed = true;
        listError = true;
      }
    } finally {
      if (generation === groupLoadGeneration) loading = false;
    }
  }

  const BULK_DECIDE_CONCURRENCY = 4;
  const BULK_DECIDE_BATCH_LIMIT = 500;
  // Groups per bulk-delete request: small enough that the dialog's progress moves every few
  // seconds, large enough that the per-request cost stays negligible.
  const BULK_DELETE_CHUNK = 20;

  async function bulkDecide(decision: ReviewDecision | null): Promise<void> {
    if (bulkBusy) return;
    const targets = clusters.filter((c) => bulkSelectedIds.has(c.clusterId));
    if (targets.length === 0) return;
    bulkBusy = true;
    const succeededIds = new Set<number>();
    let firstError: unknown = null;
    try {
      const undo = await snapshotReviewPairs(targets.map((c) => c.members.map((m) => m.fileId)));
      const bulkOp =
        decision !== null
          ? (groups: number[][]) => dataSource.bulkSetReviewDecision(groups, decision)
          : (groups: number[][]) => dataSource.bulkClearReviewDecision(groups);

      let activeSlots = 0;
      const slotWaiters: Array<() => void> = [];
      const withSlot = async (fn: () => Promise<void>): Promise<void> => {
        if (activeSlots < BULK_DECIDE_CONCURRENCY) {
          activeSlots += 1;
        } else {
          await new Promise<void>((resolve) => slotWaiters.push(resolve));
        }
        try {
          await fn();
        } finally {
          const next = slotWaiters.shift();
          if (next) {
            next();
          } else {
            activeSlots -= 1;
          }
        }
      };

      // The batch is all-or-nothing; bisect failed slices recursively (still at most
      // BULK_DECIDE_CONCURRENCY in flight) to isolate bad clusters without retrying one by one.
      const bisectDecide = async (list: readonly ContentCluster[]): Promise<void> => {
        if (list.length === 0) return;
        const groups = list.map((target) => target.members.map((m) => m.fileId));
        try {
          await withSlot(() => bulkOp(groups));
          for (const target of list) succeededIds.add(target.clusterId);
          return;
        } catch (err) {
          if (list.length <= 1) {
            if (firstError === null) firstError = err;
            return;
          }
        }
        const mid = Math.ceil(list.length / 2);
        await Promise.all([
          bisectDecide(list.slice(0, mid)),
          bisectDecide(list.slice(mid)),
        ]);
      };

      for (let i = 0; i < targets.length; i += BULK_DECIDE_BATCH_LIMIT) {
        const chunk = targets.slice(i, i + BULK_DECIDE_BATCH_LIMIT);
        await bisectDecide(chunk);
      }

      if (firstError !== null) {
        errorStore.reportError(firstError);
      }
      if (succeededIds.size === 0) return;

      const remainingSelection = new Set(bulkSelectedIds);
      for (const id of succeededIds) remainingSelection.delete(id);
      bulkSelectedIds = remainingSelection;

      // Only the groups whose decision was written are put back.
      const doneGroups = targets
        .filter((c) => succeededIds.has(c.clusterId))
        .map((c) => c.members.map((m) => m.fileId));
      reviewUndo = undo && {
        groups: doneGroups,
        decisions: undo.decisions.filter((pair) => pairInsideAny(doneGroups, pair)),
      };
      decisionBanner = {
        detail: t("review.undo_status_change", { count: succeededIds.size, status: decisionLabel(decision) }),
        ok: firstError === null,
      };
      if (!(await relistCurrentView())) return;
      clearSelectedIfMissing();
    } catch (err) {
      errorStore.reportError(err);
    } finally {
      bulkBusy = false;
    }
  }

  function clearSelectedIfMissing(): void {
    if (
      selectedCluster &&
      !clusters.some((c) => c.clusterId === selectedCluster?.clusterId)
    ) {
      selectionRequestId += 1;
      cancelPendingOverlapFetch();
      selectedCluster = null;
      selectedOverlaps = [];
      selectedConflicts = [];
    }
  }

  function toggleBulkSelect(cluster: ContentCluster): void {
    const next = new Set(bulkSelectedIds);
    if (next.has(cluster.clusterId)) {
      next.delete(cluster.clusterId);
    } else {
      next.add(cluster.clusterId);
    }
    bulkSelectedIds = next;
  }

  function clearBulkSelection(): void {
    if (bulkSelectedIds.size > 0) {
      bulkSelectedIds = new Set();
    }
  }

  function sameFileIdSet(
    a: ReadonlyArray<{ fileId: number }>,
    b: ReadonlyArray<{ fileId: number }>,
  ): boolean {
    if (a.length !== b.length) return false;
    const setA = new Set(a.map((item) => item.fileId));
    if (setA.size !== b.length) return false;
    for (const item of b) {
      if (!setA.has(item.fileId)) return false;
    }
    return true;
  }

  function bulkConflictGroupIds(targets: readonly ContentCluster[]): number[] {
    const ids: number[] = [];
    for (let i = 0; i < targets.length; i += 1) {
      const members = targets[i].members;
      for (let j = 0; j < members.length; j += 1) {
        if (members[j].trust !== "POSSIBLE") {
          ids.push(members[j].groupId);
        }
      }
    }
    return ids;
  }

  function bulkTargetsGroupFingerprint(targets: readonly ContentCluster[]): string {
    const entries: string[] = [];
    for (let i = 0; i < targets.length; i += 1) {
      const cluster = targets[i];
      const members = cluster.members
        .map((m) => `${m.groupId}:${m.fileId}:${m.trust}`)
        .sort()
        .join(",");
      entries.push(`${cluster.clusterId}[${members}]`);
    }
    entries.sort();
    return entries.join("|");
  }

  async function openBulkDialog(
    mode: DeleteMode,
    explicitTargets?: readonly ContentCluster[],
  ): Promise<void> {
    if (openingBulk || bulkBusy || bulkDialogOpen) return;
    const targets =
      explicitTargets ?? clusters.filter((c) => bulkSelectedIds.has(c.clusterId));
    if (targets.length === 0) return;
    const initialPolicy = activeBestCopyMode;
    const plan = planBulkDeletion(targets, mode, initialPolicy);
    const generation = groupLoadGeneration;
    const requestedFilter = viewKey();
    const fingerprint = bulkTargetsGroupFingerprint(targets);
    openingBulk = true;
    try {
      const groupIds = bulkConflictGroupIds(targets);
      const conflicts = await fetchClusterCrossGroupConflicts(
        dataSource,
        groupIds,
        currentGroupsRevision(),
      );
      // 기다리는 사이 탭·목록이 바뀌었으면 지난 화면의 계획으로 대화상자를 열지 않는다.
      if (generation !== groupLoadGeneration || requestedFilter !== viewKey()) return;
      bulkDialogAllConflicts = conflicts;
      bulkDialogGroupFingerprint = fingerprint;
      const deletingIds = new Set(plan.toDelete.map((item) => item.fileId));
      bulkConflicts = conflicts.filter((conflict) => deletingIds.has(conflict.fileId));
    } catch (err) {
      errorStore.reportError(err);
      return;
    } finally {
      openingBulk = false;
    }
    bulkTargetClusterIds = new Set(targets.map((c) => c.clusterId));
    bulkPolicy = initialPolicy;
    bulkMode = mode;
    bulkPlan = plan;
    bulkPlanChangedNotice = "";
    bulkDialogOpen = true;
  }

  let unmounted = false;

  async function openPolicyBulkCleanup(): Promise<void> {
    while (reloadInFlight) {
      await reloadInFlight;
    }
    if (unmounted) return;
    if (bulkSelectedIds.size > 0) {
      await openBulkDialog("trash");
      return;
    }
    if (displayedClusters.length === 0) {
      notice = t("bulk_dialog.desc_empty");
      return;
    }
    await openBulkDialog("trash", displayedClusters);
  }

  async function changeBulkPolicy(nextPolicy: BestCopyMode): Promise<void> {
    if (bulkBusy || !bulkDialogOpen || nextPolicy === bulkPolicy) return;
    const targetIds = bulkTargetClusterIds.size > 0 ? bulkTargetClusterIds : bulkSelectedIds;
    const targets = clusters.filter((c) => targetIds.has(c.clusterId));
    if (targets.length === 0) return;
    const nextPlan = planBulkDeletion(targets, bulkMode, nextPolicy);
    const deletingIds = new Set(nextPlan.toDelete.map((item) => item.fileId));
    const currentFingerprint = bulkTargetsGroupFingerprint(targets);
    bulkPolicy = nextPolicy;
    bulkPlan = nextPlan;
    bulkPlanChangedNotice = "";
    if (currentFingerprint === bulkDialogGroupFingerprint) {
      bulkConflicts = bulkDialogAllConflicts.filter((conflict) => deletingIds.has(conflict.fileId));
      return;
    }
    const generation = groupLoadGeneration;
    const requestedFilter = viewKey();
    bulkBusy = true;
    try {
      const conflicts = await fetchClusterCrossGroupConflicts(
        dataSource,
        bulkConflictGroupIds(targets),
        currentGroupsRevision(),
      );
      if (generation !== groupLoadGeneration || requestedFilter !== viewKey() || !bulkDialogOpen) {
        return;
      }
      bulkDialogAllConflicts = conflicts;
      bulkDialogGroupFingerprint = currentFingerprint;
      bulkConflicts = conflicts.filter((conflict) => deletingIds.has(conflict.fileId));
    } catch (err) {
      if (generation === groupLoadGeneration && requestedFilter === viewKey() && bulkDialogOpen) {
        errorStore.reportError(err);
      }
    } finally {
      bulkBusy = false;
    }
  }

  async function confirmBulkDelete(excludedClusterIds?: ReadonlySet<number>): Promise<void> {
    if (bulkBusy) return;
    // bulkPlan은 다이얼로그를 연 시점의 스냅샷이다. 대화상자가 열린 동안
    // 백그라운드 새로고침으로 clusters가 갱신됐다면 최신 계획과 대조해,
    // 삭제 대상이 달라진 경우 무통지 삭제 대신 계획·충돌을 갱신하고 재확인을 요구한다.
    const targetIds = bulkTargetClusterIds.size > 0 ? bulkTargetClusterIds : bulkSelectedIds;
    const allTargets = clusters.filter((c) => targetIds.has(c.clusterId));
    const fullPlan = allTargets.length > 0 ? planBulkDeletion(allTargets, bulkMode, bulkPolicy) : null;
    if (!fullPlan || fullPlan.perCluster.length === 0) {
      bulkPlanChangedNotice = "";
      bulkDialogOpen = false;
      bulkSelectedIds = new Set();
      bulkTargetClusterIds = new Set();
      bulkDialogAllConflicts = [];
      bulkDialogGroupFingerprint = "";
      bulkConflicts = [];
      notice = t("bulk_dialog.desc_empty");
      return;
    }

    const currentFingerprint = bulkTargetsGroupFingerprint(allTargets);
    if (
      !bulkPlan ||
      !sameFileIdSet(fullPlan.toDelete, bulkPlan.toDelete) ||
      currentFingerprint !== bulkDialogGroupFingerprint
    ) {
      const generation = groupLoadGeneration;
      const requestedFilter = viewKey();
      bulkBusy = true;
      try {
        const groupIds = bulkConflictGroupIds(allTargets);
        const conflicts = await fetchClusterCrossGroupConflicts(
          dataSource,
          groupIds,
          currentGroupsRevision(),
        );
        if (generation !== groupLoadGeneration || requestedFilter !== viewKey() || !bulkDialogOpen) {
          return;
        }
        bulkDialogAllConflicts = conflicts;
        bulkDialogGroupFingerprint = currentFingerprint;
        const deletingIds = new Set(fullPlan.toDelete.map((item) => item.fileId));
        bulkConflicts = conflicts.filter((conflict) => deletingIds.has(conflict.fileId));
        bulkPlan = fullPlan;
        bulkPlanChangedNotice = t("bulk_dialog.plan_changed_reconfirm");
      } catch (err) {
        if (generation === groupLoadGeneration && requestedFilter === viewKey()) {
          errorStore.reportError(err);
        }
      } finally {
        bulkBusy = false;
      }
      return;
    }

    const plan =
      excludedClusterIds && excludedClusterIds.size > 0
        ? planBulkDeletion(
            allTargets.filter((c) => !excludedClusterIds.has(c.clusterId)),
            bulkMode,
            bulkPolicy,
          )
        : fullPlan;
    if (plan.perCluster.length === 0) {
      bulkPlanChangedNotice = "";
      bulkDialogOpen = false;
      return;
    }

    bulkBusy = true;
    let totalRemoved = 0;
    let totalReclaimed = 0;
    let anyFailed = false;

    const requests = buildBulkDeleteRequests(plan, bulkConflicts, bulkPolicy, activeBestCopyMode);

    let firstFailureDetail = "";
    // The server handles each group request on its own, so sending them in chunks deletes the
    // same files and lets the dialog show progress. A failed chunk stops the rest; the outcomes
    // already received still count.
    const outcomes: DeleteOutcome[] = [];
    bulkProgress = { done: 0, total: requests.length };
    try {
      for (let start = 0; start < requests.length; start += BULK_DELETE_CHUNK) {
        const chunk = requests.slice(start, start + BULK_DELETE_CHUNK);
        outcomes.push(...(await dataSource.bulkDeleteFiles(chunk, bulkMode)));
        if (!pageDestroyed) {
          bulkProgress = { done: outcomes.length, total: requests.length };
        }
        // Persist finished chunks directly into reviewBannerStore (and sessionStorage)
        // so navigating away or reloading mid-run still keeps the undo for completed chunks.
        const removedSoFar = outcomes.reduce(
          (sum, outcome) => sum + outcome.removedFileIds.length,
          0,
        );
        if (removedSoFar > 0) {
          const reclaimedSoFar = outcomes.reduce(
            (sum, outcome) => sum + outcome.reclaimedBytes,
            0,
          );
          const failedSoFar = outcomes.some((outcome) => !outcome.ok);
          applyDeleteBanner({
            deleteBatchIds: collectUndoableBatchIds(outcomes, bulkMode),
            detail: t("review.bulk_cleanup_progress", {
              done: formatNumber(outcomes.length),
              total: formatNumber(requests.length),
              files: formatNumber(removedSoFar),
              reclaimed: formatBytes(reclaimedSoFar),
            }),
            ok: !failedSoFar,
            visible: true,
          });
        }
      }
    } catch (err) {
      errorStore.reportError(err);
      anyFailed = true;
    } finally {
      if (!pageDestroyed) {
        bulkProgress = null;
      }
      cancelPendingOverlapFetch();
      clearCrossGroupConflictsCache();
      clearPartialOverlapsCache();
    }
    const batchIds = collectUndoableBatchIds(outcomes, bulkMode);
    totalRemoved = outcomes.reduce((sum, outcome) => sum + outcome.removedFileIds.length, 0);
    totalReclaimed = outcomes.reduce((sum, outcome) => sum + outcome.reclaimedBytes, 0);
    anyFailed ||= outcomes.some((outcome) => !outcome.ok);
    firstFailureDetail = outcomes.find((outcome) => !outcome.ok)?.detail ?? "";

    if (!pageDestroyed) {
      bulkBusy = false;
      bulkDialogOpen = false;
      bulkSelectedIds = new Set();
      bulkTargetClusterIds = new Set();
      bulkDialogAllConflicts = [];
      bulkDialogGroupFingerprint = "";
      bulkConflicts = [];
      bulkPlanChangedNotice = "";
    }

    if (totalRemoved > 0) {
      const skippedNote =
        plan.skippedClusterIds.length > 0
          ? ` (${t("review.bulk_skipped_note", { count: plan.skippedClusterIds.length })})`
          : "";
      // 일부 항목이 서버에서 거부됐다면(대부분 확정 직전 데이터가 바뀐
      // 경합) 그 이유를 그대로 붙인다 — "일부 실패"라고만 하고 원인을
      // 숨기지 않는다.
      const failureNote = anyFailed && firstFailureDetail ? ` — ${firstFailureDetail}` : "";
      const summaryDetail =
        t("review.bulk_cleanup_summary", {
          clusters: plan.perCluster.length,
          files: totalRemoved,
          reclaimed: formatBytes(totalReclaimed),
        }) + `${skippedNote}${failureNote}.`;

      applyDeleteBanner({
        deleteBatchIds: batchIds,
        detail: summaryDetail,
        ok: !anyFailed,
        visible: true,
      });
    } else if (anyFailed) {
      applyDeleteBanner({
        deleteBatchIds: [],
        detail: `${t("review.delete_failed_prefix")}: ${firstFailureDetail || t("review.delete_all_failed")}`,
        ok: false,
        visible: true,
      });
    }

    if (pageDestroyed) return;

    try {
      if (!(await relistCurrentView())) return;
      clearSelectedIfMissing();
    } catch (err) {
      errorStore.reportError(err);
    }
  }

  async function undoDelete(): Promise<void> {
    if (undoInProgress || undoBatchIds.length === 0) return;
    undoInProgress = true;
    const result = await executeUndoBatches(
      undoBatchIds,
      (batchIds) => dataSource.undoDeleteBatches(batchIds),
    );
    undoInProgress = false;
    if (pageDestroyed) {
      return;
    }
    if (result.error !== null) {
      errorStore.reportError(result.error);
    }
    applyDeleteBanner({
      deleteBatchIds: result.remainingBatchIds,
      ok: result.changed ? (result.lastOutcome?.ok ?? false) : false,
      detail: result.changed
        ? (result.lastOutcome?.detail || t("review.undo_restored_single"))
        : (result.lastOutcome?.detail || t("review.undo_no_items")),
      visible: true,
    });
    if (result.changed) {
      cancelPendingOverlapFetch();
      clearCrossGroupConflictsCache();
      clearPartialOverlapsCache();
      // 보던 범위·선택을 그대로 두고 다시 받는다(처음 페이지로 돌아가지 않는다). 열린 묶음은
      // 복구된 구성원으로 다시 읽는다.
      try {
        const target = selectedCluster;
        if (target) await relistAndAdvance(target, true);
        else await relistCurrentView();
      } catch (err) {
        errorStore.reportError(err);
      }
    }
  }

  // 인트로·아웃트로만 겹치는 묶음은 기본으로 숨긴다(불러온 뒤 화면에서 거름). 불러온 페이지가 모두 숨겨지면
  // 목록이 비어 스크롤 끝에 닿을 일이 없어 다음 페이지를 영영 불러오지 못했다(시리즈 라이브러리에서 유사(추정)
  // 묶음이 안 보이던 증상, 2026-10-17). 보이는 카드가 한 페이지보다 적고 더 있으면 이어서 불러온다.
  $effect(() => {
    if (
      !loading &&
      !listError &&
      !autoLoadStalled &&
      clusters.length + pendingNew < total &&
      visibleClusters.length + pendingNew < PAGE_SIZE
    ) {
      void loadMore();
    }
  });

  let addingEmptyFolder = $state(false);
  let emptyFolderAdded = $state(false);

  const isEmptyNoFolders = $derived(
    loadedOk &&
      total === 0 &&
      !loading &&
      !listError &&
      !serverSearch &&
      review === "UNREVIEWED" &&
      filter === "ALL" &&
      !(progressSnapshot && isScanning(progressSnapshot)) &&
      (progressSnapshot?.done ?? 0) + (progressSnapshot?.failed ?? 0) === 0,
  );

  const activeExtraFilterCount = $derived(
    (onlyWithSelected ? 1 : 0) + (hideResolved ? 1 : 0),
  );

  const selectedDisplayedIndex = $derived(
    selectedCluster
      ? (getDisplayedClusterIndex(displayedClusters).get(selectedCluster.clusterId) ?? -1)
      : -1,
  );

  function stepSelectedCluster(delta: -1 | 1): void {
    if (displayedClusters.length === 0) return;
    let nextIdx: number;
    if (!selectedCluster) {
      nextIdx = delta > 0 ? 0 : displayedClusters.length - 1;
    } else {
      const idx = selectedDisplayedIndex;
      if (idx < 0) return;
      nextIdx = idx + delta;
    }
    if (nextIdx < 0 || nextIdx >= displayedClusters.length) return;
    const followFocus = document.activeElement?.closest(".vlist");
    const next = displayedClusters[nextIdx];
    virtualList?.scrollToIndex?.(nextIdx);
    void selectCluster(next);
    if (followFocus) void tick().then(() => {
      if (selectedCluster?.clusterId === next.clusterId) {
        followFocus.querySelector<HTMLButtonElement>(`button.card[data-cluster-id="${next.clusterId}"]`)?.focus({ preventScroll: true });
      }
    });
  }

  async function addFolderFromEmpty(): Promise<void> {
    if (addingEmptyFolder) return;
    const picked = await pickFolder();
    if (!picked) return;
    addingEmptyFolder = true;
    try {
      const saved = await addScanFolder(picked);
      settingsStore.update(saved);
      emptyFolderAdded = true;
      await progressStore.refreshAfterControl(false);
      void reload();
    } catch (err) {
      errorStore.reportError(err);
    } finally {
      addingEmptyFolder = false;
    }
  }

  function closeSelectedCluster(): void {
    const closedId = selectedCluster?.clusterId ?? null;
    selectionRequestId += 1;
    cancelPendingOverlapFetch();
    selectedCluster = null;
    selectedOverlaps = [];
    selectedConflicts = [];
    const groupsRevision = progressSnapshot?.groupsRevision ?? null;
    if (!canSkipGroupRefresh(groupsRevision, lastGroupsRevision)) {
      void refreshGroupList();
    }
    if (closedId !== null) {
      void tick().then(() => {
        const cardBtn = reviewEl?.querySelector<HTMLButtonElement>(
          `button.card[data-cluster-id="${closedId}"]`,
        );
        cardBtn?.focus();
      });
    }
  }

  function handleKeydown(event: KeyboardEvent): void {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    if (event.key === "Escape" && (moreFiltersOpen || moreFiltersEl?.open)) {
      moreFiltersOpen = false;
      if (moreFiltersEl) moreFiltersEl.open = false;
      moreFiltersSummaryEl?.focus();
      event.preventDefault();
      return;
    }
    const target = event.target as HTMLElement | null;
    if (
      target &&
      (target.tagName === "INPUT" ||
        target.tagName === "TEXTAREA" ||
        target.tagName === "SELECT" ||
        target.isContentEditable)
    ) {
      return;
    }
    if (bulkDialogOpen || lockStore.isLocked) return;
    if (
      typeof document !== "undefined" &&
      document.querySelector('dialog[open], [role="dialog"]:not(dialog), [role="alertdialog"]:not(dialog)')
    ) {
      return;
    }

    if (event.key === "?") {
      event.preventDefault();
      shortcutsOpen = true;
      return;
    }
    if ((event.key === "ArrowDown" || event.key === "ArrowUp") && !target?.closest?.(".vlist")) return;

    if (event.key === "Escape") {
      if (selectedCluster) {
        closeSelectedCluster();
        event.preventDefault();
      }
      return;
    }

    if (event.key === "j" || event.key === "ArrowDown") {
      if (displayedClusters.length === 0) return;
      event.preventDefault();
      stepSelectedCluster(1);
      return;
    }

    if (event.key === "k" || event.key === "ArrowUp") {
      if (displayedClusters.length === 0) return;
      event.preventDefault();
      stepSelectedCluster(-1);
      return;
    }

    if (event.key === "x" || event.key === " ") {
      if (
        event.key === " " &&
        target?.closest?.(
          'button, a, summary, [role="button"], [role="tab"], [role="checkbox"], [role="radio"]',
        )
      ) {
        return;
      }
      if (selectedCluster) {
        event.preventDefault();
        toggleBulkSelect(selectedCluster);
      }
      return;
    }

    if (event.key === "1") {
      if (bulkSelectedIds.size > 0) {
        event.preventDefault();
        void bulkDecide("keep_both");
      } else if (selectedCluster) {
        event.preventDefault();
        void decide("keep_both");
      }
      return;
    }

    if (event.key === "2") {
      if (bulkSelectedIds.size > 0) {
        event.preventDefault();
        void bulkDecide("not_duplicate");
      } else if (selectedCluster) {
        event.preventDefault();
        void decide("not_duplicate");
      }
      return;
    }

    if (event.key === "3") {
      if (bulkSelectedIds.size > 0) {
        event.preventDefault();
        void bulkDecide("hold");
      } else if (selectedCluster) {
        event.preventDefault();
        void decide("hold");
      }
      return;
    }

    if (event.key === "Delete" || event.key === "Backspace") {
      if (bulkSelectedIds.size > 0) {
        event.preventDefault();
        void openBulkDialog("trash");
      } else if (selectedCluster && compareView?.openDeleteDialog?.()) {
        event.preventDefault();
      }
      return;
    }
  }

  onMount(() => {
    void settingsStore.load().catch((err) => warnCode("settings load failed", err));
    void reload();
    if (typeof window === "undefined") {
      return () => {
        unmounted = true;
      };
    }
    const onOpenPolicyCleanup = (event: Event): void => {
      event.preventDefault();
      void openPolicyBulkCleanup();
    };
    window.addEventListener("dupesift:open-policy-cleanup", onOpenPolicyCleanup);
    if (reviewBannerStore.consumePolicyCleanup()) {
      void openPolicyBulkCleanup();
    }
    return () => {
      unmounted = true;
      window.removeEventListener("dupesift:open-policy-cleanup", onOpenPolicyCleanup);
    };
  });
</script>

<svelte:head><title>{t("nav.review")} · dupesift</title></svelte:head>
<svelte:window onkeydown={handleKeydown} />

<ModalDialog bind:open={shortcutsOpen} titleId="shortcut-title" class="shortcut-modal" testId="shortcut-dialog">
  <h2 id="shortcut-title" class="dlg__title">{t("review.shortcuts")}</h2>
  <div class="shortcut-sections">
    <section class="shortcut-section">
      <h3 class="shortcut-section__title">{t("review.shortcut_cat_nav")}</h3>
      <table class="shortcut-table">
        <thead class="sr-only">
          <tr>
            <th scope="col">{t("review.shortcut_col_key")}</th>
            <th scope="col">{t("review.shortcut_col_action")}</th>
          </tr>
        </thead>
        <tbody>
          <tr>
            <td class="shortcut-table__keys"><kbd class="shortcut-kbd">J</kbd> / <kbd class="shortcut-kbd">K</kbd></td>
            <td>{t("review.shortcut_nav_step")}</td>
          </tr>
          <tr>
            <td class="shortcut-table__keys"><kbd class="shortcut-kbd">Ctrl</kbd>+<kbd class="shortcut-kbd">K</kbd></td>
            <td>{t("review.shortcut_cmd_palette")}</td>
          </tr>
          <tr>
            <td class="shortcut-table__keys"><kbd class="shortcut-kbd">Esc</kbd></td>
            <td>{t("review.shortcut_escape")}</td>
          </tr>
          <tr>
            <td class="shortcut-table__keys"><kbd class="shortcut-kbd">?</kbd></td>
            <td>{t("review.shortcut_help_open")}</td>
          </tr>
        </tbody>
      </table>
    </section>
    <section class="shortcut-section">
      <h3 class="shortcut-section__title">{t("review.shortcut_cat_select")}</h3>
      <table class="shortcut-table">
        <thead class="sr-only">
          <tr>
            <th scope="col">{t("review.shortcut_col_key")}</th>
            <th scope="col">{t("review.shortcut_col_action")}</th>
          </tr>
        </thead>
        <tbody>
          <tr>
            <td class="shortcut-table__keys"><kbd class="shortcut-kbd">X</kbd> / <kbd class="shortcut-kbd">Space</kbd></td>
            <td>{t("review.shortcut_toggle_select")}</td>
          </tr>
          <tr>
            <td class="shortcut-table__keys"><kbd class="shortcut-kbd">Delete</kbd> / <kbd class="shortcut-kbd">Backspace</kbd></td>
            <td>{t("review.shortcut_delete")}</td>
          </tr>
        </tbody>
      </table>
    </section>
    <section class="shortcut-section">
      <h3 class="shortcut-section__title">{t("review.shortcut_cat_decide")}</h3>
      <table class="shortcut-table">
        <thead class="sr-only">
          <tr>
            <th scope="col">{t("review.shortcut_col_key")}</th>
            <th scope="col">{t("review.shortcut_col_action")}</th>
          </tr>
        </thead>
        <tbody>
          <tr>
            <td class="shortcut-table__keys"><kbd class="shortcut-kbd">1</kbd></td>
            <td>{t("review.shortcut_decide_keep")}</td>
          </tr>
          <tr>
            <td class="shortcut-table__keys"><kbd class="shortcut-kbd">2</kbd></td>
            <td>{t("review.shortcut_decide_not_dup")}</td>
          </tr>
          <tr>
            <td class="shortcut-table__keys"><kbd class="shortcut-kbd">3</kbd></td>
            <td>{t("review.shortcut_decide_hold")}</td>
          </tr>
        </tbody>
      </table>
    </section>
  </div>
  <p class="shortcut-priority-note">{t("review.shortcut_priority_note")}</p>
  <div class="dlg__actions">
    <button type="button" class="btn btn--outline" data-initial-focus onclick={() => (shortcutsOpen = false)}>{t("compare.close_btn")}</button>
  </div>
</ModalDialog>

<div class="page">
  <span class="review__rem-probe" bind:this={remProbeEl} aria-hidden="true"></span>
  <div
    class="review"
    class:review--split={selectedCluster}
    bind:this={reviewEl}
    style:--list-min-px={`${LIST_MIN_WIDTH}px`}
    style:--splitter-px={`${SPLITTER_WIDTH}px`}
    style:--detail-min-px={`${DETAIL_MIN_WIDTH}px`}
    style:--list-px={selectedCluster && effectiveListWidth !== null
      ? `min(${effectiveListWidth}px, calc(100% - var(--splitter-px, 6px) - var(--detail-min-px, 390px)))`
      : null}
  >
  <section class="review__list">
    <header class="review__header">
      <div>
        <h1 class="page-title">{t("review.title")}</h1>
        <DataFreshness />
        <p class="review__subtitle">{t("review.subtitle")}</p>
      </div>
      <button type="button" class="btn btn--ghost" title={t("review.shortcuts")} aria-label={t("review.shortcuts")}
        aria-keyshortcuts="?" onclick={() => (shortcutsOpen = true)}>?</button>
    </header>
    <span class="sr-only" role="status">
      {#if selectedDisplayedIndex >= 0}
        {t("review.position", { index: selectedDisplayedIndex + 1, count: displayedClusters.length })}
      {/if}
    </span>

    {#if notice}
      <div class="undo-banner" role="status">
        <span class="undo-banner__detail">{notice}</span>
        <button type="button" class="btn btn--ghost" aria-label={t("review.undo_dismiss")} onclick={() => (notice = "")}><Icon name="close" /></button>
      </div>
    {/if}

    {#if undoBannerVisible}
      <div
        class="undo-banner"
        class:undo-banner--error={!undoBannerOk}
        role={undoBannerOk ? "status" : "alert"}
        aria-live={undoBannerOk ? "polite" : "assertive"}
      >
        <span class="undo-banner__detail">{undoBannerDetail}</span>
        {#if undoBatchIds.length > 0}
          <button
            class="btn btn--ghost undo-banner__action"
            type="button"
            disabled={undoInProgress}
            onclick={() => undoDelete()}
          >{t("review.undo")}</button>
        {/if}
        <button class="btn btn--ghost undo-banner__close" type="button" aria-label={t("review.undo_dismiss")}
          onclick={() => {
            undoBannerVisible = false;
            undoBatchIds = [];
          }}><Icon name="close" /></button>
      </div>
    {/if}
    {#if decisionBanner}
      <div class="undo-banner" class:undo-banner--error={!decisionBanner.ok} role={decisionBanner.ok ? "status" : "alert"}>
        <span class="undo-banner__detail">{decisionBanner.detail}</span>
        {#if reviewUndo}
          <button
            class="btn btn--ghost undo-banner__action"
            type="button"
            disabled={undoInProgress}
            data-testid="undo-review-decision"
            onclick={() => undoReviewDecision()}
          >{t("review.undo")}</button>
        {/if}
        <button
          class="btn btn--ghost undo-banner__close"
          type="button"
          aria-label={t("review.undo_dismiss")}
          onclick={() => (decisionBanner = undefined)}
        ><Icon name="close" /></button>
      </div>
    {/if}

    {#if !isEmptyNoFolders}
      <div role="group" class="review__tabs" aria-label={t("review.trust_tabs_aria")}>
        {#each tabs as tab (tab.id)}
          {@const tabCount = trustCounts[tab.id]}
          <button
            class="tab"
            class:tab--active={filter === tab.id}
            type="button"
            aria-pressed={filter === tab.id}
            title={t(tab.key)}
            onclick={() => setFilter(tab.id)}
          >
            <Icon name={tab.icon} class="tab__icon" />
            <span class="tab__label">
              <span class="tab__label-full">{t(tab.key)}</span>
              <span class="tab__label-short">{tab.shortKey ? t(tab.shortKey) : t(tab.key)}</span>
              {#if tabCount !== undefined}
                <span class="tab__count">({formatNumber(tabCount)})</span>
              {/if}
            </span>
          </button>
        {/each}
      </div>

      <div role="group" class="review__tabs review__tabs--status" aria-label={t("review.status_tabs_aria")}>
        {#if review === "ALL"}
          <button
            class="tab tab--small tab--current"
            type="button"
            aria-pressed="true"
            data-testid="review-tab-all"
            onclick={() => setReview("ALL")}
          >
            <span>{t("review.status_all")}</span>
          </button>
        {/if}
        {#each reviewTabs as tab (tab.id)}
          {@const reviewCount = reviewCounts[tab.id]}
          <button
            class="tab tab--small"
            class:tab--current={review === tab.id}
            type="button"
            aria-pressed={review === tab.id}
            onclick={() => setReview(tab.id)}
          >
            <span>{t(tab.key)}</span>
            {#if reviewCount !== undefined}
              <span class="tab__count">({formatNumber(reviewCount)})</span>
            {/if}
          </button>
        {/each}
        {#if displayedClusters.length > 0}
          <label class="review__select-all">
            <input
              type="checkbox"
              data-testid="select-all-checkbox"
              checked={allLoadedSelected}
              onchange={toggleSelectAll}
            />
            {searchQuery.trim() ? t("review.select_all_search", { count: formatNumber(displayedClusters.length) }) : t("review.select_all_loaded")}
          </label>
        {/if}
        {#if pendingNew > 0}
          <button class="btn btn--ghost review__fresh" type="button" disabled={loading} onclick={() => void reload()}>
            {t("review.refresh_new_results", { count: formatNumber(pendingNew) })}
          </button>
        {/if}
        <span class="review__total">
          {#if searchQuery.trim()}
            {t("review.count_search_loaded", { count: formatNumber(displayedClusters.length), total: formatNumber(total) })}
          {:else if clusters.length > 0 && clusters.length < total}
            {t("review.count_partial", { count: formatNumber(clusters.length), total: formatNumber(total) })}
          {:else}
            {t("review.count_total", { total: formatNumber(total) })}
          {/if}
        </span>
        {#if hiddenIntroOutroCount > 0}
          <span class="review__hidden-note">{t("review.hidden_intro_suffix", { count: formatNumber(hiddenIntroOutroCount) })}</span>
        {/if}
      </div>
    {/if}

    {#if total > 0 || (trustCounts[filter] ?? 0) > 0 || serverSearch !== "" || searchQuery.trim() !== ""}
      <search class="review__controls" aria-label={t("review.controls_aria")}>
        <label for="review-search" class="sr-only">{t("review.search_aria")}</label>
        <input
          id="review-search"
          class="input review__search"
          type="search"
          spellcheck="false"
          autocomplete="off"
          autocorrect="off"
          autocapitalize="none"
          enterkeyhint="search"
          placeholder={t("review.search_placeholder")}
          aria-label={t("review.search_aria")}
          data-testid="review-search"
          bind:value={searchQuery}
        />
        <select
          class="input review__sort"
          aria-label={t("review.sort_aria")}
          data-testid="review-sort"
          bind:value={sortMode}
        >
          <option value="default">{t("review.sort_default")}</option>
          <option value="reclaimable">{t("review.sort_reclaim")}</option>
          <option value="max_size">{t("review.sort_max_size")}</option>
          <option value="members">{t("review.sort_members")}</option>
          {#if filter === "POSSIBLE"}
            <option value="match_rate_desc">{t("review.sort_match_rate_desc")}</option>
            <option value="match_rate_asc">{t("review.sort_match_rate_asc")}</option>
          {/if}
        </select>
        {#if clusters.length < total}
          <button
            class="btn btn--outline review__load-all"
            type="button"
            disabled={loading || listError}
            aria-busy={loading}
            data-testid="load-all-clusters"
            title={listError ? t(appendFailed ? "review.more_error" : "review.load_error_desc") : t("review.fetch_all_title")}
            onclick={() => void loadAllRemaining()}
          >
            {t("review.fetch_all", { count: formatNumber(clusters.length), total: formatNumber(total) })}
          </button>
        {/if}
        {#if displayedClusters.length > 0}
          <button
            class="btn btn--outline review__policy-btn"
            type="button"
            disabled={bulkBusy || openingBulk}
            data-testid="open-policy-bulk-cleanup"
            title={t("review.policy_cleanup_title")}
            onclick={() => void openPolicyBulkCleanup()}
          >
            <Icon name="sliders" />
            <span>{t("review.policy_cleanup")}</span>
          </button>
        {/if}
        <details
          class="review__more-filters"
          bind:this={moreFiltersEl}
          bind:open={moreFiltersOpen}
        >
          <summary
            bind:this={moreFiltersSummaryEl}
            class="btn btn--ghost review__more-toggle"
            class:review__chip--active={activeExtraFilterCount > 0}
          >
            {activeExtraFilterCount > 0
              ? t("review.more_filters_active", { count: formatNumber(activeExtraFilterCount) })
              : t("review.more_filters")}
          </summary>
          <div class="review__more-panel">
            <button
              class="btn btn--ghost review__chip"
              class:review__chip--active={onlyWithSelected}
              type="button"
              aria-pressed={onlyWithSelected}
              data-testid="filter-only-selected"
              title={t("review.filter_only_selected_title")}
              onclick={() => (onlyWithSelected = !onlyWithSelected)}
            >
              {t("review.filter_only_selected")}
            </button>
            <button
              class="btn btn--ghost review__chip"
              class:review__chip--active={hideResolved}
              type="button"
              aria-pressed={hideResolved}
              data-testid="filter-hide-resolved"
              title={t("review.filter_hide_resolved_title")}
              onclick={() => (hideResolved = !hideResolved)}
            >
              {t("review.filter_hide_resolved")}
            </button>
            <button
              class="btn btn--ghost review__chip"
              type="button"
              data-testid="export-csv"
              title={t("review.export_csv_title")}
              onclick={() => {
                moreFiltersOpen = false;
                handleExportCsv();
              }}
            >
              {t("review.export_csv")}
            </button>
          </div>
        </details>
      </search>
    {/if}

    <IntroOutroToggleBar hiddenCount={hiddenIntroOutroCount} />

    <div
      class="review__scroll"
      class:review__scroll--replacing={replacingList}
      class:review__scroll--bulk={bulkSelectedIds.size > 0}
      aria-busy={loading}
      data-testid="review-scroll"
      inert={replacingList}
    >
      {#if listError}
        <div class="review__error" role="alert">
          <p>{t(appendFailed ? "review.more_error" : "review.load_error_desc")}</p>
          <button class="btn btn--outline" type="button" disabled={loading}
            onclick={() => void (appendFailed ? loadMore() : reload())}>
            {t(appendFailed ? "review.retry_more" : "review.refresh_list")}
          </button>
        </div>
      {/if}
      {#if showInitialLoading.current}
        <div class="review__loading" role="status" data-testid="cluster-list-loading">
          <span class="review__loading-dot"></span>{t("review.loading_groups")}
        </div>
      {:else if total === 0 && !loading && !listError && !serverSearch}
        <div class="empty">
          {#if progressSnapshot && isScanning(progressSnapshot)}
            <p>{t("review.empty_indexing")}</p>
            <p class="empty__hint">{t("review.empty_indexing_hint")}</p>
            <div class="empty__actions">
              <a class="btn btn--outline" href="/dashboard">{t("review.empty_indexing_btn")}</a>
            </div>
          {:else if review !== "UNREVIEWED" || filter !== "ALL"}
            <p>{t("review.empty_filtered")}</p>
            <p class="empty__hint">{t("review.empty_filtered_hint")}</p>
            <div class="empty__actions">
              <button
                class="btn btn--outline"
                type="button"
                onclick={() => void resetViewFilters()}
              >{t("review.empty_filtered_btn")}</button>
            </div>
          {:else if (progressSnapshot?.done ?? 0) + (progressSnapshot?.failed ?? 0) > 0}
            <p>{t("review.empty_done")}</p>
            <p class="empty__hint">{t("review.empty_done_hint")}</p>
            <div class="empty__actions">
              <a class="btn btn--outline" href="/dashboard">{t("review.empty_done_btn")}</a>
            </div>
            <p class="empty__hint" data-testid="empty-diag-hint">
              {t("review.empty_feedback_prompt")}
              <a href="/options#diagnostics">{t("review.empty_feedback_link")}</a>{t("review.empty_feedback_tail")}

            </p>
          {:else}
            <p>{t("review.empty_no_folders")}</p>
            <p class="empty__hint">{t("review.empty_no_folders_hint")}</p>
            {#if emptyFolderAdded}
              <p class="empty__status" role="status">{t("review.empty_folder_added")}</p>
            {/if}
            <div class="empty__actions">
              <button
                class="btn btn--emphasis"
                type="button"
                disabled={addingEmptyFolder}
                aria-busy={addingEmptyFolder}
                data-testid="empty-add-folder"
                onclick={() => void addFolderFromEmpty()}
              >{t("review.empty_add_folder_btn")}</button>
              {#if emptyFolderAdded}
                <a class="btn btn--outline" href="/dashboard">{t("review.empty_done_btn")}</a>
              {:else}
                <a class="btn btn--outline" href="/options#folders">{t("review.empty_no_folders_btn")}</a>
              {/if}
            </div>
            <p class="empty__hint" data-testid="empty-diag-hint">
              {t("review.empty_feedback_prompt")}
              <a href="/options#diagnostics">{t("review.empty_feedback_link")}</a>{t("review.empty_feedback_tail")}

            </p>
          {/if}
        </div>
      {:else if visibleClusters.length === 0 && hiddenIntroOutroCount > 0 && !loading && !listError}
        <div class="empty">
          <p>{t("review.empty_intro_hidden", { count: hiddenIntroOutroCount })}</p>
          <p class="empty__hint">{t("review.empty_intro_hidden_hint")}</p>
        </div>
      {:else if displayedClusters.length === 0 && (onlyWithSelected || hideResolved)}
        <div class="empty">
          <p>{t("review.empty_filter_loaded")}</p>
          <div class="empty__actions">
            <button
              class="btn btn--outline"
              type="button"
              data-testid="empty-filter-reset"
              onclick={() => {
                onlyWithSelected = false;
                hideResolved = false;
                searchQuery = "";
              }}
            >{t("review.empty_filter_btn")}</button>
          </div>
        </div>
      {:else if displayedClusters.length === 0 && searchQuery.trim() !== ""}
        <div class="empty">
          <p>{t("review.empty_search_none")}</p>
          <div class="empty__actions">
            <button class="btn btn--outline" type="button" onclick={() => (searchQuery = "")}>{t("review.empty_search_btn")}</button>
          </div>
        </div>
      {:else}
        <VirtualList
          bind:this={virtualList}
          items={displayedClusters}
          {rowHeight}
          key={(c) => c.clusterId}
          onreachend={() => { if (!listError) void loadMore(); }}
          initialScrollTop={restoredListScrollTop}
          onscroll={(top) => (listScrollTop = top)}
        >
          {#snippet row(cluster: ContentCluster)}
            <div class="review__rowpad">
              <ClusterCard
                {cluster}
                selected={selectedCluster?.clusterId === cluster.clusterId}
                checked={bulkSelectedIds.has(cluster.clusterId)}
                onselect={(c) => selectCluster(c)}
                onchecktoggle={(c) => toggleBulkSelect(c)}
                {resolveThumbnailUrl}
                fetchThumbnail={loadThumbnail}
              />
            </div>
          {/snippet}
        </VirtualList>
      {/if}
    </div>

    {#if bulkSelectedIds.size > 0}
      <div class="bulk-bar" data-testid="bulk-action-bar">
        <span class="bulk-bar__count">{t("review.bulk_count", { count: formatNumber(bulkSelectedIds.size) })}</span>
        <span class="bulk-bar__scope" data-testid="bulk-shortcut-scope">{t("review.bulk_shortcut_hint")}</span>
        <button
          class="btn btn--ghost bulk-bar__clear"
          type="button"
          disabled={bulkBusy}
          onclick={clearBulkSelection}
        >{t("review.bulk_deselect")}</button>
        <button
          class="btn btn--outline"
          type="button"
          disabled={bulkBusy}
          aria-keyshortcuts="1"
          data-testid="bulk-decide-keep"
          title={t("review.bulk_keep_all_title")}
          onclick={() => void bulkDecide("keep_both")}
        >{t("review.bulk_keep_all")}<kbd class="bulk-bar__key" aria-hidden="true">1</kbd></button>
        <button
          class="btn btn--outline"
          type="button"
          disabled={bulkBusy}
          aria-keyshortcuts="2"
          data-testid="bulk-decide-not-dup"
          title={t("review.bulk_not_dup_title")}
          onclick={() => void bulkDecide("not_duplicate")}
        >{t("review.bulk_not_dup")}<kbd class="bulk-bar__key" aria-hidden="true">2</kbd></button>
        <button
          class="btn btn--outline"
          type="button"
          disabled={bulkBusy}
          aria-keyshortcuts="3"
          data-testid="bulk-decide-hold"
          title={t("review.bulk_hold_title")}
          onclick={() => void bulkDecide("hold")}
        >{t("review.bulk_hold")}<kbd class="bulk-bar__key" aria-hidden="true">3</kbd></button>
        {#if review !== "UNREVIEWED"}
          <button
            class="btn btn--ghost"
            type="button"
            disabled={bulkBusy}
            data-testid="bulk-decide-unreviewed"
            onclick={() => void bulkDecide(null)}
          >{t("review.bulk_unreviewed")}</button>
        {/if}
        <button
          class="btn btn--outline bulk-bar__cleanup"
          type="button"
          disabled={bulkBusy || openingBulk}
          aria-keyshortcuts="Delete Backspace"
          data-testid="bulk-delete-trash"
          onclick={() => openBulkDialog("trash")}
        >{t("review.bulk_open_dialog")}<kbd class="bulk-bar__key" aria-hidden="true">Del</kbd></button>
      </div>
    {/if}
  </section>

  {#if selectedCluster}
    <label for="review-splitter" class="sr-only">{t("review.splitter_aria")}</label>
    <input
      id="review-splitter"
      class="splitter"
      type="range"
      min={listBounds.min}
      max={listBounds.max}
      value={Math.round(effectiveListWidth ?? (listBounds.min + listBounds.max) / 2)}
      aria-label={t("review.splitter_aria")}
      title={t("review.splitter_title")}
      onpointerdown={startResize}
      onkeydown={resizeWithKeyboard}
      oninput={(event) => setListWidth(Number(event.currentTarget.value))}
      ondblclick={() => (listWidth = null)}
    />
    <section class="review__detail">
      {#if LoadedCompareView}
        <LoadedCompareView
          bind:this={compareView}
          group={clusterAsGroup(selectedCluster)}
          cluster={selectedCluster}
          overlaps={selectedOverlaps}
          conflicts={selectedConflicts}
          onclose={closeSelectedCluster}
          onexecute={execute}
          ondecide={decide}
          onnavigategroup={navigateToGroup}
          onprevgroup={() => stepSelectedCluster(-1)}
          onnextgroup={() => stepSelectedCluster(1)}
          hasPrevGroup={selectedDisplayedIndex > 0}
          hasNextGroup={selectedDisplayedIndex >= 0 && selectedDisplayedIndex + 1 < displayedClusters.length}
          bulkSelectionCount={bulkSelectedIds.size}
          singlePane={isSinglePane}
          {resolveThumbnailUrl}
          fetchThumbnail={loadThumbnail}
          fetchComparisonEvidence={loadComparisonEvidence}
        />
      {/if}
    </section>
  {/if}
  </div>

  {#if LoadedBulkDeleteDialog}
    <LoadedBulkDeleteDialog
      bind:open={bulkDialogOpen}
      plan={bulkPlan ?? EMPTY_BULK_PLAN}
      bind:mode={bulkMode}
      policy={bulkPolicy}
      defaultPolicy={activeBestCopyMode}
      busy={bulkBusy}
      conflicts={bulkConflicts}
      notice={bulkPlanChangedNotice}
      progress={bulkProgress}
      onpolicychange={(nextPolicy) => void changeBulkPolicy(nextPolicy)}
      onconfirm={(excludedClusterIds) => void confirmBulkDelete(excludedClusterIds)}
    />
  {/if}
</div>

<style>
  .page {
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    background: var(--color-canvas);
    container: review / inline-size;
  }
  .review__rem-probe {
    position: absolute;
    width: 1rem;
    height: 0;
    visibility: hidden;
    pointer-events: none;
  }
  .review {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr);
  }

  .review--split {
    grid-template-columns:
      var(--list-px, minmax(var(--list-min-px, 300px), 0.38fr))
      var(--splitter-px, 6px)
      minmax(var(--detail-min-px, 390px), 0.62fr);
  }
  @container review (max-width: 695px) {
    .review--split {
      grid-template-columns: minmax(0, 1fr);
    }
    .review--split .review__list,
    .review--split .splitter {
      display: none;
    }
  }
  .splitter {
    appearance: none;
    width: 100%;
    height: 100%;
    cursor: col-resize;
    background: var(--color-hairline);
    border: 0;
    padding: 0;
    transition: background-color 150ms ease-out;
    touch-action: none;
  }
  .splitter:hover,
  .splitter:focus-visible {
    background: var(--color-hairline-strong);
  }
  /* Keep vendor range thumb rules in separate blocks so neither engine drops the other. */
  .splitter::-webkit-slider-thumb {
    -webkit-appearance: none;
    appearance: none;
    width: 0;
    height: 0;
    border: 0;
    background: transparent;
  }
  .splitter::-moz-range-thumb {
    width: 0;
    height: 0;
    border: 0;
    background: transparent;
  }
  .review__list {
    display: flex;
    flex-direction: column;
    min-width: 0;
    height: 100%;
    overflow-y: auto;

    container-type: inline-size;
  }
  .review__list:has(.bulk-bar) {
    scroll-padding-bottom: calc(76px + env(safe-area-inset-bottom, 0px));
  }
  
  :global(.tab__icon) {
    display: none;
    font-size: 1.1em;
  }
  .tab__label-short {
    display: none;
  }
  @container (max-width: 567px) {
    .tab__label-full {
      display: none;
    }
    .tab__label-short {
      display: inline;
    }
  }
  .review__list > :global(.intro-outro-bar) {
    flex-shrink: 0;
  }
  .review__header {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    flex-shrink: 0;
    gap: var(--space-xxs);
    padding: clamp(10px, 2cqi, var(--space-xs)) clamp(var(--space-xs), 3cqi, var(--space-sm)) 6px;
  }
  .review__header > div {
    min-width: 0;
  }
  .review__subtitle {
    margin: 2px 0 0;
    color: var(--color-muted-soft);
    font-size: var(--type-caption-size);
  }
  .review__tabs {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    flex-shrink: 0;
    gap: 4px 8px;
    padding: 0 clamp(var(--space-xs), 3cqi, var(--space-sm)) 10px;
    border-bottom: 1px solid var(--color-hairline);
  }
  .review__tabs:not(.review__tabs--status) {
    gap: 3px;
    margin: 0 clamp(var(--space-xs), 3cqi, var(--space-sm)) 8px;
    padding: 3px;
    background: var(--color-canvas-soft);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
    border-bottom: 1px solid var(--color-hairline);
  }
  .tab {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    min-height: 32px;
    padding: 5px 11px;
    background: transparent;
    border: 1px solid transparent;
    border-radius: var(--radius-md);
    color: var(--color-body);
    font-family: var(--font-sans);
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-strong);
    white-space: nowrap;
    cursor: pointer;
    transition: background-color 150ms ease-out, border-color 150ms ease-out, color 150ms ease-out;
  }
  .tab--small {
    min-height: 28px;
    padding: 3px 10px;
    border-radius: var(--radius-full);
    font-size: var(--type-caption-size);
  }
  .tab--active,
  .tab--current {
    color: var(--color-ink);
    border-color: var(--color-hairline-strong);
    background: var(--color-canvas-elevated);
  }
  .tab:hover:not(.tab--active):not(.tab--current) {
    color: var(--color-ink);
    background: var(--color-surface-hover);
  }
  .tab__count {
    margin-left: 2px;
    font-family: var(--font-mono);
    font-size: var(--type-caption-size);
    font-weight: var(--font-weight-body);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted);
  }
  .review__controls {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    flex-shrink: 0;
    gap: 6px var(--space-xxs);
    padding: var(--space-xxs) clamp(var(--space-xs), 3cqi, var(--space-sm));
    border-bottom: 1px solid var(--color-hairline);
  }
  .review__search {
    min-height: 36px;
    min-width: 0;
    font-size: var(--control-font-size);
    flex: 1 1 min(200px, 100%);
  }
  .review__sort {
    min-height: 36px;
    font-size: var(--control-font-size);
    width: auto;
    min-width: min(150px, 100%);
    max-width: 100%;
    flex: 0 1 auto;
  }
  .review__load-all {
    min-height: 36px;
    padding: 4px var(--space-xs);
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-body-sm-size);
    max-width: 100%;
  }
  .review__policy-btn {
    min-height: 36px;
    padding: var(--space-xxxs) var(--space-xs);
    font-size: var(--type-body-sm-size);
    white-space: nowrap;
  }
  .shortcut-sections {
    display: flex;
    flex-direction: column;
    gap: var(--space-xs);
  }
  .shortcut-section {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .shortcut-section__title {
    margin: 0;
    color: var(--color-muted);
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--type-caption-uppercase-weight);
    letter-spacing: var(--type-caption-uppercase-tracking);
    text-transform: var(--type-caption-uppercase-transform);
  }
  .shortcut-table {
    width: 100%;
    border-collapse: collapse;
    font-size: var(--type-body-sm-size);
  }
  .shortcut-table tr {
    border-bottom: 1px solid var(--color-hairline);
  }
  .shortcut-table tr:last-child {
    border-bottom: none;
  }
  .shortcut-table td {
    padding: 6px 0;
    color: var(--color-body);
    vertical-align: middle;
  }
  .shortcut-table__keys {
    width: 42%;
    padding-right: var(--space-xs);
    white-space: nowrap;
    color: var(--color-muted);
  }
  .shortcut-kbd {
    display: inline-block;
    padding: 2px 6px;
    background: var(--color-canvas-soft);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-xs);
    font-family: var(--font-mono);
    font-size: var(--type-caption-size);
    color: var(--color-ink);
    line-height: 1.3;
  }
  .shortcut-priority-note {
    margin: 0;
    padding-top: var(--space-xxs);
    border-top: 1px solid var(--color-hairline);
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    line-height: 1.45;
  }
  .review__more-filters {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xxs);
    min-width: 0;
  }
  .review__more-toggle {
    list-style: none;
    min-height: 36px;
    padding: var(--space-xxxs) var(--space-xs);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-md);
    font-size: var(--type-body-sm-size);
    color: var(--color-body);
    cursor: pointer;
  }
  .review__more-toggle::-webkit-details-marker {
    display: none;
  }
  .review__more-panel {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xxs);
    flex-basis: 100%;
    padding-top: var(--space-xxxs);
  }
  .review__more-filters:not([open]) .review__more-panel {
    display: none;
  }
  .review__hidden-note {
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-caption-size);
    color: var(--color-muted-soft);
    white-space: nowrap;
  }
  .review__chip {
    min-height: 36px;
    padding: var(--space-xxxs) var(--space-xs);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-md);
    font-size: var(--type-body-sm-size);
    color: var(--color-body);
    transition: border-color 150ms ease-out, color 150ms ease-out, background-color 150ms ease-out;
  }
  .review__chip:hover {
    border-color: var(--color-muted);
    color: var(--color-ink);
  }
  .review__chip--active {
    border-color: var(--color-muted);
    background: var(--color-surface-hover);
    color: var(--color-ink);
  }
  .review__total {
    margin-left: auto;
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    white-space: nowrap;
  }
  .review__fresh {
    margin-left: auto;
    font-size: var(--type-body-sm-size);
  }
  .review__fresh + .review__total {
    margin-left: 0;
  }
  .review__select-all {
    display: flex;
    align-items: center;
    gap: var(--space-xxxs);
    min-block-size: 28px;
    padding-block: 4px;
    color: var(--color-body);
    font-size: var(--type-body-sm-size);
    white-space: nowrap;
    cursor: pointer;
  }

  .bulk-bar {
    position: sticky;
    bottom: max(var(--space-xs), env(safe-area-inset-bottom, 0px));
    z-index: 10;
    flex-shrink: 0;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--space-xxs) var(--space-xs);
    margin: 0 clamp(var(--space-xs), 3.2cqi, var(--space-md)) var(--space-xs);
    padding: var(--space-xxs) var(--space-xs);
    background: var(--color-canvas-elevated);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-lg);
    box-shadow: var(--shadow-float);
    font-size: var(--type-body-sm-size);
    color: var(--color-ink);
  }
  .bulk-bar__cleanup {
    border-color: var(--color-hairline-strong);
  }
  .bulk-bar__count {
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    font-weight: var(--font-weight-strong);
  }
  .bulk-bar__scope {
    font-size: var(--type-caption-size);
    color: var(--color-info-text);
    white-space: nowrap;
  }
  .bulk-bar__key {
    margin-left: 2px;
    padding: 1px 5px;
    background: var(--color-canvas);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-xs);
    font-family: var(--font-mono);
    font-size: var(--type-caption-size);
    color: var(--color-muted);
  }
  @media (pointer: coarse), (max-width: 720px) {
    .bulk-bar__key,
    .bulk-bar__scope {
      display: none;
    }
  }
  .bulk-bar__clear {
    margin-right: auto;
  }
  .review__scroll {
    display: flex;
    flex-direction: column;
    flex: 1 1 0%;
    /* 머리(제목·탭·검색)가 세로 공간을 거의 다 차지하는 작은 폰에서도 카드 한 장은 보이게 하고,
       모자라면 .review__list 전체가 스크롤된다(위 overflow-y). 넉넉한 화면에서는 영향이 없다. */
    min-height: 200px;
    padding: var(--space-xs) clamp(var(--space-xs), 3.2cqi, var(--space-md)) max(var(--space-md), env(safe-area-inset-bottom, 0px));
    transition: opacity 0s;
  }
  .review__scroll > :global(.vlist) {
    flex: 1 1 0%;
    height: auto;
    min-height: 148px;
  }
  /* The old tab's cards stay until the new list arrives; dim them after a short delay so a fast
     switch does not flicker, and `inert` keeps them from being opened meanwhile. */
  .review__scroll--replacing {
    opacity: 0.5;
    transition: opacity 120ms ease 200ms;
  }
  @media (prefers-reduced-motion: reduce) {
    .review__scroll--replacing {
      transition: none;
    }
  }
  .review__rowpad {
    height: 100%;
    padding-bottom: var(--space-xxs);
  }
  .review__detail {
    height: 100%;
    min-height: 0;
    min-width: 0;
  }
  


  .review__loading {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: var(--space-xs);
    height: 100%;
    color: var(--color-muted);
    text-align: center;
  }
  .review__loading-dot {
    width: 8px;
    height: 8px;
    border-radius: var(--radius-full);
    background: var(--color-muted);
    animation: review-loading-pulse 1.4s ease-in-out infinite;
  }
  @keyframes review-loading-pulse {
    0%,
    100% {
      opacity: 1;
    }
    50% {
      opacity: 0.3;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .review__loading-dot {
      animation: none;
    }
  }
  .review__error {
    display: flex;
    flex-wrap: wrap;
    flex-shrink: 0;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xs);
    margin-bottom: var(--space-xs);
    padding: var(--space-xs) var(--space-sm);
    border: 1px solid var(--color-warning-border);
    border-radius: var(--radius-lg);
    background: var(--color-surface-card);
    color: var(--color-warning-text);
    font-size: var(--type-body-sm-size);
  }
  .review__error p {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--space-xs);
    height: 100%;
    color: var(--color-body);
    text-align: center;
  }
  .empty p {
    margin: 0;
  }
  .empty__hint {
    color: var(--color-muted);
    font-size: var(--type-body-sm-size);
  }
  .empty__hint a {
    color: var(--color-info-text);
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .empty__hint a:hover {
    color: var(--color-ink);
  }
  .empty__status {
    color: var(--color-success-text);
    font-size: var(--type-body-sm-size);
  }
  .empty__actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: var(--space-xs);
    margin-top: var(--space-xs);
  }
  .undo-banner {
    display: flex;
    flex-wrap: wrap;
    flex-shrink: 0;
    align-items: center;
    gap: var(--space-xxs) var(--space-xs);
    padding: var(--space-xxs) clamp(var(--space-xs), 3.2cqi, var(--space-md));
    background: var(--color-canvas-elevated);
    border-bottom: 1px solid var(--color-hairline);
    font-size: var(--type-body-sm-size);
    color: var(--color-ink);
  }
  .undo-banner--error {
    color: var(--color-warning-text);
  }
  .undo-banner__detail {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .undo-banner__action,
  .undo-banner__close {
    flex-shrink: 0;
  }
  @container (max-width: 470px) {
    .review__header {
      padding: 6px var(--space-xs) 2px;
      gap: 6px;
    }
    .review__tabs:not(.review__tabs--status) {
      flex-wrap: nowrap;
      overflow-x: auto;
      overscroll-behavior-x: contain;
      scrollbar-width: none;
      margin: 0 var(--space-xs) 4px;
      padding: 2px;
      gap: 2px;
    }
    .review__tabs:not(.review__tabs--status)::-webkit-scrollbar {
      display: none;
    }
    .review__tabs:not(.review__tabs--status) .tab {
      flex-shrink: 0;
      padding: 4px 8px;
      gap: 3px;
      font-size: var(--type-caption-size);
    }
    .review__tabs--status {
      padding: 0 var(--space-xs) 6px;
      gap: 6px 8px;
    }
    .review__select-all {
      font-size: var(--type-caption-size);
      min-block-size: 28px;
      padding-block: 4px;
      white-space: normal;
    }
    .review__controls {
      padding: 6px var(--space-xs);
      gap: 6px;
    }
    .review__search {
      flex: 1 1 155px;
    }
    .review__sort {
      flex: 0 1 130px;
      min-width: 112px;
    }
    .review__policy-btn,
    .review__more-toggle {
      padding: 4px 10px;
      font-size: var(--type-caption-size);
    }
    .review__chip {
      padding: 4px 10px;
      font-size: var(--type-caption-size);
    }
    .undo-banner {
      padding: var(--space-xxs) var(--space-xs);
    }
    .review__scroll {
      padding: var(--space-xxs) var(--space-xs) max(var(--space-xs), env(safe-area-inset-bottom, 0px));
    }
    .review__scroll--bulk {
      padding-bottom: calc(76px + env(safe-area-inset-bottom, 0px));
    }
  }
  .review__scroll--bulk {
    min-height: 260px;
    padding-bottom: calc(76px + env(safe-area-inset-bottom, 0px));
    scroll-padding-bottom: calc(76px + env(safe-area-inset-bottom, 0px));
  }
  @container (max-width: 640px) {
    .bulk-bar {
      flex-wrap: nowrap;
      overflow-x: auto;
      overscroll-behavior-x: contain;
      gap: var(--space-xxs);
      padding: 6px var(--space-xs);
    }
    .bulk-bar > * {
      flex-shrink: 0;
      white-space: nowrap;
    }
    .bulk-bar__clear {
      margin-right: 0;
    }
  }
  @media (max-width: 720px) {
    .review__header > div {
      display: flex;
      flex-wrap: wrap;
      align-items: baseline;
      gap: 2px var(--space-xxs);
    }
    .review__subtitle {
      display: none;
    }
    .review__list:has(.bulk-bar) {
      scroll-padding-bottom: 76px;
    }
    .bulk-bar {
      bottom: var(--space-xxs);
    }
    .review__scroll {
      padding-bottom: var(--space-xs);
    }
    .review__scroll--bulk {
      padding-bottom: 76px;
      scroll-padding-bottom: 76px;
    }
  }
  @media (pointer: coarse), (max-width: 720px) {
    .tab,
    .tab--small,
    .review__search,
    .review__sort,
    .review__chip,
    .review__policy-btn,
    .review__more-toggle,
    .review__load-all {
      min-block-size: 44px;
    }
  }
  @media (pointer: coarse) {
    .tab,
    .tab--small,
    .review__search,
    .review__sort,
    .review__chip,
    .review__policy-btn,
    .review__more-toggle,
    .review__load-all {
      min-inline-size: 44px;
    }
  }
  /* 가로 모바일·가상 키보드 등 세로 공간이 좁을 때는 목록 전체를 스크롤해 카드 영역이 눌려 사라지지 않게 한다. */
  @media (max-height: 520px) {
    .review__header {
      padding-block: 6px;
    }
    .bulk-bar {
      flex-wrap: nowrap;
      overflow-x: auto;
      overscroll-behavior-x: contain;
      gap: var(--space-xxs);
      padding: 6px var(--space-xs);
      margin-bottom: var(--space-xxs);
      bottom: max(var(--space-xxs), env(safe-area-inset-bottom, 0px));
    }
    .bulk-bar > * {
      flex-shrink: 0;
      white-space: nowrap;
    }
    .bulk-bar__clear {
      margin-right: 0;
    }
    .review__scroll {
      flex: 1 0 auto;
      min-height: clamp(220px, 65dvh, 380px);
    }
  }
</style>
