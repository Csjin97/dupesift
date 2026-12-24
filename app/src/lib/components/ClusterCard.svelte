<script module lang="ts">
  import type { FileEntry } from "#lib/model/types.ts";
  import type { TrustLevel } from "#lib/model/types.ts";
  import type { BestCopyMode } from "#lib/data/settings.ts";

  interface ThumbItem {
    member: FileEntry;
    title: string;
    sizeDiffBadge: string | null;
  }

  interface ClusterCardComputed {
    ordered: FileEntry[];
    best: FileEntry | undefined;
    bestNameParts: { stem: string; ext: string };
    subText: string;
    filesCountText: string;
    selectBulkAria: string;
    thumbs: ThumbItem[];
    overflow: number;
    badges: TrustLevel[];
    partialOnly: boolean;
  }

  const computedCache = new WeakMap<ContentCluster, Map<string, ClusterCardComputed>>();

  function getComputed(cluster: ContentCluster, mode: BestCopyMode, locale: string): ClusterCardComputed {
    let modeMap = computedCache.get(cluster);
    if (!modeMap) {
      modeMap = new Map();
      computedCache.set(cluster, modeMap);
    }
    const cacheKey = `${mode}|${locale}`;
    let cached = modeMap.get(cacheKey);
    if (!cached) {
      const ordered = membersByQuality(clusterAsGroup(cluster), mode);
      const best = ordered[0];
      let reclaimable = 0;
      for (let i = 1; i < ordered.length; i += 1) {
        reclaimable += ordered[i].sizeBytes;
      }
      const thumbMembers = ordered.slice(0, 4);
      const sameLabel = t("common.same");
      const bestTitle = t("cluster_card.best_file_title");
      const thumbs: ThumbItem[] = thumbMembers.map((member) => {
        const diff = computeSpecDiff(best, member);
        return {
          member,
          title: diff.isBest ? bestTitle : t("cluster_card.diff_vs_best", { diff: diff.summaryDiffText }),
          sizeDiffBadge: !diff.isBest && diff.sizeDiffText !== sameLabel ? diff.sizeDiffText : null,
        };
      });
      const overflow = cluster.members.length - thumbMembers.length;
      const badges = memberTrustLevels(cluster);
      const partialOnly = badges.every((trust) => trust === "POSSIBLE");
      const bestNameParts = best
        ? splitFileName(fileName(best.path))
        : { stem: t("cluster_card.updating_info"), ext: "" };
      const subText = partialOnly
        ? t("cluster_card.partial_notice")
        : best
          ? t("cluster_card.max_reclaim", { res: resolutionLabel(best.width, best.height), size: formatBytes(reclaimable) })
          : "";
      const filesCountText = t("cluster_card.files_count", { count: cluster.members.length });
      const selectBulkAria = t("cluster_card.select_bulk_aria", { clusterId: cluster.clusterId });
      cached = {
        ordered,
        best,
        bestNameParts,
        subText,
        filesCountText,
        selectBulkAria,
        thumbs,
        overflow,
        badges,
        partialOnly,
      };
      modeMap.set(cacheKey, cached);
    }
    return cached;
  }
</script>

<script lang="ts">
  import Thumbnail from "./Thumbnail.svelte";
  import Icon from "./Icon.svelte";
  import TrustBadge from "./TrustBadge.svelte";
  import { membersByQuality } from "#lib/model/best-copy.ts";
  import { clusterAsGroup, memberTrustLevels } from "#lib/model/cluster.ts";
  import { fileName, formatBytes, resolutionLabel, splitFileName } from "#lib/model/format.ts";
  import { computeSpecDiff } from "#lib/model/relation.ts";
  import type { ContentCluster } from "#lib/model/types.ts";
  import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
  import { localeStore, t } from "#lib/i18n/index.ts";

  let {
    cluster,
    selected = false,
    checked = false,
    onselect,
    onchecktoggle,
    resolveThumbnailUrl,
    fetchThumbnail,
  }: {
    cluster: ContentCluster;
    selected?: boolean;
    checked?: boolean;
    onselect?: (cluster: ContentCluster) => void;
    onchecktoggle?: (cluster: ContentCluster) => void;
    resolveThumbnailUrl?: (fileId: number, revision?: string) => string | null;
    fetchThumbnail?: (fileId: number, signal?: AbortSignal, revision?: string) => Promise<string | null>;
  } = $props();

  const computed = $derived(getComputed(cluster, settingsStore.current.bestCopyMode, localeStore.current));
  const best = $derived(computed.best);
  const thumbs = $derived(computed.thumbs);
  const overflow = $derived(computed.overflow);
  const badges = $derived(computed.badges);
  /** Worst learned grade in the group (any NEEDS_REVIEW pair marks the group), or null. */
  const learnedGrade = $derived(
    cluster.learnedGrades?.length
      ? cluster.learnedGrades.some((pair) => pair.grade === "NEEDS_REVIEW")
        ? "NEEDS_REVIEW"
        : "CONFIRMED"
      : null,
  );
  const bestNameParts = $derived(computed.bestNameParts);
  const subText = $derived(computed.subText);
  const hasLearnedBadge = $derived(Boolean(learnedGrade || cluster.origin === "learned"));
  const totalBadgeCount = $derived(
    (hasLearnedBadge ? 1 : 0) + badges.length + (cluster.introOutro ? 1 : 0),
  );
  const compactHiddenBadgeCount = $derived(Math.max(0, totalBadgeCount - 2));
