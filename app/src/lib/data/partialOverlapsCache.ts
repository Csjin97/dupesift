import type { ClipOverlap } from "#lib/model/types.ts";

export const MAX_CACHED_PARTIAL_OVERLAPS = 64;
const UNVERSIONED_REVISION = "unversioned";

const cache = new Map<string, ClipOverlap[]>();
let cacheGeneration = 0;
let activeNumericRevision: number | null = null;

function cacheKeyFor(groupIds: readonly number[], revision?: number | null): string {
  const uniqueSorted = [...new Set(groupIds)].sort((a, b) => a - b);
  const revKey = typeof revision === "number" ? String(revision) : UNVERSIONED_REVISION;
  return `${revKey}:${uniqueSorted.join(",")}`;
}

export function getPartialOverlapsCacheGeneration(): number {
  return cacheGeneration;
}

export function getCachedPartialOverlaps(
  groupIds: readonly number[],
  revision?: number | null,
): ClipOverlap[] | undefined {
  if (groupIds.length === 0) return [];
  if (typeof revision === "number") {
    if (activeNumericRevision !== null && revision !== activeNumericRevision) {
      cacheGeneration += 1;
      cache.clear();
    }
    activeNumericRevision = revision;
  }
  const key = cacheKeyFor(groupIds, revision);
  const cached = cache.get(key);
  if (cached === undefined) return undefined;
  // Refresh LRU recency.
  cache.delete(key);
  cache.set(key, cached);
  return cached;
}

export function setCachedPartialOverlaps(
  groupIds: readonly number[],
  overlaps: ClipOverlap[],
  revision?: number | null,
  expectedGeneration?: number,
): void {
  if (groupIds.length === 0) return;
  if (expectedGeneration !== undefined && expectedGeneration !== cacheGeneration) {
    return;
  }
  if (typeof revision === "number") {
    if (activeNumericRevision !== null && revision !== activeNumericRevision) {
      cacheGeneration += 1;
      cache.clear();
    }
    activeNumericRevision = revision;
  }
  const key = cacheKeyFor(groupIds, revision);
  cache.delete(key);
  cache.set(key, overlaps);
  while (cache.size > MAX_CACHED_PARTIAL_OVERLAPS) {
    const oldest = cache.keys().next().value;
    if (oldest !== undefined) cache.delete(oldest);
  }
}

export function clearPartialOverlapsCache(): void {
  cacheGeneration += 1;
  activeNumericRevision = null;
  cache.clear();
}
