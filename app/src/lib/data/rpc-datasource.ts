
import {
  backupsListRequest,
  backupCancelRestoreRequest,
  backupPreviewRequest,
  backupRestoreRequest,
} from "../ipc/bootstrap";
import { invokeSafe } from "../ipc/rpc";
import {
  IpcValidationError,
  validateActionResult,
  validateProgressSnapshot,
  validateEngineStatus,
  validateClusterStats,
  validateClusterTabCounts,
  validateClusterChanges,
  validateClusterLocation,
  validateClusterPage,
  validateRelocationSuggestion,
  type WireClusterSummary,
  type WireClusterTabCounts,
  type WireLibrarySummary,
  type WireRestorePreview,
  validateClusterSummaryArray,
  validateDeleteResult,
  validateDeleteResultArray,
  validateMissingHolds,
  validateRedownloadCount,
  validateRedownloads,
  validateKept,
  validateUndoResult,
  validateUndoResultArray,
  validateClipOverlapArray,
  validateComparisonEvidence,
  validateFailedTaskArray,
  validateCrossGroupConflictArray,
  validateFolderStatArray,
  validateLearnedEmbeddingsCleared,
  validateOperationArtifactArray,
  validateOperationArtifactCleanupResult,
  validateOperationArtifactPreview,
  validateStringResponse,
  validateReviewPairDecisionArray,
  type WireReviewDecision,
  type WireReviewStatus,
  type WireLowerReviewStatus,
  type WireTrustLevel,
  type WireOperationArtifact,
  type WireClusterMemberDetail,
  type WireCrossGroupConflict,
  type WireDeleteResult,
  type WireFileDetail,
  type WireUndoResult,
} from "../ipc/validate";
import type { ClusterChanges, ClusterFilter, ClusterLocation, ClusterTabCounts, DataSource, DeleteBatchRequest, DeleteOutcome, GroupPageQuery, UndoOutcome } from "./datasource";
import {
  deleteRejectedFallback,
  wireRejectMessage,
} from "../model/delete-messages";
import { formatNumber, t, translateCode, translateServerError } from "../i18n";
import type { DeleteMode } from "../model/safe-delete";
import type {
  BackupLibrarySummary,
  BackupListState,
  CancelRestoreResult,
  ClipOverlap,
  ClusterMember,
  ComparisonFramePair,
  ContentCluster,
  CrossGroupConflict,
  FailedTask,
  FileEntry,
  FolderStat,
  GroupRole,
  OperationArtifact,
  OperationArtifactCleanupResult,
  OperationArtifactPreview,
  MissingHold,
  MissingHoldAction,
  Redownload,
  RelocateFolderOutcome,
  RelocationSuggestion,
  RestorePreview,
  RestoreRequestResult,
  ProgressSnapshot,
  ReviewDecision,
  ReviewPairDecision,
  ReviewStatus,
  TrustLevel,
} from "../model/types";

const REVIEW_DECISION_FROM_WIRE: Record<WireReviewDecision, ReviewDecision> = {
  NotDuplicate: "not_duplicate",
  KeepBoth: "keep_both",
  Hold: "hold",
};
const REVIEW_DECISION_TO_WIRE: Record<ReviewDecision, WireReviewDecision> = {
  not_duplicate: "NotDuplicate",
  keep_both: "KeepBoth",
  hold: "Hold",
};



function mapTrust(trust: WireTrustLevel): TrustLevel {
  switch (trust) {
    case "Exact":
      return "EXACT";
    case "VeryLikely":
      return "VERY_LIKELY";
    case "Possible":
      return "POSSIBLE";
  }
}

function mapReviewStatus(status: WireReviewStatus): ReviewStatus {
  switch (status) {
    case "Unreviewed":
      return "UNREVIEWED";
    case "Hold":
      return "HOLD";
    case "Done":
      return "DONE";
  }
}

function mapLowerReviewStatus(status: WireLowerReviewStatus): ReviewStatus {
  switch (status) {
    case "unreviewed":
      return "UNREVIEWED";
    case "hold":
      return "HOLD";
    case "done":
      return "DONE";
  }
}

/** 서버 RPC의 검토 상태 필터 값. */
function toWireReview(review: ReviewStatus | undefined): string | null {
  return review ? review.toLowerCase() : null;
}

