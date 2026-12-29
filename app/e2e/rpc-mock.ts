import { createHash } from "node:crypto";
import type { Page } from "@playwright/test";
import { EXPECTED_PING } from "./fixtures";

// Stateful RPC mock in wire format for specs that browse the review list. Replaces the removed in-app
// `?mock=1` data source; works against the dev server and the production build alike.
const TRUSTS = ["Exact", "VeryLikely", "Possible"] as const;
type WireTrust = (typeof TRUSTS)[number];
type Decision = "keep_both" | "hold" | "not_duplicate";

interface MockFile { file_id: number; path: string; size_bytes: number; duration_ms: number }
interface MockCluster { id: number; trust: WireTrust; files: MockFile[]; matchRate?: number }

export interface MockMissingHold {
  dir_key: string;
  dir_path: string;
  file_count: number;
  revision: number;
  first_seen_at: number;
  last_seen_at: number;
  last_online_at: number | null;
}

export interface MockRedownload {
  file_id: number;
  path: string;
  size_bytes: number;
  deleted_at: number;
  deleted_path: string;
}

export interface MockCrossGroupConflict {
  file_id: number;
  path: string;
  memberships: Array<{
    group_id: number;
    trust: WireTrust;
    is_best: boolean;
  }>;
}

const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64",
);

function makeClusters(count: number, partialClipCount = 2): MockCluster[] {
  let nextFile = 1;
  return Array.from({ length: count }, (_, i) => {
    const id = i + 1;
    const trust = TRUSTS[i % 3];
    const durations = trust === "Possible"
      ? [600_000, ...Array.from({ length: partialClipCount }, (_, j) => j % 2 ? 300_000 : 200_000)]
      : [120_000, 120_000];
    const files = durations.map((duration_ms) => {
      const file_id = nextFile++;
      return { file_id, path: `/synthetic/c${id}/f${file_id}.mp4`, size_bytes: 1_000_000 + file_id, duration_ms };
    });
    // Distinct clip match rates for Possible clusters so match_rate_desc / match_rate_asc can be tested.
    const matchRate = trust === "Possible" ? ((((i / 3) | 0) % 5) + 5) / 10 : undefined;
    return { id, trust, files, matchRate };
  });
}

function wireGroupBest(groupId: number, bestId: number | null, minSizeId: number | null) {
  return [{
    group_id: groupId,
    by_mode: {
      archival: bestId,
      space_saving: bestId,
      max_quality: bestId,
      min_size: minSizeId,
      compatible: bestId,
      max_resolution: bestId,
    },
    reason_by_mode: {
      archival: bestId !== null ? "size" : null,
      space_saving: bestId !== null ? "size" : null,
      max_quality: bestId !== null ? "size" : null,
      min_size: minSizeId !== null ? "size" : null,
      compatible: bestId !== null ? "size" : null,
      max_resolution: bestId !== null ? "size" : null,
    },
  }];
}

function wireCluster(
  c: MockCluster,
  status: string,
  extraSimilarByFileId?: ReadonlyMap<number, number>,
) {
  const bestId = c.trust === "Possible" ? null : c.files[0].file_id;
  const minSizeId = c.trust === "Possible" ? null : c.files[0].file_id;
  return {
    cluster_id: c.id, learned_grades: [], representative_trust: c.trust, best_file_id: bestId,
    group_best: wireGroupBest(c.id, bestId, minSizeId),
    member_count: c.files.length, member_trust_levels: [c.trust], intro_outro: false, review_status: status,
    members: c.files.map((f, i) => ({
      trust: c.trust, group_id: c.id, extra_similar_count: extraSimilarByFileId?.get(f.file_id) ?? 0,
      file: { file_id: f.file_id, path: f.path, size_bytes: f.size_bytes, width: 1920, height: 1080, duration_ms: f.duration_ms,
        bitrate_bps: 1000, codec: "h264", container: "mp4", is_best: c.trust !== "Possible" && i === 0, thumbnail: null,
        thumbnail_revision: "synthetic-v3-representative" },
    })),
  };
}

