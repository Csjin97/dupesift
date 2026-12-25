import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  CROSS_GROUP_CONFLICTS_BATCH_SIZE,
  MAX_CACHED_CONFLICTS,
  clearCrossGroupConflictsCache,
  fetchClusterCrossGroupConflicts,
} from "./crossGroupConflictsCache";
import type { CrossGroupConflict } from "#lib/model/types.ts";
import type { DataSource } from "./datasource";

describe("crossGroupConflictsCache", () => {
  beforeEach(() => {
    clearCrossGroupConflictsCache();
  });

  const mockConflict: CrossGroupConflict = {
    fileId: 42,
    path: "/v/42.mp4",
    memberships: [
      { groupId: 1, trust: "EXACT", isBest: true },
      { groupId: 2, trust: "POSSIBLE", isBest: false },
    ],
  };

  it("caches results and does not re-fetch from dataSource", async () => {
    const crossGroupConflicts = vi.fn().mockResolvedValue([mockConflict]);
    const ds = { crossGroupConflicts } as unknown as DataSource;

    const res1 = await fetchClusterCrossGroupConflicts(ds, [1]);
    const res2 = await fetchClusterCrossGroupConflicts(ds, [1]);

    expect(crossGroupConflicts).toHaveBeenCalledTimes(1);
    expect(crossGroupConflicts).toHaveBeenCalledWith([1]);
    expect(res1).toEqual([mockConflict]);
    expect(res2).toEqual([mockConflict]);
  });

  it("coalesces in-flight concurrent requests across overlapping callers", async () => {
    let resolveFirst!: (v: CrossGroupConflict[]) => void;
    const firstBatch = new Promise<CrossGroupConflict[]>((resolve) => {
      resolveFirst = resolve;
    });
    const conflictFor3: CrossGroupConflict = {
      fileId: 99,
      path: "/v/99.mp4",
      memberships: [
        { groupId: 3, trust: "EXACT", isBest: true },
        { groupId: 4, trust: "VERY_LIKELY", isBest: false },
      ],
    };
    const crossGroupConflicts = vi
      .fn()
      .mockReturnValueOnce(firstBatch)
      .mockResolvedValueOnce([conflictFor3]);
    const ds = { crossGroupConflicts } as unknown as DataSource;

    // First batch requests [1, 2]; concurrent overlapping batch requests [2, 3] (only [3] should be fetched!).
    const call1 = fetchClusterCrossGroupConflicts(ds, [1, 2]);
    const call2 = fetchClusterCrossGroupConflicts(ds, [2, 3]);
    const single1 = fetchClusterCrossGroupConflicts(ds, [1]);

    resolveFirst([mockConflict]);
    const [res1, res2, resSingle1] = await Promise.all([call1, call2, single1]);

    expect(crossGroupConflicts).toHaveBeenCalledTimes(2);
    expect(crossGroupConflicts).toHaveBeenNthCalledWith(1, [1, 2]);
    expect(crossGroupConflicts).toHaveBeenNthCalledWith(2, [3]);
    expect(res1).toEqual([mockConflict]);
    expect(resSingle1).toEqual([mockConflict]);
    expect(res2.map((c) => c.fileId).sort((a, b) => a - b)).toEqual([42, 99]);
  });

  it("batches uncached IDs, matches per-group merged output, and populates per-group cache by memberships", async () => {
    const sharedConflict: CrossGroupConflict = {
      fileId: 10,
      path: "/v/10.mp4",
      memberships: [
        { groupId: 1, trust: "EXACT", isBest: true },
        { groupId: 2, trust: "POSSIBLE", isBest: false },
      ],
    };
    const group2OnlyConflict: CrossGroupConflict = {
      fileId: 20,
      path: "/v/20.mp4",
      memberships: [
        { groupId: 2, trust: "POSSIBLE", isBest: true },
        { groupId: 99, trust: "EXACT", isBest: false },
      ],
    };

    const crossGroupConflicts = vi.fn().mockImplementation((gids: readonly number[]) => {
      const set = new Set(gids);
      const out: CrossGroupConflict[] = [];
      for (const c of [sharedConflict, group2OnlyConflict]) {
        if (c.memberships.some((m) => set.has(m.groupId))) out.push(c);
      }
      return Promise.resolve(out);
    });
    const ds = { crossGroupConflicts } as unknown as DataSource;

    const merged = await fetchClusterCrossGroupConflicts(ds, [1, 2, 3]);
    expect(crossGroupConflicts).toHaveBeenCalledTimes(1);
    expect(crossGroupConflicts).toHaveBeenCalledWith([1, 2, 3]);

    expect(merged).toHaveLength(2);
    expect(merged.find((c) => c.fileId === 10)?.memberships).toEqual([
      { groupId: 1, trust: "EXACT", isBest: true },
      { groupId: 2, trust: "POSSIBLE", isBest: false },
    ]);
    expect(merged.find((c) => c.fileId === 20)?.memberships).toEqual([
      { groupId: 2, trust: "POSSIBLE", isBest: true },
      { groupId: 99, trust: "EXACT", isBest: false },
    ]);

    // Subsequent per-group lookups hit cache partitioned by memberships with zero extra RPCs.
    expect(await fetchClusterCrossGroupConflicts(ds, [1])).toEqual([sharedConflict]);
    expect(await fetchClusterCrossGroupConflicts(ds, [2])).toEqual([sharedConflict, group2OnlyConflict]);
    expect(await fetchClusterCrossGroupConflicts(ds, [3])).toEqual([]);
    expect(crossGroupConflicts).toHaveBeenCalledTimes(1);
  });

  it("splits uncached group IDs into chunks of at most 256 per RPC request", async () => {
    const ids = Array.from({ length: 600 }, (_, i) => i + 1);
    const crossGroupConflicts = vi.fn().mockImplementation((chunk: readonly number[]) => {
      if (chunk.includes(550)) {
        return Promise.resolve([
          {
            fileId: 5500,
            path: "/v/5500.mp4",
            memberships: [
              { groupId: 550, trust: "EXACT", isBest: false },
              { groupId: 9999, trust: "EXACT", isBest: true },
            ],
          },
        ]);
      }
      return Promise.resolve([]);
    });
    const ds = { crossGroupConflicts } as unknown as DataSource;

    const result = await fetchClusterCrossGroupConflicts(ds, [...ids, 1, 2]);
    expect(crossGroupConflicts).toHaveBeenCalledTimes(3);
    expect(crossGroupConflicts.mock.calls[0][0]).toHaveLength(256);
    expect(crossGroupConflicts.mock.calls[1][0]).toHaveLength(256);
    expect(crossGroupConflicts.mock.calls[2][0]).toHaveLength(88);
    expect(result.map((c) => c.fileId)).toEqual([5500]);
  });

  it("keeps a whole just-fetched batch cached instead of evicting it", async () => {
    const ids = Array.from({ length: CROSS_GROUP_CONFLICTS_BATCH_SIZE }, (_, i) => i + 1);
    const crossGroupConflicts = vi.fn().mockResolvedValue([]);
    const ds = { crossGroupConflicts } as unknown as DataSource;

    await fetchClusterCrossGroupConflicts(ds, ids);
    await fetchClusterCrossGroupConflicts(ds, ids);
    expect(crossGroupConflicts).toHaveBeenCalledTimes(1);
    expect(MAX_CACHED_CONFLICTS).toBeGreaterThanOrEqual(CROSS_GROUP_CONFLICTS_BATCH_SIZE * 2);
  });

  it("propagates errors when any batch chunk fails and clears in-flight state for retry", async () => {
    const ids = Array.from({ length: 300 }, (_, i) => i + 1);
    const crossGroupConflicts = vi
      .fn()
      .mockResolvedValueOnce([])
      .mockRejectedValueOnce(new Error("chunk 2 failed"))
      .mockResolvedValueOnce([
        {
          fileId: 777,
          path: "/v/777.mp4",
          memberships: [
            { groupId: 280, trust: "EXACT", isBest: false },
            { groupId: 900, trust: "EXACT", isBest: true },
          ],
        },
      ]);
    const ds = { crossGroupConflicts } as unknown as DataSource;

    await expect(fetchClusterCrossGroupConflicts(ds, ids)).rejects.toThrow("chunk 2 failed");

    // Failed chunk IDs are not poisoned in cache/inFlight; retrying fetches them cleanly.
    const retried = await fetchClusterCrossGroupConflicts(ds, [280]);
    expect(retried.map((c) => c.fileId)).toEqual([777]);
  });

  it("clearing cache causes subsequent requests to re-fetch", async () => {
    const crossGroupConflicts = vi.fn().mockResolvedValue([mockConflict]);
    const ds = { crossGroupConflicts } as unknown as DataSource;

    await fetchClusterCrossGroupConflicts(ds, [1]);
    expect(crossGroupConflicts).toHaveBeenCalledTimes(1);

    clearCrossGroupConflictsCache();

    await fetchClusterCrossGroupConflicts(ds, [1]);
    expect(crossGroupConflicts).toHaveBeenCalledTimes(2);
  });

  it("does not poison cache when an in-flight request resolves after clearCrossGroupConflictsCache", async () => {
    let resolveStale!: (v: CrossGroupConflict[]) => void;
    const stalePromise = new Promise<CrossGroupConflict[]>((resolve) => {
      resolveStale = resolve;
    });
    const crossGroupConflicts = vi
      .fn()
      .mockReturnValueOnce(stalePromise)
      .mockResolvedValueOnce([]);
    const ds = { crossGroupConflicts } as unknown as DataSource;

    const firstCall = fetchClusterCrossGroupConflicts(ds, [1]);
    clearCrossGroupConflictsCache();

    resolveStale([mockConflict]);
    await firstCall;

    const fresh = await fetchClusterCrossGroupConflicts(ds, [1]);
    expect(crossGroupConflicts).toHaveBeenCalledTimes(2);
    expect(fresh).toEqual([]);
  });

  it("keys entries by groups revision so same-revision lookups hit and newer revisions refetch", async () => {
    const updatedConflict: CrossGroupConflict = {
      fileId: 42,
      path: "/v/42.mp4",
      memberships: [
        { groupId: 1, trust: "EXACT", isBest: false },
        { groupId: 5, trust: "VERY_LIKELY", isBest: true },
      ],
    };
    const crossGroupConflicts = vi
      .fn()
      .mockResolvedValueOnce([mockConflict])
      .mockResolvedValueOnce([updatedConflict]);
    const ds = { crossGroupConflicts } as unknown as DataSource;

    expect(await fetchClusterCrossGroupConflicts(ds, [1], 10)).toEqual([mockConflict]);
    expect(await fetchClusterCrossGroupConflicts(ds, [1], 10)).toEqual([mockConflict]);
    expect(crossGroupConflicts).toHaveBeenCalledTimes(1);

    // Advancing revision refetches without needing an explicit clear.
    expect(await fetchClusterCrossGroupConflicts(ds, [1], 11)).toEqual([updatedConflict]);
    expect(await fetchClusterCrossGroupConflicts(ds, [1], 11)).toEqual([updatedConflict]);
    expect(crossGroupConflicts).toHaveBeenCalledTimes(2);
  });

  it("does not cache an older revision response that resolves after a newer revision", async () => {
    let resolveRev1!: (v: CrossGroupConflict[]) => void;
    const rev1Promise = new Promise<CrossGroupConflict[]>((resolve) => {
      resolveRev1 = resolve;
    });
    const crossGroupConflicts = vi
      .fn()
      .mockReturnValueOnce(rev1Promise)
      .mockResolvedValueOnce([]);
    const ds = { crossGroupConflicts } as unknown as DataSource;

    const p1 = fetchClusterCrossGroupConflicts(ds, [1], 1);
    const p2 = fetchClusterCrossGroupConflicts(ds, [1], 2);
    expect(await p2).toEqual([]);

    resolveRev1([mockConflict]);
    expect(await p1).toEqual([mockConflict]);

    // Revision 2 stays cached and unpoisoned.
    expect(await fetchClusterCrossGroupConflicts(ds, [1], 2)).toEqual([]);
    expect(crossGroupConflicts).toHaveBeenCalledTimes(2);
  });

  it("resets cache when a lower revision arrives after DB recreation instead of treating responses as superseded", async () => {
    const afterRecreate: CrossGroupConflict = {
      fileId: 50,
      path: "/v/50.mp4",
      memberships: [
        { groupId: 1, trust: "EXACT", isBest: false },
        { groupId: 7, trust: "EXACT", isBest: true },
      ],
    };
    const crossGroupConflicts = vi
      .fn()
      .mockResolvedValueOnce([mockConflict])
      .mockResolvedValueOnce([afterRecreate]);
    const ds = { crossGroupConflicts } as unknown as DataSource;

    expect(await fetchClusterCrossGroupConflicts(ds, [1], 10)).toEqual([mockConflict]);
    expect(crossGroupConflicts).toHaveBeenCalledTimes(1);

    // Lower revision (DB recreated at rev 1) resets the cache and caches the new result.
    expect(await fetchClusterCrossGroupConflicts(ds, [1], 1)).toEqual([afterRecreate]);
    expect(await fetchClusterCrossGroupConflicts(ds, [1], 1)).toEqual([afterRecreate]);
    expect(crossGroupConflicts).toHaveBeenCalledTimes(2);
  });
});