function toWireTrust(trust: TrustLevel): WireTrustLevel {
  switch (trust) {
    case "EXACT":
      return "Exact";
    case "VERY_LIKELY":
      return "VeryLikely";
    case "POSSIBLE":
      return "Possible";
  }
}


function toFileEntry(detail: WireFileDetail): FileEntry {
  return {
    fileId: detail.file_id,
    path: detail.path,
    sizeBytes: detail.size_bytes,
    width: detail.width ?? 0,
    height: detail.height ?? 0,
    durationMs: detail.duration_ms ?? 0,
    bitrateBps: detail.bitrate_bps ?? 0,
    codec: detail.codec ?? "",
    container: detail.container ?? "",
    thumbnailUrl: detail.thumbnail ?? null,
    thumbnailRevision: detail.thumbnail_revision,
  };
}


function toClusterMember(detail: WireClusterMemberDetail): ClusterMember {
  return {
    ...toFileEntry(detail.file),
    trust: mapTrust(detail.trust),
    groupId: detail.group_id,
    extraSimilarCount: detail.extra_similar_count,
  };
}


function formatDeleteCompletedDetail(params: Record<string, string>): string | undefined {
  const trashed = Number(params.trashed ?? "0");
  const permanentlyDeleted = Number(params.permanently_deleted ?? "0");
  const alreadyAbsent = Number(params.already_absent ?? "0");
  const failed = Number(params.failed ?? "0");
  const trashUnavailable = params.trash_unavailable === "true";
  const linkCreated = params.link_created === "true";

  const parts: string[] = [];
  if (trashed > 0) {
    parts.push(t("delete_messages.completed_trashed", { count: trashed }));
  }
  if (permanentlyDeleted > 0) {
    parts.push(
      t(
        trashUnavailable
          ? "delete_messages.completed_permanent_trash_unavailable"
          : "delete_messages.completed_permanent",
        { count: permanentlyDeleted },
      ),
    );
  }
  if (alreadyAbsent > 0) {
    parts.push(t("delete_messages.completed_already_absent", { count: alreadyAbsent }));
  }
  if (linkCreated) {
    parts.push(t("delete_messages.completed_link_created"));
  }
  if (parts.length === 0) return undefined;
  const failedSuffix =
    failed > 0 ? t("delete_messages.completed_failed_suffix", { count: failed }) : "";
  return t("delete_messages.completed_summary", {
    parts: parts.join(", "),
    failedSuffix,
  });
}

export function toDeleteOutcome(result: WireDeleteResult): DeleteOutcome {
  const translated =
    result.code === "DELETE_FILES_COMPLETED"
      ? formatDeleteCompletedDetail(result.params)
      : translateCode("delete_messages", result.code, result.params);
  const detail =
    translated ??
    (result.detail === "" && result.reject_code !== null
      ? (wireRejectMessage(result.reject_code) ?? deleteRejectedFallback())
      : result.detail);
  return {
    ok: result.ok,
    removedFileIds: result.removed_file_ids,
    reclaimedBytes: result.reclaimed_bytes,
    detail,
    rejectCode: result.reject_code,
    ...(result.batch_id !== null ? { batchId: result.batch_id } : {}),
    ...(result.code !== null ? { code: result.code } : {}),
    ...(result.params && Object.keys(result.params).length > 0 ? { params: result.params } : {}),
  };
}

function toCrossGroupConflict(
  conflict: WireCrossGroupConflict,
): CrossGroupConflict {
  return {
    fileId: conflict.file_id,
    path: conflict.path,
    memberships: conflict.memberships.map(
      (m): GroupRole => ({
        groupId: m.group_id,
        trust: mapTrust(m.trust),
        isBest: m.is_best,
      }),
    ),
  };
}

function toCluster(summary: WireClusterSummary): ContentCluster {
  return {
    clusterId: summary.cluster_id,
    representativeTrust: mapTrust(summary.representative_trust),
    bestFileId: summary.best_file_id,
    members: summary.members.map(toClusterMember),
    introOutro: summary.intro_outro,
    reviewStatus: mapReviewStatus(summary.review_status),
    origin: summary.origin,
    learnedGrades: summary.learned_grades.map((pair) => ({
      fileA: pair.file_a,
      fileB: pair.file_b,
      grade: pair.grade,
    })),
    groupBest: summary.group_best.map((entry) => ({
      groupId: entry.group_id,
      byMode: { ...entry.by_mode },
      reasonByMode: { ...entry.reason_by_mode },
    })),
  };
}

