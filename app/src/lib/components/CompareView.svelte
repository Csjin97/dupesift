<script lang="ts">
  import CompareTimeline from "./CompareTimeline.svelte";
  import DeleteDialog from "./DeleteDialog.svelte";
  import Icon from "./Icon.svelte";
  import IntroOutroToggleBar from "./IntroOutroToggleBar.svelte";
  import ModalDialog from "./ModalDialog.svelte";
  import OverlapTimeline from "./OverlapTimeline.svelte";
  import Thumbnail from "./Thumbnail.svelte";
  import TrustBadge from "./TrustBadge.svelte";
  import { membersByQuality, resolveAllModeBestIds } from "#lib/model/best-copy.ts";
  import {
    fileName,
    formatBitrate,
    formatBytes,
    formatDuration,
    formatNumber,
    formatResolution,
    parentDir,
    shortParentDir,
    splitFileName,
  } from "#lib/model/format.ts";
  import {
    assessClusterDeletion,
    assessDeletion,
    defaultClusterSelection,
    defaultSelection,
    deleteModeActionLabel,
    type DeleteMode,
  } from "#lib/model/safe-delete.ts";
  import { rejectMessage } from "#lib/model/delete-messages.ts";
  import { memberTrustLevels } from "#lib/model/cluster.ts";
  import { computeSpecDiff, describeRelation, differingSpecs, keepReason } from "#lib/model/relation.ts";
  import { partitionByIntroOutro } from "#lib/model/timeline.ts";
  import { introOutroVisibilityStore } from "#lib/stores/introOutroVisibilityStore.svelte.ts";
  import { normalizeError } from "#lib/errors/normalizeError.ts";
  import { untrack, onMount } from "svelte";
  import { revealInFolder } from "#lib/ipc/rpc.ts";
  import { createCopyFeedback } from "#lib/model/copyFeedback.svelte.ts";
  import { BEST_COPY_MODE_OPTIONS, type Settings } from "#lib/data/settings.ts";
  import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
  import { t } from "#lib/i18n/index.ts";
  import { warnCode } from "#lib/errors/logCode.ts";
  import { delayedFlag } from "#lib/model/delayed-flag.svelte.ts";
  import type { DeleteOutcome } from "#lib/data/datasource.ts";
  import type {
    ClipOverlap,
    ComparisonFramePair,
    ContentCluster,
  CrossGroupConflict,
    DuplicateGroup,
    ReviewDecision,
  } from "#lib/model/types.ts";

  let {
    group,
    cluster = null,
    overlaps = [],
    conflicts = [],
    onclose,
    onexecute,
    ondecide,
    onnavigategroup,
    onprevgroup,
    onnextgroup,
    hasPrevGroup = false,
    hasNextGroup = false,
    bulkSelectionCount = 0,
    singlePane = undefined,
    resolveThumbnailUrl,
    fetchThumbnail,
    fetchComparisonEvidence,
  }: {
    group: DuplicateGroup;
    cluster?: ContentCluster | null;
    overlaps?: ClipOverlap[];
    conflicts?: CrossGroupConflict[];
    onclose: () => void;
    onexecute: (
      fileIds: number[],
      mode: DeleteMode,
    ) => Promise<DeleteOutcome>;
    /** 묶음 전체에 리뷰 판단을 저장한다. null은 판단을 지워 미검토로 되돌린다. */
    ondecide?: (decision: ReviewDecision | null) => Promise<void>;
    onnavigategroup?: (groupId: number) => void;
    onprevgroup?: () => void;
    onnextgroup?: () => void;
    hasPrevGroup?: boolean;
    hasNextGroup?: boolean;
    bulkSelectionCount?: number;
    singlePane?: boolean;
    resolveThumbnailUrl?: (fileId: number, revision?: string, timestampMs?: number) => string | null;
    fetchThumbnail?: (fileId: number, signal?: AbortSignal, revision?: string, timestampMs?: number) => Promise<string | null>;
    fetchComparisonEvidence?: (leftId: number, rightId: number, signal?: AbortSignal) => Promise<ComparisonFramePair | null>;
  } = $props();

  // `key` is the review page shortcut for the same decision (routes/(app)/+page.svelte handleKeydown).
  const DECISIONS: Array<{ value: ReviewDecision; key: string; label: () => string; title: () => string }> = [
    { value: "keep_both", key: "1", label: () => t("compare.decide_keep_both"), title: () => t("compare.decide_keep_both_title") },
    { value: "not_duplicate", key: "2", label: () => t("compare.decide_not_duplicate"), title: () => t("compare.decide_not_duplicate_title") },
    { value: "hold", key: "3", label: () => t("compare.decide_hold"), title: () => t("compare.decide_hold_title") },
  ];
  let deciding = $state(false);

  async function decide(decision: ReviewDecision | null): Promise<void> {
    if (!ondecide || deciding) return;
    deciding = true;
    try {
      await ondecide(decision);
    } finally {
      deciding = false;
    }
  }


  function initialSelection(bestMode = settingsStore.current.bestCopyMode): Set<number> {
    return cluster
      ? defaultClusterSelection(cluster, bestMode)
      : defaultSelection(group, bestMode);
  }

  const MEMBER_PAGE_SIZE = 60;

  const introOutroPartition = $derived(partitionByIntroOutro(overlaps));
  const effectiveOverlaps = $derived(
    introOutroVisibilityStore.shown ? overlaps : introOutroPartition.shown,
  );

  const onlyHidden = $derived(overlaps.length > 0 && effectiveOverlaps.length === 0);
  const overlapSource = $derived.by(() => {
    if (group.trust !== "POSSIBLE" || onlyHidden) return null;
    if (!effectiveOverlaps.length) return group.members[0] ?? null;
    const canonical = group.members.find(
      (m) => m.fileId === effectiveOverlaps[0].sourceFileId,
    );
    if (canonical) return canonical;
    for (const o of effectiveOverlaps) {
      const survivor = group.members.find(
        (m) => m.fileId === o.sourceFileId || m.fileId === o.clipFileId,
      );
      if (survivor) return survivor;
    }
    return null;
  });

  let selectedMemberId = $state<number | null>(untrack(() => overlapSource?.fileId ?? null));

  let perspectiveSourceId = untrack(() => overlapSource?.fileId ?? null);
  $effect.pre(() => {
    const sourceId = overlapSource?.fileId ?? null;
    if (sourceId !== perspectiveSourceId) {
      perspectiveSourceId = sourceId;
      selectedMemberId = sourceId;
    } else if (selectedMemberId === null && sourceId !== null) {
      selectedMemberId = sourceId;
    }
  });

  const perspective = $derived.by(() => {
    const id = selectedMemberId;
    if (id === null) return null;
    const member = group.members.find((m) => m.fileId === id) ?? null;
    if (!member) return null;

    if (!overlapSource) return null;

    const remapped: ClipOverlap[] = [];
    for (const o of effectiveOverlaps) {
      if (o.sourceFileId === id) {
        remapped.push(o);
      } else if (o.clipFileId === id) {
        remapped.push({
          ...o,
          clipFileId: o.sourceFileId,
          startMs: o.clipStartMs,
          endMs: o.clipEndMs,
        });
      }
    }
    if (remapped.length === 0 && effectiveOverlaps.length > 0) return null;
    return {
      durationMs: member.durationMs,
      label: fileName(member.path),
      overlaps: remapped,
    };
  });

  const memberById = $derived.by(() => {
    const map = new Map<number, DuplicateGroup["members"][number]>();
    for (let i = 0; i < group.members.length; i += 1) {
      const m = group.members[i];
      map.set(m.fileId, m);
    }
    return map;
  });

  // Lazily format filenames only for the clips actually rendered by OverlapTimeline.
  const memberLabels = $derived.by(() => {
    const byId = memberById;
    const cache = new Map<number, string>();
    return {
      get(fileId: number): string | undefined {
        const hit = cache.get(fileId);
        if (hit !== undefined) return hit;
        const m = byId.get(fileId);
        if (!m) return undefined;
        const label = fileName(m.path);
        cache.set(fileId, label);
        return label;
      },
    } as ReadonlyMap<number, string>;
  });

  let previewMode = $state<Settings["bestCopyMode"] | null>(null);
  let manualSelectionDirty = $state(false);
  let manualSelectionKeptNotice = $state(false);
  let lightboxOpen = $state(false);
  let lightboxView = $state<"side-by-side" | "single">("side-by-side");
  let lightboxSide = $state<"left" | "right">("left");

  let selected = $state(untrack(() => initialSelection()));
  let diffOnly = $state(false);
  let mode = $state<DeleteMode>("trash");
  let dialogOpen = $state(false);
  // A background refresh can change the files behind an already open confirmation.
  // Compare values so an identical poll does not dismiss the dialog.
  let confirmedTargets: string | null = null;
  $effect.pre(() => {
    if (!dialogOpen) {
      confirmedTargets = null;
      return;
    }
    const targets = JSON.stringify([
      group.groupId,
      group.members.map((m) => [m.fileId, m.path, m.sizeBytes, selected.has(m.fileId)]),
    ]);
    if (confirmedTargets !== null && targets !== confirmedTargets) {
      dialogOpen = false;
      return;
    }
    confirmedTargets = targets;
  });
  let busy = $state(false);
  let revealError = $state<string | null>(null);
  let revealRequest = 0;
  let deleteError = $state<string | null>(null);
  let memberOffset = $state(0);
  let compareScrollEl = $state<HTMLDivElement | null>(null);
  const pathCopy = createCopyFeedback();

  let lastPagedSelection: {
    groupId: number;
    memberId: number | null;
    targetOffset: number;
  } | null = null;

  function pageOffsetForMember(
    fileId: number | null,
    list: readonly DuplicateGroup["members"][number][],
  ): number {
    if (fileId === null) return 0;
    const idx = list.findIndex((m) => m.fileId === fileId);
    if (idx < 0) return 0;
    return Math.floor(idx / MEMBER_PAGE_SIZE) * MEMBER_PAGE_SIZE;
  }

  let openGroupId = untrack(() => group.groupId);
  // $effect.pre로 둔다 — DOM이 갱신되기 전에(따라서 assessment가 화면에
  // 그려지기 전에) selected를 먼저 정리해야, 부분 삭제 직후 stale한
  // selected 기준으로 계산된 UNKNOWN_MEMBER 경고가 한 프레임 잠깐
  // 비쳤다가 사라지는 깜빡임 없이 곧바로 정상 상태로 렌더링된다.
  $effect.pre(() => {
    if (group.groupId !== openGroupId) {
      openGroupId = group.groupId;
      previewMode = null;
      manualSelectionDirty = false;
      manualSelectionKeptNotice = false;
      lightboxOpen = false;
      selected = initialSelection();
      mode = "trash";
      revealRequest++;
      revealError = null;
      deleteError = null;
      const sourceId = overlapSource?.fileId ?? null;
      perspectiveSourceId = sourceId;
      selectedMemberId = sourceId;
      const targetOffset = pageOffsetForMember(sourceId, untrack(() => ordered));
      memberOffset = targetOffset;
      lastPagedSelection = { groupId: group.groupId, memberId: sourceId, targetOffset };
      if (compareScrollEl) {
        compareScrollEl.scrollTop = 0;
      }
    }
  });

  // 부분 삭제(그룹에 속한 파일 일부만 삭제) 후에도 groupId는 그대로라 위
  // 이펙트가 트리거되지 않는다 — selected가 이미 삭제된 fileId를 계속 들고
  // 있으면 assessDeletion/assessClusterDeletion이 UNKNOWN_MEMBER로 판정해
  // 삭제가 영구 차단된다. group.members가 바뀔 때마다 더 이상 존재하지 않는
  // 선택을 걸러낸다.
  $effect.pre(() => {
    if (selected.size === 0) return;
    const byId = memberById;
    const stale: number[] = [];
    for (const id of selected) {
      if (!byId.has(id)) stale.push(id);
    }
    if (stale.length > 0) {
      const next = new Set(selected);
      for (const id of stale) next.delete(id);
      selected = next;
    }
  });

  let isNarrowViewport = $state(false);
  const isSinglePane = $derived(singlePane ?? isNarrowViewport);

  onMount(() => {
    let mounted = true;
    const mql = typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(max-width: 860px)")
      : null;
    const syncNarrow = (): void => {
      if (mql) isNarrowViewport = mql.matches;
    };
    syncNarrow();
    mql?.addEventListener?.("change", syncNarrow);
    if (!settingsStore.loaded) {
      void settingsStore
        .load()
        .catch((err) => {
          if (mounted) warnCode("compare settings load failed", err);
        });
    }
    return () => {
      mounted = false;
      mql?.removeEventListener?.("change", syncNarrow);
    };
  });

  const defaultMode = $derived(settingsStore.current.bestCopyMode ?? "archival");
  const defaultModeLabel = $derived.by(() => {
    const opt = BEST_COPY_MODE_OPTIONS.find((o) => o.value === defaultMode);
    return opt ? t(opt.labelKey) : defaultMode;
  });
  const activeMode = $derived(previewMode ?? defaultMode);
  const modeBestIds = $derived(resolveAllModeBestIds(group, defaultMode));
  const bestId = $derived(modeBestIds[activeMode]);
  const ordered = $derived(membersByQuality(group, activeMode, defaultMode));

  $effect.pre(() => {
    const gid = group.groupId;
    const memberId = selectedMemberId;
    const targetOffset = memberId === null ? 0 : pageOffsetForMember(memberId, ordered);
    if (
      lastPagedSelection !== null &&
      lastPagedSelection.groupId === gid &&
      lastPagedSelection.memberId === memberId &&
      lastPagedSelection.targetOffset === targetOffset
    ) {
      return;
    }
    lastPagedSelection = { groupId: gid, memberId, targetOffset };
    if (targetOffset !== untrack(() => memberOffset)) {
      memberOffset = targetOffset;
    }
  });

  $effect.pre(() => {
    const count = ordered.length;
    if (count === 0) {
      memberOffset = 0;
    } else if (memberOffset >= count) {
      memberOffset = Math.floor((count - 1) / MEMBER_PAGE_SIZE) * MEMBER_PAGE_SIZE;
    }
  });

  const pagedMembers = $derived(
    ordered.length <= MEMBER_PAGE_SIZE
      ? ordered
      : ordered.slice(memberOffset, memberOffset + MEMBER_PAGE_SIZE),
  );

  const clusterGroupByFileId = $derived.by(() => {
    const map = new Map<number, number>();
    if (!cluster) return map;
    for (let i = 0; i < cluster.members.length; i += 1) {
      const cm = cluster.members[i];
      if (!map.has(cm.fileId)) map.set(cm.fileId, cm.groupId);
    }
    return map;
  });

  const extraSimilarByFileId = $derived.by(() => {
    const map = new Map<number, number>();
    if (!cluster) return map;
    for (let i = 0; i < cluster.members.length; i += 1) {
      const cm = cluster.members[i];
      const count = cm.extraSimilarCount ?? 0;
      if (count > 0) map.set(cm.fileId, count);
    }
    return map;
  });

  function getAltBadges(fileId: number): string[] {
    const badges: string[] = [];
    if (fileId === bestId) return badges;

    if (activeMode !== "space_saving" && fileId === modeBestIds.space_saving) {
      badges.push(t("compare.badge_optimal"));
    }
    if (activeMode !== "max_quality" && fileId === modeBestIds.max_quality) {
      badges.push(t("compare.badge_quality"));
    }
    if (activeMode !== "min_size" && fileId === modeBestIds.min_size) {
      badges.push(t("compare.badge_min_size"));
    }
    if (activeMode !== "archival" && fileId === modeBestIds.archival) {
      badges.push(t("compare.badge_archival"));
    }
    if (activeMode !== "compatible" && fileId === modeBestIds.compatible) {
      badges.push(t("compare.badge_compatible"));
    }
    if (activeMode !== "max_resolution" && fileId === modeBestIds.max_resolution) {
      badges.push(t("compare.badge_resolution"));
    }
    return badges;
  }
  const relation = $derived(
    group.trust === "POSSIBLE" && onlyHidden
      ? { headline: t("relation.partial_intro_outro_headline"), detail: t("relation.hidden_intro_outro_detail") }
      : describeRelation(group, effectiveOverlaps, cluster ? memberTrustLevels(cluster) : [group.trust]),
  );
  const diffs = $derived(differingSpecs(group.members, parentDir));
  const SPEC_ROW_KEYS = ["resolution", "duration", "size", "bitrate", "codec"] as const;
  const canFilterDiffOnly = $derived(
    SPEC_ROW_KEYS.some((k) => diffs.has(k)) && SPEC_ROW_KEYS.some((k) => !diffs.has(k)),
  );
  const hideSameSpecs = $derived(diffOnly && canFilterDiffOnly);
  const bestMember = $derived(group.members.find((m) => m.fileId === bestId));
  const evidenceLeftMember = $derived(bestMember ?? overlapSource ?? ordered[0]);
  const comparisonMember = $derived(
    group.members.find((m) => m.fileId === selectedMemberId && m.fileId !== evidenceLeftMember?.fileId)
      ?? ordered.find((m) => m.fileId !== evidenceLeftMember?.fileId),
  );
  let evidence = $state<ComparisonFramePair | null>(null);
  let scrubLeftMs = $state<number | null>(null);
  let scrubRightMs = $state<number | null>(null);
  let scrubLeftRev = $state<string | undefined>(undefined);
  let scrubRightRev = $state<string | undefined>(undefined);
  let activeDifferingIndex = $state<number | null>(null);
  const selectedGrade = $derived(group.learnedGrades?.find(pair =>
    (pair.fileA === evidenceLeftMember?.fileId && pair.fileB === comparisonMember?.fileId) ||
    (pair.fileB === evidenceLeftMember?.fileId && pair.fileA === comparisonMember?.fileId))?.grade);
  let evidencePending = $state(false);
  let evidenceError = $state(false);
  let evidenceImageFailed = $state(false);
  let evidenceRetry = $state(0);
  const exactGroup = $derived(group.trust === "EXACT" && (!cluster || cluster.members.every((member) => member.trust === "EXACT" && member.groupId === cluster.members[0]?.groupId)));
  const hasOverlapPerspective = $derived(perspective !== null);
  const canSwitchSceneTarget = $derived(!exactGroup && !hasOverlapPerspective && group.members.length > 2);
  const isPossibleOnly = $derived(group.trust === "POSSIBLE" && (!cluster || cluster.members.every((member) => member.trust === "POSSIBLE")));
  const memberPaths = $derived(group.members.map((m) => m.path));
  const evidenceLoading = delayedFlag(() => evidencePending);

  const displayLeftSide = $derived(
    evidence
      ? {
          fileId: evidence.left.fileId,
          timestampMs: scrubLeftMs ?? evidence.left.timestampMs,
          thumbnailRevision: scrubLeftRev ?? evidence.left.thumbnailRevision,
        }
      : undefined,
  );
  const displayRightSide = $derived(
    evidence
      ? {
          fileId: evidence.right.fileId,
          timestampMs: scrubRightMs ?? evidence.right.timestampMs,
          thumbnailRevision: scrubRightRev ?? evidence.right.thumbnailRevision,
        }
      : undefined,
  );

  function handleTimelineJump(leftMs: number, rightMs: number, _segmentIndex: number | null): void {
    activeDifferingIndex = null;
    scrubLeftMs = leftMs;
    scrubRightMs = rightMs;
    scrubLeftRev = evidence && leftMs === evidence.left.timestampMs ? evidence.left.thumbnailRevision : "";
    scrubRightRev = evidence && rightMs === evidence.right.timestampMs ? evidence.right.thumbnailRevision : "";
  }

  function handleSelectDifferingScene(index: number): void {
    const sample = evidence?.differingScenes[index];
    if (!sample) return;
    activeDifferingIndex = index;
    scrubLeftMs = sample.leftTimestampMs;
    scrubRightMs = sample.rightTimestampMs;
    scrubLeftRev = sample.leftThumbnailRevision;
    scrubRightRev = sample.rightThumbnailRevision;
  }

  $effect(() => {
    const left = evidenceLeftMember;
    const right = comparisonMember;
    // A revision change invalidates an in-flight response even when file IDs stay the same.
    const identity = `${group.groupId}:${left?.thumbnailRevision}:${right?.thumbnailRevision}:${evidenceRetry}`;
    evidence = null;
    scrubLeftMs = null;
    scrubRightMs = null;
    scrubLeftRev = undefined;
    scrubRightRev = undefined;
    activeDifferingIndex = null;
    evidenceError = false;
    evidenceImageFailed = false;
    evidencePending = false;
    if (!left || !right || !fetchComparisonEvidence || exactGroup) return;
    const controller = new AbortController();
    evidencePending = true;
    fetchComparisonEvidence(left.fileId, right.fileId, controller.signal)
      .then((pair) => {
        if (controller.signal.aborted) return;
        if (pair && (pair.left.fileId !== left.fileId || pair.right.fileId !== right.fileId)) {
          throw new Error("comparison response does not match the requested pair");
        }
        evidence = pair;
        if (pair) {
          if (pair.summary.staticBackgroundCaution && pair.differingScenes.length > 0) {
            const firstDiff = pair.differingScenes[0];
            scrubLeftMs = firstDiff.leftTimestampMs;
            scrubRightMs = firstDiff.rightTimestampMs;
            scrubLeftRev = firstDiff.leftThumbnailRevision;
            scrubRightRev = firstDiff.rightThumbnailRevision;
            activeDifferingIndex = 0;
          } else {
            scrubLeftMs = pair.left.timestampMs;
            scrubRightMs = pair.right.timestampMs;
            scrubLeftRev = pair.left.thumbnailRevision;
            scrubRightRev = pair.right.thumbnailRevision;
            activeDifferingIndex = null;
          }
        }
      })
      .catch(() => { if (!controller.signal.aborted) evidenceError = true; })
      .finally(() => { if (!controller.signal.aborted) evidencePending = false; });
    return () => controller.abort(identity);
  });

  function sceneTime(timestampMs: number): string {
    return formatDuration(timestampMs, "milliseconds");
  }
  const keep = $derived.by(() => {
    const best = bestMember;
    if (!best) return null;
    if (exactGroup) return t("compare.keep_exact");
    const reason = group.reasonByMode?.[activeMode] ?? null;
    if (!reason) return null;
    const opt = BEST_COPY_MODE_OPTIONS.find((o) => o.value === activeMode);
    const label = opt ? t(opt.labelKey) : activeMode;
    return t("compare.keep_reason_desc", { label, reason: keepReason(reason, activeMode, best) });
  });

  const conflictsByFileId = $derived(
    new Map((conflicts ?? []).map((c) => [c.fileId, c])),
  );

  const assessment = $derived(
    cluster
      ? assessClusterDeletion(cluster, selected, mode, conflicts, activeMode)
      : assessDeletion(group, selected, mode, conflicts, activeMode),
  );
  const blockingError = $derived(
    assessment.issues.find((i) => i.level === "error") ?? null,
  );
  const blockingHint = $derived(
    assessment.issues.find((i) => i.level === "hint") ?? null,
  );


  function handleModeChange(newMode: Settings["bestCopyMode"]): void {
    previewMode = newMode === defaultMode ? null : newMode;
    if (manualSelectionDirty) {
      manualSelectionKeptNotice = true;
    } else {
      selected = initialSelection(newMode);
      manualSelectionKeptNotice = false;
    }
  }

  function reapplyPolicySelection(): void {
    selected = initialSelection(activeMode);
    manualSelectionDirty = false;
    manualSelectionKeptNotice = false;
  }

  function openLightbox(side: "left" | "right"): void {
    if (evidencePending) return;
    lightboxSide = side;
    lightboxView = "side-by-side";
    lightboxOpen = true;
  }

  function flipLightboxSide(): void {
    if (lightboxView === "side-by-side") {
      lightboxView = "single";
      lightboxSide = lightboxSide === "left" ? "right" : "left";
    } else {
      lightboxSide = lightboxSide === "left" ? "right" : "left";
    }
  }

  function handleLightboxKeydown(event: KeyboardEvent): void {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    if (event.key === "ArrowLeft") {
      event.preventDefault();
      if (lightboxView === "single") {
        lightboxSide = lightboxSide === "left" ? "right" : "left";
      } else {
        lightboxView = "single";
        lightboxSide = "left";
      }
      return;
    }
    if (event.key === "ArrowRight") {
      event.preventDefault();
      if (lightboxView === "single") {
        lightboxSide = lightboxSide === "right" ? "left" : "right";
      } else {
        lightboxView = "single";
        lightboxSide = "right";
      }
      return;
    }
    if (event.key === " ") {
      const target = event.target as HTMLElement | null;
      if (target?.closest("button") && !target.closest('[data-testid="lightbox-flip"]')) {
        return;
      }
      event.preventDefault();
      flipLightboxSide();
    }
  }

  function selectMember(fileId: number): void {
    selectedMemberId = fileId;
  }

  function toggle(fileId: number): void {
    const next = new Set(selected);
    if (next.has(fileId)) {
      next.delete(fileId);
    } else {
      next.add(fileId);
    }
    selected = next;
    manualSelectionDirty = true;
    manualSelectionKeptNotice = false;
  }

  /** Keep only `keepFileId` by selecting every other copy and opening the standard confirmation dialog. */
  function keepOnlyMember(keepFileId: number): void {
    if (group.members.length <= 1) return;
    selected = new Set(
      group.members.filter((m) => m.fileId !== keepFileId).map((m) => m.fileId),
    );
    deleteError = null;
    dialogOpen = true;
  }

  async function reveal(path: string): Promise<void> {
    const request = ++revealRequest;
    revealError = null;
    try {
      await revealInFolder(path);
    } catch (err) {
      if (request === revealRequest) revealError = normalizeError(err).message;
    }
  }

  export function openDeleteDialog(): boolean {
    if (busy || !assessment.canProceed) return false;
    deleteError = null;
    dialogOpen = true;
    return true;
  }

  $effect(() => {
    if (!dialogOpen) {
      deleteError = null;
    }
  });

  async function confirmDelete(): Promise<void> {
    if (busy || !dialogOpen || !assessment.canProceed) return;
    deleteError = null;
    busy = true;
    try {
      const outcome = await onexecute([...selected], mode);
      if (outcome.ok) {
        dialogOpen = false;
      } else if (outcome.rejectCode !== null) {
        deleteError = normalizeError(outcome.detail || t("compare.delete_error_fallback")).message;
      } else {
        // Unexpected failure without rejectCode is already toasted by the caller; close modal.
        dialogOpen = false;
      }
    } finally {
      busy = false;
    }
  }
