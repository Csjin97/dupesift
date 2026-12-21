import type { BestCopyMode } from "../data/settings";
import { defaultClusterSelection } from "./safe-delete";
import type { ClusterMember, ContentCluster } from "./types";

interface ClusterImmutableMeta {
  membersRef: readonly ClusterMember[];
  memberCount: number;
  idStr: string;
  lowerPathsJoined: string;
}

const immutableMetaCache = new WeakMap<ContentCluster, ClusterImmutableMeta>();

function getImmutableMeta(cluster: ContentCluster): ClusterImmutableMeta {
  const members = cluster.members;
  const cached = immutableMetaCache.get(cluster);
  if (
    cached !== undefined &&
    cached.membersRef === members &&
    cached.memberCount === members.length
  ) {
    return cached;
  }
  const lowerParts = new Array<string>(members.length);
  for (let i = 0; i < members.length; i += 1) {
    lowerParts[i] = members[i].path.toLowerCase();
  }
  const meta: ClusterImmutableMeta = {
    membersRef: members,
    memberCount: members.length,
    idStr: String(cluster.clusterId),

    lowerPathsJoined: lowerParts.join("\n"),
  };
  immutableMetaCache.set(cluster, meta);
  return meta;
}

interface ClusterListSearchIndex {
  length: number;
  searchTexts: string[];
  membersRefs: Array<readonly ClusterMember[]>;
  memberCounts: Int32Array;
  byIdStr: Map<string, number | number[]>;
}

const listSearchIndexCache = new WeakMap<readonly ContentCluster[], ClusterListSearchIndex>();

function getListSearchIndex(clusters: readonly ContentCluster[]): ClusterListSearchIndex {
  const n = clusters.length;
  const cached = listSearchIndexCache.get(clusters);
  if (cached !== undefined && cached.length === n) {
    return cached;
  }
  const searchTexts = new Array<string>(n);
  const membersRefs = new Array<readonly ClusterMember[]>(n);
  const memberCounts = new Int32Array(n);
  const byIdStr = new Map<string, number | number[]>();
  for (let i = 0; i < n; i += 1) {
    const c = clusters[i];
    const meta = getImmutableMeta(c);
    searchTexts[i] = meta.lowerPathsJoined;
    membersRefs[i] = meta.membersRef;
    memberCounts[i] = meta.memberCount;
    const prev = byIdStr.get(meta.idStr);
    if (prev === undefined) {
      byIdStr.set(meta.idStr, i);
    } else if (typeof prev === "number") {
      byIdStr.set(meta.idStr, [prev, i]);
    } else {
      prev.push(i);
    }
  }
  const index: ClusterListSearchIndex = {
    length: n,
    searchTexts,
    membersRefs,
    memberCounts,
    byIdStr,
  };
  listSearchIndexCache.set(clusters, index);
  return index;
}

function searchTextAt(
  index: ClusterListSearchIndex,
  clusters: readonly ContentCluster[],
  i: number,
): string {
  const c = clusters[i];
  if (c.members === index.membersRefs[i] && c.members.length === index.memberCounts[i]) {
    return index.searchTexts[i];
  }
  const meta = getImmutableMeta(c);
  index.searchTexts[i] = meta.lowerPathsJoined;
  index.membersRefs[i] = meta.membersRef;
  index.memberCounts[i] = meta.memberCount;
  return meta.lowerPathsJoined;
}

interface PrefixSearchCache {
  clustersRef: WeakRef<readonly ContentCluster[]>;
  length: number;
  hideResolved: boolean;
  onlyWithSelected: boolean;
  bestCopyMode: BestCopyMode;
  query: string;

  pathMatchIndices: number[];
}

let lastPrefixSearch: PrefixSearchCache | null = null;

function mergeSortedIdMatches(
  clusters: readonly ContentCluster[],
  pathMatchIndices: readonly number[],
  extraIdIndices: readonly number[],
): ContentCluster[] {
  if (extraIdIndices.length === 0) {
    const out = new Array<ContentCluster>(pathMatchIndices.length);
    for (let k = 0; k < pathMatchIndices.length; k += 1) {
      out[k] = clusters[pathMatchIndices[k]];
    }
    return out;
  }
  const out: ContentCluster[] = [];
  let p = 0;
  let e = 0;
  while (p < pathMatchIndices.length && e < extraIdIndices.length) {
    const pi = pathMatchIndices[p];
    const ei = extraIdIndices[e];
    if (pi < ei) {
      out.push(clusters[pi]);
      p += 1;
    } else if (ei < pi) {
      out.push(clusters[ei]);
      e += 1;
    } else {
      out.push(clusters[pi]);
      p += 1;
      e += 1;
    }
  }
  while (p < pathMatchIndices.length) {
    out.push(clusters[pathMatchIndices[p]]);
    p += 1;
  }
  while (e < extraIdIndices.length) {
    out.push(clusters[extraIdIndices[e]]);
    e += 1;
  }
  return out;
}