function wireOverlaps(c: MockCluster) {
  if (c.trust !== "Possible") return [];
  const [source, ...clips] = c.files;
  return clips.map((clip, i) => {
    const startMs = 60_000 * (i % 2 + 1);
    const clipStartMs = 5_000 * (i % 2 + 1); // differs from startMs: focusing the clip reframes the range
    const len = clip.duration_ms - clipStartMs;
    return {
      clip_file_id: clip.file_id, source_file_id: source.file_id, matched_scenes: 8 + (i % 2), clip_scenes: 10,
      start_ms: startMs, end_ms: startMs + len, clip_start_ms: clipStartMs, clip_end_ms: clipStartMs + len, intro_outro: false,
    };
  });
}

export function wireSettings() {
  return {
    scan_folders: ["/synthetic/library"], exclude_rules: [], auto_index: true, run_on_boot: false,
    cpu_throttle: "balanced", best_copy_mode: "archival", idle_worker_count: null, cpu_cores: 4,
    indexing_enabled: true, hwaccel_decode: false, gpu_inference: false, hwaccel_device: null, decode_file_budget_minutes: 5,
    folder_match_mode: "all", learned_analysis_enabled: false, log_level: null as string | null,
    log_filter: { default_level: "info", env_default_level: null as string | null, has_operator_directives: false },
  };
}