function toCounts(counts: WireClusterTabCounts): ClusterTabCounts {
  return {
    all: counts.all,
    exact: counts.exact,
    veryLikely: counts.very_likely,
    possible: counts.possible,
    unreviewed: counts.unreviewed,
    hold: counts.hold,
    done: counts.done,
  };
}

function clusterFilter(query: ClusterFilter) {
  return {
    trust: query.trust ? toWireTrust(query.trust) : null,
    review: toWireReview(query.review),
    ...(query.search ? { search: query.search } : {}),
    ...(query.sort ? { sort: query.sort } : {}),
  };
}

export class RpcDataSource implements DataSource {
  async listMissingHolds(): Promise<MissingHold[]> {
    const rows = validateMissingHolds("list_missing_holds", await invokeSafe("list_missing_holds"));
    return rows.map((row) => ({
      dirKey: row.dir_key,
      dirPath: row.dir_path,
      fileCount: row.file_count,
      revision: row.revision,
      firstSeenAt: row.first_seen_at,
      lastSeenAt: row.last_seen_at,
      lastOnlineAt: row.last_online_at,
    }));
  }

  async resolveMissingHold(dirKey: string, revision: number, action: MissingHoldAction): Promise<void> {
    validateStringResponse(
      "resolve_missing_hold",
      await invokeSafe("resolve_missing_hold", { dir_key: dirKey, revision, action }),
    );
  }

  async listRedownloads(): Promise<Redownload[]> {
    const rows = validateRedownloads("list_redownloads", await invokeSafe("list_redownloads"));
    return rows.map((row) => ({ fileId: row.file_id, path: row.path, sizeBytes: row.size_bytes, deletedAt: row.deleted_at, deletedPath: row.deleted_path }));
  }

  async countRedownloads(): Promise<number> {
    return validateRedownloadCount("count_redownloads", await invokeSafe("count_redownloads"));
  }

  async deleteRedownloaded(fileIds: readonly number[], permanent: boolean): Promise<DeleteOutcome> {
    const result: WireDeleteResult = validateDeleteResult("delete_redownloaded", await invokeSafe("delete_redownloaded", { file_ids: [...fileIds], permanent }));
    return toDeleteOutcome(result);
  }

  async keepRedownloads(fileIds: readonly number[]) {
    return validateKept(await invokeSafe("keep_redownloads", { file_ids: [...fileIds] }));
  }

  async undoKeepRedownloads(token: string): Promise<void> {
    const cmd = "undo_keep_redownloads";
    validateStringResponse(cmd, await invokeSafe(cmd, { undo_token: token }));
  }

  async engineStatus() {
    return validateEngineStatus(await invokeSafe("engine_status"));
  }
  async countClusters(trust?: TrustLevel, review?: ReviewStatus, search?: string): Promise<number> {
    const raw = await invokeSafe("cluster_stats", {
      trust: trust ? toWireTrust(trust) : null,
      review: toWireReview(review),
      ...(search ? { search } : {}),
    });
    const stats = validateClusterStats("cluster_stats", raw);
    return stats.cluster_count;
  }
  async clusterTabCounts(trust: TrustLevel | undefined, review: ReviewStatus): Promise<ClusterTabCounts> {
    const raw = await invokeSafe("cluster_tab_counts", {
      trust: trust ? toWireTrust(trust) : null,
      review: toWireReview(review),
    });
    const counts = validateClusterTabCounts("cluster_tab_counts", raw);
    return toCounts(counts);
  }

  async listClusters(query: GroupPageQuery): Promise<ContentCluster[]> {
    const { onView } = query;
    const withView = Boolean(onView && query.review !== undefined);
    const raw = await invokeSafe("list_clusters", {
      ...clusterFilter(query),
      limit: query.limit,
      offset: query.offset,
      ...(withView ? { with_view: true } : {}),
    });
    if (withView && !Array.isArray(raw)) {
      const { items, ...view } = validateClusterPage(raw);
      const rows = items.map(toCluster);
      if (rows.length !== Math.min(query.limit, Math.max(0, view.total - query.offset)) ||
          rows.some((row) => !row.members.length || !Number.isSafeInteger(row.clusterId) || row.clusterId < 1)) {
        throw new Error("Invalid cluster page");
      }
      onView?.(view);
      return rows;
    }
    return validateClusterSummaryArray("list_clusters", raw).map(toCluster)
      .filter((cluster) => cluster.members.length > 0);
  }

