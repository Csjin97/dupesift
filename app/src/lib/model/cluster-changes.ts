import type { ClusterChanges, ClusterFilter, ClusterView, DataSource, GroupPageQuery } from "../data/datasource";
import type { ContentCluster } from "./types";
import { fetchPrefix } from "./progress";

export interface ClusterWindow {
  view?: ClusterView;
  rows: ContentCluster[];
}

export async function readClusterPage(source: Pick<DataSource, "listClusters">, query: GroupPageQuery): Promise<ClusterWindow> {
  let view: ClusterView | undefined;
  const rows = await source.listClusters({ ...query, onView: (meta) => { view = meta; } });
  return { view, rows };
}

export function sameView(first?: ClusterView, page?: ClusterView): boolean {
  return first?.token === page?.token && first?.revision === page?.revision && first?.total === page?.total;
}

/** Discard a torn prefix and retry once from offset zero. Never publish individual pages. */
export async function readClusterPrefix(
  source: Pick<DataSource, "listClusters">,
  filter: ClusterFilter,
  count: number,
  max: number,
): Promise<ClusterWindow> {
  for (let attempt = 0; attempt < 2; attempt++) {
    let view: ClusterView | undefined;
    let expired = false;
    const rows = await fetchPrefix(count, max, async (offset, limit) => {
      const page = await readClusterPage(source, { ...filter, offset, limit });
      if (offset === 0) view = page.view;
      if (!sameView(view, page.view)) {
        expired = true;
        return [];
      }
      return page.rows;
    });
    if (!expired) return { rows, view };
  }
  throw new Error("Cluster view expired during refresh");
}

/** Rebuild server order in linear time. Display order is merged separately by mergeStable. */
export function applyClusterChanges(
  previous: ClusterWindow,
  change: ClusterChanges,
  limit?: number,
): ClusterWindow | null {
  const { view, rows } = previous;
  if (!view || change.kind === "reset" || change.base !== view.token) return null;
  if (limit === undefined) {
    if (view.total !== rows.length) return null;
  } else if (!Number.isSafeInteger(limit) || limit < 1 || rows.length !== Math.min(limit, view.total)) {
    return null;
  }
  if (change.kind === "unchanged") return previous;
  const { revision, token, total, upserts, removed } = change;
  const expectedLength = limit === undefined ? total : Math.min(limit, total);
  if (revision !== view.revision + 1 || token === view.token || expectedLength > rows.length + upserts.length) {
    return null;
  }
  const skip = new Set(removed);
  if (skip.size !== removed.length) return null;
  let last = -1;
  for (const { index, summary } of upserts) {
    if (index <= last || index >= expectedLength || skip.has(summary.clusterId)) return null;
    skip.add(summary.clusterId);
    last = index;
  }
  const retained = rows.filter((row) => !skip.has(row.clusterId));
  if (retained.length + upserts.length !== expectedLength) return null;
  const known = new Set(rows.map((row) => row.clusterId));
  if (known.size !== rows.length || removed.some((id) => !known.has(id))) return null;
  const next: ContentCluster[] = [];
  let pos = 0;
  for (const { index, summary } of upserts) {
    while (next.length < index) next.push(retained[pos++]);
    next.push(summary);
  }
  while (pos < retained.length) next.push(retained[pos++]);
  return { view: { revision, token, total }, rows: next };
}