</script>

<section class="compare" class:compare--single-pane={isSinglePane}>
  <header class="compare__head">
    <div class="compare__heading">
      <TrustBadge trust={group.trust} collapseAt={428} />
      {#if selectedGrade}
        {@const gradeLabel = selectedGrade === "NEEDS_REVIEW" ? t("relation.grade_review") : t("relation.grade_confirmed")}
        <span class="badge badge--learned" title={gradeLabel}>{gradeLabel}</span>
      {/if}
      {#if group.origin === "learned"}
        <span class="badge badge--learned" data-testid="evidence-learned-badge" title={t("relation.found_by_precise_scan")}
          >{t("relation.found_by_precise_scan")}</span
        >
      {/if}
      <h2 class="compare__title">{t("compare.group_heading", { groupId: group.groupId })}</h2>
      <span class="compare__count">{t("compare.copies_count", { count: group.members.length })}</span>
    </div>
      <div class="compare__head-actions">
        {#if canFilterDiffOnly}
          <button
            class="btn btn--outline compare__diff-toggle"
            class:compare__diff-toggle--active={diffOnly}
            type="button"
            aria-pressed={diffOnly}
            data-testid="compare-diff-toggle"
            onclick={() => (diffOnly = !diffOnly)}
          >{t("compare.diff_only")}</button>
        {/if}
        {#if onprevgroup || onnextgroup}
        <div class="compare__step-nav">
          <button
            class="btn btn--ghost compare__step-btn"
            type="button"
            disabled={!hasPrevGroup}
            aria-label={t("compare.prev_group")}
            title={t("compare.prev_group") + " (K / ↑)"}
            aria-keyshortcuts="K ArrowUp"
            onclick={() => onprevgroup?.()}
          ><Icon name="chevron-left" /></button>
          <button
            class="btn btn--ghost compare__step-btn"
            type="button"
            disabled={!hasNextGroup}
            aria-label={t("compare.next_group")}
            title={t("compare.next_group") + " (J / ↓)"}
            aria-keyshortcuts="J ArrowDown"
            onclick={() => onnextgroup?.()}
          ><Icon name="chevron-right" /></button>
        </div>
      {/if}
      <button class="btn btn--ghost compare__close" type="button" onclick={onclose}>
        {isSinglePane ? t("compare.back_to_list") : t("compare.close_btn")}
      </button>
    </div>
  </header>

  <div class="compare__scroll" bind:this={compareScrollEl}>
  <div class="relation" data-testid="relation-summary">
    <div class="relation__header">
      <div class="relation__info">
        <p class="relation__headline">{relation.headline}</p>
        <p class="relation__detail">{relation.detail}</p>
      </div>
      <div class="relation__mode">
        <label class="relation__mode-label" for="compare-best-mode">{t("compare.policy_preview_label")}</label>
        <select
          id="compare-best-mode"
          class="input relation__mode-select"
          value={activeMode}
          onchange={(e) => handleModeChange(e.currentTarget.value as Settings["bestCopyMode"])}
        >
          {#each BEST_COPY_MODE_OPTIONS as opt (opt.value)}
            <option value={opt.value}>{t(opt.labelKey)}</option>
          {/each}
        </select>
        {#if previewMode !== null}
          <p class="relation__mode-note" role="status" data-testid="best-mode-preview-hint">
            {t("compare.policy_preview_hint", { defaultLabel: defaultModeLabel })}
          </p>
        {/if}
        {#if manualSelectionKeptNotice}
          <div class="relation__mode-manual" role="status" data-testid="policy-manual-notice">
            <span>{t("compare.policy_manual_kept")}</span>
            <button
              type="button"
              class="chip-btn"
              data-testid="policy-reapply-selection"
              onclick={reapplyPolicySelection}
            >
              {t("compare.policy_reapply_btn")}
            </button>
          </div>
        {/if}
      </div>
    </div>
    {#if ondecide}
      <div class="decide" role="group" aria-label={t("compare.decide_aria")} data-testid="review-decision">
        {#each DECISIONS as d (d.value)}
          <button
            class="btn btn--outline"
            type="button"
            title={d.title()}
            aria-keyshortcuts={bulkSelectionCount > 0 ? undefined : d.key}
            disabled={deciding}
            onclick={() => decide(d.value)}
          >
            {d.value === "keep_both" && group.members.length === 2 ? t("compare.decide_keep_both_two") : d.label()}
            {#if bulkSelectionCount === 0}
              <kbd class="decide__key" aria-hidden="true">{d.key}</kbd>
            {/if}
          </button>
        {/each}
        {#if cluster?.reviewStatus && cluster.reviewStatus !== "UNREVIEWED"}
          <button class="btn btn--ghost" type="button" disabled={deciding} onclick={() => decide(null)}>
            {t("compare.decide_reset_unreviewed")}
          </button>
        {/if}
      </div>
      {#if bulkSelectionCount > 0}
        <p class="compare__shortcut-scope" data-testid="compare-shortcut-scope">
          {t("compare.shortcut_scope_bulk", { count: formatNumber(bulkSelectionCount) })}
        </p>
      {/if}
    {/if}
  </div>

  <IntroOutroToggleBar hiddenCount={introOutroPartition.hidden.length} />

  {#if perspective}
    <OverlapTimeline
      sourceDurationMs={perspective.durationMs}
      overlaps={perspective.overlaps}
      sourceLabel={perspective.label}
      headingLabel={overlaps.length ? t("compare.timeline_partial_overlap") : t("compare.timeline_unknown")}
      notice={overlaps.length ? undefined : t("compare.timeline_no_data")}
      clipLabels={memberLabels}
      onselectclip={(id) => selectMember(id)}
      selectedClipId={selectedMemberId}
    />
  {/if}

  {#if evidenceLeftMember && comparisonMember}
    <section class="evidence" aria-label={t("compare.evidence_heading")} data-testid="comparison-evidence" aria-busy={evidencePending}>
      {#if exactGroup}
        <p>{t("compare.evidence_exact")}</p>
      {:else}
      <div class="evidence__status" aria-live="polite">
        <span>
        {#if evidenceLoading.current}
          {t("compare.evidence_loading")}
        {:else if !evidencePending}
          <span class:evidence__error={evidenceError}>{evidence ? t("compare.evidence_heading") : evidenceError ? t("compare.evidence_error") : t("compare.evidence_none")}</span>
        {/if}
        </span>
        {#if evidenceError || evidenceImageFailed || (!evidencePending && !evidence)}
          <button class="btn btn--ghost evidence__retry" type="button" disabled={evidencePending} aria-busy={evidencePending}
            onclick={() => evidenceRetry += 1}>{t("app_shell.retry")}</button>
        {/if}
      </div>
      {#if evidence?.alignment}
        <p class="evidence__alignment">{t("compare.alignment_scenes", { matched: evidence.alignment.matchedScenes, total: evidence.alignment.clipScenes })}</p>
      {/if}
      {#if evidence}
        <CompareTimeline
          leftLabel={fileName(evidenceLeftMember.path)}
          rightLabel={fileName(comparisonMember.path)}
          leftDurationMs={evidenceLeftMember.durationMs}
          rightDurationMs={comparisonMember.durationMs}
          segments={evidence.segments}
          summary={evidence.summary}
          differingScenes={evidence.differingScenes}
          keepReasonText={keep}
          activeLeftMs={displayLeftSide?.timestampMs ?? evidence.left.timestampMs}
          activeRightMs={displayRightSide?.timestampMs ?? evidence.right.timestampMs}
          {activeDifferingIndex}
          onjump={handleTimelineJump}
          onselectdiffering={handleSelectDifferingScene}
        />
      {/if}
      {#if activeDifferingIndex !== null}
        <p class="evidence__diff-active" data-testid="differing-scene-active">
          {t("compare.differing_scene_active_badge", { index: activeDifferingIndex + 1 })}
        </p>
      {/if}
      <div class="evidence__frames">
        {#each [{ member: evidenceLeftMember, side: displayLeftSide, name: "left" as const }, { member: comparisonMember, side: displayRightSide, name: "right" as const }] as item (item.name)}
          <figure data-testid={`comparison-frame-${item.name}`}>
            {#if evidencePending}
              <div class="evidence__placeholder" aria-hidden="true"></div>
            {:else}
            <button
              type="button"
              class="evidence__frame-btn"
              data-testid={`evidence-zoom-${item.name}`}
              title={t("compare.evidence_zoom_title")}
              aria-label={t("compare.evidence_zoom_aria", { name: fileName(item.member.path) })}
              onclick={() => openLightbox(item.name)}
            >
              {#key `${evidenceRetry}:${item.member.fileId}:${item.side ? item.side.thumbnailRevision : item.member.thumbnailRevision}:${item.side?.timestampMs ?? "representative"}`}
              <Thumbnail src={item.side ? null : item.member.thumbnailUrl} fileId={item.member.fileId}
                revision={item.side ? item.side.thumbnailRevision : item.member.thumbnailRevision}
                timestampMs={item.side?.timestampMs} {resolveThumbnailUrl} {fetchThumbnail}
                failureText={item.side ? t("compare.evidence_image_error") : undefined}
                onfail={() => (evidenceImageFailed = true)}
                alt={t("compare.thumb_alt", { fileId: item.member.fileId })} />
              {/key}
            </button>
            {/if}
            <figcaption>
              <span class="evidence__filename" translate="no" title={item.member.path}>{fileName(item.member.path)}</span>
              {#if item.side}<span class="evidence__time">{sceneTime(item.side.timestampMs)}{#if evidence?.alignment && activeDifferingIndex === null && item.side.timestampMs === (item.name === "left" ? evidence.left.timestampMs : evidence.right.timestampMs)}–{sceneTime(item.name === "left" ? evidence.alignment.leftEndMs : evidence.alignment.rightEndMs)}{/if}</span>
              {:else if !evidencePending}<span>{t("compare.representative_image")}</span>{/if}
            </figcaption>
          </figure>
        {/each}
      </div>
      {/if}
    </section>
  {/if}

  {#if ordered.length > MEMBER_PAGE_SIZE}
    <div class="compare__pager" data-testid="compare-member-pager">
      <button
        class="btn btn--outline"
        type="button"
        disabled={memberOffset === 0}
        onclick={() => (memberOffset = Math.max(0, memberOffset - MEMBER_PAGE_SIZE))}
      >{t("compare.members_previous")}</button>
      <span class="compare__page-range" aria-live="polite">{t("compare.members_page_range", {
        first: memberOffset + 1,
        last: memberOffset + pagedMembers.length,
        total: ordered.length,
      })}</span>
      <button
        class="btn btn--outline"
        type="button"
        disabled={memberOffset + pagedMembers.length >= ordered.length}
        onclick={() => (memberOffset += MEMBER_PAGE_SIZE)}
      >{t("compare.members_next")}</button>
    </div>
  {/if}

  <div class="compare__grid">
    {#each pagedMembers as member (member.fileId)}
      {@const isBest = !isPossibleOnly && member.fileId === bestId}
      {@const altBadges = isPossibleOnly ? [] : getAltBadges(member.fileId)}
      {@const isFocused = hasOverlapPerspective && member.fileId === selectedMemberId}
      {@const isComparingRight = !exactGroup && comparisonMember?.fileId === member.fileId}
      {@const canFocusOverlap = hasOverlapPerspective}
      {@const canSwitchCompare = canSwitchSceneTarget && member.fileId !== evidenceLeftMember?.fileId}
      {@const isInteractiveMedia = canFocusOverlap || canSwitchCompare}
      {@const fileConflict = conflictsByFileId.get(member.fileId)}
      {@const ownGroupId = cluster ? (clusterGroupByFileId.get(member.fileId) ?? group.groupId) : group.groupId}
      {@const extraSimilarCount = extraSimilarByFileId.get(member.fileId) ?? 0}
      {@const otherBestRole = fileConflict?.memberships.find((m) => m.isBest && m.groupId !== ownGroupId)}
      {@const specDiff = isPossibleOnly ? null : computeSpecDiff(bestMember, member)}
      {@const memberNameParts = splitFileName(fileName(member.path))}
      <article
        class="member"
        class:member--best={isBest}
        class:member--focused={isFocused}
      >
        {#if isInteractiveMedia}
        <button
          type="button"
          class="member__focus"
          aria-pressed={canFocusOverlap ? isFocused : isComparingRight}
          title={canFocusOverlap ? t("compare.focus_title") : t("compare.compare_scene_title")}
          onclick={() => selectMember(member.fileId)}
        >
          <span class="sr-only">
            {canFocusOverlap
              ? t("compare.focus_aria", { name: fileName(member.path) })
              : t("compare.compare_scene_aria", { name: fileName(member.path) })}
          </span>
          <span class="member__thumb">
            <Thumbnail
              src={member.thumbnailUrl}
              fileId={member.fileId}
              revision={member.thumbnailRevision}
              {resolveThumbnailUrl}
              {fetchThumbnail}
              alt={t("compare.thumb_alt", { fileId: member.fileId })}
            />
            {#if isBest}
              <span class="member__bestflag">{t("compare.best_badge")}</span>
            {:else if altBadges.length > 0}
              <span class="member__altbadges">
                {#each altBadges as badge (badge)}
                  <span class="member__altbestflag">{badge}</span>
                {/each}
              </span>
            {/if}
            {#if isComparingRight}
              <span class="member__comparing-flag" data-testid="member-comparing-badge">{t("compare.comparing_badge")}</span>
            {/if}
          </span>
        </button>
        {:else}
        <div class="member__media">
          <span class="member__thumb">
            <Thumbnail
              src={member.thumbnailUrl}
              fileId={member.fileId}
              revision={member.thumbnailRevision}
              {resolveThumbnailUrl}
              {fetchThumbnail}
              alt={t("compare.thumb_alt", { fileId: member.fileId })}
            />
            {#if isBest}
              <span class="member__bestflag">{t("compare.best_badge")}</span>
            {:else if altBadges.length > 0}
              <span class="member__altbadges">
                {#each altBadges as badge (badge)}
                  <span class="member__altbestflag">{badge}</span>
                {/each}
              </span>
            {/if}
            {#if isComparingRight}
              <span class="member__comparing-flag" data-testid="member-comparing-badge">{t("compare.comparing_badge")}</span>
            {/if}
          </span>
        </div>
        {/if}

        <p class="member__preview-label" data-testid="representative-thumbnail-label">{t("compare.representative_image")}</p>
        <h3 class="member__name filename-ellipsis" translate="no" title={member.path}><span class="filename-ellipsis__stem">{memberNameParts.stem}</span>{memberNameParts.ext}</h3>
        <p class="member__path" class:member__path--diff={diffs.has("folder")} translate="no" title={member.path}>
          {shortParentDir(member.path, memberPaths)}
        </p>
        {#if isBest && keep}
          <p class="member__reason" data-testid="keep-reason">
            {keep}
          </p>
        {/if}

        <dl class="member__specs">
          <div class:diff={diffs.has("resolution")} class:member__spec--hidden={hideSameSpecs && !diffs.has("resolution")}>
            <dt>{t("compare.spec_resolution")}</dt>
            <dd>
              {formatResolution(member.width, member.height)}
              {#if specDiff && !specDiff.isBest && specDiff.resolutionDiffText !== t("common.same")}
                <span class="spec-delta" data-testid="diff-resolution">({specDiff.resolutionDiffText})</span>
              {/if}
            </dd>
          </div>
          <div class:diff={diffs.has("duration")} class:member__spec--hidden={hideSameSpecs && !diffs.has("duration")}>
            <dt>{t("compare.spec_duration")}</dt>
            <dd>
              {formatDuration(member.durationMs)}
              {#if specDiff && !specDiff.isBest && specDiff.durationDiffText !== t("common.same")}
                <span class="spec-delta" data-testid="diff-duration">({specDiff.durationDiffText})</span>
              {/if}
            </dd>
          </div>
          <div class:diff={diffs.has("size")} class:member__spec--hidden={hideSameSpecs && !diffs.has("size")}>
            <dt>{t("compare.spec_size")}</dt>
            <dd>
              <span class="num-unit">{formatBytes(member.sizeBytes)}</span>
              {#if specDiff && !specDiff.isBest && specDiff.sizeDiffText !== t("common.same")}
                <span class="spec-delta" data-testid="diff-size">({specDiff.sizeDiffText})</span>
              {/if}
            </dd>
          </div>
          <div class:diff={diffs.has("bitrate")} class:member__spec--hidden={hideSameSpecs && !diffs.has("bitrate")}>
            <dt>{t("compare.spec_bitrate")}</dt>
            <dd>
              <span class="num-unit">{formatBitrate(member.bitrateBps)}</span>
              {#if specDiff && !specDiff.isBest && specDiff.bitrateDiffText !== t("common.same")}
                <span class="spec-delta" data-testid="diff-bitrate">({specDiff.bitrateDiffText})</span>
              {/if}
            </dd>
          </div>
          <div class:diff={diffs.has("codec")} class:member__spec--hidden={hideSameSpecs && !diffs.has("codec")}><dt>{t("compare.spec_codec")}</dt><dd>{member.codec} · {member.container}</dd></div>
        </dl>

        {#if extraSimilarCount > 0}
          <p class="member__extra-similar" data-testid="member-extra-similar">
            {t("compare.extra_similar_others", { count: formatNumber(extraSimilarCount) })}
          </p>
        {/if}

                {#if otherBestRole}
          <div class="member__conflict-warn" data-testid="cross-group-conflict-warn">
            <span class="member__conflict-text">{t("compare.conflict_notice", { groupId: otherBestRole.groupId })}</span>
            {#if onnavigategroup}
              <button
                type="button"
                class="btn btn--ghost"
                onclick={() => onnavigategroup(otherBestRole.groupId)}
              >
                {t("compare.conflict_goto")}
              </button>
            {/if}
          </div>
        {/if}

        <div class="member__actions">
          <label class="member__select">
            <input
              type="checkbox"
              checked={selected.has(member.fileId)}
              onchange={() => toggle(member.fileId)}
            />
            {t("compare.delete_select")}
          </label>
          <div class="member__btns">
            {#if group.members.length > 1}
              <button
                class="btn btn--outline member__keep-only"
                type="button"
                data-testid="keep-only-this"
                title={t("compare.keep_only_this_title")}
                onclick={() => keepOnlyMember(member.fileId)}
              >
                {t("compare.keep_only_this")}
              </button>
            {/if}
            <button
              class="btn btn--ghost"
              type="button"
              title={t("compare.copy_path_title")}
              aria-label={pathCopy.copiedId === member.fileId ? t("compare.path_copied_text") : t("compare.copy_path")}
              data-testid="copy-member-path"
              onclick={() => pathCopy.copy(member.fileId, member.path)}
            >
              <Icon name="copy" class="cmp__icon" />
              <span class="cmp__label"
                >{pathCopy.copiedId === member.fileId ? t("compare.path_copied_text") : t("compare.copy_path")}</span
              >
            </button>
            <button
              class="btn btn--ghost"
              type="button"
              title={t("compare.open_folder_title")}
              aria-label={t("compare.open_folder")}
              onclick={() => reveal(member.path)}
            >
              <Icon name="folder" class="cmp__icon" />
              <span class="cmp__label">{t("compare.open_folder")}</span>
            </button>
          </div>
        </div>
      </article>
    {/each}
  </div>
  </div>

  <footer class="compare__foot">
    {#if revealError}
      <p class="compare__notice" role="alert">{revealError}</p>
    {/if}
    <div class="compare__summary">
      {#if assessment.plan}
        <span>
          {t("compare.summary_selected", { count: assessment.plan.toDelete.length })}
          {#if mode === "permanent"}
            {t("compare.summary_permanent_reclaim", { size: formatBytes(assessment.plan.reclaimedBytes) })}
          {:else}
            {t("compare.summary_trash_reclaim", { size: formatBytes(assessment.plan.reclaimedBytes) })}
            <span class="compare__hint">{t("compare.trash_hint")}</span>
          {/if}
        </span>
      {:else if blockingError}
        <span class="compare__blocked" data-testid="compare-blocked-error">
          {blockingError.message}
        </span>
      {:else}
        <span class="compare__hint" data-testid="compare-selection-hint">
          {blockingHint?.message ?? rejectMessage("NONE_SELECTED")}
        </span>
      {/if}
      <button
        class="btn compare__delete-btn {mode === 'permanent' ? 'btn--danger' : 'btn--caution'}"
        type="button"
        data-testid="compare-delete-trigger"
        aria-keyshortcuts={bulkSelectionCount > 0 ? undefined : "Delete"}
        disabled={busy || !assessment.canProceed}
        title={mode === "permanent" ? t("compare.btn_permanent") : mode === "hard_link" || mode === "symbolic_link" ? t("compare.btn_link") : t("compare.btn_trash")}
        aria-label={deleteModeActionLabel(mode)}
        onclick={() => (dialogOpen = true)}
      >
        <Icon name="trash" class="cmp__icon" />
        <span class="cmp__label">{deleteModeActionLabel(mode)}</span>
      </button>
    </div>
  </footer>

  {#if evidenceLeftMember && comparisonMember && !exactGroup}
    {@const leftFrame = { member: evidenceLeftMember, side: displayLeftSide, name: "left" as const }}
    {@const rightFrame = { member: comparisonMember, side: displayRightSide, name: "right" as const }}
    {@const visibleLightboxFrames =
      lightboxView === "side-by-side"
        ? [leftFrame, rightFrame]
        : [lightboxSide === "left" ? leftFrame : rightFrame]}
    <ModalDialog
      bind:open={lightboxOpen}
      titleId="evidence-lightbox-title"
      class="evidence-lightbox"
      testId="evidence-lightbox"
      onkeydown={handleLightboxKeydown}
    >
      <div class="lightbox__head">
        <h2 id="evidence-lightbox-title" class="lightbox__title">{t("compare.evidence_heading")}</h2>
        <div class="lightbox__controls">
          <div class="lightbox__modes" role="group" aria-label={t("compare.evidence_heading")}>
            <button
              type="button"
              class="btn btn--outline lightbox__mode-btn"
              class:lightbox__mode-btn--active={lightboxView === "side-by-side"}
              aria-pressed={lightboxView === "side-by-side"}
              data-testid="lightbox-mode-side"
              onclick={() => (lightboxView = "side-by-side")}
            >
              {t("compare.lightbox_side_by_side")}
            </button>
            <button
              type="button"
              class="btn btn--outline lightbox__mode-btn"
              class:lightbox__mode-btn--active={lightboxView === "single"}
              aria-pressed={lightboxView === "single"}
              data-testid="lightbox-mode-single"
              onclick={() => (lightboxView = "single")}
            >
              {t("compare.lightbox_single")}
            </button>
          </div>
          <button
            type="button"
            class="btn btn--outline lightbox__flip-btn"
            data-initial-focus
            data-testid="lightbox-flip"
            onclick={flipLightboxSide}
          >
            <Icon name="chevron-left" />
            <span>{t("compare.lightbox_flip")}</span>
            <Icon name="chevron-right" />
          </button>
          <button
            type="button"
            class="btn btn--ghost"
            data-testid="lightbox-close"
            onclick={() => (lightboxOpen = false)}
          >
            {t("compare.close_btn")}
          </button>
        </div>
      </div>

      <div
        class="lightbox__stage"
        class:lightbox__stage--single={lightboxView === "single"}
        data-testid="lightbox-stage"
      >
        {#each visibleLightboxFrames as item (item.name)}
          <figure class="lightbox__figure" data-testid={`lightbox-frame-${item.name}`}>
            {#key `lb:${evidenceRetry}:${item.member.fileId}:${item.side ? item.side.thumbnailRevision : item.member.thumbnailRevision}:${item.side?.timestampMs ?? "representative"}`}
            <Thumbnail
              src={item.side ? null : item.member.thumbnailUrl}
              fileId={item.member.fileId}
              revision={item.side ? item.side.thumbnailRevision : item.member.thumbnailRevision}
              timestampMs={item.side?.timestampMs}
              {resolveThumbnailUrl}
              {fetchThumbnail}
              failureText={item.side ? t("compare.evidence_image_error") : undefined}
              alt={t("compare.thumb_alt", { fileId: item.member.fileId })}
            />
            {/key}
            <figcaption class="lightbox__caption">
              <span class="lightbox__badge">
                {item.name === "left" ? t("compare.lightbox_prev") : t("compare.lightbox_next")}
              </span>
              <span class="lightbox__filename" translate="no" title={item.member.path}>
                {fileName(item.member.path)}
              </span>
              {#if item.side}
                <span class="evidence__time">
                  {sceneTime(item.side.timestampMs)}{#if evidence?.alignment && activeDifferingIndex === null && item.side.timestampMs === (item.name === "left" ? evidence.left.timestampMs : evidence.right.timestampMs)}–{sceneTime(item.name === "left" ? evidence.alignment.leftEndMs : evidence.alignment.rightEndMs)}{/if}
                </span>
              {:else}
                <span>{t("compare.representative_image")}</span>
              {/if}
            </figcaption>
          </figure>
        {/each}
      </div>

      <p class="lightbox__hint">{t("compare.lightbox_hint")}</p>
    </ModalDialog>
  {/if}

  <DeleteDialog
    bind:open={dialogOpen}
    recommendation={keep && bestId != null ? { fileId: bestId, text: keep } : null}
    {assessment}
    bind:mode
    {busy}
    error={deleteError}
    onconfirm={confirmDelete}
    {onnavigategroup}
  />
</section>

<style>
  .evidence { padding: 10px 12px; background: var(--color-surface-card); border: 1px solid var(--color-hairline); border-radius: var(--radius-lg); min-width: 0; }
  .evidence__status { min-height: 24px; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--space-xs); color: var(--color-muted); font-size: var(--type-caption-size); }
  .evidence__retry { flex-shrink: 0; white-space: nowrap; }
  .evidence__placeholder { aspect-ratio: 16 / 9; border-radius: var(--radius-md); background: var(--color-canvas-elevated); }
  .evidence__error { color: var(--color-warning-text); }
  .evidence__alignment { margin: 4px 0 8px; color: var(--color-info-text); font-size: var(--type-caption-size); }
  .evidence__diff-active { margin: 0 0 6px; padding: 4px 8px; border-radius: var(--radius-sm); background: var(--color-warning-bg); border: 1px solid var(--color-warning-border); color: var(--color-warning-text); font-size: var(--type-caption-size); font-weight: var(--font-weight-strong); }
  .evidence__frames { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 180px), 1fr)); gap: 10px; }
  .evidence figure { margin: 0; min-width: 0; }
  .evidence__frame-btn {
    display: block;
    width: 100%;
    padding: 0;
    margin: 0;
    border: 1px solid transparent;
    border-radius: var(--radius-lg);
    background: none;
    cursor: zoom-in;
    transition: border-color 150ms ease-out;
  }
  .evidence__frame-btn:hover {
    border-color: var(--color-hairline-strong);
  }
  .evidence figure :global(.thumb) { max-height: 148px; }
  :global(dialog.evidence-lightbox) {
    width: min(1120px, calc(100% - var(--space-md) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
    max-height: calc(100dvh - var(--space-md) - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px));
    padding: clamp(var(--space-xs), 2.5vw, var(--space-sm));
    gap: var(--space-xs);
  }
  .lightbox__head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xxs) var(--space-xs);
  }
  .lightbox__title {
    margin: 0;
    font-size: var(--type-title-md-size);
    font-weight: var(--font-weight-strong);
  }
  .lightbox__controls {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xxs);
  }
  .lightbox__modes {
    display: inline-flex;
    gap: var(--space-xxxs);
  }
  .lightbox__mode-btn,
  .lightbox__flip-btn {
    min-height: 32px;
    padding: 4px 10px;
    font-size: var(--type-caption-size);
  }
  .lightbox__mode-btn--active {
    background: var(--color-canvas-elevated);
    box-shadow: inset 0 0 0 2px var(--color-selection-ring);
    border-color: transparent;
  }
  .lightbox__stage {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--space-xs);
    min-width: 0;
  }
  .lightbox__stage--single {
    grid-template-columns: minmax(0, 1fr);
  }
  .lightbox__figure {
    margin: 0;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: var(--space-xxs);
  }
  .lightbox__figure :global(.thumb) {
    max-height: 66dvh;
    background: var(--color-canvas);
  }
  .lightbox__figure :global(.thumb__img) {
    object-fit: contain;
  }
  .lightbox__caption {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xxs);
    font-size: var(--type-body-sm-size);
    color: var(--color-body);
  }
  .lightbox__badge {
    padding: 1px 6px;
    border-radius: var(--radius-xs);
    border: 1px solid var(--color-hairline-strong);
    background: var(--color-canvas-soft);
    color: var(--color-ink);
    font-size: var(--type-caption-size);
    font-weight: var(--font-weight-strong);
    white-space: nowrap;
  }
  .lightbox__filename {
    flex: 1 1 160px;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--color-ink);
  }
  .lightbox__hint {
    margin: 0;
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    text-align: center;
  }
  @media (max-width: 720px) {
    .lightbox__stage {
      grid-template-columns: minmax(0, 1fr);
    }
    .lightbox__mode-btn,
    .lightbox__flip-btn {
      min-block-size: 44px;
    }
  }
  .evidence figcaption { display: flex; flex-wrap: wrap; justify-content: space-between; gap: var(--space-xxxs) var(--space-xs); margin-top: 6px; color: var(--color-muted-soft); font-size: var(--type-caption-size); min-width: 0; }
  .evidence__filename { min-width: 0; flex: 1 1 120px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .evidence__alignment { font-family: var(--font-sans); font-variant-numeric: tabular-nums; }
  .evidence__time { font-family: var(--font-mono); font-variant-numeric: tabular-nums; white-space: nowrap; }
  .member__preview-label { margin: var(--space-xxxs) 0 0; color: var(--color-muted-soft); font-size: var(--type-caption-size); }
  .compare {
    display: flex;
    flex-direction: column;
    gap: 12px;
    height: 100%;
    min-width: 0;
    padding: 12px clamp(var(--space-xs), 2.5cqi, 20px);
    background: var(--color-canvas);
    border-left: 1px solid var(--color-hairline);
    overflow: hidden;
    container-type: inline-size;
  }
  .compare--single-pane {
    border-left: 0;
  }
  .compare__scroll {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  

  :global(.cmp__icon) {
    display: none;
    font-size: 1.1em;
  }
  @container (max-width: 380px) {
    .member__btns .cmp__label {
      display: none;
    }
    .member__btns :global(.cmp__icon) {
      display: inline-flex;
    }
    .compare__title {
      font-size: var(--type-title-md-size);
    }
  }
  .compare__head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--space-xxs) var(--space-xs);
    padding-bottom: 10px;
    border-bottom: 1px solid var(--color-hairline);
  }
  .compare__heading {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    flex: 1 1 auto;
    gap: 6px var(--space-xxs);
    min-width: 0;
  }
  .compare__title {
    min-width: 0;
    overflow-wrap: anywhere;
    font-size: clamp(var(--type-title-sm-size), 3cqi, var(--type-title-md-size));
    font-weight: var(--font-weight-strong);
    letter-spacing: -0.01em;
  }
  .compare__count {
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    white-space: nowrap;
  }
  .compare__head-actions {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    max-width: 100%;
    gap: var(--space-xxxs);
    flex-shrink: 0;
    margin-left: auto;
  }
  .compare__step-nav {
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }
  .compare__step-btn {
    min-width: 28px;
    padding: 0 var(--space-xxs);
  }
  .compare__diff-toggle {
    min-height: 28px;
    padding: 4px 10px;
    font-size: var(--type-caption-size);
  }
  .compare__diff-toggle--active {
    background: var(--color-canvas-elevated);
    box-shadow: inset 0 0 0 2px var(--color-selection-ring);
    border-color: transparent;
  }
  .member__spec--hidden {
    display: none !important;
  }
  .compare__close {
    flex-shrink: 0;
    white-space: nowrap;
  }
  .compare__grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 210px), 1fr));
    gap: var(--space-xs);
  }
  .compare__pager {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xs);
  }
  .compare__page-range {
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-body-sm-size);
    color: var(--color-body);
  }
  .member {
    display: flex;
    flex-direction: column;
    min-width: 0;
    gap: var(--space-xxs);
    padding: var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
  }
  /* Defer off-screen member card layout/paint on large paged grids while keeping initial fold untouched. */
  .member:nth-child(n + 9) {
    content-visibility: auto;
    contain-intrinsic-size: auto none auto 340px;
  }
  @supports not (content-visibility: auto) {
    .member:nth-child(n + 9) {
      contain: layout style paint;
    }
  }
  .member--best {
    border-color: var(--color-success-border);
  }
  

  .member--focused {
    box-shadow: inset 0 0 0 2px var(--color-selection-ring);
  }
  @media (forced-colors: active) {
    .member--focused {
      outline: 2px solid Highlight;
      outline-offset: -2px;
    }
  }
  

  .member__media {
    display: block;
    width: 100%;
    border-radius: var(--radius-lg);
  }
  .member__focus {
    display: block;
    width: 100%;
    appearance: none;
    background: none;
    border: none;
    padding: 0;
    margin: 0;
    font: inherit;
    color: inherit;
    text-align: left;
    cursor: pointer;
    border-radius: var(--radius-lg);
  }
  .member__focus:focus-visible {
    outline: 2px solid var(--color-focus-ring);
    outline-offset: 2px;
  }
  .member__thumb {
    display: block;
    position: relative;
    width: 100%;
  }
  .member__bestflag {
    position: absolute;
    top: var(--space-xxxs);
    left: var(--space-xxxs);
    padding: 0 var(--space-xxs);
    background: var(--color-success-fill);
    color: var(--color-on-primary);
    border-radius: var(--radius-xs);
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--type-caption-uppercase-weight);
    letter-spacing: var(--type-caption-uppercase-tracking);
    text-transform: var(--type-caption-uppercase-transform);
  }
  .member__altbadges {
    position: absolute;
    top: var(--space-xxxs);
    left: var(--space-xxxs);
    right: var(--space-xxxs);
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-xxxs);
    max-height: calc(100% - 26px);
    overflow: hidden;
  }
  .member__altbestflag {
    padding: 0 var(--space-xxs);
    background: var(--color-scrim);
    color: var(--color-on-dark);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-xs);
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--type-caption-uppercase-weight);
    letter-spacing: var(--type-caption-uppercase-tracking);
    text-transform: var(--type-caption-uppercase-transform);
    white-space: nowrap;
  }
  .member__comparing-flag {
    position: absolute;
    bottom: var(--space-xxxs);
    right: var(--space-xxxs);
    padding: 0 var(--space-xxs);
    background: var(--color-scrim);
    color: var(--color-info-text);
    border: 1px solid var(--color-info-border);
    border-radius: var(--radius-xs);
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--type-caption-uppercase-weight);
    white-space: nowrap;
  }
  .member__name {
    font-size: var(--type-title-sm-size);
    font-weight: var(--font-weight-strong);
    user-select: text;
    -webkit-user-select: text;
  }
  .member__path {
    margin: 0;
    font-family: var(--font-mono);
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    user-select: text;
    -webkit-user-select: text;
  }
  .member__specs {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin: 0;
    user-select: text;
    -webkit-user-select: text;
  }
  .member__specs div {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 2px var(--space-xs);
    padding: 3px 0;
    font-size: var(--type-body-sm-size);
  }
  .member__specs div:not(:last-child) {
    border-bottom: 1px solid var(--color-hairline);
  }
  .member__specs dt {
    color: var(--color-muted);
  }
  .member__specs dd {
    margin: 0;
    min-width: 0;
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    color: var(--color-body);
    text-align: right;
    overflow-wrap: anywhere;
  }
  /* 사본마다 다른 항목만 굵게: 어느 쪽이 낫다는 뜻이 아니라 다르다는 표시다. */
  .member__specs .diff dd,
  .member__path--diff {
    color: var(--color-ink);
    font-weight: var(--font-weight-strong);
  }
  .spec-delta {
    display: inline-block;
    margin-left: 4px;
    font-family: var(--font-mono);
    font-size: var(--type-caption-size);
    font-weight: var(--font-weight-body);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted-soft);
  }
  .member__reason {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
    color: var(--color-body);
    font-size: var(--type-caption-size);
    line-height: 1.45;
  }
  .relation {
    display: flex;
    flex-direction: column;
    min-width: 0;
    gap: var(--space-xxs);
    padding: 12px 14px;
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
  }
  .relation__header {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    gap: var(--space-xs) var(--space-sm);
    flex-wrap: wrap;
    min-width: 0;
  }
  .relation__info {
    flex: 1 1 min(240px, 100%);
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
  }
  .relation__mode {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--space-xxs) var(--space-xs);
    flex: 0 1 auto;
    min-width: 0;
    max-width: 100%;
  }
  .relation__mode-label {
    font-size: var(--type-caption-size);
    color: var(--color-muted);
    white-space: nowrap;
  }
  .relation__mode-note {
    flex-basis: 100%;
    margin: 0;
    font-size: var(--type-caption-size);
    color: var(--color-muted);
  }
  .relation__mode-manual {
    flex-basis: 100%;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xxs);
    font-size: var(--type-caption-size);
    color: var(--color-info-text);
  }
  .compare__shortcut-scope {
    margin: var(--space-xxxs) 0 0;
    font-size: var(--type-caption-size);
    color: var(--color-info-text);
  }
  .relation__mode-select {
    padding: var(--space-xxxs) var(--space-xs);
    font-size: var(--control-font-size);
    width: auto;
    min-width: min(140px, 100%);
    max-width: 100%;
    min-height: 34px;
    height: auto;
  }
  @media (pointer: coarse), (max-width: 720px) {
    .relation__mode-select {
      min-height: 44px;
    }
  }
  .relation__headline {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
    color: var(--color-ink);
    font-size: var(--type-title-sm-size);
    font-weight: var(--font-weight-display);
    line-height: var(--type-title-sm-line);
    text-wrap: balance;
  }
  .relation__detail {
    margin: 0;
    min-width: 0;
    max-width: 72ch;
    overflow-wrap: anywhere;
    color: var(--color-body);
    font-size: var(--type-body-sm-size);
    line-height: 1.5;
  }
  .decide {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-xxs);
    margin-top: var(--space-xxs);
  }
  .decide__key {
    margin-left: var(--space-xxs);
    padding: 1px 5px;
    background: var(--color-canvas);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-sm);
    font-family: var(--font-mono);
    font-size: var(--type-caption-size);
    color: var(--color-muted);
  }
  @media (pointer: coarse) {
    .decide__key {
      display: none;
    }
  }
  .compare__hint {
    color: var(--color-muted);
  }
  .member__extra-similar {
    margin: 0;
    align-self: flex-start;
    padding: var(--space-xxxs) var(--space-xxs);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-sm);
    background: var(--color-canvas-soft);
    font-size: var(--type-caption-size);
    font-variant-numeric: tabular-nums;
    color: var(--color-body);
  }
  .member__conflict-warn {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--space-xxxs) var(--space-xs);
    padding: var(--space-xxxs) var(--space-xxs);
    border: 1px solid var(--color-warning-border);
    border-radius: var(--radius-md);
    background: var(--color-warning-bg);
  }
  .member__conflict-text {
    font-size: var(--type-caption-size);
    color: var(--color-warning-text);
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .member__actions {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: var(--space-xxxs);
    margin-top: auto;
    padding-top: var(--space-xxs);
  }
  .member__btns {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xxxs);
  }
  .member__keep-only {
    min-height: 28px;
    padding: 4px var(--space-xxs);
    font-size: var(--type-caption-size);
  }
  @media (pointer: coarse), (max-width: 720px) {
    .compare__step-btn,
    .compare__diff-toggle,
    .member__keep-only {
      min-block-size: 44px;
      min-inline-size: 44px;
    }
  }
  .member__select {
    display: flex;
    align-items: center;
    gap: var(--space-xxxs);
    font-size: var(--type-body-sm-size);
  }
  .compare__notice {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
    color: var(--color-warning-text);
    font-size: var(--type-body-sm-size);
  }
  .compare__foot {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: var(--space-xs);
    flex: none;
    padding: var(--space-xs) 0 max(var(--space-xxs), env(safe-area-inset-bottom, 0px));
    border-top: 1px solid var(--color-hairline);
    background: var(--color-canvas);
  }
  .compare__summary {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    min-width: 0;
    gap: var(--space-xs) var(--space-sm);
    font-size: var(--type-body-sm-size);
    font-variant-numeric: tabular-nums;
  }
  .compare__summary > span {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .compare__delete-btn {
    flex-shrink: 0;
    white-space: nowrap;
  }
  .compare__blocked {
    color: var(--color-warning-text);
  }
  @media (max-width: 720px) {
    .compare__foot {
      padding-bottom: var(--space-xxs);
    }
  }
  @media (max-height: 520px) {
    .compare {
      overflow-y: auto;
    }
    .compare__scroll {
      overflow: visible;
      flex: 1 0 auto;
    }
  }
</style>