  async clusterChanges(query: ClusterFilter, base: string, limit?: number): Promise<ClusterChanges> {
    const change = validateClusterChanges(await invokeSafe("cluster_changes", {
      ...clusterFilter(query),
      base_token: base,
      ...(limit !== undefined ? { limit } : {}),
    }));
    if (change.kind !== "delta") return change;
    return {
      ...change,
      counts: toCounts(change.counts),
      upserts: change.upserts.map(({ index, summary }) => ({ index, summary: toCluster(summary) })),
    };
  }

  async clusterLocate(groupId: number, reviews: readonly ReviewStatus[]): Promise<ClusterLocation | null> {
    const located = validateClusterLocation(await invokeSafe("cluster_locate", {
      groupId,
      reviews: reviews.map((review) => review.toLowerCase()),
    }));
    if (located === null) return null;
    return {
      review: mapLowerReviewStatus(located.review),
      index: located.index,
      total: located.total,
      token: located.token,
      revision: located.revision,
    };
  }

  async setReviewDecision(fileIds: readonly number[], decision: ReviewDecision): Promise<void> {
    validateStringResponse(
      "set_review_decision",
      await invokeSafe("set_review_decision", { file_ids: [...fileIds], decision }),
    );
  }

  async clearReviewDecision(fileIds: readonly number[]): Promise<void> {
    validateStringResponse(
      "clear_review_decision",
      await invokeSafe("clear_review_decision", { file_ids: [...fileIds] }),
    );
  }

  async bulkSetReviewDecision(
    groups: readonly (readonly number[])[],
    decision: ReviewDecision,
  ): Promise<void> {
    validateStringResponse(
      "bulk_set_review_decision",
      await invokeSafe("bulk_set_review_decision", {
        groups: groups.map((ids) => [...ids]),
        decision,
      }),
    );
  }

  async bulkClearReviewDecision(groups: readonly (readonly number[])[]): Promise<void> {
    validateStringResponse(
      "bulk_clear_review_decision",
      await invokeSafe("bulk_clear_review_decision", {
        groups: groups.map((ids) => [...ids]),
      }),
    );
  }

  async reviewPairDecisions(groups: readonly (readonly number[])[]): Promise<ReviewPairDecision[]> {
    const raw = await invokeSafe("review_pair_decisions", { groups: groups.map((ids) => [...ids]) });
    return validateReviewPairDecisionArray("review_pair_decisions", raw).map((pair) => ({
      fileA: pair.file_a,
      fileB: pair.file_b,
      decision: REVIEW_DECISION_FROM_WIRE[pair.decision],
    }));
  }

  async restoreReviewDecisions(
    groups: readonly (readonly number[])[],
    decisions: readonly ReviewPairDecision[],
  ): Promise<void> {
    validateStringResponse(
      "restore_review_decisions",
      await invokeSafe("restore_review_decisions", {
        groups: groups.map((ids) => [...ids]),
        decisions: decisions.map((pair) => ({
          file_a: pair.fileA,
          file_b: pair.fileB,
          decision: REVIEW_DECISION_TO_WIRE[pair.decision],
        })),
      }),
    );
  }

  async clearLearnedEmbeddings(): Promise<number> {
    const raw = await invokeSafe("clear_learned_embeddings");
    return validateLearnedEmbeddingsCleared("clear_learned_embeddings", raw);
  }