</script>

<div class="card-row">
  <label class="card__check">
    <input
      type="checkbox"
      {checked}
      data-testid="cluster-select-checkbox"
      data-cluster-id={cluster.clusterId}
      aria-label={computed.selectBulkAria}
      title={computed.selectBulkAria + " (X / Space)"}
      onclick={(e) => e.stopPropagation()}
      onchange={() => onchecktoggle?.(cluster)}
    />
  </label>
  <button
    class="card"
    class:card--selected={selected}
    type="button"
    aria-pressed={selected}
    data-cluster-id={cluster.clusterId}
    onclick={() => onselect?.(cluster)}
  >
  <span class="card__thumbs">
    {#each thumbs as item (item.member.fileId)}
      <span
        class="card__thumb-item"
        title={item.title}
      >
        <Thumbnail
          src={item.member.thumbnailUrl}
          fileId={item.member.fileId}
          revision={item.member.thumbnailRevision}
          {resolveThumbnailUrl}
          {fetchThumbnail}
          alt=""
        />
        {#if item.sizeDiffBadge}
          <span class="card__thumb-diff">{item.sizeDiffBadge}</span>
        {/if}
      </span>
    {/each}
    {#if overflow > 0}
      <span class="card__more">+{overflow}</span>
    {/if}
  </span>

  <span class="card__meta">
    <span class="card__top">
      <span class="card__badges">
        <!-- One learned badge, first so a narrow card keeps it when later badges are clipped: the
             grade when graded pairs exist, otherwise "found by" for a learned-only group. -->
        {#if learnedGrade}
          {@const learnedGradeLabel = learnedGrade === "NEEDS_REVIEW" ? t("relation.grade_review") : t("relation.grade_confirmed")}
          <span
            class="badge badge--learned"
            data-testid="cluster-learned-grade"
            data-grade={learnedGrade}
            title={learnedGradeLabel}
            >{learnedGradeLabel}</span
          >
        {:else if cluster.origin === "learned"}
          <span
            class="badge badge--learned"
            data-testid="cluster-learned-badge"
            title={t("relation.found_by_precise_scan")}
            >{t("relation.found_by_precise_scan")}</span
          >
        {/if}
        {#each badges as trust (trust)}
          <TrustBadge {trust} collapseAt={470} />
        {/each}
        {#if cluster.introOutro}
          <span
            class="card__introoutro"
            data-testid="cluster-intro-outro-badge"
            title={t("timeline.intro_outro_suspect")}
            >{t("timeline.intro_outro_suspect")}</span
          >
        {/if}
        {#if compactHiddenBadgeCount > 0}
          <span class="card__badge-more">+{compactHiddenBadgeCount}</span>
        {/if}
      </span>
      <span class="card__count">{computed.filesCountText}</span>
    </span>
    <span class="card__title filename-ellipsis" translate="no" title={best?.path}>
      {#if bestNameParts.ext}<span class="filename-ellipsis__stem">{bestNameParts.stem}</span>{bestNameParts.ext}{:else}<span class="filename-ellipsis__stem">{bestNameParts.stem}</span>{/if}
    </span>
    <span class="card__sub" title={subText || undefined}>
      {subText}
    </span>
  </span>

  <span class="card__chevron" aria-hidden="true"><Icon name="chevron-right" /></span>
  </button>
</div>

<style>
  .card-row {
    display: flex;
    align-items: center;
    gap: var(--space-xxs);
    width: 100%;
    height: 100%;
  }
  .card__check {
    flex: 0 0 auto;
    display: flex;
    align-items: center;
    padding: var(--space-xxs);
    cursor: pointer;
  }
  .card {
    display: flex;
    align-items: center;
    gap: var(--space-xs);
    flex: 1 1 auto;
    min-width: 0;
    height: 100%;
    padding: 12px var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
    color: var(--color-ink);
    text-align: left;
    cursor: pointer;
    overflow: hidden;
    transition: background-color 150ms ease-out, border-color 150ms ease-out;
  }
  .card:hover {
    background: var(--color-canvas-elevated);
    border-color: var(--color-hairline-strong);
  }
  .card--selected {
    background: var(--color-canvas-elevated);
    border-color: transparent;
    box-shadow: inset 0 0 0 2px var(--color-selection-ring);
  }
  @media (forced-colors: active) {
    .card--selected {
      outline: 2px solid Highlight;
      outline-offset: -2px;
    }
  }
  .card__thumbs {
    position: relative;
    display: flex;
    align-items: center;
    gap: var(--space-xxxs);
    max-width: min(40%, 23rem);
    min-width: 0;
    overflow: hidden;
    flex: 0 0 auto;
  }
  .card__thumb-item {
    display: block;
    position: relative;
    flex: 0 1 clamp(62px, 9cqi, 86px);
    width: clamp(62px, 9cqi, 86px);
    min-width: 0;
    overflow: hidden;
  }
  .card__thumb-diff {
    position: absolute;
    bottom: 2px;
    right: 2px;
    max-width: calc(100% - 4px);
    overflow: hidden;
    text-overflow: ellipsis;
    padding: 1px 3px;
    background: var(--color-canvas);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-xs);
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-caption-uppercase-size);
    line-height: 1;
    white-space: nowrap;
    color: var(--color-muted-soft);
    pointer-events: none;
  }
  .card__more {
    position: absolute;
    top: var(--space-xxxs);
    right: var(--space-xxxs);
    padding: 0 var(--space-xxs);
    background: var(--color-canvas);
    color: var(--color-ink);
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-caption-size);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-xs);
  }
  .card__meta {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    flex: 1 1 auto;
    min-width: 0;
  }
  .card__top {
    display: flex;
    align-items: center;
    gap: var(--space-xs);
    min-width: 0;
  }
  



  .card__badges {
    display: flex;
    flex-wrap: nowrap;
    align-items: center;
    gap: var(--space-xxxs);
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
  }
  .card__badges > :global(:not(.card__badge-more)) {
    flex: 0 1 auto;
    max-width: 100%;
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    display: inline-block;
    vertical-align: middle;
  }
  .card__badge-more {
    display: none;
    align-items: center;
    flex: 0 0 auto;
    padding: var(--space-xxxs) var(--space-xxs);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-full);
    background: var(--color-canvas-soft);
    color: var(--color-body);
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    font-size: var(--type-caption-uppercase-size);
    line-height: var(--type-caption-uppercase-line);
    white-space: nowrap;
  }

  @container (max-width: 700px) {
    .card__thumbs {
      max-width: min(36%, 152px);
    }
    .card__thumb-item {
      flex: 0 0 clamp(50px, 14cqi, 70px);
      width: clamp(50px, 14cqi, 70px);
    }
    .card__thumbs > :global(:nth-child(n + 3)),
    .card__thumb-diff {
      display: none;
    }
    .card__badges > :global(:nth-child(n + 3):not(.card__badge-more)) {
      display: none;
    }
    .card__badge-more {
      display: inline-flex;
    }
  }

  @container (max-width: 470px) {
    .card__check {
      padding: var(--space-xxxs);
    }
    /* One line: badges shrink (ellipsis) and the file count keeps its width. A second line here
       pushed the summary below the fixed 140 px row at 390 px (learned-grade.spec.ts). */
    .card__top {
      flex-wrap: nowrap;
      gap: var(--space-xxs);
    }
    .card__top .card__count {
      flex-shrink: 0;
    }
    /* 좁은 폭에서는 썸네일 4장이 점처럼 줄어든다. 대표 1장만 고정 폭으로 보이고 글자 칸을 넓힌다.
       행 높이(ROW_HEIGHT)가 고정이라 제목·요약은 한 줄로 두고 말줄임한다. */
    .card {
      gap: var(--space-xxs);
      padding: var(--space-xxs) 10px;
    }
    .card__thumbs {
      max-width: none;
    }
    .card__thumb-item {
      flex: 0 0 58px;
      width: 58px;
    }
    .card__thumbs > :global(:nth-child(n + 2)) {
      display: none;
    }
    .card__count,
    .card__sub {
      font-size: var(--type-caption-size);
    }
    .card__chevron {
      display: none;
    }
    .card__top .card__badges > :global(:not(.card__badge-more)) {
      padding: 2px var(--space-xxs);
    }
  }
  .card__count {
    flex-shrink: 0;
    font-family: var(--font-sans);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    font-weight: var(--font-weight-display);
    white-space: nowrap;
  }
  





  .card__introoutro {
    padding: 0 var(--space-xxs);
    color: var(--color-muted-soft);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-sm);
    background: var(--color-canvas-soft);
    font-size: var(--type-caption-size);
    white-space: nowrap;
  }
  .card__title {
    font-size: var(--type-body-md-size);
    font-weight: var(--font-weight-strong);
    color: var(--color-ink);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .card__sub {
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .card__chevron {
    color: var(--color-muted-soft);
    font-size: var(--type-title-md-size);
    flex: 0 0 auto;
  }
</style>