export function hasSelectedFiles(
  cluster: ContentCluster,
  mode: BestCopyMode = "archival",
): boolean {
  if (cluster.members.length <= 1) return false;
  const selected = defaultClusterSelection(cluster, mode);
  return selected.size > 0;
}

export function isResolvedGroup(cluster: ContentCluster): boolean {
  return cluster.members.length <= 1;
}

export interface ClusterFilterOptions {

  onlyWithSelected?: boolean;

  hideResolved?: boolean;

  searchQuery?: string;

  bestCopyMode?: BestCopyMode;
}

export function filterClusters(
  clusters: readonly ContentCluster[],
  options: ClusterFilterOptions,
): ContentCluster[] {
  const {
    onlyWithSelected = false,
    hideResolved = false,
    searchQuery = "",
    bestCopyMode = "archival",
  } = options;

  const q = searchQuery.trim().toLowerCase();

  if (!hideResolved && !onlyWithSelected && !q) {
    return clusters as ContentCluster[];
  }

  if (q && !q.includes("\n")) {
    const index = getListSearchIndex(clusters);
    const idRaw = index.byIdStr.get(q);
    const extraIdIndices: number[] = [];
    if (idRaw !== undefined) {
      if (typeof idRaw === "number") {
        const c = clusters[idRaw];
        if (
          (!hideResolved || !isResolvedGroup(c)) &&
          (!onlyWithSelected || hasSelectedFiles(c, bestCopyMode))
        ) {
          extraIdIndices.push(idRaw);
        }
      } else {
        for (let k = 0; k < idRaw.length; k += 1) {
          const idx = idRaw[k];
          const c = clusters[idx];
          if (
            (!hideResolved || !isResolvedGroup(c)) &&
            (!onlyWithSelected || hasSelectedFiles(c, bestCopyMode))
          ) {
            extraIdIndices.push(idx);
          }
        }
      }
    }

    const canReusePrefix =
      lastPrefixSearch !== null &&
      lastPrefixSearch.clustersRef.deref() === clusters &&
      lastPrefixSearch.length === clusters.length &&
      lastPrefixSearch.hideResolved === hideResolved &&
      lastPrefixSearch.onlyWithSelected === onlyWithSelected &&
      lastPrefixSearch.bestCopyMode === bestCopyMode &&
      q.length >= lastPrefixSearch.query.length &&
      q.startsWith(lastPrefixSearch.query);

    const nextPathIndices: number[] = [];
    if (canReusePrefix) {
      const prevIndices = lastPrefixSearch!.pathMatchIndices;
      for (let k = 0; k < prevIndices.length; k += 1) {
        const i = prevIndices[k];
        const cluster = clusters[i];
        if (hideResolved && isResolvedGroup(cluster)) continue;
        if (onlyWithSelected && !hasSelectedFiles(cluster, bestCopyMode)) continue;
        if (searchTextAt(index, clusters, i).includes(q)) {
          nextPathIndices.push(i);
        }
      }
    } else {
      for (let i = 0; i < clusters.length; i += 1) {
        const cluster = clusters[i];
        if (hideResolved && isResolvedGroup(cluster)) continue;
        if (onlyWithSelected && !hasSelectedFiles(cluster, bestCopyMode)) continue;
        if (searchTextAt(index, clusters, i).includes(q)) {
          nextPathIndices.push(i);
        }
      }
    }

    lastPrefixSearch = {
      clustersRef: new WeakRef(clusters),
      length: clusters.length,
      hideResolved,
      onlyWithSelected,
      bestCopyMode,
      query: q,
      pathMatchIndices: nextPathIndices,
    };

    return mergeSortedIdMatches(clusters, nextPathIndices, extraIdIndices);
  }

  const out: ContentCluster[] = [];
  for (let i = 0; i < clusters.length; i += 1) {
    const cluster = clusters[i];

    if (hideResolved && isResolvedGroup(cluster)) {
      continue;
    }

    if (onlyWithSelected && !hasSelectedFiles(cluster, bestCopyMode)) {
      continue;
    }

    if (q) {
      const meta = getImmutableMeta(cluster);
      if (meta.idStr !== q) {
        let matched = false;
        const paths = meta.lowerPathsJoined.split("\n");
        for (let j = 0; j < paths.length; j += 1) {
          if (paths[j].includes(q)) {
            matched = true;
            break;
          }
        }
        if (!matched) continue;
      }
    }

    out.push(cluster);
  }
  return out;
}