  async relocateFolder(
    oldPath: string,
    newPath: string,
    apply: boolean,
  ): Promise<RelocateFolderOutcome> {
    const raw = await invokeSafe("relocate_folder", {
      old: oldPath,
      new: newPath,
      apply,
    });
    const wire = validateActionResult("relocate_folder", raw);
    if (!wire.accepted) {
      return { accepted: false, code: wire.code };
    }
    const expectedCode = apply ? "RELOCATE_APPLIED" : "RELOCATE_PREVIEW";
    if (wire.code !== expectedCode) {
      throw new IpcValidationError("relocate_folder", "code", wire.code);
    }
    return {
      accepted: true,
      applied: apply,
      files: parseNonNegativeDecimalParam("relocate_folder", "params.files", wire.params.files),
      staging: parseNonNegativeDecimalParam(
        "relocate_folder",
        "params.staging",
        wire.params.staging,
      ),
    };
  }

  async suggestRelocation(newPath: string): Promise<RelocationSuggestion> {
    const raw = await invokeSafe("suggest_relocation", { new: newPath });
    const wire = validateRelocationSuggestion("suggest_relocation", raw);
    if (wire.code === "RELOCATE_NO_SUGGESTION") {
      return { suggested: false };
    }
    return {
      suggested: true,
      oldPath: wire.old,
      matched: wire.matched,
      sampled: wire.sampled,
    };
  }

  async listBackups(signal?: AbortSignal): Promise<BackupListState> {
    const wire = await backupsListRequest(signal ?? AbortSignal.timeout(15000));
    return {
      backups: wire.backups.map((b) => ({
        name: b.name,
        kind: b.kind,
        createdAt: b.created_at,
        sizeBytes: b.size_bytes,
        schemaVersion: b.schema_version,
        restorable: b.restorable,
      })),
      pendingRestore: wire.pending_restore
        ? {
            name: wire.pending_restore.name,
            requestedAt: wire.pending_restore.requested_at,
          }
        : null,
      lastRestore: wire.last_restore
        ? {
            name: wire.last_restore.name,
            ok: wire.last_restore.ok,
            code: wire.last_restore.code,
            reason: wire.last_restore.reason,
            finishedAt: wire.last_restore.finished_at,
            beforeRestore: wire.last_restore.before_restore,
          }
        : null,
    };
  }

  async previewRestore(name: string, signal?: AbortSignal): Promise<RestorePreview> {
    const wire = await backupPreviewRequest(name, signal ?? AbortSignal.timeout(15000));
    return toRestorePreview(wire);
  }

  async requestRestore(
    name: string,
    acceptLostUndo = false,
    signal?: AbortSignal,
  ): Promise<RestoreRequestResult> {
    const wire = await backupRestoreRequest(
      name,
      acceptLostUndo,
      signal ?? AbortSignal.timeout(15000),
    );
    return {
      ...toRestorePreview(wire),
      restartRequired: wire.restart_required,
    };
  }

  async cancelRestore(signal?: AbortSignal): Promise<CancelRestoreResult> {
    const wire = await backupCancelRestoreRequest(signal ?? AbortSignal.timeout(15000));
    return { cancelled: wire.cancelled };
  }

  thumbnailUrl(
    fileId: number,
    revision?: string,
    timestampMs?: number,
  ): string | null {
    let query = "";
    if (revision !== undefined && revision !== "") {
      query = `rev=${encodeURIComponent(revision)}`;
    }
    if (timestampMs !== undefined) {
      if (!Number.isSafeInteger(timestampMs) || timestampMs < 0) {
        return null;
      }
      query = query ? `${query}&timestamp_ms=${timestampMs}` : `timestamp_ms=${timestampMs}`;
    }
    return query ? `/api/thumbnail/${fileId}?${query}` : `/api/thumbnail/${fileId}`;
  }

  async fetchThumbnail(
    fileId: number,
    _signal?: AbortSignal,
    revision?: string,
    timestampMs?: number,
  ): Promise<string | null> {
    return this.thumbnailUrl(fileId, revision, timestampMs);
  }

