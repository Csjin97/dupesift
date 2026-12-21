
import type {
  ClusterMember,
  ContentCluster,
  DuplicateGroup,
  FileEntry,
  TrustLevel,
} from "./types";
import { TRUST_ORDER } from "./types";


export function memberTrustLevels(cluster: ContentCluster): TrustLevel[] {
  return TRUST_ORDER.filter((t) => cluster.members.some((m) => m.trust === t));
}


export function clusterAsGroup(cluster: ContentCluster): DuplicateGroup {
  return {
    groupId: cluster.clusterId,
    trust: cluster.representativeTrust,
    bestFileId: cluster.bestFileId,
    members: cluster.members,
    origin: cluster.origin,
    learnedGrades: cluster.learnedGrades,
  };
}


export function clusterOverlapGroupIds(cluster: ContentCluster): number[] {
  return [...new Set(cluster.members.map((m) => m.groupId))];
}


export interface ClusterIntroOutroPartition {

  visible: ContentCluster[];

  hidden: ContentCluster[];
}

// WeakMap + WeakRef allow O(1) cache hits and O(delta) incremental append partitioning
// without pinning the clusters array across route navigation after unmount.
const partitionCache = new WeakMap<readonly ContentCluster[], ClusterIntroOutroPartition>();
let lastSourceRef: WeakRef<readonly ContentCluster[]> | null = null;

export function partitionClustersByIntroOutro(
  clusters: readonly ContentCluster[],
): ClusterIntroOutroPartition {
  const cached = partitionCache.get(clusters);
  if (cached !== undefined) {
    return cached;
  }

  // 증분 최적화 (UI-03): loadMore 등으로 새 청크가 뒤에 추가된 경우 기존 분할을 재활용
  const prevSource = lastSourceRef?.deref();
  const prevPartition = prevSource ? partitionCache.get(prevSource) : undefined;
  if (
    prevSource !== undefined &&
    prevPartition !== undefined &&
    clusters.length > prevSource.length
  ) {
    let samePrefix = true;
    for (let i = 0; i < prevSource.length; i += 1) {
      if (clusters[i] !== prevSource[i]) {
        samePrefix = false;
        break;
      }
    }
    if (samePrefix) {
      const visible = prevPartition.visible.slice();
      const hidden = prevPartition.hidden.slice();
      for (let i = prevSource.length; i < clusters.length; i += 1) {
        const c = clusters[i];
        if (c.introOutro === true) {
          hidden.push(c);
        } else {
          visible.push(c);
        }
      }
      const partition = { visible, hidden };
      partitionCache.set(clusters, partition);
      lastSourceRef = new WeakRef(clusters);
      return partition;
    }
  }

  const visible: ContentCluster[] = [];
  const hidden: ContentCluster[] = [];
  for (let i = 0; i < clusters.length; i += 1) {
    const c = clusters[i];
    if (c.introOutro === true) {
      hidden.push(c);
    } else {
      visible.push(c);
    }
  }
  const partition = { visible, hidden };
  partitionCache.set(clusters, partition);
  lastSourceRef = new WeakRef(clusters);
  return partition;
}


export function shouldShowIntroOutroBar(hiddenCount: number): boolean {
  return hiddenCount > 0;
}


function fileEntryEqual(a: FileEntry, b: FileEntry): boolean {
  return (
    a.fileId === b.fileId &&
    a.path === b.path &&
    a.sizeBytes === b.sizeBytes &&
    a.width === b.width &&
    a.height === b.height &&
    a.durationMs === b.durationMs &&
    a.bitrateBps === b.bitrateBps &&
    a.codec === b.codec &&
    a.container === b.container &&
    a.thumbnailUrl === b.thumbnailUrl &&
    a.thumbnailRevision === b.thumbnailRevision
  );
}


function clusterMemberEqual(a: ClusterMember, b: ClusterMember): boolean {
  return a.trust === b.trust && a.groupId === b.groupId && fileEntryEqual(a, b);
}