/** Routes /api/rpc/* and /api/thumbnail/* with `count` clusters; decisions move clusters between review tabs. */
export async function mockRpc(
  page: Page,
  count = 120,
  options?: {
    missingHolds?: MockMissingHold[];
    redownloads?: MockRedownload[];
    conflicts?: MockCrossGroupConflict[];
    onCrossGroupConflicts?: (groupIds: number[]) => void;
    comparisonEvidence?: "scene" | "learned" | "static_caution" | "none" | "error";
    partialClipCount?: number;
    extraSimilarByFileId?: ReadonlyMap<number, number>;
  },
): Promise<void> {
  const clusters = makeClusters(count, options?.partialClipCount);
  const decisions = new Map<number, Decision>();
  let revision = 1;
  let previousDecisions: Map<number, Decision> | null = null;
  let settings = wireSettings();
  let missingHolds: MockMissingHold[] = options?.missingHolds ? [...options.missingHolds] : [];
  let redownloads: MockRedownload[] = options?.redownloads ? [...options.redownloads] : [];
  let kept: MockRedownload[] = [];
  let nextBatchId = 1;
  let lastDeleteBatch: { id: number; rows: MockRedownload[] } | null = null;
  const statusIn = (dec: ReadonlyMap<number, Decision>, c: MockCluster) => {
    const d = dec.get(c.id);
    return d === undefined ? "Unreviewed" : d === "hold" ? "Hold" : "Done";
  };
  const visibleIn = (dec: ReadonlyMap<number, Decision>, trust: string | null, review: string | null) =>
    clusters.filter((c) => dec.get(c.id) !== "not_duplicate"
      && (!trust || c.trust === trust)
      && (!review || statusIn(dec, c).toLowerCase() === review));
  const status = (c: MockCluster) => statusIn(decisions, c);
  const visible = (trust: string | null, review: string | null) => visibleIn(decisions, trust, review);
  const viewToken = (
    rev: number,
    trust: string | null,
    review: string | null,
    search: unknown,
    sort: unknown,
  ) =>
    createHash("sha256")
      .update(
        JSON.stringify([
          rev,
          trust ?? null,
          review ?? null,
          typeof search === "string" ? search.trim() : "",
          sort ?? null,
        ]),
      )
      .digest("hex");
  const tabCountsFor = (trust: string | null, rev: string) => ({
    all: visible(null, rev).length,
    exact: visible("Exact", rev).length,
    very_likely: visible("VeryLikely", rev).length,
    possible: visible("Possible", rev).length,
    unreviewed: visible(trust, "unreviewed").length,
    hold: visible(trust, "hold").length,
    done: visible(trust, "done").length,
  });
  const mutateDecisions = (apply: () => void) => {
    previousDecisions = new Map(decisions);
    apply();
    revision += 1;
  };
  // Mirrors the server: path substring or exact cluster id, then members / max size / reclaimable descending.
  const searched = (list: MockCluster[], search: unknown, sort: unknown) => {
    const q = typeof search === "string" ? search.trim().toLowerCase() : "";
    const hits = q
      ? list.filter((c) => String(c.id) === q || c.files.some((f) => f.path.toLowerCase().includes(q)))
      : list;
    const maxSize = (c: MockCluster) => Math.max(...c.files.map((f) => f.size_bytes));
    const reclaimable = (c: MockCluster) => {
      if (c.files.length <= 1) return 0;
      const total = c.files.reduce((s, f) => s + f.size_bytes, 0);
      const bestSize = c.trust === "Possible" ? maxSize(c) : c.files[0].size_bytes;
      return Math.max(0, total - bestSize);
    };
    if (sort === "members") return hits.toSorted((a, b) => b.files.length - a.files.length);
    if (sort === "max_size") return hits.toSorted((a, b) => maxSize(b) - maxSize(a));
    if (sort === "reclaimable") return hits.toSorted((a, b) => reclaimable(b) - reclaimable(a));
    if (sort === "match_rate_desc" || sort === "match_rate_asc") {
      const desc = sort === "match_rate_desc";
      return hits.toSorted((a, b) => {
        if (a.matchRate === undefined && b.matchRate === undefined) return 0;
        if (a.matchRate === undefined) return 1;
        if (b.matchRate === undefined) return -1;
        return desc ? b.matchRate - a.matchRate : a.matchRate - b.matchRate;
      });
    }
    return hits;
  };
  const clusterOf = (fileIds: number[]) => clusters.find((c) => c.files.some((f) => fileIds.includes(f.file_id)));

  await page.route("**/api/thumbnail/*", (route) => route.fulfill({ status: 200, contentType: "image/png", body: PNG }));
  await page.route("**/api/rpc/*", async (route) => {
    const command = route.request().url().split("/").pop();
    const body = route.request().postDataJSON() ?? {};
    let out: unknown = [];
    switch (command) {
      case "ping_daemon": out = EXPECTED_PING; break;
      case "engine_status": out = { state: "running", matching: false, message: null, ffmpeg_available: true, db_accessible: true }; break;
      case "get_settings": out = settings; break;
      case "set_settings": {
        settings = { ...settings, ...body.settings,
          log_filter: { ...settings.log_filter, default_level: body.settings.log_level ?? "info" } };
        out = settings;
        break;
      }
      case "daemon_progress": out = { pending: 0, running: 0, done: count, failed: 0, run_state: "idle", groups_revision: revision, missing_holds: missingHolds.length }; break;
      case "list_missing_holds":
        out = missingHolds;
        break;
      case "resolve_missing_hold": {
        const dirKey = body.dir_key;
        const revision = body.revision;
        const target = missingHolds.find((h) => h.dir_key === dirKey);
        if (!target || (revision !== undefined && target.revision !== revision)) {
          await route.fulfill({
            status: 400,
            json: {
              error: "missing hold changed; reload the list",
              code: "MISSING_HOLD_STALE",
              params: {},
            },
          });
          return;
        }
        missingHolds = missingHolds.filter((h) => h.dir_key !== dirKey);
        out = "missing hold resolved";
        break;
      }
      case "list_redownloads":
        out = redownloads;
        break;
      case "count_redownloads":
        out = redownloads.length;
        break;
      case "suggest_relocation":
        out = { accepted: true, detail: "", code: "RELOCATE_NO_SUGGESTION", params: {} };
        break;
      case "delete_redownloaded": {
        const ids: number[] = body.file_ids ?? [];
        const removed = redownloads.filter((r) => ids.includes(r.file_id));
        redownloads = redownloads.filter((r) => !ids.includes(r.file_id));
        // Like the server (IPC v68), a trash delete returns the journal batch that undo must name.
        const batchId = removed.length > 0 && !body.permanent ? nextBatchId++ : null;
        if (batchId !== null) lastDeleteBatch = { id: batchId, rows: removed };
        out = {
          ok: removed.length > 0, removed_file_ids: removed.map((r) => r.file_id),
          reclaimed_bytes: removed.reduce((s, r) => s + r.size_bytes, 0), detail: "", reject_code: null, code: null, params: {},
          batch_id: batchId,
        };
        break;
      }
      case "undo_last_delete": {
        const batch = lastDeleteBatch;
        if (!batch || body.batchId !== batch.id) {
          out = { ok: false, group_id: null, restored_file_ids: [], missing_paths: [], code: lastDeleteBatch ? "UNDO_BATCH_SUPERSEDED" : "UNDO_NO_HISTORY", params: {}, detail: "" };
          break;
        }
        lastDeleteBatch = null;
        redownloads = [...redownloads, ...batch.rows];
        out = { ok: true, group_id: null, restored_file_ids: batch.rows.map((r) => r.file_id), missing_paths: [], code: null, params: {}, detail: "" };
        break;
      }
      case "keep_redownloads": {
        const ids: number[] = Array.isArray(body.file_ids) ? body.file_ids : [];
        kept = redownloads.filter((r) => ids.includes(r.file_id));
        redownloads = redownloads.filter((r) => !ids.includes(r.file_id));
        out = { files: kept.length, undo_token: "a".repeat(64) };
        break;
      }
      case "undo_keep_redownloads": {
        redownloads = [...kept, ...redownloads];
        kept = [];
        out = "ok";
        break;
      }
      case "cluster_stats": {
        const list = searched(visible(body.trust ?? null, body.review ?? null), body.search, null);
        out = { cluster_count: list.length, reclaimable_bytes: list.reduce((s, c) => s + c.files[0].size_bytes, 0) };
        break;
      }
      case "cluster_tab_counts": {
        const trust = body.trust ?? null;
        const rev = body.review ?? "unreviewed";
        out = tabCountsFor(trust, rev);
        break;
      }
      case "list_clusters": {
        const trust = body.trust ?? null;
        const review = body.review ?? null;
        const offset = body.offset ?? 0;
        const limit = body.limit ?? 30;
        const all = searched(visible(trust, review), body.search, body.sort);
        const items = all.slice(offset, offset + limit).map((c) => ({
          ...wireCluster(c, status(c), options?.extraSimilarByFileId),
          ...(options?.comparisonEvidence === "learned" && c.trust === "Possible" ? { origin: "learned" } : {}),
        }));
        out = body.with_view && review
          ? {
              view_token: viewToken(revision, trust, review, body.search, body.sort),
              revision,
              total: all.length,
              items,
            }
          : items;
        break;
      }
      case "cluster_changes": {
        const trust = body.trust ?? null;
        const review = body.review ?? null;
        const baseToken = typeof body.base_token === "string" ? body.base_token : "";
        const nextToken = viewToken(revision, trust, review, body.search, body.sort);
        if (!review) {
          out = { kind: "reset", reason: "no_compatible_delta" };
          break;
        }
        if (baseToken === nextToken) {
          out = { kind: "unchanged", base_token: baseToken };
          break;
        }
        const prevToken = viewToken(revision - 1, trust, review, body.search, body.sort);
        if (!previousDecisions || baseToken !== prevToken) {
          out = { kind: "reset", reason: "no_compatible_delta" };
          break;
        }
        const toWire = (dec: ReadonlyMap<number, Decision>, c: MockCluster) => ({
          ...wireCluster(c, statusIn(dec, c), options?.extraSimilarByFileId),
          ...(options?.comparisonEvidence === "learned" && c.trust === "Possible" ? { origin: "learned" } : {}),
        });
        const beforeAll = searched(visibleIn(previousDecisions, trust, review), body.search, body.sort);
        const afterAll = searched(visibleIn(decisions, trust, review), body.search, body.sort);
        const lim = typeof body.limit === "number" ? body.limit : null;
        const beforeRows = (lim === null ? beforeAll : beforeAll.slice(0, lim)).map((c) => toWire(previousDecisions!, c));
        const afterRows = (lim === null ? afterAll : afterAll.slice(0, lim)).map((c) => toWire(decisions, c));
        const ranks = new Map(beforeRows.map((row, idx) => [row.cluster_id, { rank: idx, json: JSON.stringify(row) }]));
        const upserts: { index: number; summary: ReturnType<typeof wireCluster> }[] = [];
        let lastRank = -1;
        let reset = false;
        for (let idx = 0; idx < afterRows.length; idx += 1) {
          const row = afterRows[idx];
          const prev = ranks.get(row.cluster_id);
          if (prev) {
            ranks.delete(row.cluster_id);
            if (prev.json === JSON.stringify(row)) {
              if (prev.rank <= lastRank) {
                reset = true;
                break;
              }
              lastRank = prev.rank;
              continue;
            }
          }
          upserts.push({ index: idx, summary: row });
        }
        out = reset
          ? { kind: "reset", reason: "no_compatible_delta" }
          : {
              kind: "delta",
              base_token: baseToken,
              next_token: nextToken,
              revision,
              total: afterAll.length,
              tab_counts: tabCountsFor(trust, review),
              removed_ids: [...ranks.keys()].sort((a, b) => a - b),
              upserts,
            };
        break;
      }
      case "cluster_locate": {
        const groupId = typeof body.groupId === "number" ? body.groupId : body.group_id;
        const reviews: string[] = Array.isArray(body.reviews) ? body.reviews : [];
        let found: { review: string; index: number; total: number; view_token: string; revision: number } | null = null;
        for (const rev of reviews) {
          const list = visible(null, rev);
          const index = list.findIndex((c) => c.id === groupId);
          if (index >= 0) {
            found = {
              review: rev,
              index,
              total: list.length,
              view_token: viewToken(revision, null, rev, null, null),
              revision,
            };
            break;
          }
        }
        out = found;
        break;
      }
      case "set_review_decision": {
        const c = clusterOf(body.file_ids ?? []);
        if (c) mutateDecisions(() => { decisions.set(c.id, body.decision as Decision); });
        out = "review decision updated";
        break;
      }
      case "clear_review_decision": {
        const c = clusterOf(body.file_ids ?? []);
        if (c) mutateDecisions(() => { decisions.delete(c.id); });
        out = "review decision cleared";
        break;
      }
      case "bulk_set_review_decision": {
        const groups: number[][] = Array.isArray(body.groups) ? body.groups : [];
        mutateDecisions(() => {
          for (const fileIds of groups) {
            const c = clusterOf(fileIds);
            if (c) decisions.set(c.id, body.decision as Decision);
          }
        });
        out = "review decisions updated";
        break;
      }
      case "bulk_clear_review_decision": {
        const groups: number[][] = Array.isArray(body.groups) ? body.groups : [];
        mutateDecisions(() => {
          for (const fileIds of groups) {
            const c = clusterOf(fileIds);
            if (c) decisions.delete(c.id);
          }
        });
        out = "review decisions cleared";
        break;
      }
      case "review_pair_decisions": {
        // The mock keeps one decision per cluster, so every member pair carries it.
        const wire = { keep_both: "KeepBoth", hold: "Hold", not_duplicate: "NotDuplicate" } as const;
        const groups: number[][] = Array.isArray(body.groups) ? body.groups : [];
        out = groups.flatMap((fileIds) => {
          const c = clusterOf(fileIds);
          const d = c && decisions.get(c.id);
          if (!d) return [];
          const ids = [...fileIds].sort((a, b) => a - b);
          return ids.flatMap((a, i) =>
            ids.slice(i + 1).map((b) => ({ file_a: a, file_b: b, decision: wire[d] })),
          );
        });
        break;
      }
      case "restore_review_decisions": {
        const local = { KeepBoth: "keep_both", Hold: "hold", NotDuplicate: "not_duplicate" } as const;
        const groups: number[][] = Array.isArray(body.groups) ? body.groups : [];
        const pairs: { file_a: number; file_b: number; decision: keyof typeof local }[] =
          Array.isArray(body.decisions) ? body.decisions : [];
        mutateDecisions(() => {
          for (const fileIds of groups) {
            const c = clusterOf(fileIds);
            if (!c) continue;
            const pair = pairs.find((p) => fileIds.includes(p.file_a) && fileIds.includes(p.file_b));
            if (pair) decisions.set(c.id, local[pair.decision]);
            else decisions.delete(c.id);
          }
        });
        out = "review decisions restored";
        break;
      }
      case "partial_overlaps":
        out = clusters.filter((c) => (body.groupIds ?? []).includes(c.id)).flatMap(wireOverlaps);
        break;
      case "cross_group_conflicts": {
        // Mirrors server rpc.rs: accepts groupIds array (or legacy single groupId).
        const requestedIds: number[] = Array.isArray(body.groupIds)
          ? body.groupIds
          : typeof body.groupId === "number"
            ? [body.groupId]
            : [];
        options?.onCrossGroupConflicts?.(requestedIds);
        const requestedSet = new Set(requestedIds);
        const allConflicts = options?.conflicts ?? [];
        out =
          requestedSet.size > 0
            ? allConflicts.filter((c) => c.memberships.some((m) => requestedSet.has(m.group_id)))
            : [];
        break;
      }
      case "comparison_evidence":
        if (options?.comparisonEvidence === "error") {
          await route.fulfill({ status: 500, json: { error: "synthetic evidence failure" } });
          return;
        }
        out =
          options?.comparisonEvidence === "scene" ||
          options?.comparisonEvidence === "learned" ||
          options?.comparisonEvidence === "static_caution"
            ? {
                left: {
                  file_id: body.left_file_id,
                  timestamp_ms: 2000,
                  thumbnail_revision: "synthetic-v3-left-2000",
                },
                right: {
                  file_id: body.right_file_id,
                  timestamp_ms: 7000,
                  thumbnail_revision: "synthetic-v3-right-7000",
                },
                ...(options.comparisonEvidence === "learned"
                  ? {
                      kind: "learned_alignment",
                      alignment: {
                        left_end_ms: 5000,
                        right_end_ms: 10000,
                        matched_scenes: 3,
                        clip_scenes: 4,
                      },
                    }
                  : { kind: "scene_match" }),
                segments:
                  options.comparisonEvidence === "learned"
                    ? [
                        {
                          left_start_ms: 2000,
                          left_end_ms: 5000,
                          right_start_ms: 7000,
                          right_end_ms: 10000,
                          matched_scenes: 3,
                          total_scenes: 4,
                          intro_outro: false,
                        },
                      ]
                    : [
                        {
                          left_start_ms: 2000,
                          left_end_ms: 42000,
                          right_start_ms: 7000,
                          right_end_ms: 47000,
                          matched_scenes: 5,
                          total_scenes: 6,
                          intro_outro: false,
                        },
                        {
                          left_start_ms: 70000,
                          left_end_ms: 100000,
                          right_start_ms: 60000,
                          right_end_ms: 90000,
                          matched_scenes: 4,
                          total_scenes: 4,
                          intro_outro: false,
                        },
                      ],
                summary: {
                  picture_source: options.comparisonEvidence === "learned" ? "learned" : "phash",
                  matched_scenes: options.comparisonEvidence === "learned" ? 3 : 9,
                  total_scenes: options.comparisonEvidence === "learned" ? 4 : 10,
                  audio_status:
                    options.comparisonEvidence === "static_caution" ? "mismatch" : "confirmed",
                  audio_similarity_x1000:
                    options.comparisonEvidence === "static_caution" ? 180 : 910,
                  continuity:
                    options.comparisonEvidence === "learned" ? "continuous" : "fragmented",
                  max_gap_ms: options.comparisonEvidence === "learned" ? 0 : 28000,
                  static_background_caution: options.comparisonEvidence === "static_caution",
                },
                differing_scenes:
                  options.comparisonEvidence === "static_caution"
                    ? [
                        {
                          left_timestamp_ms: 55000,
                          right_timestamp_ms: 52000,
                          left_thumbnail_revision: "synthetic-diff-l0",
                          right_thumbnail_revision: "synthetic-diff-r0",
                        },
                        {
                          left_timestamp_ms: 110000,
                          right_timestamp_ms: 95000,
                          left_thumbnail_revision: "synthetic-diff-l1",
                          right_thumbnail_revision: "synthetic-diff-r1",
                        },
                      ]
                    : [],
              }
            : null;
        break;
    }
    await route.fulfill({ json: out });
  });
}