  async comparisonEvidence(
    leftFileId: number,
    rightFileId: number,
    signal?: AbortSignal,
  ): Promise<ComparisonFramePair | null> {
    const raw = await invokeSafe(
      "comparison_evidence",
      { left_file_id: leftFileId, right_file_id: rightFileId },
      { signal },
    );
    const wire = validateComparisonEvidence("comparison_evidence", raw, [leftFileId, rightFileId]);
    if (wire === null) return null;
    return {
      left: {
        fileId: wire.left.file_id,
        timestampMs: wire.left.timestamp_ms,
        thumbnailRevision: wire.left.thumbnail_revision,
      },
      right: {
        fileId: wire.right.file_id,
        timestampMs: wire.right.timestamp_ms,
        thumbnailRevision: wire.right.thumbnail_revision,
      },
      kind: wire.kind,
      alignment: wire.alignment
        ? {
            leftEndMs: wire.alignment.left_end_ms,
            rightEndMs: wire.alignment.right_end_ms,
            matchedScenes: wire.alignment.matched_scenes,
            clipScenes: wire.alignment.clip_scenes,
          }
        : undefined,
      segments: wire.segments.map((s) => ({
        leftStartMs: s.left_start_ms,
        leftEndMs: s.left_end_ms,
        rightStartMs: s.right_start_ms,
        rightEndMs: s.right_end_ms,
        matchedScenes: s.matched_scenes,
        totalScenes: s.total_scenes,
        introOutro: s.intro_outro,
      })),
      summary: {
        pictureSource: wire.summary.picture_source,
        matchedScenes: wire.summary.matched_scenes,
        totalScenes: wire.summary.total_scenes,
        audioStatus: wire.summary.audio_status,
        ...(wire.summary.audio_similarity_x1000 !== undefined &&
        wire.summary.audio_similarity_x1000 !== null
          ? { audioSimilarityX1000: wire.summary.audio_similarity_x1000 }
          : {}),
        continuity: wire.summary.continuity,
        maxGapMs: wire.summary.max_gap_ms,
        staticBackgroundCaution: wire.summary.static_background_caution,
      },
      differingScenes: wire.differing_scenes.map((sample) => ({
        leftTimestampMs: sample.left_timestamp_ms,
        rightTimestampMs: sample.right_timestamp_ms,
        leftThumbnailRevision: sample.left_thumbnail_revision,
        rightThumbnailRevision: sample.right_thumbnail_revision,
      })),
    };
  }

  async folderStats(): Promise<FolderStat[]> {
    const raw = await invokeSafe("folder_stats", {});
    return validateFolderStatArray("folder_stats", raw).map((w) => ({
      rootPath: w.root_path,
      lastScanAt: w.last_scan_at,
      filesSeen: w.files_seen,
      bytesSeen: w.bytes_seen,
    }));
  }

  async clusterReclaimableBytes(): Promise<number> {
    const raw = await invokeSafe("cluster_stats", { trust: null });
    const stats = validateClusterStats("cluster_stats", raw);
    return stats.reclaimable_bytes;
  }

  async bulkDeleteFiles(
    requests: readonly DeleteBatchRequest[],
    mode: DeleteMode,
  ): Promise<DeleteOutcome[]> {
    const raw = await invokeSafe("bulk_delete_files", {
      groupRequests: requests.map((request) => ({
        group_id: request.groupId,
        file_ids: [...request.fileIds],
        confirm_best: request.confirmBest ?? false,
      })),
      mode,
    });
    return validateDeleteResultArray("bulk_delete_files", raw).map(toDeleteOutcome);
  }

  async progress(): Promise<ProgressSnapshot> {
    const raw = await invokeSafe("daemon_progress");
    const wire = validateProgressSnapshot("daemon_progress", raw);
    return {
      pending: wire.pending,
      running: wire.running,
      done: wire.done,
      failed: wire.failed,
      roots: wire.roots ?? [],
      cpuUsagePermille: wire.cpu_usage_permille ?? 0,
      rssBytes: wire.rss_bytes ?? 0,
      throughputBytesPerSec: wire.throughput_bytes_per_sec ?? 0,
      pendingBytes: wire.pending_bytes ?? 0,
      currentFiles: wire.current_files ?? [],
      partialPending: wire.partial_pending ?? 0,
      partialRunning: wire.partial_running ?? 0,
      partialDone: wire.partial_done ?? 0,
      partialSkipped: wire.partial_skipped ?? {},
      partialFailed: wire.partial_failed ?? 0,
      folderScanning: wire.folder_scanning ?? false,
      scanDiscovered: wire.scan_discovered ?? 0,
      groupsRevision: wire.groups_revision,
      runState: wire.run_state ?? "idle",
      runGeneration: wire.run_generation ?? 0,
      passDone: wire.pass_done ?? 0,
      passTotal: wire.pass_total ?? 0,
      passStartedAt: wire.pass_started_at ?? 0,
      lastPassFinishedAt: wire.last_pass_finished_at ?? 0,
      lastPassProcessed: wire.last_pass_processed ?? 0,
      lastPassFailed: wire.last_pass_failed ?? 0,
      lastPassOutcome: wire.last_pass_outcome ?? "none",
      missingHolds: wire.missing_holds ?? 0,
      precisePending: wire.precise_pending ?? 0,
      preciseDone: wire.precise_done ?? 0,
      preciseFailed: wire.precise_failed ?? 0,
      precisePhase: wire.precise_phase ?? "idle",
      preciseUnavailableReason: wire.precise_unavailable_reason,
      gpuInferenceFallbackReason: wire.gpu_inference_fallback_reason,
      preciseLastPassFinishedAt: wire.precise_last_pass_finished_at ?? 0,
      precisePaused: wire.precise_paused ?? false,
    };
  }

