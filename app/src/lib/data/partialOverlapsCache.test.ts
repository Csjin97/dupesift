import { beforeEach, describe, expect, it } from "vitest";
import type { ClipOverlap } from "#lib/model/types.ts";
import {
  MAX_CACHED_PARTIAL_OVERLAPS,
  clearPartialOverlapsCache,
  getCachedPartialOverlaps,
  getPartialOverlapsCacheGeneration,
  setCachedPartialOverlaps,
} from "./partialOverlapsCache";

const overlap = (clipFileId: number): ClipOverlap => ({
  clipFileId,
  sourceFileId: clipFileId + 1000,
  matchedScenes: 5,
  clipScenes: 8,
  startMs: 1000,
  endMs: 9000,
  clipStartMs: 0,
  clipEndMs: 8000,
  introOutro: false,
});

describe("partialOverlapsCache", () => {
  beforeEach(() => {
    clearPartialOverlapsCache();
  });

  it("keys entries by normalized group IDs and groups revision", () => {
    const data = [overlap(10)];
    setCachedPartialOverlaps([3, 1, 3], data, 5);

    expect(getCachedPartialOverlaps([1, 3], 5)).toEqual(data);
    expect(getCachedPartialOverlaps([1, 3], 6)).toBeUndefined();
  });

  it("evicts least recently used entries once capacity is exceeded", () => {
    for (let i = 0; i < MAX_CACHED_PARTIAL_OVERLAPS; i += 1) {
      setCachedPartialOverlaps([i + 1], [overlap(i + 1)], 1);
    }
    // Touch group 1 so group 2 becomes the oldest entry.
    expect(getCachedPartialOverlaps([1], 1)).toEqual([overlap(1)]);

    setCachedPartialOverlaps([MAX_CACHED_PARTIAL_OVERLAPS + 1], [overlap(999)], 1);

    expect(getCachedPartialOverlaps([1], 1)).toEqual([overlap(1)]);
    expect(getCachedPartialOverlaps([2], 1)).toBeUndefined();
    expect(getCachedPartialOverlaps([MAX_CACHED_PARTIAL_OVERLAPS + 1], 1)).toEqual([overlap(999)]);
  });

  it("drops writes from an older generation after clearPartialOverlapsCache", () => {
    const genBeforeClear = getPartialOverlapsCacheGeneration();
    clearPartialOverlapsCache();

    // Late response from a request started before clear must not repopulate the cache.
    setCachedPartialOverlaps([1], [overlap(1)], 5, genBeforeClear);
    expect(getCachedPartialOverlaps([1], 5)).toBeUndefined();

    // Current-generation write succeeds.
    const genAfterClear = getPartialOverlapsCacheGeneration();
    setCachedPartialOverlaps([1], [overlap(2)], 5, genAfterClear);
    expect(getCachedPartialOverlaps([1], 5)).toEqual([overlap(2)]);
  });

  it("resets cache when a lower revision arrives (DB recreated) and drops older-generation writes", () => {
    const genAtRev10 = getPartialOverlapsCacheGeneration();
    setCachedPartialOverlaps([1], [overlap(1)], 10, genAtRev10);
    expect(getCachedPartialOverlaps([1], 10)).toEqual([overlap(1)]);

    // DB recreated -> revision drops to 1: lookup misses and resets the cache + bumps generation.
    expect(getCachedPartialOverlaps([1], 1)).toBeUndefined();
    const genAtRev1 = getPartialOverlapsCacheGeneration();
    expect(genAtRev1).toBeGreaterThan(genAtRev10);

    // Late write from rev 10 (old generation) is dropped.
    setCachedPartialOverlaps([1], [overlap(1)], 10, genAtRev10);
    expect(getCachedPartialOverlaps([1], 1)).toBeUndefined();

    // New write at rev 1 succeeds and hits the cache.
    setCachedPartialOverlaps([1], [overlap(9)], 1, genAtRev1);
    expect(getCachedPartialOverlaps([1], 1)).toEqual([overlap(9)]);
  });
});