function learnedGradesEqual(
  a: ContentCluster["learnedGrades"],
  b: ContentCluster["learnedGrades"],
): boolean {
  const lenA = a?.length ?? 0;
  const lenB = b?.length ?? 0;
  if (lenA !== lenB) return false;
  if (lenA === 0) return true;
  for (let i = 0; i < lenA; i += 1) {
    const ga = a![i];
    const gb = b![i];
    if (ga.fileA !== gb.fileA || ga.fileB !== gb.fileB || ga.grade !== gb.grade) {
      return false;
    }
  }
  return true;
}


export function clustersEqual(
  a: readonly ContentCluster[],
  b: readonly ContentCluster[],
): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    const ca = a[i];
    const cb = b[i];
    if (
      ca.clusterId !== cb.clusterId ||
      ca.representativeTrust !== cb.representativeTrust ||
      ca.bestFileId !== cb.bestFileId ||
      ca.introOutro !== cb.introOutro ||
      ca.reviewStatus !== cb.reviewStatus ||
      ca.origin !== cb.origin ||
      ca.members.length !== cb.members.length ||
      !learnedGradesEqual(ca.learnedGrades, cb.learnedGrades)
    ) {
      return false;
    }
    for (let j = 0; j < ca.members.length; j += 1) {
      if (!clusterMemberEqual(ca.members[j], cb.members[j])) return false;
    }
  }
  return true;
}

/**
 * 백그라운드 갱신 결과를 지금 보이는 순서대로 합친다. 남은 묶음은 제자리에서 새 내용으로 바꾸고, 없어진
 * 묶음은 뺀다. 새로 생긴 묶음은 끼워 넣지 않고 개수만 돌려줘 사용자가 갱신할 때 받게 한다.
 */
export function mergeStable(
  current: readonly ContentCluster[],
  next: readonly ContentCluster[],
): { clusters: ContentCluster[]; newCount: number } {
  if (current.length === 0) return { clusters: [...next], newCount: 0 };
  const byId = new Map(next.map((c) => [c.clusterId, c]));
  const clusters = current.flatMap((c) => byId.get(c.clusterId) ?? []);
  return { clusters, newCount: next.length - clusters.length };
}

/**
 * 처리한 묶음 다음에 고를 묶음. `before`·`after`는 처리 전후의 화면 순서 목록(검색·정렬 반영)이어야
 * 키보드 이동(j/k)과 같은 순서로 넘어간다. 처리한 묶음 자리(없으면 맨 앞)의 다음 묶음을 고르고,
 * 끝이었으면 마지막 묶음, 남은 것이 없으면 `undefined`.
 */
export function nextClusterAfter(
  before: readonly ContentCluster[],
  after: readonly ContentCluster[],
  targetId: number,
): ContentCluster | undefined {
  const index = Math.max(0, before.findIndex((c) => c.clusterId === targetId));
  const rest = after.filter((c) => c.clusterId !== targetId);
  return rest[Math.min(index, rest.length - 1)];
}

/**
 * Tracks shown cluster IDs for one view-load generation so incremental paging
 * (`loadMore` / `loadAllRemaining`) avoids rebuilding a Set over the full shown
 * array on every page, while staying synchronized on full replacements.
 */
export class ClusterIdTracker {
  private ids = new Set<number>();
  private generation = -1;

  replace(clusters: readonly ContentCluster[], generation: number): void {
    const next = new Set<number>();
    for (let i = 0; i < clusters.length; i += 1) {
      next.add(clusters[i].clusterId);
    }
    this.ids = next;
    this.generation = generation;
  }

  filterUnique(
    incoming: readonly ContentCluster[],
    generation: number,
    current?: readonly ContentCluster[],
  ): ContentCluster[] {
    if (this.generation !== generation) {
      this.replace(current ?? [], generation);
    }
    const added: ContentCluster[] = [];
    for (let i = 0; i < incoming.length; i += 1) {
      const cluster = incoming[i];
      if (!this.ids.has(cluster.clusterId)) {
        this.ids.add(cluster.clusterId);
        added.push(cluster);
      }
    }
    return added;
  }

  appendUnique(
    current: readonly ContentCluster[],
    incoming: readonly ContentCluster[],
    generation: number,
  ): { clusters: ContentCluster[]; addedCount: number } {
    const added = this.filterUnique(incoming, generation, current);
    if (added.length === 0) {
      return { clusters: current as ContentCluster[], addedCount: 0 };
    }
    return { clusters: current.concat(added), addedCount: added.length };
  }
}