  async partialOverlaps(groupIds: readonly number[], signal?: AbortSignal): Promise<ClipOverlap[]> {
    const raw = signal
      ? await invokeSafe("partial_overlaps", { groupIds: [...groupIds] }, { signal })
      : await invokeSafe("partial_overlaps", { groupIds: [...groupIds] });
    const overlaps = validateClipOverlapArray("partial_overlaps", raw);
    return overlaps.map((o) => ({
      clipFileId: o.clip_file_id,
      sourceFileId: o.source_file_id,
      matchedScenes: o.matched_scenes,
      clipScenes: o.clip_scenes,
      startMs: o.start_ms,
      endMs: o.end_ms,
      clipStartMs: o.clip_start_ms,
      clipEndMs: o.clip_end_ms,
      introOutro: o.intro_outro,
    }));
  }

  async failedTasks(limit: number): Promise<FailedTask[]> {
    const raw = await invokeSafe("failed_tasks", { limit });
    const tasks = validateFailedTaskArray("failed_tasks", raw);
    return tasks.map((t) => ({
      taskId: t.task_id,
      path: t.path,
      reason: t.reason,
      attempts: t.attempts,
    }));
  }

  async crossGroupConflicts(groupIds: readonly number[]): Promise<CrossGroupConflict[]> {
    if (groupIds.length === 0) return [];
    const raw = await invokeSafe("cross_group_conflicts", {
      groupIds: [...groupIds],
    });
    const conflicts = validateCrossGroupConflictArray(
      "cross_group_conflicts",
      raw,
    );
    return conflicts.map(toCrossGroupConflict);
  }

  async operationArtifacts(): Promise<OperationArtifact[]> {
    const raw = await invokeSafe("operation_artifact_list");
    return validateOperationArtifactArray("operation_artifact_list", raw).map(toOperationArtifact);
  }

  async previewOperationArtifactCleanup(
    artifactIds: readonly string[],
  ): Promise<OperationArtifactPreview> {
    const raw = await invokeSafe("operation_artifact_preview", {
      artifact_ids: [...artifactIds],
    });
    const p = validateOperationArtifactPreview("operation_artifact_preview", raw);
    return {
      previewToken: p.preview_token,
      expiresAtUnixMs: p.expires_at_unix_ms,
      totalBytes: p.total_bytes,
      artifacts: p.artifacts.map(toOperationArtifact),
    };
  }

  async cleanupOperationArtifacts(previewToken: string): Promise<OperationArtifactCleanupResult> {
    const raw = await invokeSafe("operation_artifact_cleanup", {
      preview_token: previewToken,
      confirmed: true,
    });
    const r = validateOperationArtifactCleanupResult("operation_artifact_cleanup", raw);
    return {
      attemptId: r.attempt_id,
      status: r.status,
      entries: r.entries.map((e) => ({
        artifactId: e.artifact_id,
        deletedFiles: e.deleted_files,
        remainingFiles: e.remaining_files,
        errorCode: e.error_code,
      })),
    };
  }

  async undoLastDelete(expectedBatchId?: number): Promise<UndoOutcome> {
    const raw =
      expectedBatchId === undefined
        ? await invokeSafe("undo_last_delete")
        : await invokeSafe("undo_last_delete", { batchId: expectedBatchId });
    return toUndoOutcome(validateUndoResult("undo_last_delete", raw));
  }

