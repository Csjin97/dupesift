import { describe, expect, it } from "vitest";
import type { ClusterChanges, DataSource } from "../data/datasource";
import type { ContentCluster } from "./types";
import { IpcValidationError, validateClusterChanges, validateClusterPage } from "../ipc/validate";
import { applyClusterChanges, readClusterPrefix } from "./cluster-changes";
import { mergeStable } from "./cluster";

const row = (clusterId: number): ContentCluster => ({
  clusterId, bestFileId: clusterId, representativeTrust: "EXACT", members: [],
});
const a = "a".repeat(64);
const b = "b".repeat(64);
const previous = {
  view: { token: a, revision: 4, total: 3 },
  rows: [row(1), row(2), row(3)],
};
const delta: Extract<ClusterChanges, { kind: "delta" }> = {
  kind: "delta", base: a, token: b, revision: 5, total: 3,
  counts: { all: 3, exact: 3, veryLikely: 0, possible: 0, unreviewed: 3, hold: 0, done: 0 },
  removed: [2], upserts: [{ index: 0, summary: row(4) }],
};

describe("cluster changes", () => {
  it("reconstructs full order and total across removal, re-entry, splits and merges", () => {
    let state = previous;
    const cases: [number[], number[], number[]][] = [
      [[4, 1, 3], [2], [4]],
      [[4, 2, 1, 3], [], [2]],
      [[5, 2, 6, 1, 3], [4], [5, 6]],
      [[7, 2, 3], [5, 6, 1], [7]],
      [[], [7, 2, 3], []],
    ];
    for (const [ids, removed, added] of cases) {
      const full = ids.map(row);
      const change = {
        ...delta, base: state.view.token, token: state.view.token === a ? b : a,
        revision: state.view.revision + 1, total: full.length, removed,
        upserts: added.map((id) => ({ index: ids.indexOf(id), summary: row(id) })),
      };
      const updated = applyClusterChanges(state, change);
      expect(updated?.rows).toEqual(full);
      expect(updated?.view?.total).toBe(full.length);
      expect(mergeStable(state.rows, updated!.rows)).toEqual(mergeStable(state.rows, full));
      state = { rows: updated!.rows, view: updated!.view! };
    }
  });

  it("accepts unchanged, preserves ties and maps a changed row at its final rank", () => {
    expect(applyClusterChanges(previous, { kind: "unchanged", base: a })).toBe(previous);
    const moved = { ...row(3), introOutro: true };
    expect(applyClusterChanges(previous, { ...delta, removed: [], upserts: [{ index: 0, summary: moved }] })?.rows)
      .toEqual([moved, row(1), row(2)]);
  });

  it("rejects partial windows without limit, reset, token loss, reversed replies, impossible ranks and totals", () => {
    expect(applyClusterChanges({ rows: [] }, delta)).toBeNull();
    expect(applyClusterChanges({ ...previous, rows: [row(1)] }, delta)).toBeNull();
    expect(applyClusterChanges(previous, { kind: "reset" })).toBeNull();
    const next = applyClusterChanges(previous, delta)!;
    expect(applyClusterChanges(next, delta)).toBeNull();
    for (const invalid of [
      { revision: 3 }, { revision: 6 }, { base: b }, { token: a }, { total: 2 },
      { removed: [2, 2] }, { removed: [20] }, { removed: [4] },
      { upserts: [{ index: 3, summary: row(4) }] },
      { upserts: [...delta.upserts, ...delta.upserts] },
    ]) expect(applyClusterChanges(previous, { ...delta, ...invalid })).toBeNull();
    expect(previous.rows.map((r) => r.clusterId)).toEqual([1, 2, 3]);
  });

  it("applies partial-window prefix deltas (upsert into prefix, removal, reorder, shrink) and rejects bad tokens/limits", () => {
    const partial = {
      view: { token: a, revision: 4, total: 10 },
      rows: [row(1), row(2), row(3)],
    };
    // Unchanged partial window keeps rows and full total.
    expect(applyClusterChanges(partial, { kind: "unchanged", base: a }, 3)).toBe(partial);

    // Upsert into prefix + removal pushing old tail out: keeps length capped at 3 and updates full total to 11.
    const entered = applyClusterChanges(
      partial,
      { ...delta, total: 11, removed: [3], upserts: [{ index: 0, summary: row(99) }] },
      3,
    );
    expect(entered?.rows.map((r) => r.clusterId)).toEqual([99, 1, 2]);
    expect(entered?.view).toEqual({ token: b, revision: 5, total: 11 });

    // Reorder inside prefix: modified row 2 moves to index 0 while row 1 and 99 stay.
    const moved = { ...row(2), introOutro: true };
    const reordered = applyClusterChanges(
      entered!,
      { ...delta, base: b, token: a, revision: 6, total: 11, removed: [], upserts: [{ index: 0, summary: moved }] },
      3,
    );
    expect(reordered?.rows).toEqual([moved, row(99), row(1)]);
    expect(reordered?.view?.total).toBe(11);

    // Total shrinks below held prefix limit: rows shrink to new total.
    const shrunk = applyClusterChanges(
      reordered!,
      { ...delta, base: a, token: b, revision: 7, total: 2, removed: [1], upserts: [] },
      3,
    );
    expect(shrunk?.rows).toEqual([moved, row(99)]);
    expect(shrunk?.view?.total).toBe(2);

    // Rejects mismatched token, reset, out-of-prefix index, and invalid limits.
    expect(applyClusterChanges(partial, { ...delta, base: b, total: 10 }, 3)).toBeNull();
    expect(applyClusterChanges(partial, { kind: "reset" }, 3)).toBeNull();
    expect(
      applyClusterChanges(partial, { ...delta, total: 10, removed: [3], upserts: [{ index: 3, summary: row(4) }] }, 3),
    ).toBeNull();
    expect(applyClusterChanges(partial, { ...delta, total: 10 }, 0)).toBeNull();
    expect(applyClusterChanges(partial, { ...delta, total: 10 }, 4)).toBeNull();
    expect(applyClusterChanges(partial, { ...delta, total: 10 }, 1.5)).toBeNull();
  });

  it("retries a torn 10,001 row prefix and fails closed on repeated expiry", async () => {
    const offsets: number[] = [];
    let expire = false;
    const source = {
      async listClusters({ offset, limit, onView: capture }) {
        offsets.push(offset);
        capture?.({ token: (expire ? offset === 0 : offsets.length === 1) ? a : b, revision: 4, total: 10001 });
        return Array.from({ length: limit }, (_, i) => row(offset + i + 1));
      },
    } satisfies Pick<DataSource, "listClusters">;
    const result = await readClusterPrefix(source, {}, 10001, 10000);
    expect(result.rows).toHaveLength(10001);
    expect(result.view?.token).toBe(b);
    expect(offsets).toEqual([0, 10000, 0, 10000]);
    expire = true;
    await expect(readClusterPrefix(source, {}, 10001, 10000)).rejects.toThrow("expired");
  });

  it("rejects malformed wire fields before publication", () => {
    const raw = { kind: "delta", base_token: a, next_token: b, revision: 5, total: 0,
      removed_ids: [1], upserts: [], tab_counts: { all: 0, exact: 0, very_likely: 0, possible: 0, unreviewed: 0, hold: 1, done: 0 } };
    expect(validateClusterChanges(raw).kind).toBe("delta");
    for (const invalid of [{ kind: "future" }, { base_token: "" }, { total: -1 }, { revision: 0.5 },
      { removed_ids: [0] }, { upserts: [{}] }, { tab_counts: {} }]) {
      expect(() => validateClusterChanges({ ...raw, ...invalid })).toThrow(IpcValidationError);
    }
    expect(() => validateClusterPage({ items: [], revision: 5, total: 0 })).toThrow(IpcValidationError);
  });
});
