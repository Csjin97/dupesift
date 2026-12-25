import type { CrossGroupConflict } from "#lib/model/types.ts";
import type { DataSource } from "./datasource";

export const CROSS_GROUP_CONFLICTS_BATCH_SIZE = 256;

// 한 번에 받은 묶음(배치 하나)이 곧바로 밀려나지 않도록 배치 크기보다 넉넉히 둔다.
export const MAX_CACHED_CONFLICTS = CROSS_GROUP_CONFLICTS_BATCH_SIZE * 2;
const UNVERSIONED_REVISION = "unversioned";

const cache = new Map<string, CrossGroupConflict[]>();
const inFlight = new Map<string, Promise<CrossGroupConflict[]>>();
let cacheGeneration = 0;
let activeNumericRevision: number | null = null;

function revisionKeyFor(revision?: number | null): string {
  return typeof revision === "number" ? String(revision) : UNVERSIONED_REVISION;
}

function cacheKeyFor(revKey: string, groupId: number): string {
  return `${revKey}:${groupId}`;
}

function touchCache(key: string, result: CrossGroupConflict[]): void {
  cache.delete(key);
  cache.set(key, result);
  while (cache.size > MAX_CACHED_CONFLICTS) {
    const oldest = cache.keys().next().value;
    if (oldest !== undefined) cache.delete(oldest);
  }
}

function enqueueBatchChunk(
  dataSource: DataSource,
  chunk: readonly number[],
  revKey: string,
): Promise<CrossGroupConflict[]>[] {
  const generation = cacheGeneration;
  const partitionedPromise = dataSource.crossGroupConflicts(chunk).then((conflicts) => {
    const byGroup = new Map<number, CrossGroupConflict[]>();
    for (let i = 0; i < chunk.length; i += 1) {
      byGroup.set(chunk[i], []);
    }
    for (let i = 0; i < conflicts.length; i += 1) {
      const c = conflicts[i];
      const seenGroups = new Set<number>();
      for (let j = 0; j < c.memberships.length; j += 1) {
        const gid = c.memberships[j].groupId;
        const list = byGroup.get(gid);
        if (list !== undefined && !seenGroups.has(gid)) {
          seenGroups.add(gid);
          list.push(c);
        }
      }
    }
    if (generation === cacheGeneration) {
      for (const [gid, list] of byGroup) {
        touchCache(cacheKeyFor(revKey, gid), list);
      }
    }
    return byGroup;
  });

  const groupPromises: Promise<CrossGroupConflict[]>[] = [];
  for (let i = 0; i < chunk.length; i += 1) {
    const gid = chunk[i];
    const key = cacheKeyFor(revKey, gid);
    const groupPromise = partitionedPromise
      .then((byGroup) => byGroup.get(gid) ?? [])
      .finally(() => {
        if (inFlight.get(key) === groupPromise) {
          inFlight.delete(key);
        }
      });
    inFlight.set(key, groupPromise);
    groupPromises.push(groupPromise);
  }
  return groupPromises;
}

export async function fetchClusterCrossGroupConflicts(
  dataSource: DataSource,
  groupIds: Iterable<number>,
  revision?: number | null,
): Promise<CrossGroupConflict[]> {
  const ids = [...new Set(groupIds)];
  if (ids.length === 0) return [];

  if (typeof revision === "number") {
    if (activeNumericRevision !== null && revision !== activeNumericRevision) {
      // Any revision change (advance or reset after DB recreation) invalidates prior entries
      // and bumps cacheGeneration so older in-flight responses cannot repopulate the cache.
      cacheGeneration += 1;
      cache.clear();
      inFlight.clear();
    }
    activeNumericRevision = revision;
  }
  const revKey = revisionKeyFor(revision);

  const cachedLists: CrossGroupConflict[][] = [];
  const promises: Promise<CrossGroupConflict[]>[] = [];
  const missingIds: number[] = [];

  for (let i = 0; i < ids.length; i += 1) {
    const id = ids[i];
    const key = cacheKeyFor(revKey, id);
    const cached = cache.get(key);
    if (cached !== undefined) {
      touchCache(key, cached);
      cachedLists.push(cached);
      continue;
    }
    const pending = inFlight.get(key);
    if (pending) {
      promises.push(pending);
      continue;
    }
    missingIds.push(id);
  }

  for (let i = 0; i < missingIds.length; i += CROSS_GROUP_CONFLICTS_BATCH_SIZE) {
    const chunk = missingIds.slice(i, i + CROSS_GROUP_CONFLICTS_BATCH_SIZE);
    promises.push(...enqueueBatchChunk(dataSource, chunk, revKey));
  }

  const fetchedLists = promises.length > 0 ? await Promise.all(promises) : [];
  const byFile = new Map<number, CrossGroupConflict>();
  const appendLists = (lists: readonly CrossGroupConflict[][]) => {
    for (let i = 0; i < lists.length; i += 1) {
      const list = lists[i];
      for (let j = 0; j < list.length; j += 1) {
        const c = list[j];
        const existing = byFile.get(c.fileId);
        if (!existing) {
          byFile.set(c.fileId, { ...c, memberships: [...c.memberships] });
        } else {
          const seen = new Set(existing.memberships.map((m) => m.groupId));
          for (const m of c.memberships) {
            if (!seen.has(m.groupId)) {
              existing.memberships.push(m);
              seen.add(m.groupId);
            }
          }
        }
      }
    }
  };
  appendLists(cachedLists);
  appendLists(fetchedLists);
  return [...byFile.values()];
}

export function clearCrossGroupConflictsCache(): void {
  cacheGeneration += 1;
  activeNumericRevision = null;
  cache.clear();
  inFlight.clear();
}