  async undoDeleteBatches(batchIds: readonly number[]): Promise<UndoOutcome[]> {
    const raw = await invokeSafe("undo_delete_batches", {
      batchIds: [...batchIds],
    });
    return validateUndoResultArray("undo_delete_batches", raw).map(toUndoOutcome);
  }
}

function toUndoOutcome(result: WireUndoResult): UndoOutcome {
  return {
    ok: result.ok,
    groupId: result.group_id,
    restoredFileIds: result.restored_file_ids,
    missingPaths: result.missing_paths,
    detail: undoMessage(result.code, result.params) ?? result.detail,
    ...(result.code !== null ? { code: result.code } : {}),
    ...(result.params && Object.keys(result.params).length > 0 ? { params: result.params } : {}),
  };
}

/**
 * Translated undo result for a server code (`UNDO_NO_HISTORY` -> `undo_messages.no_history`), or
 * null when the code has no translation so the caller falls back to the server's detail text.
 */
export function undoMessage(
  code: string | null | undefined,
  params?: Record<string, string> | null,
): string | null {
  if (!code) return null;
  return translateCode("undo_messages", code.replace(/^undo_/i, ""), params) ?? null;
}

/**
 * Localized explanation for a `relocate_folder` refusal code (`RELOCATE_SOURCE_ONLINE` ->
 * `relocate_refusal.source_online`), falling back to a generic localized refusal message so raw
 * wire codes and English backend details never reach the user.
 */
export function relocateRefusalMessage(code: string | null | undefined): string {
  if (code) {
    const translated = translateCode("relocate_refusal", code.replace(/^relocate_/i, ""));
    if (translated) return translated;
  }
  return t("relocate_refusal.unknown");
}

/**
 * Localized explanation for a backup restore refusal or failure code (`restore.*`), falling back
 * to a generic localized message so raw wire codes never reach the user.
 */
export function restoreRefusalMessage(
  code: string | null | undefined,
  params?: Record<string, string> | null,
): string {
  if (!code) return t("backups.refusal_unknown");
  const normalized = code.toLowerCase();
  const countRaw = params?.count;
  const hasCount = typeof countRaw === "string" && /^\d+$/.test(countRaw);
  if (normalized === "restore.pending_deletes" && !hasCount) {
    return t("backups.refusal_pending_deletes_generic");
  }
  if (normalized === "restore.undoable_deletes" && !hasCount) {
    return t("backups.refusal_undoable_deletes_generic");
  }
  const formattedParams =
    params && hasCount
      ? { ...params, count: formatNumber(Number(countRaw)) }
      : params ?? undefined;
  return translateServerError(normalized, formattedParams) ?? t("backups.refusal_unknown");
}

function toBackupLibrarySummary(s: WireLibrarySummary): BackupLibrarySummary {
  return {
    schemaVersion: s.schema_version,
    files: s.files,
    decisions: s.decisions,
    folders: [...s.folders],
  };
}

function toRestorePreview(wire: WireRestorePreview): RestorePreview {
  return {
    name: wire.name,
    backup: toBackupLibrarySummary(wire.backup),
    current: wire.current ? toBackupLibrarySummary(wire.current) : null,
    foldersAdded: [...wire.folders_added],
    foldersRemoved: [...wire.folders_removed],
    needsUpdate: wire.needs_update,
    undoableDeletes: wire.undoable_deletes,
    refusal: wire.refusal ? { code: wire.refusal.code, params: { ...wire.refusal.params } } : null,
  };
}

function parseNonNegativeDecimalParam(cmd: string, field: string, raw: string | undefined): number {
  if (typeof raw !== "string" || !/^\d+$/.test(raw)) {
    throw new IpcValidationError(cmd, field, raw);
  }
  const n = Number(raw);
  if (!Number.isSafeInteger(n) || n < 0) {
    throw new IpcValidationError(cmd, field, raw);
  }
  return n;
}

function toOperationArtifact(a: WireOperationArtifact): OperationArtifact {
  return {
    artifactId: a.artifact_id,
    operationId: a.operation_id,
    kind: a.kind,
    sizeBytes: a.size_bytes,
    cleanupAllowed: a.cleanup_allowed,
    blockedReason: a.blocked_reason,
  };
}
