// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ContentCluster, ProgressSnapshot } from "#lib/model/types.ts";
import type { DeleteBatchRequest, DeleteOutcome, UndoOutcome } from "#lib/data/datasource.ts";

const mocks = vi.hoisted(() => ({
  countClusters: vi.fn(),
  listClusters: vi.fn(),
  partialOverlaps: vi.fn(),
  bulkDeleteFiles: vi.fn(),
  setReviewDecision: vi.fn(),
  clearReviewDecision: vi.fn(),
  clusterTabCounts: vi.fn(),
  clusterChanges: vi.fn(),
  clusterLocate: vi.fn(),
  bulkSetReviewDecision: vi.fn(),
  bulkClearReviewDecision: vi.fn(),
  reviewPairDecisions: vi.fn(),
  restoreReviewDecisions: vi.fn(),
  undoLastDelete: vi.fn(),
  undoDeleteBatches: vi.fn(),
  fetchThumbnail: vi.fn(async () => null),
  comparisonEvidence: vi.fn(async () => null),
  groupsChanged: vi.fn(),
  progress: vi.fn(async (): Promise<ProgressSnapshot> => ({
    pending: 0,
    running: 0,
    done: 2,
    failed: 0,
    runState: "idle",
    groupsRevision: 1,
  })),
  engineStatus: vi.fn(async () => ({
    state: "running" as const,
    matching: false,
    message: null,
    ffmpeg_available: true,
    db_accessible: true,
  })),
}));

vi.mock("#lib/app-data.ts", () => ({ dataSource: mocks }));
vi.mock("#lib/data/crossGroupConflictsCache.ts", () => ({
  fetchClusterCrossGroupConflicts: vi.fn(async () => []),
  clearCrossGroupConflictsCache: vi.fn(),
}));

import * as navModule from "$app/navigation";
import { page as pageState } from "$app/state";
import Page from "./+page.svelte";
import AppShell from "#lib/components/AppShell.svelte";
import * as conflictsCache from "#lib/data/crossGroupConflictsCache.ts";
import {
  clearPartialOverlapsCache,
  getCachedPartialOverlaps,
} from "#lib/data/partialOverlapsCache.ts";
import * as settingsData from "#lib/data/settings.ts";
import * as lazyReview from "#lib/components/lazy-review.ts";
import * as rpcModule from "#lib/ipc/rpc.ts";
import { errorStore } from "#lib/stores/errorStore.svelte.ts";
import { introOutroVisibilityStore } from "#lib/stores/introOutroVisibilityStore.svelte.ts";
import { lockStore } from "#lib/stores/lockStore.svelte.ts";
import { progressStore } from "#lib/stores/progressStore.svelte.ts";
import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
import {
  REVIEW_BANNER_STORAGE_KEY,
  reviewBannerStore,
} from "#lib/stores/reviewBannerStore.ts";
import { t } from "#lib/i18n/index.ts";

function makeGroupBest(groupId: number, bestId: number, minSizeId: number) {
  return {
    groupId,
    byMode: {
      archival: bestId,
      space_saving: bestId,
      max_quality: bestId,
      min_size: minSizeId,
      compatible: bestId,
      max_resolution: bestId,
    },
    reasonByMode: {
      archival: "pixels" as const,
      space_saving: "pixels" as const,
      max_quality: "pixels" as const,
      min_size: "size" as const,
      compatible: "pixels" as const,
      max_resolution: "pixels" as const,
    },
  };
}

function makeCluster(id: number): ContentCluster {
  return {
    clusterId: id,
    representativeTrust: "EXACT",
    bestFileId: id * 10 + 1,
    groupBest: [makeGroupBest(id, id * 10 + 1, id * 10 + 2)],
    members: [
      {
        fileId: id * 10 + 1,
        path: `/videos/cluster_${id}_best.mp4`,
        sizeBytes: 2_000_000,
        width: 1920,
        height: 1080,
        durationMs: 60_000,
        bitrateBps: 5_000_000,
        codec: "h264",
        container: "mp4",
        thumbnailUrl: null,
        thumbnailRevision: "r1",
        trust: "EXACT",
        groupId: id,
      },
      {
        fileId: id * 10 + 2,
        path: `/videos/cluster_${id}_dup.mp4`,
        sizeBytes: 1_000_000,
        width: 1280,
        height: 720,
        durationMs: 60_000,
        bitrateBps: 2_500_000,
        codec: "h264",
        container: "mp4",
        thumbnailUrl: null,
        thumbnailRevision: "r1",
        trust: "EXACT",
        groupId: id,
      },
    ],
    introOutro: false,
  };
}

function makeMultiGroupCluster(id: number): ContentCluster {
  const cluster = makeCluster(id);
  return {
    ...cluster,
    groupBest: [
      ...(cluster.groupBest ?? []),
      makeGroupBest(id + 100, id * 10 + 3, id * 10 + 4),
    ],
    members: [
      ...cluster.members,
      {
        ...cluster.members[0],
        fileId: id * 10 + 3,
        path: `/videos/cluster_${id}_other_best.mp4`,
        groupId: id + 100,
      },
      {
        ...cluster.members[1],
        fileId: id * 10 + 4,
        path: `/videos/cluster_${id}_other_dup.mp4`,
        groupId: id + 100,
      },
    ],
  };
}

async function pushSnapshot(snapshot: ProgressSnapshot): Promise<void> {
  mocks.progress.mockResolvedValueOnce(snapshot);
  await progressStore.refresh(false);
}

describe("Duplicate Review page keyboard shortcuts (handleKeydown)", () => {
  const cluster1 = makeCluster(1);
  const cluster2 = makeCluster(2);

  beforeEach(() => {
    vi.clearAllMocks();
    clearPartialOverlapsCache();
    localStorage.clear();
    introOutroVisibilityStore.set(false);
    settingsStore.reset();
    reviewBannerStore.reset();
    mocks.countClusters.mockResolvedValue(2);
    mocks.clusterTabCounts.mockResolvedValue({
      all: 2,
      exact: 2,
      veryLikely: 0,
      possible: 0,
      unreviewed: 2,
      hold: 0,
      done: 0,
    });
    mocks.bulkSetReviewDecision.mockResolvedValue(undefined);
    mocks.bulkClearReviewDecision.mockResolvedValue(undefined);
    mocks.reviewPairDecisions.mockResolvedValue([]);
    mocks.restoreReviewDecisions.mockResolvedValue(undefined);
    mocks.listClusters.mockResolvedValue([cluster1, cluster2]);
    mocks.partialOverlaps.mockResolvedValue([]);
    mocks.fetchThumbnail.mockResolvedValue(null);
    mocks.bulkDeleteFiles.mockResolvedValue([
      {
        ok: true,
        removedFileIds: [12],
        reclaimedBytes: 1_000_000,
        detail: "deleted",
        rejectCode: null,
        batchId: 101,
      },
    ]);
  });

  afterEach(() => {
    cleanup();
    progressStore.stop();
    progressStore.clearSnapshot();
    vi.restoreAllMocks();
  });

  it("J/K로 다음·이전 클러스터를 순차적으로 선택한다", async () => {
    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalled());

    // 처음 J 누르면 첫 번째 클러스터(cluster1) 선택
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => {
      expect(document.querySelector('[data-cluster-id="1"].card--selected')).not.toBeNull();
      expect(screen.getByRole("heading", { name: "cluster_1_best.mp4" })).toBeInTheDocument();
    });

    // 다시 J 누르면 두 번째 클러스터(cluster2) 선택
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => {
      expect(document.querySelector('[data-cluster-id="2"].card--selected')).not.toBeNull();
      expect(screen.getByRole("heading", { name: "cluster_2_best.mp4" })).toBeInTheDocument();
    });

    // K 누르면 이전 클러스터(cluster1)로 복귀
    await fireEvent.keyDown(window, { key: "k" });
    await waitFor(() => {
      expect(document.querySelector('[data-cluster-id="1"].card--selected')).not.toBeNull();
      expect(screen.getByRole("heading", { name: "cluster_1_best.mp4" })).toBeInTheDocument();
    });
  });

  it("입력창(input)에 포커스가 있으면 단축키 입력을 무시한다", async () => {
    render(Page);
    const input = await screen.findByRole("searchbox");
    input.focus();

    await fireEvent.keyDown(input, { key: "j" });

    // 클러스터가 선택되지 않았어야 함
    expect(document.querySelector(".card--selected")).toBeNull();
    expect(screen.queryByTestId("compare-delete-trigger")).not.toBeInTheDocument();
  });

  it("AppShell의 닫힌 alertdialog가 마운트된 실앱 구성에서도 J/K 단축키가 동작한다", async () => {
    vi.spyOn(rpcModule, "pingDaemon").mockResolvedValue({
      ok: true,
      protocolVersion: 55,
      compatible: true,
    });
    render(AppShell);
    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalled());

    const closedAlertDialog = document.querySelector('dialog.shutdown-done-card[role="alertdialog"]');
    expect(closedAlertDialog).not.toBeNull();
    expect(closedAlertDialog?.hasAttribute("open")).toBe(false);

    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => {
      expect(document.querySelector('[data-cluster-id="1"].card--selected')).not.toBeNull();
      expect(screen.getByRole("heading", { name: "cluster_1_best.mp4" })).toBeInTheDocument();
    });

    // 실제로 열린 native alertdialog는 여전히 단축키를 막아야 한다.
    closedAlertDialog!.setAttribute("open", "");
    try {
      await fireEvent.keyDown(window, { key: "j" });
      expect(document.querySelector('[data-cluster-id="1"].card--selected')).not.toBeNull();
      expect(document.querySelector('[data-cluster-id="2"].card--selected')).toBeNull();
    } finally {
      closedAlertDialog!.removeAttribute("open");
    }
  });

  it("모달이 열려 있으면 단축키 입력을 무시한다", async () => {
    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalled());

    // 대화상자 DOM 모의 추가
    const dummyDialog = document.createElement("dialog");
    dummyDialog.setAttribute("open", "");
    dummyDialog.setAttribute("role", "dialog");
    document.body.appendChild(dummyDialog);

    try {
      await fireEvent.keyDown(window, { key: "j" });
      // 모달이 열려 있으므로 클러스터 선택 무시
      expect(document.querySelector(".card--selected")).toBeNull();
      expect(screen.queryByTestId("compare-delete-trigger")).not.toBeInTheDocument();
    } finally {
      document.body.removeChild(dummyDialog);
    }
  });

  it("화면 잠금 상태(lockStore.isLocked)에서는 단축키 입력을 무시한다", async () => {
    vi.spyOn(lockStore, "isLocked", "get").mockReturnValue(true);
    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalled());

    await fireEvent.keyDown(window, { key: "j" });
    expect(document.querySelector(".card--selected")).toBeNull();
    expect(screen.queryByTestId("compare-delete-trigger")).not.toBeInTheDocument();
  });

  it("Delete 키는 즉시 삭제 요청을 보내지 않고 확인 대화상자만 연다", async () => {
    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalled());

    // 클러스터 1 선택
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => {
      expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument();
    });

    // Delete 키 입력
    await fireEvent.keyDown(window, { key: "Delete" });

    // 삭제 API(bulkDeleteFiles)는 아직 호출되지 않아야 함
    expect(mocks.bulkDeleteFiles).not.toHaveBeenCalled();

    // 대신 확인 대화상자가 열려 있어야 함
    await waitFor(() => {
      expect(screen.getByTestId("delete-mode")).toBeInTheDocument();
    });
  });

  it("영구 삭제 성공 후에는 Undo 배너 버튼을 표시하지 않는다", async () => {
    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalled());

    await fireEvent.keyDown(window, { key: "j" });
    await fireEvent.click(await screen.findByTestId("compare-delete-trigger"));
    await fireEvent.change(screen.getByTestId("delete-mode"), {
      target: { value: "permanent" },
    });
    const dialog = screen.getByRole("dialog");
    await fireEvent.click(within(dialog).getByRole("checkbox"));
    await fireEvent.click(
      within(dialog).getByRole("button", {
        name: t("delete_dialog.btn_permanent"),
      }),
    );

    await waitFor(() => expect(mocks.bulkDeleteFiles).toHaveBeenCalledTimes(1));
    expect(
      screen.queryByRole("button", { name: t("review.undo") }),
    ).not.toBeInTheDocument();
  });

  it("단일 클러스터의 여러 하위 그룹을 bulkDeleteFiles 한 번으로 보내고 부분 실패 시 앞선 결과를 유지한다", async () => {
    const multi = makeMultiGroupCluster(9);
    mocks.listClusters.mockResolvedValue([multi]);
    mocks.countClusters.mockResolvedValue(1);
    mocks.bulkDeleteFiles.mockResolvedValueOnce([
      {
        ok: true,
        removedFileIds: [92],
        reclaimedBytes: 1_000_000,
        detail: "first group removed",
        rejectCode: null,
        batchId: 201,
      },
      {
        ok: false,
        removedFileIds: [],
        reclaimedBytes: 0,
        detail: "second group failed",
        rejectCode: null,
      },
    ]);

    render(Page);
    await waitFor(() =>
      expect(document.querySelector('[data-cluster-id="9"] .card__title')).toHaveTextContent(
        "cluster_9_best.mp4",
      ),
    );
    await fireEvent.keyDown(window, { key: "j" });
    await fireEvent.click(await screen.findByTestId("compare-delete-trigger"));
    const dialog = screen.getByRole("dialog");
    await fireEvent.click(
      within(dialog).getByRole("button", {
        name: t("delete_dialog.btn_trash"),
      }),
    );

    await waitFor(() => expect(mocks.bulkDeleteFiles).toHaveBeenCalledTimes(1));
    expect(mocks.bulkDeleteFiles.mock.calls[0][0]).toHaveLength(2);
    expect(mocks.bulkDeleteFiles.mock.calls[0][1]).toBe("trash");
    expect(conflictsCache.clearCrossGroupConflictsCache).toHaveBeenCalled();
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(2));
    expect(screen.getByText(/first group removed.*second group failed/)).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: t("review.undo") }),
    ).toBeInTheDocument();
  });

  it("단일 클러스터 삭제 요청이 예외를 던지면 uncertainSideEffect로 오류 배너를 띄우고 목록을 다시 불러온다", async () => {
    const multi = makeMultiGroupCluster(9);
    mocks.listClusters.mockResolvedValue([multi]);
    mocks.countClusters.mockResolvedValue(1);
    mocks.bulkDeleteFiles.mockRejectedValueOnce(new Error("connection lost"));

    render(Page);
    await waitFor(() =>
      expect(document.querySelector('[data-cluster-id="9"] .card__title')).toHaveTextContent(
        "cluster_9_best.mp4",
      ),
    );
    await fireEvent.keyDown(window, { key: "j" });
    await fireEvent.click(await screen.findByTestId("compare-delete-trigger"));
    const dialog = screen.getByRole("dialog");
    await fireEvent.click(
      within(dialog).getByRole("button", {
        name: t("delete_dialog.btn_trash"),
      }),
    );

    await waitFor(() => expect(mocks.bulkDeleteFiles).toHaveBeenCalledTimes(1));
    expect(conflictsCache.clearCrossGroupConflictsCache).toHaveBeenCalled();
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(2));
    expect(screen.getByText(/connection lost/)).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: t("review.undo") }),
    ).not.toBeInTheDocument();
  });

  it("삭제 되돌리기 배너는 다른 화면에 다녀와도 남고, 되돌린 뒤 열린 묶음을 그대로 둔다", async () => {
    mocks.undoDeleteBatches.mockResolvedValue([
      {
        ok: true,
        groupId: 1,
        restoredFileIds: [12],
        missingPaths: [],
        detail: "restored",
      },
    ]);
    const first = render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalled());
    await fireEvent.keyDown(window, { key: "j" });
    await fireEvent.click(await screen.findByTestId("compare-delete-trigger"));
    await fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", {
        name: t("delete_dialog.btn_trash"),
      }),
    );
    await screen.findByRole("button", { name: t("review.undo") });
    first.unmount();

    render(Page);
    const undo = await screen.findByRole("button", { name: t("review.undo") });
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() =>
      expect(document.querySelector('[data-cluster-id="1"].card--selected')).not.toBeNull(),
    );
    await fireEvent.click(undo);
    await waitFor(() => expect(mocks.undoDeleteBatches).toHaveBeenCalledTimes(1));
    expect(mocks.undoDeleteBatches).toHaveBeenCalledWith([101]);
    expect(await screen.findByText("restored")).toBeInTheDocument();
    expect(document.querySelector('[data-cluster-id="1"].card--selected')).not.toBeNull();
    expect(screen.queryByRole("button", { name: t("review.undo") })).not.toBeInTheDocument();
  });

  it("C-1: 배너 되돌리기가 UNDO_BATCH_SUPERSEDED를 받으면 안내 문구를 띄우고 화면 상태를 복원하지 않는다", async () => {
    mocks.listClusters
      .mockResolvedValueOnce([cluster1, cluster2])
      .mockResolvedValue([cluster2]);
    mocks.countClusters
      .mockResolvedValueOnce(2)
      .mockResolvedValue(1);
    mocks.bulkDeleteFiles.mockResolvedValueOnce([
      {
        ok: true,
        removedFileIds: [12],
        reclaimedBytes: 1_000_000,
        detail: "deleted",
        rejectCode: null,
        batchId: 41,
      },
    ]);
    const supersededDetail = t("undo_messages.batch_superseded");
    mocks.undoDeleteBatches.mockResolvedValueOnce([
      {
        ok: false,
        groupId: null,
        restoredFileIds: [],
        missingPaths: [],
        code: "UNDO_BATCH_SUPERSEDED",
        detail: supersededDetail,
      },
    ]);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    await fireEvent.click(await screen.findByTestId("compare-delete-trigger"));
    await fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", {
        name: t("delete_dialog.btn_trash"),
      }),
    );

    const undo = await screen.findByRole("button", { name: t("review.undo") });
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).toBeNull());
    expect(document.querySelector('[data-cluster-id="2"]')).not.toBeNull();
    const listCallsBeforeUndo = mocks.listClusters.mock.calls.length;

    await fireEvent.click(undo);
    await waitFor(() => expect(mocks.undoDeleteBatches).toHaveBeenCalledTimes(1));
    expect(mocks.undoDeleteBatches).toHaveBeenCalledWith([41]);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(supersededDetail);
    // Nothing restored in the UI state: no reload, cluster 1 stays gone, Undo button dismissed.
    expect(mocks.listClusters).toHaveBeenCalledTimes(listCallsBeforeUndo);
    expect(document.querySelector('[data-cluster-id="1"]')).toBeNull();
    expect(document.querySelector('[data-cluster-id="2"]')).not.toBeNull();
    expect(screen.queryByRole("button", { name: t("review.undo") })).not.toBeInTheDocument();
  });

  it("batchId가 없는 삭제 결과는 배너에 되돌리기 버튼을 표시하지 않는다", async () => {
    mocks.bulkDeleteFiles.mockResolvedValueOnce([
      {
        ok: true,
        removedFileIds: [12],
        reclaimedBytes: 1_000_000,
        detail: "deleted without batch id",
        rejectCode: null,
      },
    ]);

    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalled());
    await fireEvent.keyDown(window, { key: "j" });
    await fireEvent.click(await screen.findByTestId("compare-delete-trigger"));
    await fireEvent.click(
      within(screen.getByRole("dialog")).getByRole("button", {
        name: t("delete_dialog.btn_trash"),
      }),
    );

    expect(await screen.findByText("deleted without batch id")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: t("review.undo") })).not.toBeInTheDocument();
    expect(mocks.undoDeleteBatches).not.toHaveBeenCalled();
  });

  it("일괄 삭제 되돌리기는 전체 batchIds를 undoDeleteBatches 한 번으로 호출한다", async () => {
    mocks.bulkDeleteFiles.mockResolvedValueOnce([
      {
        ok: true,
        removedFileIds: [12],
        reclaimedBytes: 1_000_000,
        detail: "",
        rejectCode: null,
        batchId: 501,
      },
      {
        ok: true,
        removedFileIds: [22],
        reclaimedBytes: 1_000_000,
        detail: "",
        rejectCode: null,
        batchId: 502,
      },
    ]);
    mocks.undoDeleteBatches.mockResolvedValueOnce([
      {
        ok: true,
        groupId: 2,
        restoredFileIds: [22],
        missingPaths: [],
        detail: "restored 502",
      },
      {
        ok: true,
        groupId: 1,
        restoredFileIds: [12],
        missingPaths: [],
        detail: "restored 501",
      },
    ]);

    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalled());
    await fireEvent.click(await screen.findByTestId("select-all-checkbox"));
    await fireEvent.click(await screen.findByTestId("bulk-delete-trash"));
    const dialog = await screen.findByRole("dialog");
    await fireEvent.click(
      within(dialog).getByRole("button", {
        name: t("bulk_dialog.btn_confirm_groups", {
          label: t("delete_dialog.btn_trash"),
          count: 2,
        }),
      }),
    );

    const undo = await screen.findByRole("button", { name: t("review.undo") });
    await fireEvent.click(undo);
    await waitFor(() => expect(mocks.undoDeleteBatches).toHaveBeenCalledTimes(1));
    expect(mocks.undoDeleteBatches).toHaveBeenCalledWith([501, 502]);
    expect(mocks.undoLastDelete).not.toHaveBeenCalled();
    expect(screen.queryByRole("button", { name: t("review.undo") })).not.toBeInTheDocument();
  });

  it("일괄 삭제는 그룹 요청을 나눠 보내고, 뒤 요청이 실패해도 앞서 지운 결과를 남긴다", async () => {
    const many = Array.from({ length: 25 }, (_, index) => makeCluster(index + 1));
    mocks.listClusters.mockResolvedValue(many);
    mocks.countClusters.mockResolvedValue(25);
    mocks.bulkDeleteFiles
      .mockImplementationOnce(async (requests: { fileIds: number[] }[]) =>
        requests.map((request, index) => ({
          ok: true,
          removedFileIds: [...request.fileIds],
          reclaimedBytes: 1_000_000,
          detail: "",
          rejectCode: null,
          batchId: 300 + index,
        })),
      )
      .mockRejectedValueOnce(new Error("connection lost"));

    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalled());
    await fireEvent.click(await screen.findByTestId("select-all-checkbox"));
    await fireEvent.click(await screen.findByTestId("bulk-delete-trash"));
    const dialog = await screen.findByRole("dialog");
    await fireEvent.click(
      within(dialog).getByRole("button", {
        name: t("bulk_dialog.btn_confirm_groups", {
          label: t("delete_dialog.btn_trash"),
          count: 25,
        }),
      }),
    );

    await waitFor(() => expect(mocks.bulkDeleteFiles).toHaveBeenCalledTimes(2));
    expect(mocks.bulkDeleteFiles.mock.calls[0][0]).toHaveLength(20);
    expect(mocks.bulkDeleteFiles.mock.calls[1][0]).toHaveLength(5);
    expect(
      await screen.findByRole("button", { name: t("review.undo") }),
    ).toBeInTheDocument();
  });

  it("announces card position, scopes arrows and shows keyboard help", async () => {
    render(Page);
    const card = await waitFor(() => {
      const element = document.querySelector<HTMLButtonElement>('button.card[data-cluster-id="1"]');
      expect(element).toBeInTheDocument();
      return element!;
    });
    expect(card.closest('[role="listitem"]')).toHaveAttribute("aria-posinset", "1");
    expect(card.closest('[role="listitem"]')).toHaveAttribute("aria-setsize", "2");
    card.focus();
    await fireEvent.keyDown(card, { key: "ArrowDown" });
    await screen.findByText(t("review.position", { index: 1, count: 2 }));
    const step = await screen.findByRole("button", { name: t("compare.next_group") });
    expect(step).toHaveAttribute("aria-keyshortcuts", "J ArrowDown");
    expect(step.querySelector("svg")).toBeTruthy();
    await fireEvent.keyDown(step, { key: "ArrowDown" });
    expect(card).toHaveAttribute("aria-pressed", "true");
    await fireEvent.keyDown(window, { key: "?" });
    const shortcutDialog = await screen.findByTestId("shortcut-dialog");
    expect(shortcutDialog).toBeVisible();
    expect(shortcutDialog).toHaveTextContent("둘 다 보관");
    expect(shortcutDialog).toHaveTextContent("Ctrl");
    expect(shortcutDialog.querySelectorAll("kbd.shortcut-kbd").length).toBeGreaterThanOrEqual(8);
  });

  it("유사도 필터 그룹에 접근성 라벨과 aria-pressed를 제공하고 검색 영역에 search 랜드마크를 쓴다", async () => {
    const { container } = render(Page);
    await screen.findByRole("searchbox");

    const trustNav = screen.getByRole("group", { name: t("review.trust_tabs_aria") });
    expect(trustNav).toBeInTheDocument();
    const pressedTabs = trustNav.querySelectorAll('button.tab[aria-pressed="true"]');
    expect(pressedTabs.length).toBe(1);

    const searchLandmark = container.querySelector("search.review__controls");
    expect(searchLandmark).not.toBeNull();
    expect(searchLandmark?.getAttribute("aria-label")).toBe(t("review.controls_aria"));
  });

  it("유휴 상태에서는 sampleFrames rAF 루프를 돌리지 않고 스캔 시작·종료·언마운트에서만 전환한다", async () => {
    let nextHandle = 1;
    const rafSpy = vi.spyOn(globalThis, "requestAnimationFrame").mockImplementation(() => nextHandle++);
    const cancelSpy = vi.spyOn(globalThis, "cancelAnimationFrame").mockImplementation(() => {});

    const { unmount } = render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalled());
    expect(rafSpy).not.toHaveBeenCalled();

    // 스캔 시작 -> sampleFrames 시작
    await pushSnapshot({
      pending: 10,
      running: 2,
      done: 5,
      failed: 0,
      runState: "running",
      groupsRevision: 1,
    });
    await waitFor(() => expect(rafSpy).toHaveBeenCalledTimes(1));

    // 스캔 지속(같은 scanningActive=true) -> 재시작하지 않음
    await pushSnapshot({
      pending: 9,
      running: 2,
      done: 6,
      failed: 0,
      runState: "running",
      groupsRevision: 1,
    });
    await Promise.resolve();
    expect(rafSpy).toHaveBeenCalledTimes(1);
    expect(cancelSpy).not.toHaveBeenCalled();

    // 스캔 종료 -> sampleFrames 중지
    await pushSnapshot({
      pending: 0,
      running: 0,
      done: 15,
      failed: 0,
      runState: "idle",
      groupsRevision: 1,
    });
    await waitFor(() => expect(cancelSpy).toHaveBeenCalledTimes(1));

    // 다시 스캔 시작 후 언마운트 -> 언마운트 시 중지
    await pushSnapshot({
      pending: 3,
      running: 1,
      done: 15,
      failed: 0,
      runState: "running",
      groupsRevision: 2,
    });
    await waitFor(() => expect(rafSpy).toHaveBeenCalledTimes(2));
    unmount();
    expect(cancelSpy).toHaveBeenCalledTimes(2);
  });

  it("$state.raw 목록에서 전체 불러오기·선택 토글·리비전 새로고침이 정상 반영된다", async () => {
    const page1 = Array.from({ length: 30 }, (_, i) => makeCluster(i + 1));
    const c31 = makeCluster(31);
    const c32 = makeCluster(32);
    const c1Updated = {
      ...page1[0],
      members: [
        { ...page1[0].members[0], path: "/videos/cluster_1_renamed.mp4" },
        page1[0].members[1],
      ],
    };

    mocks.countClusters.mockResolvedValue(32);
    mocks.listClusters
      .mockResolvedValueOnce(page1)
      .mockResolvedValueOnce([page1[29], c31, c32]) // overlap c30 deduplicated, c31+c32 appended
      .mockResolvedValueOnce([c1Updated, ...page1.slice(1), c31, c32]); // revision refresh

    render(Page);
    await waitFor(() =>
      expect(document.querySelector('[data-cluster-id="1"] .card__title')).toHaveTextContent(
        "cluster_1_best.mp4",
      ),
    );

    // 전체 불러오기(loadAllRemaining)로 중복 제거하며 나머지 페이지 반영
    await fireEvent.click(screen.getByTestId("load-all-clusters"));
    await waitFor(() => expect(screen.queryByTestId("load-all-clusters")).not.toBeInTheDocument());
    expect(screen.getByTestId("review-search")).toBeInTheDocument();

    // 개별 선택 토글 + 전체 선택 토글 (32개 전체 선택 확인)
    const firstCheck = document.querySelector<HTMLInputElement>(
      'input[data-testid="cluster-select-checkbox"][data-cluster-id="1"]',
    )!;
    await fireEvent.click(firstCheck);
    expect(screen.getByTestId("bulk-action-bar")).toHaveTextContent("1");
    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    expect(screen.getByTestId("bulk-action-bar")).toHaveTextContent("32");
    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    expect(screen.queryByTestId("bulk-action-bar")).not.toBeInTheDocument();

    // groupsRevision 증가 시 새로고침 결과(이름 변경)가 $state.raw 교체로 화면에 반영됨
    await pushSnapshot({
      pending: 0,
      running: 0,
      done: 32,
      failed: 0,
      runState: "idle",
      groupsRevision: 2,
    });
    await waitFor(() =>
      expect(document.querySelector('[data-cluster-id="1"] .card__title')).toHaveTextContent(
        "cluster_1_renamed.mp4",
      ),
    );
  });

  it("loadAllRemaining이 도중에 실패하면 오류를 알리고 자동 이어 불러오기를 다시 보내지 않는다", async () => {
    const page1 = Array.from({ length: 30 }, (_, i) => ({
      ...makeCluster(i + 1),
      introOutro: i > 0,
    }));
    const page2 = Array.from({ length: 30 }, (_, i) => ({
      ...makeCluster(i + 31),
      introOutro: true,
    }));

    mocks.countClusters.mockResolvedValue(90);
    mocks.listClusters
      .mockResolvedValueOnce(page1) // initial reload (offset 0)
      .mockResolvedValueOnce([page1[0]]) // auto loadMore stalls (added === 0 -> autoLoadStalled = true)
      .mockResolvedValueOnce(page2) // loadAllRemaining page 1 adds clusters -> clears autoLoadStalled
      .mockRejectedValue(new Error("network error")); // every later page fails

    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(2));
    const loadAllBtn = screen.getByTestId("load-all-clusters");
    expect(loadAllBtn).toBeEnabled();

    await fireEvent.click(loadAllBtn);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(4));
    expect(await screen.findByText(t("review.more_error"))).toBeInTheDocument();
    expect(loadAllBtn).toBeDisabled();
    // Visible cards stay under one page, so only the error stops the auto load-more effect.
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(mocks.listClusters).toHaveBeenCalledTimes(4);
  });

  it("자동 이어 불러오기가 실패하면 대기 없이 같은 요청을 되풀이하지 않는다", async () => {
    const page1 = Array.from({ length: 30 }, (_, i) => ({
      ...makeCluster(i + 1),
      introOutro: i > 0,
    }));
    mocks.countClusters.mockResolvedValue(90);
    mocks.listClusters
      .mockResolvedValueOnce(page1)
      .mockRejectedValue(new Error("server error"));

    render(Page);
    expect(await screen.findByText(t("review.more_error"))).toBeInTheDocument();
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(mocks.listClusters).toHaveBeenCalledTimes(2);
    mocks.listClusters.mockResolvedValueOnce(Array.from({ length: 30 }, (_, i) => makeCluster(i + 31)));
    await fireEvent.click(screen.getByText(t("review.retry_more")));
    expect(mocks.listClusters).toHaveBeenLastCalledWith(expect.objectContaining({ offset: 30 }));
    await waitFor(() => expect(screen.queryByText(t("review.more_error"))).toBeNull());
  });

  it("검색은 즉시 목록을 거르고 URL 동기화만 디바운스하며 언마운트 시 마지막 검색어를 기록한다", async () => {
    const gotoSpy = vi.spyOn(navModule, "goto").mockResolvedValue();
    const { unmount } = render(Page);
    await waitFor(() =>
      expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull(),
    );
    expect(document.querySelector('[data-cluster-id="2"]')).not.toBeNull();
    gotoSpy.mockClear();

    const search = screen.getByTestId("review-search") as HTMLInputElement;
    await fireEvent.input(search, { target: { value: "cluster_2" } });

    // List filters immediately (no debounce on filtering).
    expect(document.querySelector('[data-cluster-id="1"]')).toBeNull();
    expect(document.querySelector('[data-cluster-id="2"]')).not.toBeNull();
    // URL goto is debounced and not fired synchronously on the keystroke.
    expect(gotoSpy).not.toHaveBeenCalled();

    // Unmounting flushes the pending query to the URL so the last value is recorded.
    unmount();
    expect(gotoSpy).toHaveBeenCalledTimes(1);
    const urlArg = gotoSpy.mock.calls[0][0];
    expect(String(urlArg)).toContain("q=cluster_2");
  });

  it.each([true, false])("충돌 그룹을 clusterLocate 단일 호출로 찾고 해당 순번까지만 불러와 이동한다 (%s)", async found => {
    const holdRows = [
      ...Array.from({ length: 35 }, (_, i) => makeCluster(200 + i)),
      makeCluster(999),
    ];
    mocks.clusterLocate.mockResolvedValueOnce(
      found
        ? { review: "HOLD", index: 35, total: 100, token: "a".repeat(64), revision: 4 }
        : null,
    );
    mocks.listClusters.mockImplementation(async (q: {
      review?: string;
      limit?: number;
      onView?: (v: { token: string; revision: number; total: number }) => void;
    }) => {
      if (q.review === "HOLD") {
        q.onView?.({ token: "a".repeat(64), revision: 4, total: 100 });
        return holdRows.slice(0, q.limit ?? 30);
      }
      return [cluster1, cluster2];
    });
    vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts).mockResolvedValue([
      {
        fileId: 12,
        path: "/videos/cluster_1_dup.mp4",
        memberships: [
          { groupId: 1, trust: "EXACT", isBest: false },
          { groupId: 999, trust: "EXACT", isBest: true },
        ],
      },
    ]);
    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    mocks.listClusters.mockClear();
    mocks.countClusters.mockClear();

    await fireEvent.click(await screen.findByRole("button", { name: "이동 →" }));
    expect(mocks.clusterLocate).toHaveBeenCalledTimes(1);
    expect(mocks.clusterLocate).toHaveBeenCalledWith(999, ["UNREVIEWED", "HOLD", "DONE"]);
    expect(mocks.countClusters).not.toHaveBeenCalled();

    if (found) {
      await screen.findByText(t("review.goto_found", { tab: t("review.status_hold") }));
      expect(mocks.listClusters).toHaveBeenCalledTimes(1);
      expect(mocks.listClusters).toHaveBeenCalledWith(
        expect.objectContaining({ review: "HOLD", offset: 0, limit: 36 }),
      );
      await waitFor(() =>
        expect(document.querySelector('button.card[data-cluster-id="999"]')).toHaveAttribute(
          "aria-pressed",
          "true",
        ),
      );
    } else {
      await screen.findByText(t("review.goto_group_not_found", { groupId: 999 }));
      expect(mocks.listClusters).not.toHaveBeenCalled();
      expect(document.querySelector('button.card[data-cluster-id="1"]')).toBeTruthy();
    }
    vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts).mockResolvedValue([]);
  });

  it("clusterLocate가 실패하거나 잘못된 응답으로 거부되면 뷰를 바꾸지 않고 실패 안내를 표시한다", async () => {
    mocks.clusterLocate.mockRejectedValueOnce(new Error("invalid cluster_locate payload"));
    vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts).mockResolvedValue([
      {
        fileId: 12,
        path: "/videos/cluster_1_dup.mp4",
        memberships: [
          { groupId: 1, trust: "EXACT", isBest: false },
          { groupId: 999, trust: "EXACT", isBest: true },
        ],
      },
    ]);
    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    mocks.listClusters.mockClear();

    await fireEvent.click(await screen.findByRole("button", { name: "이동 →" }));
    await screen.findByText(t("review.goto_failed"));
    expect(mocks.listClusters).not.toHaveBeenCalled();
    expect(document.querySelector('button.card[data-cluster-id="1"]')).toBeTruthy();
    vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts).mockResolvedValue([]);
  });

  it("shows server search total and bounds selection to loaded results", async () => {
    const rows = Array.from({ length: 30 }, (_, i) => makeCluster(i + 1));
    mocks.listClusters.mockResolvedValue(rows);
    mocks.countClusters.mockImplementation(async (_t?: string, _r?: string, search?: string) => search ? 500 : 30);
    render(Page);
    const input = await screen.findByRole("searchbox", { name: t("review.search_aria") });
    await fireEvent.input(input, { target: { value: "cluster_" } });
    await screen.findByText(t("review.count_search_loaded", { count: 30, total: 500 }));
    expect(screen.getByText(t("review.select_all_search", { count: 30 }))).toBeVisible();
  });

  it("검색어와 구성원 수·최대 크기 정렬은 서버로 보내 불러오지 않은 그룹까지 찾고 정렬한다", async () => {
    const page1 = Array.from({ length: 30 }, (_, i) => makeCluster(i + 1));
    mocks.countClusters.mockImplementation(async (_t?: string, _r?: string, search?: string) =>
      search ? 1 : 40,
    );
    mocks.listClusters.mockImplementation(async (q: { search?: string }) =>
      q.search === "cluster_35_" ? [makeCluster(35)] : page1,
    );
    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());

    await fireEvent.input(screen.getByTestId("review-search"), { target: { value: " cluster_35_ " } });
    await waitFor(() =>
      expect(document.querySelector('[data-cluster-id="35"]')).not.toBeNull(),
    );
    expect(mocks.listClusters).toHaveBeenLastCalledWith(
      expect.objectContaining({ search: "cluster_35_", offset: 0 }),
    );
    expect(mocks.countClusters).toHaveBeenCalledWith(undefined, "UNREVIEWED", "cluster_35_");
    // 탭 배지는 검색과 무관하게 탭 전체를 센다.
    expect(mocks.clusterTabCounts).toHaveBeenCalledWith(undefined, "UNREVIEWED");
    // 검색으로 목록이 바뀌어도 열어 둔 비교는 닫지 않는다.
    expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument();

    await fireEvent.input(screen.getByTestId("review-search"), { target: { value: "no-such" } });
    expect(await screen.findByText(t("review.empty_search_none"))).toBeInTheDocument();
  });

  it("미검토 탭의 신뢰도 필터 결과가 0건일 때 전체 미검토 보기 버튼이 reload를 호출해 목록을 복구한다", async () => {
    mocks.countClusters.mockImplementation(async (trust?: string) => (trust === "EXACT" ? 0 : 2));
    mocks.listClusters.mockImplementation(async (q: { trust?: string }) =>
      q.trust === "EXACT" ? [] : [cluster1, cluster2],
    );

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    const trustNav = screen.getByRole("group", { name: t("review.trust_tabs_aria") });
    await fireEvent.click(within(trustNav).getByRole("button", { name: new RegExp(t("review.tab_exact")) }));
    const resetBtn = await screen.findByRole("button", { name: t("review.empty_filtered_btn") });
    mocks.listClusters.mockClear();

    await fireEvent.click(resetBtn);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    expect(mocks.listClusters).toHaveBeenCalled();
  });

  it("고른 파일 있음·정리 끝난 그룹 숨김 필터 결과가 0건이면 빈 상태와 필터 초기화 버튼을 표시한다", async () => {
    const resolvedOnly: ContentCluster = {
      ...makeCluster(5),
      members: [makeCluster(5).members[0]],
    };
    mocks.countClusters.mockResolvedValue(1);
    mocks.listClusters.mockResolvedValue([resolvedOnly]);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="5"]')).not.toBeNull());

    await fireEvent.click(screen.getByTestId("filter-hide-resolved"));
    const clearBtn = await screen.findByTestId("empty-filter-reset");
    expect(clearBtn).toBeInTheDocument();

    await fireEvent.click(clearBtn);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="5"]')).not.toBeNull());
  });

  it("decide 및 openBulkDialog 진행 중 중복 입력을 무시한다", async () => {
    let releaseDecide!: () => void;
    mocks.setReviewDecision.mockImplementationOnce(
      () => new Promise<void>((resolve) => { releaseDecide = resolve; }),
    );

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());

    await fireEvent.keyDown(window, { key: "1" });
    await fireEvent.keyDown(window, { key: "1" });
    expect(mocks.setReviewDecision).toHaveBeenCalledTimes(1);

    releaseDecide();
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(2));

    // openBulkDialog 진행 중 중복 클릭 무시
    const fetchConflictsSpy = vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts);
    fetchConflictsSpy.mockClear();
    let releaseBulkConflicts!: (value: []) => void;
    fetchConflictsSpy.mockImplementationOnce(
      () => new Promise<[]>((resolve) => { releaseBulkConflicts = resolve; }),
    );
    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    const bulkBtn = await screen.findByTestId("bulk-delete-trash");
    await fireEvent.click(bulkBtn);
    await fireEvent.click(bulkBtn);
    await fireEvent.keyDown(window, { key: "Delete" });
    expect(fetchConflictsSpy).toHaveBeenCalledTimes(1);
    expect(bulkBtn).toBeDisabled();

    releaseBulkConflicts([]);
    await waitFor(() => expect(screen.getByRole("dialog")).toBeInTheDocument());
  });

  it("단축키로 한 단일 판단은 그룹이 어느 상태로 갔는지 배너로 알린다", async () => {
    mocks.reviewPairDecisions.mockRejectedValueOnce(new Error("snapshot unavailable"));
    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());

    await fireEvent.keyDown(window, { key: "3" });
    expect(
      await screen.findByText(
        t("review.undo_status_change", { count: 1, status: t("compare.mark_hold") }),
      ),
    ).toBeInTheDocument();
    expect(mocks.setReviewDecision).toHaveBeenCalledWith([11, 12], "hold");
    // 사전 스냅샷 조회에 실패하면 판단은 진행하되 되돌리기 버튼을 내지 않는다.
    expect(screen.queryByTestId("undo-review-decision")).toBeNull();
  });

  it("판단 되돌리기는 판단 전에 읽은 쌍 판단을 그대로 다시 쓴다", async () => {
    reviewBannerStore.save({ detail: "deleted", deleteBatchIds: [77], visible: true, ok: true, reviewUndo: null });
    const prior = [{ fileA: 11, fileB: 12, decision: "keep_both" as const }];
    mocks.reviewPairDecisions.mockResolvedValueOnce(prior);
    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());

    await fireEvent.keyDown(window, { key: "3" });
    const undo = await screen.findByTestId("undo-review-decision");
    expect(screen.getByText("deleted")).toBeVisible();
    expect(reviewBannerStore.get().deleteBatchIds).toEqual([77]);
    expect(mocks.reviewPairDecisions).toHaveBeenCalledWith([[11, 12]]);
    expect(mocks.reviewPairDecisions.mock.invocationCallOrder[0]).toBeLessThan(
      mocks.setReviewDecision.mock.invocationCallOrder[0],
    );
    const listCalls = mocks.listClusters.mock.calls.length;

    await fireEvent.click(undo);
    await waitFor(() =>
      expect(mocks.restoreReviewDecisions).toHaveBeenCalledWith([[11, 12]], prior),
    );
    expect(
      await screen.findByText(t("review.undo_decision_done", { count: 1 })),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("undo-review-decision")).toBeNull();
    await waitFor(() => expect(mocks.listClusters.mock.calls.length).toBeGreaterThan(listCalls));
  });

  it("판단 뒤 목록을 받기 전에 groups_revision을 받아, 같은 변경으로 다음 폴링이 목록을 다시 받지 않는다", async () => {
    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());

    const afterDecision = {
      pending: 0,
      running: 0,
      done: 2,
      failed: 0,
      runState: "idle" as const,
      groupsRevision: 2,
    };
    mocks.progress.mockResolvedValueOnce(afterDecision);
    mocks.countClusters.mockResolvedValue(1);
    mocks.listClusters.mockResolvedValue([cluster2]);
    mocks.listClusters.mockClear();
    mocks.progress.mockClear();

    await fireEvent.keyDown(window, { key: "1" });
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(1));
    expect(mocks.progress).toHaveBeenCalledTimes(1);
    expect(mocks.progress.mock.invocationCallOrder[0]).toBeLessThan(
      mocks.listClusters.mock.invocationCallOrder[0],
    );

    // 다음 폴링이 같은 리비전을 보고하면 목록을 다시 받지 않는다.
    await pushSnapshot({ ...afterDecision, done: 3 });
    await new Promise((r) => setTimeout(r, 20));
    expect(mocks.listClusters).toHaveBeenCalledTimes(1);

    // 그 뒤의 실제 변경(더 큰 리비전)은 그대로 반영한다.
    await pushSnapshot({ ...afterDecision, groupsRevision: 3 });
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(2));
  });

  it("refreshTabCounts가 단일 clusterTabCounts RPC를 사용하고 중복 countClusters RPC를 보내지 않는다", async () => {
    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(mocks.clusterTabCounts).toHaveBeenCalledTimes(1));
    expect(mocks.clusterTabCounts).toHaveBeenCalledWith(undefined, "UNREVIEWED");
    expect(mocks.countClusters).toHaveBeenCalledTimes(1);
  });

  it("bulkDecide는 부분 실패 시 이진 분할로 성공한 클러스터만 반영·선택 해제하고 실패 항목은 유지한다", async () => {
    const cluster3 = makeCluster(3);
    let remainingCount = 3;
    mocks.countClusters.mockImplementation(async () => remainingCount);
    mocks.listClusters
      .mockResolvedValueOnce([cluster1, cluster2, cluster3])
      .mockResolvedValueOnce([cluster2]);
    mocks.bulkSetReviewDecision.mockImplementation(async (groups: number[][]) => {
      if (groups.some((fileIds) => fileIds.includes(21))) {
        throw new Error("synthetic decision failure");
      }
      remainingCount -= groups.length;
    });

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="3"]')).not.toBeNull());

    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    expect(screen.getByTestId("bulk-action-bar")).toHaveTextContent("3");

    await fireEvent.click(screen.getByTestId("bulk-decide-keep"));

    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(2));
    // Bisected batches: [1,2,3] fails -> [1,2] fails, [3] succeeds -> [1] succeeds, [2] fails.
    expect(mocks.bulkSetReviewDecision.mock.calls.map(([g]) => g.length)).toEqual([3, 2, 1, 1, 1]);
    expect(mocks.setReviewDecision).not.toHaveBeenCalled();
    // Only the failed cluster (cluster2) remains selected for retry.
    expect(screen.getByTestId("bulk-action-bar")).toHaveTextContent("1");
  });

  it("clusterTabCounts와 bulkSetReviewDecision이 단일 IPC 배치 경로를 사용한다", async () => {
    const cluster3 = makeCluster(3);
    mocks.clusterTabCounts.mockResolvedValue({
      all: 3,
      exact: 3,
      veryLikely: 0,
      possible: 0,
      unreviewed: 3,
      hold: 0,
      done: 0,
    });
    mocks.countClusters.mockResolvedValue(3);
    mocks.listClusters
      .mockResolvedValueOnce([cluster1, cluster2, cluster3])
      .mockResolvedValueOnce([]);
    render(Page);
    await waitFor(() => expect(mocks.clusterTabCounts).toHaveBeenCalledTimes(1));
    // Reload calls countClusters once for total; tab badges use single clusterTabCounts RPC.
    expect(mocks.countClusters).toHaveBeenCalledTimes(1);

    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    mocks.countClusters.mockResolvedValue(0);
    await fireEvent.click(screen.getByTestId("bulk-decide-keep"));

    await waitFor(() => expect(mocks.bulkSetReviewDecision).toHaveBeenCalledTimes(1));
    expect(mocks.bulkSetReviewDecision).toHaveBeenCalledWith(
      [
        [11, 12],
        [21, 22],
        [31, 32],
      ],
      "keep_both",
    );
    expect(mocks.setReviewDecision).not.toHaveBeenCalled();
  });

  it("배치 요청이 거부되면 이진 분할로 최대 4개 동시 요청을 지키며 실패 항목만 선택에 남긴다", async () => {
    const batch = Array.from({ length: 16 }, (_, i) => makeCluster(i + 1));
    const badFileId = 7 * 10 + 1;
    let inFlight = 0;
    let maxInFlight = 0;
    let remainingCount = 16;
    mocks.bulkSetReviewDecision.mockImplementation(async (groups: number[][]) => {
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      await new Promise((r) => setTimeout(r, 5));
      inFlight -= 1;
      if (groups.some((fileIds) => fileIds.includes(badFileId))) {
        throw new Error("REVIEW_FILES_INACTIVE");
      }
      remainingCount -= groups.length;
    });
    mocks.countClusters.mockImplementation(async () => remainingCount);
    mocks.listClusters
      .mockResolvedValueOnce(batch)
      .mockResolvedValueOnce([batch[6]]);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    await fireEvent.click(screen.getByTestId("bulk-decide-keep"));

    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(2));
    // 16 -> 8+8 -> 4+4 -> 2+2 -> 1+1: 9 RPCs total instead of 1 + 16 = 17.
    expect(mocks.bulkSetReviewDecision).toHaveBeenCalledTimes(9);
    expect(maxInFlight).toBeLessThanOrEqual(4);
    expect(mocks.setReviewDecision).not.toHaveBeenCalled();
    // Only the stale cluster (cluster 7) stays selected.
    await waitFor(() =>
      expect(screen.getByTestId("bulk-action-bar")).toHaveTextContent("1"),
    );
  });

  it("탭 전환 응답을 기다리는 동안 이전 탭 목록을 흐리게 하고 누를 수 없게 한다", async () => {
    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    const scroll = screen.getByTestId("review-scroll");
    expect(scroll.inert).toBe(false);

    let release!: (value: ContentCluster[]) => void;
    mocks.listClusters.mockImplementationOnce(
      () => new Promise<ContentCluster[]>((resolve) => { release = resolve; }),
    );
    await fireEvent.click(document.querySelector<HTMLButtonElement>('.review__tabs button[title="완전 동일"]')!);
    await waitFor(() => expect(scroll).toHaveClass("review__scroll--replacing"));
    // Svelte sets the `inert` property; browsers reflect it to the attribute, jsdom does not.
    expect(scroll.inert).toBe(true);

    release([cluster2]);
    await waitFor(() => expect(scroll).not.toHaveClass("review__scroll--replacing"));
    expect(scroll.inert).toBe(false);
  });

  it("신뢰도 필터 탭 전환 시 bulkSelectedIds를 초기화해 다른 탭의 잔여 선택을 남기지 않는다", async () => {
    const cluster = makeCluster(101);
    mocks.countClusters.mockResolvedValue(1);
    mocks.listClusters.mockResolvedValue([cluster]);

    render(Page);
    await waitFor(() => expect(screen.getByTestId("select-all-checkbox")).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    expect(screen.getByTestId("bulk-action-bar")).toBeInTheDocument();

    mocks.countClusters.mockResolvedValue(0);
    mocks.listClusters.mockResolvedValue([]);
    await fireEvent.click(document.querySelector<HTMLButtonElement>('.review__tabs button[title="완전 동일"]')!);

    await waitFor(() => {
      expect(screen.queryByTestId("bulk-action-bar")).not.toBeInTheDocument();
    });
  });

  it("일괄 삭제 충돌 조회를 기다리는 사이 탭을 바꾸면 지난 탭의 대화상자를 열지 않는다", async () => {
    render(Page);
    await waitFor(() => expect(screen.getByTestId("select-all-checkbox")).toBeInTheDocument());

    const fetchConflictsSpy = vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts);
    let releaseConflicts!: (value: []) => void;
    fetchConflictsSpy.mockImplementationOnce(
      () => new Promise<[]>((resolve) => { releaseConflicts = resolve; }),
    );
    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    await fireEvent.click(await screen.findByTestId("bulk-delete-trash"));
    expect(fetchConflictsSpy).toHaveBeenCalledTimes(1);

    mocks.countClusters.mockResolvedValue(0);
    mocks.listClusters.mockResolvedValue([]);
    await fireEvent.click(document.querySelector<HTMLButtonElement>('.review__tabs button[title="완전 동일"]')!);
    releaseConflicts([]);
    await new Promise((r) => setTimeout(r, 50));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("loadAllRemaining은 첫 화면 30건을 유지한 채 큰 페이지(2000)로 누락·중복 없이 받고 필터 전환 시 즉시 중단한다", async () => {
    const all = Array.from({ length: 4050 }, (_, i) => makeCluster(i + 1));
    mocks.countClusters.mockResolvedValue(all.length);
    mocks.listClusters.mockImplementation(async (q: { offset?: number; limit?: number }) => {
      const offset = q.offset ?? 0;
      const limit = q.limit ?? 30;
      return all.slice(offset, offset + limit);
    });

    render(Page);
    const loadAllBtn = await screen.findByTestId("load-all-clusters");
    expect(mocks.listClusters).toHaveBeenCalledTimes(1);
    expect(mocks.listClusters).toHaveBeenLastCalledWith(
      expect.objectContaining({ offset: 0, limit: 30 }),
    );

    await fireEvent.click(loadAllBtn);
    await waitFor(() => expect(screen.queryByTestId("load-all-clusters")).not.toBeInTheDocument());

    // Initial 30 + 3 chunks of 2000 (offsets 30, 2030, 4030) = 4 RPCs total.
    expect(mocks.listClusters).toHaveBeenCalledTimes(4);
    expect(mocks.listClusters.mock.calls.slice(1).map(([q]) => [q.offset, q.limit])).toEqual([
      [30, 2000],
      [2030, 2000],
      [4030, 2000],
    ]);
    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    expect(screen.getByTestId("bulk-action-bar")).toHaveTextContent("4,050");

    // Switching filter mid-loadAllRemaining cancels remaining chunks and drops stale response.
    cleanup();
    mocks.listClusters.mockReset();
    mocks.countClusters.mockReset();
    const exactOnly = [makeCluster(9001)];
    let releaseStaleLoadAll!: (value: ContentCluster[]) => void;
    mocks.countClusters.mockImplementation(async (trust?: string) =>
      trust === "EXACT" ? exactOnly.length : all.length,
    );
    mocks.listClusters.mockImplementation((q: { trust?: string; offset?: number; limit?: number }) => {
      if (q.trust === "EXACT") return Promise.resolve(exactOnly);
      if ((q.offset ?? 0) === 0) return Promise.resolve(all.slice(0, 30));
      return new Promise<ContentCluster[]>((resolve) => {
        releaseStaleLoadAll = resolve;
      });
    });

    render(Page);
    await waitFor(() => expect(screen.getByTestId("load-all-clusters")).toBeEnabled());
    await fireEvent.click(screen.getByTestId("load-all-clusters"));
    await waitFor(() => expect(releaseStaleLoadAll).toBeTypeOf("function"));

    const trustNav = screen.getByRole("group", { name: t("review.trust_tabs_aria") });
    await fireEvent.click(within(trustNav).getByRole("button", { name: new RegExp(t("review.tab_exact")) }));
    await waitFor(() =>
      expect(document.querySelector('[data-cluster-id="9001"]')).not.toBeNull(),
    );

    releaseStaleLoadAll(all.slice(30, 2030));
    await Promise.resolve();
    await Promise.resolve();
    expect(document.querySelector('[data-cluster-id="9001"]')).not.toBeNull();
    expect(document.querySelector('[data-cluster-id="31"]')).toBeNull();
  });

  it("P5: refresh·삭제·필터 전환 뒤 재등장한 클러스터 ID가 오래된 집합에 가려지지 않는다", async () => {
    // 1) Refresh drops cluster 2 (introOutro items trigger auto loadMore when visible < 30).
    const c1 = makeCluster(1);
    const c2 = makeCluster(2);
    const c3 = makeCluster(3);
    mocks.countClusters.mockResolvedValueOnce(2).mockResolvedValueOnce(3).mockResolvedValue(3);
    mocks.listClusters
      .mockResolvedValueOnce([c1, c2]) // initial reload -> shown = {1, 2}
      .mockResolvedValueOnce([c1, c3]) // refresh drops c2 -> mergeStable yields [c1] -> shown = {1}
      .mockResolvedValueOnce([c1, c2, c3]); // auto loadMore returns c2 & c3 -> c2 must NOT be hidden!

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="2"]')).not.toBeNull());

    // Trigger background refresh via groupsRevision bump
    await pushSnapshot({
      pending: 0,
      running: 0,
      done: 4,
      failed: 0,
      runState: "idle",
      groupsRevision: 2,
    });

    // After refresh drops c2 and total=3 > clusters.length(1) + pendingNew(1), auto loadMore runs
    // and receives [c1, c2, c3]; c2 must reappear alongside c3.
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(3));
    await waitFor(() => {
      expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull();
      expect(document.querySelector('[data-cluster-id="2"]')).not.toBeNull();
      expect(document.querySelector('[data-cluster-id="3"]')).not.toBeNull();
    });

    // 2) Delete/decide relist removes c1, then filter switch back restores c1 without stale hiding.
    mocks.countClusters.mockResolvedValue(2);
    mocks.listClusters.mockResolvedValueOnce([c2, c3]);
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"].card--selected')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "1" });
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).toBeNull());

    // Switch filter to EXACT and receive c1 again -> must render cleanly.
    mocks.countClusters.mockResolvedValue(1);
    mocks.listClusters.mockResolvedValueOnce([c1]);
    const trustNav = screen.getByRole("group", { name: t("review.trust_tabs_aria") });
    await fireEvent.click(within(trustNav).getByRole("button", { name: new RegExp(t("review.tab_exact")) }));
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
  });

  it("U-H-03: 일괄 삭제 대화상자가 열린 동안 클러스터가 바뀌면 무통지 삭제 대신 계획·충돌을 갱신하고 재확인을 요구하며 삭제 후 충돌 캐시를 비운다", async () => {
    const c1Initial = makeCluster(1);
    const c1Updated: ContentCluster = {
      ...c1Initial,
      members: [
        ...c1Initial.members,
        {
          ...c1Initial.members[1],
          fileId: 13,
          path: "/videos/cluster_1_extra_dup.mp4",
        },
      ],
    };

    mocks.countClusters.mockResolvedValue(1);
    mocks.listClusters.mockResolvedValueOnce([c1Initial]).mockResolvedValue([c1Updated]);
    mocks.bulkDeleteFiles.mockResolvedValue([
      {
        ok: true,
        removedFileIds: [12, 13],
        reclaimedBytes: 2_000_000,
        detail: "deleted",
        rejectCode: null,
      },
    ]);
    vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts)
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([
        {
          fileId: 13,
          path: "/videos/cluster_1_extra_dup.mp4",
          memberships: [
            { groupId: 1, trust: "EXACT", isBest: false },
            { groupId: 77, trust: "EXACT", isBest: true },
          ],
        },
      ]);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    // Select cluster 1 via bulk checkbox and open bulk delete dialog
    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    await fireEvent.click(screen.getByTestId("bulk-delete-trash"));

    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/1개 파일을 정리/)).toBeInTheDocument();

    // Background refresh updates cluster 1 with an extra file while dialog is open
    await pushSnapshot({
      pending: 0,
      running: 0,
      done: 3,
      failed: 0,
      runState: "idle",
      groupsRevision: 2,
    });
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(2));

    // Clicking confirm now must NOT call bulkDeleteFiles; it must refresh plan + conflicts and ask to reconfirm
    await fireEvent.click(within(dialog).getByRole("button", { name: /휴지통으로 이동 \(1개 그룹\)/ }));

    await waitFor(() => {
      expect(within(dialog).getByText(/2개 파일을 정리/)).toBeInTheDocument();
    });
    expect(mocks.bulkDeleteFiles).not.toHaveBeenCalled();
    expect(within(dialog).getByTestId("bulk-cross-group-conflicts")).toBeInTheDocument();
    expect(within(dialog).getByTestId("bulk-plan-changed-notice")).toBeInTheDocument();

    // Acknowledge new conflict and confirm again -> executes and clears cross-group conflict cache
    await fireEvent.click(within(dialog).getByRole("checkbox"));
    await fireEvent.click(within(dialog).getByRole("button", { name: /휴지통으로 이동 \(1개 그룹\)/ }));

    await waitFor(() => expect(mocks.bulkDeleteFiles).toHaveBeenCalledTimes(1));
    expect(conflictsCache.clearCrossGroupConflictsCache).toHaveBeenCalled();
  });

  it("U-M-05: resetViewFilters clears bulkSelectedIds when resetting trust filter under UNREVIEWED", async () => {
    const c1 = makeCluster(1);
    let exactEmpty = false;
    mocks.countClusters.mockImplementation(async (trust?: string) => {
      if (trust === "EXACT") return exactEmpty ? 0 : 1;
      return 1;
    });
    mocks.listClusters.mockImplementation(async (q: { trust?: string }) => {
      if (q.trust === "EXACT") return exactEmpty ? [] : [c1];
      return [c1];
    });

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    // Switch to EXACT tab and select cluster 1
    const trustNav = screen.getByRole("group", { name: t("review.trust_tabs_aria") });
    await fireEvent.click(within(trustNav).getByRole("button", { name: new RegExp(t("review.tab_exact")) }));
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    expect(screen.getByTestId("bulk-action-bar")).toBeInTheDocument();

    // Background refresh empties EXACT view (without changing review tab)
    exactEmpty = true;
    await pushSnapshot({
      pending: 0,
      running: 0,
      done: 5,
      failed: 0,
      runState: "idle",
      groupsRevision: 2,
    });
    const resetBtn = await screen.findByRole("button", { name: t("review.empty_filtered_btn") });
    await fireEvent.click(resetBtn);

    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    expect(screen.queryByTestId("bulk-action-bar")).toBeNull();
  });

  it("U-M-11: keeps list, counts, and tabs updating once per groupsRevision while a cluster is open without repeating discarded cluster_stats", async () => {
    let tabCountsCalls = 0;
    mocks.clusterTabCounts.mockImplementation(async () => {
      tabCountsCalls += 1;
      return {
        all: tabCountsCalls > 1 ? 3 : 2,
        exact: tabCountsCalls > 1 ? 3 : 2,
        veryLikely: 0,
        possible: 0,
        unreviewed: tabCountsCalls > 1 ? 3 : 2,
        hold: 0,
        done: 0,
      };
    });
    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    // Open cluster 1 in CompareView
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());

    mocks.countClusters.mockClear();
    mocks.listClusters.mockClear();
    const tabCallsBefore = tabCountsCalls;

    // Server now has a 3rd cluster on groupsRevision 2
    mocks.countClusters.mockResolvedValue(3);
    mocks.listClusters.mockResolvedValue([makeCluster(3), makeCluster(1), makeCluster(2)]);

    // Simulate 5 progress ticks at groupsRevision 2 while CompareView stays open
    for (let tick = 1; tick <= 5; tick += 1) {
      await pushSnapshot({
        pending: 5 - tick,
        running: 1,
        done: 2 + tick,
        failed: 0,
        runState: "running",
        groupsRevision: 2,
      });
      await Promise.resolve();
      await Promise.resolve();
    }
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(1));
    await new Promise((r) => setTimeout(r, 20));

    // List, total count, and tab counts updated ONCE for revision 2 (no repeated discarded cluster_stats on ticks 2..5)
    expect(mocks.countClusters).toHaveBeenCalledTimes(1);
    const refreshListCalls = mocks.listClusters.mock.calls.filter(
      ([args]) => (args as { offset?: number }).offset === 0,
    );
    expect(refreshListCalls).toHaveLength(1);
    expect(tabCountsCalls).toBe(tabCallsBefore + 1);
    expect(screen.getByRole("button", { name: /새 결과 1개/ })).toBeInTheDocument();

    // Legacy daemon without groupsRevision while cluster is open: skip discarded countClusters
    mocks.countClusters.mockClear();
    for (let tick = 1; tick <= 3; tick += 1) {
      await pushSnapshot({
        pending: 3 - tick,
        running: 1,
        done: 7 + tick,
        failed: 0,
        runState: "running",
      });
      await Promise.resolve();
      await Promise.resolve();
    }
    await new Promise((r) => setTimeout(r, 20));
    expect(mocks.countClusters).toHaveBeenCalledTimes(0);

    // Closing CompareView triggers catch-up refresh when revision was absent
    await fireEvent.click(screen.getByRole("button", { name: t("compare.close_btn") }));
    await waitFor(() => expect(mocks.countClusters).toHaveBeenCalledTimes(1));
  });

  it("resets bulkDialogOpen and reports error when BulkDeleteDialog lazy chunk fails to load, allowing retry", async () => {
    errorStore.dismissAll();
    const realLoader = lazyReview.loadBulkDeleteDialog;
    const spy = vi
      .spyOn(lazyReview, "loadBulkDeleteDialog")
      .mockRejectedValueOnce(new Error("Failed to fetch BulkDeleteDialog chunk (404)"))
      .mockImplementationOnce(() => realLoader());
    try {
      render(Page);
      await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

      await fireEvent.click(screen.getByTestId("select-all-checkbox"));
      const bulkTrashBtn = screen.getByTestId("bulk-delete-trash");
      await fireEvent.click(bulkTrashBtn);

      await waitFor(() => expect(errorStore.errors.length).toBeGreaterThan(0));
      expect(errorStore.errors[0].message).toContain("404");
      expect(screen.queryByRole("dialog")).toBeNull();

      // Retry after chunk becomes available must succeed (bulkDialogOpen was reset, not stuck true)
      await fireEvent.click(bulkTrashBtn);
      await waitFor(() => expect(screen.getByRole("dialog")).toBeInTheDocument());
      expect(spy).toHaveBeenCalledTimes(2);
    } finally {
      spy.mockRestore();
      errorStore.dismissAll();
    }
  });

  it("clears selectedCluster and reports error when CompareView lazy chunk fails to load", async () => {
    errorStore.dismissAll();
    const realLoader = lazyReview.loadCompareView;
    const spy = vi
      .spyOn(lazyReview, "loadCompareView")
      .mockRejectedValueOnce(new Error("Failed to fetch CompareView chunk (404)"))
      .mockImplementationOnce(() => realLoader());
    try {
      render(Page);
      await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
      await fireEvent.keyDown(window, { key: "j" });

      await waitFor(() => expect(errorStore.errors.length).toBeGreaterThan(0));
      expect(errorStore.errors[0].message).toContain("404");
      // Split view must close so mobile users are not stranded in an empty detail pane
      await waitFor(() => expect(document.querySelector(".review--split")).toBeNull());

      // Retry after chunk becomes available must render CompareView
      await fireEvent.keyDown(window, { key: "j" });
      await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());
      expect(spy).toHaveBeenCalledTimes(2);
    } finally {
      spy.mockRestore();
      errorStore.dismissAll();
    }
  });

  it("shows a message when confirmBulkDelete closes because selected clusters vanished", async () => {
    const c1 = makeCluster(1);
    mocks.countClusters.mockResolvedValueOnce(1).mockResolvedValue(0);
    mocks.listClusters.mockResolvedValueOnce([c1]).mockResolvedValue([]);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    await fireEvent.click(screen.getByTestId("bulk-delete-trash"));
    const dialog = await screen.findByRole("dialog");

    // Background refresh removes cluster 1 while bulk dialog is open
    await pushSnapshot({
      pending: 0,
      running: 0,
      done: 3,
      failed: 0,
      runState: "idle",
      groupsRevision: 2,
    });
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(2));

    await fireEvent.click(within(dialog).getByRole("button", { name: /휴지통으로 이동 \(1개 그룹\)/ }));

    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(screen.getByText(t("bulk_dialog.desc_empty"))).toBeInTheDocument();
  });

  it("reports a toast when execute() returns rejectCode null because selectedCluster vanished", async () => {
    errorStore.dismissAll();
    let capturedOnexecute: ((ids: number[], mode: "trash") => Promise<{ ok: boolean; rejectCode: string | null }>) | null = null;
    let capturedOnclose: (() => void) | null = null;
    const realLoader = lazyReview.loadCompareView;
    const spy = vi.spyOn(lazyReview, "loadCompareView").mockImplementationOnce(async () => {
      const Real = await realLoader();
      return ((anchor: unknown, props: Record<string, unknown>) => {
        capturedOnexecute = props.onexecute as typeof capturedOnexecute;
        capturedOnclose = props.onclose as typeof capturedOnclose;
        return (Real as unknown as (a: unknown, p: Record<string, unknown>) => unknown)(anchor, props);
      }) as unknown as Awaited<ReturnType<typeof realLoader>>;
    });
    try {
      render(Page);
      await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
      await fireEvent.keyDown(window, { key: "j" });
      await waitFor(() => expect(capturedOnexecute).not.toBeNull());

      // Clear selectedCluster before execute() runs
      capturedOnclose!();
      const outcome = await capturedOnexecute!([12], "trash");
      expect(outcome.ok).toBe(false);
      expect(outcome.rejectCode).toBeNull();
      expect(errorStore.errors.length).toBeGreaterThan(0);
      expect(errorStore.errors[0].message).toContain(t("review.delete_none_selected"));
    } finally {
      spy.mockRestore();
      errorStore.dismissAll();
    }
  });

  it("UX-04 & UX-09: sends reclaimable sort to the server, preserves server order without partial-sort notice, and formats thousands with commas", async () => {
    mocks.countClusters.mockResolvedValue(1200);
    const smallReclaim = makeCluster(2);
    smallReclaim.members[1].sizeBytes = 500_000;
    const largeReclaim = makeCluster(1);
    largeReclaim.members[1].sizeBytes = 9_000_000;
    mocks.listClusters.mockImplementation(async (query?: { sort?: string }) =>
      query?.sort === "reclaimable" ? [smallReclaim, largeReclaim] : [largeReclaim, smallReclaim],
    );

    render(Page);
    await waitFor(() => expect(document.querySelector(".review__total")).toHaveTextContent("1,200"));
    await fireEvent.change(screen.getByTestId("review-sort"), { target: { value: "reclaimable" } });

    await waitFor(() =>
      expect(mocks.listClusters).toHaveBeenCalledWith(
        expect.objectContaining({ sort: "reclaimable" }),
      ),
    );
    expect(screen.queryByTestId("reclaim-partial-sort-notice")).toBeNull();
    // Keeps server order rather than re-sorting client-side.
    await waitFor(() => {
      const ids = Array.from(document.querySelectorAll("button.card[data-cluster-id]")).map((el) =>
        el.getAttribute("data-cluster-id"),
      );
      expect(ids).toEqual(["2", "1"]);
    });
  });

  it("UX-05: restores focus to the triggering cluster card when closing CompareView", async () => {
    render(Page);
    await waitFor(() => expect(document.querySelector('button.card[data-cluster-id="1"]')).not.toBeNull());
    const cardBtn = document.querySelector('button.card[data-cluster-id="1"]') as HTMLButtonElement;
    await fireEvent.click(cardBtn);
    const closeBtn = await screen.findByRole("button", { name: t("compare.close_btn") });
    await fireEvent.click(closeBtn);
    await waitFor(() => expect(document.activeElement).toBe(cardBtn));
  });

  it("C5-1: clears loading and replacingList when relistCurrentView supersedes an in-flight reload", async () => {
    let resolveReloadList!: (value: ContentCluster[]) => void;
    let holdNextSortReload = false;
    let heldList = false;
    let relistListCalled = false;

    mocks.clusterTabCounts.mockResolvedValue({
      all: 2,
      exact: 2,
      veryLikely: 0,
      possible: 0,
      unreviewed: 2,
      hold: 0,
      done: 0,
    });
    mocks.countClusters.mockImplementation(() => Promise.resolve(heldList ? 1 : 2));
    mocks.listClusters.mockImplementation((q?: { sort?: string }) => {
      if (holdNextSortReload && !heldList && q?.sort === "reclaimable") {
        heldList = true;
        return new Promise<ContentCluster[]>((r) => { resolveReloadList = r; });
      }
      if (heldList) {
        relistListCalled = true;
        return Promise.resolve([cluster2]);
      }
      return Promise.resolve([cluster1, cluster2]);
    });
    mocks.setReviewDecision.mockResolvedValue(undefined);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    // Open cluster 1 so shortcut '1' triggers decide() -> relistCurrentView()
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());

    // Trigger sort change -> reload({ keepSelection: true }) sets loading=true, replacingList=true
    holdNextSortReload = true;
    await fireEvent.change(screen.getByTestId("review-sort"), { target: { value: "reclaimable" } });
    await waitFor(() => {
      const scroll = screen.getByTestId("review-scroll");
      expect(scroll).toHaveAttribute("aria-busy", "true");
      expect(heldList).toBe(true);
    });

    // While reload is still in flight, decide with key '1' -> relistCurrentView increments generation
    await fireEvent.keyDown(window, { key: "1" });
    await waitFor(() => expect(relistListCalled).toBe(true));

    // Resolve the superseded reload after relistCurrentView finishes
    resolveReloadList([cluster1, cluster2]);

    await waitFor(() => {
      const scroll = screen.getByTestId("review-scroll");
      expect(scroll).toHaveAttribute("aria-busy", "false");
      expect(scroll).not.toHaveAttribute("inert");
    });
  });

  it("C5-2 (A-4): addFolderFromEmpty updates settingsStore with the saved folders", async () => {
    mocks.countClusters.mockResolvedValue(0);
    mocks.listClusters.mockResolvedValue([]);
    await pushSnapshot({
      pending: 0,
      running: 0,
      done: 0,
      failed: 0,
      runState: "idle",
      groupsRevision: 1,
    });
    const initialSettings = { ...settingsData.defaultSettings(), scanFolders: [] };
    settingsStore.update(initialSettings);

    const pickSpy = vi.spyOn(rpcModule, "pickFolder").mockResolvedValue("/synthetic/new-folder");
    const addSpy = vi
      .spyOn(settingsData, "addScanFolder")
      .mockResolvedValue({ ...initialSettings, scanFolders: ["/synthetic/new-folder"] });

    try {
      render(Page);
      const addBtn = await screen.findByTestId("empty-add-folder");
      await fireEvent.click(addBtn);

      await waitFor(() => expect(addSpy).toHaveBeenCalledWith("/synthetic/new-folder"));
      expect(settingsStore.current.scanFolders).toEqual(["/synthetic/new-folder"]);
    } finally {
      pickSpy.mockRestore();
      addSpy.mockRestore();
    }
  });

  it("C5-3: ignores a late performGroupRefresh failure from a previous tab", async () => {
    let rejectStaleRefresh!: (err: Error) => void;
    let holdAllRefresh = false;
    mocks.clusterTabCounts.mockResolvedValue({
      all: 2,
      exact: 1,
      veryLikely: 0,
      possible: 0,
      unreviewed: 2,
      hold: 0,
      done: 0,
    });
    mocks.countClusters.mockImplementation((trust?: string) => {
      if (holdAllRefresh && trust === undefined) {
        holdAllRefresh = false;
        return new Promise<number>((_res, rej) => { rejectStaleRefresh = rej; });
      }
      return Promise.resolve(1);
    });
    mocks.listClusters.mockResolvedValue([cluster1]);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    // Start background refresh on ALL tab
    holdAllRefresh = true;
    await pushSnapshot({
      pending: 0,
      running: 0,
      done: 3,
      failed: 0,
      runState: "idle",
      groupsRevision: 2,
    });
    await waitFor(() => expect(rejectStaleRefresh).toBeDefined());

    // Switch to EXACT tab and let its reload succeed
    const trustNav = screen.getByRole("group", { name: t("review.trust_tabs_aria") });
    await fireEvent.click(within(trustNav).getByRole("button", { name: new RegExp(t("review.tab_exact")) }));
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledWith(expect.objectContaining({ trust: "EXACT" })));

    // Stale ALL refresh now fails -> must NOT overwrite the healthy EXACT view with listError
    rejectStaleRefresh(new Error("stale refresh timeout"));
    for (let i = 0; i < 4; i += 1) await Promise.resolve();
    await tick();
    expect(screen.queryByText(t("review.load_error_desc"))).toBeNull();
  });

  it("A-1: keeps the search input mounted and focused when server search returns 0 results", async () => {
    let holdClearing = false;
    let clearingStarted = false;
    let releaseClearing!: () => void;
    mocks.countClusters.mockImplementation(async (_trust?: string, _rev?: string, search?: string) => {
      if (search === "zzz-none") return 0;
      return 2;
    });
    mocks.listClusters.mockImplementation(async (q?: { search?: string }) => {
      if (q?.search === "zzz-none") return [];
      if (holdClearing) {
        holdClearing = false;
        clearingStarted = true;
        await new Promise<void>((resolve) => { releaseClearing = resolve; });
      }
      return [cluster1, cluster2];
    });

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    const searchInput = screen.getByTestId("review-search") as HTMLInputElement;
    searchInput.focus();
    await fireEvent.input(searchInput, { target: { value: "zzz-none" } });

    await waitFor(
      () => expect(mocks.listClusters).toHaveBeenCalledWith(expect.objectContaining({ search: "zzz-none" })),
      { timeout: 1500 },
    );
    await waitFor(() => expect(screen.getByText(t("review.empty_search_none"))).toBeInTheDocument());

    // Search input must remain mounted and keep focus so the user can edit or backspace.
    expect(screen.getByTestId("review-search")).toBe(searchInput);
    expect(document.activeElement).toBe(searchInput);

    // Clearing the query while reload is in flight must also keep the search input mounted.
    holdClearing = true;
    await fireEvent.input(searchInput, { target: { value: "" } });
    await waitFor(() => expect(clearingStarted).toBe(true), { timeout: 1500 });
    expect(screen.getByTestId("review-search")).toBe(searchInput);
    expect(document.activeElement).toBe(searchInput);
    releaseClearing();
  });

  it("A-6: afterNavigate reloads only once with synced search and sort parameters", async () => {
    let capturedAfterNavigate: ((nav: { type: string }) => void) | null = null;
    const afterNavSpy = vi.spyOn(navModule, "afterNavigate").mockImplementation((cb) => {
      capturedAfterNavigate = cb as unknown as (nav: { type: string }) => void;
    });
    let urlSpy: ReturnType<typeof vi.spyOn> | null = null;

    try {
      render(Page);
      await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
      expect(capturedAfterNavigate).not.toBeNull();

      mocks.listClusters.mockClear();
      mocks.countClusters.mockClear();

      urlSpy = vi
        .spyOn(pageState, "url", "get")
        .mockReturnValue(new URL("http://localhost/?trust=EXACT&sort=reclaimable&q=needle"));
      capturedAfterNavigate!({ type: "popstate" });

      await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(1));
      await new Promise((r) => setTimeout(r, 400));

      expect(mocks.listClusters).toHaveBeenCalledTimes(1);
      expect(mocks.listClusters).toHaveBeenCalledWith(
        expect.objectContaining({
          trust: "EXACT",
          sort: "reclaimable",
          search: "needle",
        }),
      );
    } finally {
      urlSpy?.mockRestore();
      afterNavSpy.mockRestore();
    }
  });

  it("A-7: confirmBulkDelete revalidation ignores stale conflicts response after unmount", async () => {
    errorStore.dismissAll();
    const initialCluster = makeCluster(1);
    const updatedCluster: ContentCluster = {
      ...initialCluster,
      members: [
        ...initialCluster.members,
        {
          ...initialCluster.members[1],
          fileId: 13,
          path: "/videos/cluster_1_extra_dup.mp4",
        },
      ],
    };
    mocks.countClusters.mockResolvedValue(1);
    mocks.listClusters
      .mockResolvedValueOnce([initialCluster])
      .mockResolvedValue([updatedCluster]);

    let rejectRevalidate!: (err: Error) => void;
    vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts)
      .mockResolvedValueOnce([])
      .mockImplementationOnce(
        () => new Promise((_res, rej) => { rejectRevalidate = rej; }),
      );

    const { unmount } = render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    await fireEvent.click(screen.getByTestId("bulk-delete-trash"));
    const dialog = await screen.findByRole("dialog");

    // Update cluster list in background so confirmBulkDelete takes the revalidation branch
    await pushSnapshot({
      pending: 0,
      running: 0,
      done: 3,
      failed: 0,
      runState: "idle",
      groupsRevision: 2,
    });
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(2));

    await fireEvent.click(within(dialog).getByRole("button", { name: /휴지통으로 이동 \(1개 그룹\)/ }));
    await waitFor(() => expect(rejectRevalidate).toBeDefined());

    // Unmount while revalidation request is still in flight
    unmount();
    rejectRevalidate(new Error("stale conflict error"));
    for (let i = 0; i < 4; i += 1) await Promise.resolve();
    await tick();

    expect(errorStore.errors).toHaveLength(0);
  });

  it("places policy bulk cleanup outside more-filters and closes more-filters on outside click and Escape before closing compare view", async () => {
    const { container } = render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    // Policy bulk cleanup button is directly visible outside <details class="review__more-filters">.
    const policyBtn = screen.getByTestId("open-policy-bulk-cleanup");
    expect(policyBtn).toBeVisible();
    const details = container.querySelector<HTMLDetailsElement>("details.review__more-filters")!;
    expect(details).not.toBeNull();
    expect(details.contains(policyBtn)).toBe(false);

    // Open CompareView and open the filters details menu.
    await fireEvent.click(document.querySelector<HTMLButtonElement>('button.card[data-cluster-id="1"]')!);
    await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());

    const summary = details.querySelector("summary")!;
    await fireEvent.click(summary);
    expect(details.open).toBe(true);

    // Escape closes the filters menu first while keeping CompareView open.
    await fireEvent.keyDown(window, { key: "Escape" });
    expect(details.open).toBe(false);
    expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument();

    // Outside pointerdown closes the filters menu.
    await fireEvent.click(summary);
    expect(details.open).toBe(true);
    await fireEvent.pointerDown(document.body);
    expect(details.open).toBe(false);
  });

  it("applies 1/2/3 and Delete consistently to bulk selection when both bulk checkboxes and CompareView are active", async () => {
    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    // Open CompareView on cluster 1 and check both clusters for bulk selection.
    await fireEvent.click(document.querySelector<HTMLButtonElement>('button.card[data-cluster-id="1"]')!);
    await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());
    await fireEvent.click(screen.getByTestId("select-all-checkbox"));

    expect(screen.getByTestId("bulk-shortcut-scope")).toBeInTheDocument();
    expect(screen.getByTestId("compare-shortcut-scope")).toBeInTheDocument();

    // Pressing '3' (Hold) must trigger bulkSetReviewDecision for BOTH checked clusters, not single setReviewDecision.
    await fireEvent.keyDown(window, { key: "3" });
    await waitFor(() => expect(mocks.bulkSetReviewDecision).toHaveBeenCalledTimes(1));
    expect(mocks.setReviewDecision).not.toHaveBeenCalled();
    expect(mocks.bulkSetReviewDecision.mock.calls[0][1]).toBe("hold");
    expect(mocks.bulkSetReviewDecision.mock.calls[0][0]).toHaveLength(2);
  });

  it("전체 로드 상태에서 판단 뒤 델타가 적용되면 listPrefix 전체 재조회와 countClusters 없이 다음 묶음으로 이동한다", async () => {
    const cluster3 = makeCluster(3);
    mocks.countClusters.mockResolvedValue(3);
    mocks.listClusters.mockImplementation(async (q?: { onView?: (v: { token: string; revision: number; total: number }) => void }) => {
      q?.onView?.({ token: "tok-1", revision: 1, total: 3 });
      return [cluster1, cluster2, cluster3];
    });
    mocks.setReviewDecision.mockResolvedValue(undefined);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="3"]')).not.toBeNull());

    // j로 첫 묶음 선택
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"].card--selected')).not.toBeNull());
    await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());

    mocks.listClusters.mockClear();
    mocks.countClusters.mockClear();
    mocks.clusterTabCounts.mockClear();
    mocks.clusterChanges.mockClear();
    mocks.progress.mockClear();

    const rev2Snapshot: ProgressSnapshot = {
      pending: 0,
      running: 0,
      done: 3,
      failed: 0,
      runState: "idle",
      groupsRevision: 2,
    };
    mocks.progress.mockResolvedValueOnce(rev2Snapshot);
    mocks.clusterChanges.mockResolvedValueOnce({
      kind: "delta",
      base: "tok-1",
      token: "tok-2",
      revision: 2,
      total: 2,
      counts: { all: 2, exact: 2, veryLikely: 0, possible: 0, unreviewed: 2, hold: 0, done: 1 },
      removed: [1],
      upserts: [],
    });

    // 1차 판단(keep_both): 델타 적용 -> listClusters / countClusters / clusterTabCounts 미호출, cluster2 자동 선택
    await fireEvent.keyDown(window, { key: "1" });
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).toBeNull());
    await waitFor(() => expect(document.querySelector('[data-cluster-id="2"].card--selected')).not.toBeNull());
    expect(mocks.progress).toHaveBeenCalledTimes(1);
    expect(mocks.clusterChanges).toHaveBeenCalledTimes(1);
    expect(mocks.clusterChanges).toHaveBeenCalledWith(
      expect.objectContaining({ review: "UNREVIEWED" }),
      "tok-1",
      undefined,
    );
    expect(mocks.progress.mock.invocationCallOrder[0]).toBeLessThan(
      mocks.clusterChanges.mock.invocationCallOrder[0],
    );
    expect(mocks.listClusters).not.toHaveBeenCalled();
    expect(mocks.countClusters).not.toHaveBeenCalled();
    expect(mocks.clusterTabCounts).not.toHaveBeenCalled();

    // 연속 2차 판단: 새 토큰(tok-2)으로 델타 연쇄 적용 -> cluster3 자동 선택
    const rev3Snapshot: ProgressSnapshot = { ...rev2Snapshot, groupsRevision: 3 };
    mocks.progress.mockResolvedValueOnce(rev3Snapshot);
    mocks.clusterChanges.mockResolvedValueOnce({
      kind: "delta",
      base: "tok-2",
      token: "tok-3",
      revision: 3,
      total: 1,
      counts: { all: 1, exact: 1, veryLikely: 0, possible: 0, unreviewed: 1, hold: 0, done: 2 },
      removed: [2],
      upserts: [],
    });

    await fireEvent.keyDown(window, { key: "1" });
    await waitFor(() => expect(document.querySelector('[data-cluster-id="2"]')).toBeNull());
    await waitFor(() => expect(document.querySelector('[data-cluster-id="3"].card--selected')).not.toBeNull());
    expect(mocks.clusterChanges).toHaveBeenCalledTimes(2);
    expect(mocks.clusterChanges).toHaveBeenLastCalledWith(
      expect.objectContaining({ review: "UNREVIEWED" }),
      "tok-2",
      undefined,
    );
    expect(mocks.listClusters).not.toHaveBeenCalled();
    expect(mocks.countClusters).not.toHaveBeenCalled();

    // 같은 리비전(3) 폴링이 와도 다시 조회하지 않는다.
    await pushSnapshot({ ...rev3Snapshot, done: 4 });
    await new Promise((r) => setTimeout(r, 20));
    expect(mocks.listClusters).not.toHaveBeenCalled();
    expect(mocks.clusterChanges).toHaveBeenCalledTimes(2);
  });

  it("델타가 reset되거나 실패하면 listPrefix 전체 재조회로 떨어지고, view.total 유무에 따라 countClusters를 호출한다", async () => {
    mocks.countClusters.mockResolvedValue(2);
    mocks.listClusters.mockImplementation(async (q?: { onView?: (v: { token: string; revision: number; total: number }) => void }) => {
      q?.onView?.({ token: "tok-1", revision: 1, total: 2 });
      return [cluster1, cluster2];
    });
    mocks.setReviewDecision.mockResolvedValue(undefined);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="2"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());

    // 1) delta reset -> listPrefix 폴백 (view.total 포함 -> countClusters 미호출)
    mocks.listClusters.mockClear();
    mocks.countClusters.mockClear();
    mocks.clusterChanges.mockClear();
    mocks.progress.mockResolvedValueOnce({
      pending: 0,
      running: 0,
      done: 2,
      failed: 0,
      runState: "idle",
      groupsRevision: 2,
    });
    mocks.clusterChanges.mockResolvedValueOnce({ kind: "reset" });
    mocks.listClusters.mockImplementationOnce(async (q?: { onView?: (v: { token: string; revision: number; total: number }) => void }) => {
      q?.onView?.({ token: "tok-2", revision: 2, total: 1 });
      return [cluster2];
    });

    await fireEvent.keyDown(window, { key: "1" });
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).toBeNull());
    await waitFor(() => expect(document.querySelector('[data-cluster-id="2"].card--selected')).not.toBeNull());
    expect(mocks.clusterChanges).toHaveBeenCalledTimes(1);
    expect(mocks.listClusters).toHaveBeenCalledTimes(1);
    expect(mocks.countClusters).not.toHaveBeenCalled();

    // 2) delta 오류 -> listPrefix 폴백 (view 없음 -> countClusters 호출)
    mocks.listClusters.mockClear();
    mocks.countClusters.mockClear();
    mocks.clusterChanges.mockClear();
    mocks.progress.mockResolvedValueOnce({
      pending: 0,
      running: 0,
      done: 2,
      failed: 0,
      runState: "idle",
      groupsRevision: 3,
    });
    mocks.clusterChanges.mockRejectedValueOnce(new Error("delta unavailable"));
    mocks.listClusters.mockResolvedValueOnce([]);
    mocks.countClusters.mockResolvedValueOnce(0);

    await fireEvent.keyDown(window, { key: "1" });
    await waitFor(() => expect(document.querySelector('[data-cluster-id="2"]')).toBeNull());
    expect(mocks.clusterChanges).toHaveBeenCalledTimes(1);
    expect(mocks.clusterChanges).toHaveBeenCalledWith(
      expect.objectContaining({ review: "UNREVIEWED" }),
      "tok-2",
      undefined,
    );
    expect(mocks.listClusters).toHaveBeenCalledTimes(1);
    expect(mocks.countClusters).toHaveBeenCalledTimes(1);
  });

  it("전체 새로고침(performReload)은 readClusterPage가 view.total을 돌려주면 별도 countClusters를 생략하고, 충돌 캐시를 비우지 않는다", async () => {
    mocks.listClusters.mockImplementation(async (q?: { onView?: (v: { token: string; revision: number; total: number }) => void }) => {
      q?.onView?.({ token: "tok-reload-1", revision: 7, total: 2 });
      return [cluster1, cluster2];
    });

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    expect(mocks.listClusters).toHaveBeenCalledTimes(1);
    expect(mocks.countClusters).not.toHaveBeenCalled();
    expect(conflictsCache.clearCrossGroupConflictsCache).not.toHaveBeenCalled();

    // Selecting cluster passes revision 7 to the conflicts cache.
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() =>
      expect(conflictsCache.fetchClusterCrossGroupConflicts).toHaveBeenCalledWith(
        expect.anything(),
        [1],
        7,
      ),
    );
  });

  it("일괄 정리 대화상자에서 보존 정책만 바꿀 때는 충돌을 다시 조회하지 않고 deletingIds 필터만 다시 계산한다", async () => {
    const fetchConflictsSpy = vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts);
    // Cluster 1: archival keeps file 11 (deletes 12), min_size keeps file 12 (deletes 11).
    fetchConflictsSpy.mockResolvedValueOnce([
      {
        fileId: 11,
        path: "/videos/cluster_1_best.mp4",
        memberships: [
          { groupId: 1, trust: "EXACT", isBest: true },
          { groupId: 88, trust: "EXACT", isBest: true },
        ],
      },
      {
        fileId: 12,
        path: "/videos/cluster_1_dup.mp4",
        memberships: [
          { groupId: 1, trust: "EXACT", isBest: false },
          { groupId: 99, trust: "EXACT", isBest: true },
        ],
      },
    ]);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    await fireEvent.click(screen.getByTestId("bulk-delete-trash"));

    const dialog = await screen.findByRole("dialog");
    expect(fetchConflictsSpy).toHaveBeenCalledTimes(1);
    // Under archival, file 12 is deleted -> shows cluster_1_dup.mp4 conflict, not cluster_1_best.mp4.
    expect(within(dialog).getByTestId("bulk-cross-group-conflicts")).toHaveTextContent("cluster_1_dup.mp4");
    expect(within(dialog).getByTestId("bulk-cross-group-conflicts")).not.toHaveTextContent("cluster_1_best.mp4");

    // Switch policy to min_size -> file 11 becomes deleted, no second fetchClusterCrossGroupConflicts RPC.
    await fireEvent.change(within(dialog).getByTestId("bulk-policy-select"), {
      target: { value: "min_size" },
    });
    expect(fetchConflictsSpy).toHaveBeenCalledTimes(1);
    expect(within(dialog).getByTestId("bulk-cross-group-conflicts")).toHaveTextContent("cluster_1_best.mp4");
    expect(within(dialog).getByTestId("bulk-cross-group-conflicts")).not.toHaveTextContent("cluster_1_dup.mp4");
  });

  it("클러스터 선택 시 partialOverlaps를 디바운스하고 (groupId, groupsRevision) LRU 캐시로 재사용하며 이전 요청을 취소한다", async () => {
    mocks.listClusters.mockImplementation(async (q?: { onView?: (v: { token: string; revision: number; total: number }) => void }) => {
      q?.onView?.({ token: "tok-ov-1", revision: 4, total: 2 });
      return [cluster1, cluster2];
    });
    const receivedSignals: Array<AbortSignal | undefined> = [];
    mocks.partialOverlaps.mockImplementation(async (_gids: number[], signal?: AbortSignal) => {
      receivedSignals.push(signal);
      return [];
    });

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="2"]')).not.toBeNull());

    // Rapid J -> J within debounce window (120ms): only cluster 2 triggers partialOverlaps.
    await fireEvent.keyDown(window, { key: "j" });
    await fireEvent.keyDown(window, { key: "j" });
    expect(mocks.partialOverlaps).not.toHaveBeenCalled();

    await waitFor(() => expect(mocks.partialOverlaps).toHaveBeenCalledTimes(1), { timeout: 600 });
    expect(mocks.partialOverlaps).toHaveBeenLastCalledWith([2], expect.any(AbortSignal));

    // Step to cluster 1 and hold its in-flight request, then immediately step back to cached cluster 2.
    let releaseCluster1!: (val: []) => void;
    mocks.partialOverlaps.mockImplementationOnce((_gids: number[], signal?: AbortSignal) => {
      receivedSignals.push(signal);
      return new Promise<[]>((resolve) => { releaseCluster1 = resolve; });
    });
    await fireEvent.keyDown(window, { key: "k" });
    await waitFor(() => expect(releaseCluster1).toBeDefined(), { timeout: 600 });
    expect(mocks.partialOverlaps).toHaveBeenCalledTimes(2);
    expect(receivedSignals[1]?.aborted).toBe(false);

    // Returning to cluster 2 aborts cluster 1's in-flight request and hits cache with zero extra RPCs.
    await fireEvent.keyDown(window, { key: "j" });
    expect(receivedSignals[1]?.aborted).toBe(true);
    releaseCluster1([]);
    await new Promise((r) => setTimeout(r, 180));
    expect(mocks.partialOverlaps).toHaveBeenCalledTimes(2);
  });

  it("일괄 정리 대화상자가 열린 동안 대상 클러스터에 새 하위 그룹이 합류하면 정책 변경과 확정 시 충돌을 다시 조회한다", async () => {
    const fetchConflictsSpy = vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts);
    const initial = makeCluster(1);
    const expanded = makeMultiGroupCluster(1);
    // Cluster 1 initially has group 1 only; background refresh adds group 101 (files 13, 14).
    const expandedConflict = {
      fileId: 13,
      path: "/videos/cluster_1_other_best.mp4",
      memberships: [
        { groupId: 101, trust: "EXACT" as const, isBest: true },
        { groupId: 777, trust: "EXACT" as const, isBest: true },
      ],
    };
    mocks.countClusters.mockResolvedValue(1);
    mocks.listClusters
      .mockResolvedValueOnce([initial])
      .mockResolvedValue([expanded]);
    fetchConflictsSpy
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([expandedConflict]);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    await fireEvent.click(screen.getByTestId("bulk-delete-trash"));

    const dialog = await screen.findByRole("dialog");
    expect(fetchConflictsSpy).toHaveBeenCalledTimes(1);

    // Background refresh adds group 101 to cluster 1 while the dialog stays open.
    await pushSnapshot({
      pending: 0,
      running: 0,
      done: 4,
      failed: 0,
      runState: "idle",
      groupsRevision: 2,
    });
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(2));

    // Switching policy detects the changed group-membership fingerprint and refetches conflicts.
    await fireEvent.change(within(dialog).getByTestId("bulk-policy-select"), {
      target: { value: "min_size" },
    });
    await waitFor(() => expect(fetchConflictsSpy).toHaveBeenCalledTimes(2));
    expect(within(dialog).getByTestId("bulk-cross-group-conflicts")).toHaveTextContent(
      "cluster_1_other_best.mp4",
    );

    // Confirm path also refetches if group membership changes even when toDelete fileIds stay identical.
    const sameFilesDifferentGroup: ContentCluster = {
      ...expanded,
      groupBest: [
        makeGroupBest(1, 11, 12),
        makeGroupBest(202, 13, 14),
      ],
      members: expanded.members.map((m) =>
        m.groupId === 101 ? { ...m, groupId: 202 } : m,
      ),
    };
    mocks.listClusters.mockResolvedValue([sameFilesDifferentGroup]);
    fetchConflictsSpy.mockResolvedValueOnce([
      {
        fileId: 13,
        path: "/videos/cluster_1_other_best.mp4",
        memberships: [
          { groupId: 202, trust: "EXACT" as const, isBest: true },
          { groupId: 888, trust: "EXACT" as const, isBest: true },
        ],
      },
    ]);
    await pushSnapshot({
      pending: 0,
      running: 0,
      done: 5,
      failed: 0,
      runState: "idle",
      groupsRevision: 3,
    });
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(3));

    // Acknowledge current conflict and click confirm -> fingerprint mismatch forces conflict refetch & reconfirm.
    await fireEvent.click(within(dialog).getByRole("checkbox"));
    await fireEvent.click(within(dialog).getByRole("button", { name: /휴지통으로 이동 \(1개 그룹\)/ }));

    await waitFor(() => expect(fetchConflictsSpy).toHaveBeenCalledTimes(3));
    expect(mocks.bulkDeleteFiles).not.toHaveBeenCalled();
    expect(within(dialog).getByTestId("bulk-plan-changed-notice")).toBeInTheDocument();
  });

  it("삭제가 진행 중이던 partialOverlaps 조회를 취소하고 늦게 도착한 응답이 캐시를 오염시키지 않게 막는다", async () => {
    mocks.listClusters.mockImplementation(async (q?: { onView?: (v: { token: string; revision: number; total: number }) => void }) => {
      q?.onView?.({ token: "tok-del-1", revision: 5, total: 2 });
      return [cluster1, cluster2];
    });
    const staleOverlap = {
      clipFileId: 12,
      sourceFileId: 11,
      matchedScenes: 4,
      clipScenes: 5,
      startMs: 0,
      endMs: 5000,
      clipStartMs: 0,
      clipEndMs: 5000,
      introOutro: false,
    };
    let releaseStaleOverlaps!: (val: typeof staleOverlap[]) => void;
    let capturedSignal: AbortSignal | undefined;
    mocks.partialOverlaps.mockImplementationOnce((_gids: number[], signal?: AbortSignal) => {
      capturedSignal = signal;
      return new Promise<typeof staleOverlap[]>((resolve) => {
        releaseStaleOverlaps = resolve;
      });
    });

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    // Select cluster 1 and wait for its debounced partialOverlaps fetch to be in flight.
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => expect(releaseStaleOverlaps).toBeDefined(), { timeout: 600 });
    expect(capturedSignal?.aborted).toBe(false);

    // Delete from cluster 1 while partialOverlaps is still in flight.
    await fireEvent.click(await screen.findByTestId("compare-delete-trigger"));
    const dialog = screen.getByRole("dialog");
    await fireEvent.click(
      within(dialog).getByRole("button", { name: t("delete_dialog.btn_trash") }),
    );
    await waitFor(() => expect(mocks.bulkDeleteFiles).toHaveBeenCalledTimes(1));

    // The in-flight overlap request was aborted and its late resolution must not repopulate the cache.
    expect(capturedSignal?.aborted).toBe(true);
    releaseStaleOverlaps([staleOverlap]);
    await Promise.resolve();
    await Promise.resolve();
    expect(getCachedPartialOverlaps([1], 5)).toBeUndefined();
  });

  it("부분 로드 창(30/100)에서도 limit을 넘겨 델타(유입·제거·재정렬)를 적용하고 토큰 불일치 시 전체 접두사를 재조회한다", async () => {
    const first30 = Array.from({ length: 30 }, (_, i) => makeCluster(i + 1));
    const tok1 = "1".repeat(64);
    const tok2 = "2".repeat(64);
    const tok3 = "3".repeat(64);
    const tok4 = "4".repeat(64);

    mocks.listClusters.mockImplementationOnce(async (q?: { onView?: (v: { token: string; revision: number; total: number }) => void }) => {
      q?.onView?.({ token: tok1, revision: 1, total: 100 });
      return first30;
    });

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await screen.findByTestId("load-all-clusters");

    mocks.listClusters.mockClear();
    mocks.countClusters.mockClear();
    mocks.clusterChanges.mockClear();
    mocks.clusterTabCounts.mockClear();

    // 1) Revision 2: cluster 999 enters prefix at index 0, cluster 30 leaves prefix; full total grows to 101.
    mocks.clusterChanges.mockResolvedValueOnce({
      kind: "delta",
      base: tok1,
      token: tok2,
      revision: 2,
      total: 101,
      counts: { all: 101, exact: 101, veryLikely: 0, possible: 0, unreviewed: 101, hold: 0, done: 0 },
      removed: [30],
      upserts: [{ index: 0, summary: makeCluster(999) }],
    });

    await pushSnapshot({
      pending: 0,
      running: 1,
      done: 10,
      failed: 0,
      runState: "running",
      groupsRevision: 2,
    });

    await waitFor(() => expect(mocks.clusterChanges).toHaveBeenCalledTimes(1));
    expect(mocks.clusterChanges).toHaveBeenLastCalledWith(
      expect.objectContaining({ review: "UNREVIEWED" }),
      tok1,
      30,
    );
    expect(mocks.listClusters).not.toHaveBeenCalled();
    expect(mocks.countClusters).not.toHaveBeenCalled();
    // New entry stays pending (mergeStable), while total reflects full server count 101.
    await screen.findByText(t("review.refresh_new_results", { count: "1" }));
    expect(document.querySelector(".review__total")).toHaveTextContent("101");

    // 2) Revision 3: reorder inside prefix (modified cluster 2 moves to index 0) using updated tok2 + limit 30.
    const moved2 = { ...makeCluster(2), introOutro: false };
    mocks.clusterChanges.mockResolvedValueOnce({
      kind: "delta",
      base: tok2,
      token: tok3,
      revision: 3,
      total: 101,
      counts: { all: 101, exact: 101, veryLikely: 0, possible: 0, unreviewed: 101, hold: 0, done: 0 },
      removed: [],
      upserts: [{ index: 0, summary: moved2 }],
    });

    await pushSnapshot({
      pending: 0,
      running: 1,
      done: 11,
      failed: 0,
      runState: "running",
      groupsRevision: 3,
    });

    await waitFor(() => expect(mocks.clusterChanges).toHaveBeenCalledTimes(2));
    expect(mocks.clusterChanges).toHaveBeenLastCalledWith(
      expect.objectContaining({ review: "UNREVIEWED" }),
      tok2,
      30,
    );
    expect(mocks.listClusters).not.toHaveBeenCalled();
    expect(mocks.countClusters).not.toHaveBeenCalled();

    // 3) Revision 4: stale/mismatched base token -> applyClusterChanges returns null -> falls back to full prefix reload.
    mocks.clusterChanges.mockResolvedValueOnce({
      kind: "delta",
      base: tok1, // mismatched! current serverWindow token is tok3
      token: tok4,
      revision: 4,
      total: 102,
      counts: { all: 102, exact: 102, veryLikely: 0, possible: 0, unreviewed: 102, hold: 0, done: 0 },
      removed: [],
      upserts: [],
    });
    mocks.countClusters.mockResolvedValueOnce(102);
    mocks.listClusters.mockImplementationOnce(async (q?: { onView?: (v: { token: string; revision: number; total: number }) => void }) => {
      q?.onView?.({ token: tok4, revision: 4, total: 102 });
      return [makeCluster(999), ...first30.slice(0, 29)];
    });

    await pushSnapshot({
      pending: 0,
      running: 1,
      done: 12,
      failed: 0,
      runState: "running",
      groupsRevision: 4,
    });

    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(1));
    expect(mocks.clusterChanges).toHaveBeenCalledTimes(3);
    expect(mocks.listClusters).toHaveBeenCalledWith(
      expect.objectContaining({ review: "UNREVIEWED", offset: 0, limit: 30 }),
    );
  });

  it("델타 적용 뒤 loadMore를 거쳐도 pageView·serverWindow가 유지되어 다음 리비전이 limit 60 델타로 이어진다", async () => {
    const page1 = Array.from({ length: 30 }, (_, i) => makeCluster(i + 1));
    const page2 = Array.from({ length: 30 }, (_, i) => makeCluster(i + 31));
    const tok1 = "a".repeat(64);
    const tok2 = "b".repeat(64);
    const tok3 = "c".repeat(64);
    const tok4 = "d".repeat(64);

    mocks.listClusters.mockImplementationOnce(async (q?: { onView?: (v: { token: string; revision: number; total: number }) => void }) => {
      q?.onView?.({ token: tok1, revision: 1, total: 100 });
      return page1;
    });

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await screen.findByTestId("load-all-clusters");

    mocks.listClusters.mockClear();
    mocks.countClusters.mockClear();
    mocks.clusterChanges.mockClear();

    // 1) Revision 2 delta on 30-row partial window (in-place update, newCount=0) keeps pageView valid.
    mocks.clusterChanges.mockResolvedValueOnce({
      kind: "delta",
      base: tok1,
      token: tok2,
      revision: 2,
      total: 100,
      counts: { all: 100, exact: 100, veryLikely: 0, possible: 0, unreviewed: 100, hold: 0, done: 0 },
      removed: [],
      upserts: [{ index: 0, summary: { ...makeCluster(1), origin: "learned" } }],
    });
    await pushSnapshot({ pending: 0, running: 1, done: 10, failed: 0, runState: "running", groupsRevision: 2 });
    await waitFor(() => expect(mocks.clusterChanges).toHaveBeenCalledTimes(1));
    expect(mocks.clusterChanges).toHaveBeenLastCalledWith(
      expect.objectContaining({ review: "UNREVIEWED" }),
      tok1,
      30,
    );
    expect(mocks.listClusters).not.toHaveBeenCalled();

    // 2) Scroll to bottom to trigger loadMore: fetches offset 30 with same view tok2 -> window grows to 60 rows.
    mocks.listClusters.mockImplementationOnce(async (q?: { onView?: (v: { token: string; revision: number; total: number }) => void }) => {
      q?.onView?.({ token: tok2, revision: 2, total: 100 });
      return page2;
    });
    const scroller = document.querySelector(".vlist") as HTMLDivElement;
    expect(scroller).not.toBeNull();
    scroller.scrollTop = 30 * 140;
    await fireEvent.scroll(scroller);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(1));
    expect(mocks.listClusters).toHaveBeenLastCalledWith(
      expect.objectContaining({ review: "UNREVIEWED", offset: 30, limit: 30 }),
    );
    mocks.listClusters.mockClear();
    mocks.countClusters.mockClear();

    // 3) Revision 3 and 4: two consecutive revisions both use deltas with limit 60 (no countClusters / listClusters).
    mocks.clusterChanges.mockResolvedValueOnce({
      kind: "delta",
      base: tok2,
      token: tok3,
      revision: 3,
      total: 101,
      counts: { all: 101, exact: 101, veryLikely: 0, possible: 0, unreviewed: 101, hold: 0, done: 0 },
      removed: [60],
      upserts: [{ index: 0, summary: makeCluster(901) }],
    });
    await pushSnapshot({ pending: 0, running: 1, done: 11, failed: 0, runState: "running", groupsRevision: 3 });
    await waitFor(() => expect(mocks.clusterChanges).toHaveBeenCalledTimes(2));
    expect(mocks.clusterChanges).toHaveBeenLastCalledWith(
      expect.objectContaining({ review: "UNREVIEWED" }),
      tok2,
      60,
    );

    mocks.clusterChanges.mockResolvedValueOnce({
      kind: "delta",
      base: tok3,
      token: tok4,
      revision: 4,
      total: 102,
      counts: { all: 102, exact: 102, veryLikely: 0, possible: 0, unreviewed: 102, hold: 0, done: 0 },
      removed: [59],
      upserts: [{ index: 0, summary: makeCluster(902) }],
    });
    await pushSnapshot({ pending: 0, running: 1, done: 12, failed: 0, runState: "running", groupsRevision: 4 });
    await waitFor(() => expect(mocks.clusterChanges).toHaveBeenCalledTimes(3));
    expect(mocks.clusterChanges).toHaveBeenLastCalledWith(
      expect.objectContaining({ review: "UNREVIEWED" }),
      tok3,
      60,
    );
    expect(mocks.listClusters).not.toHaveBeenCalled();
    expect(mocks.countClusters).not.toHaveBeenCalled();
  });

  it("부분 로드 창에서 판단 뒤 relistCurrentView가 limit 30 델타로 다음 묶음으로 이동한다", async () => {
    const first30 = Array.from({ length: 30 }, (_, i) => makeCluster(i + 1));
    const tok1 = "1".repeat(64);
    const tok2 = "2".repeat(64);

    mocks.listClusters.mockImplementationOnce(async (q?: { onView?: (v: { token: string; revision: number; total: number }) => void }) => {
      q?.onView?.({ token: tok1, revision: 1, total: 100 });
      return first30;
    });
    mocks.setReviewDecision.mockResolvedValue(undefined);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    await waitFor(() => expect(screen.getByTestId("compare-delete-trigger")).toBeInTheDocument());

    mocks.listClusters.mockClear();
    mocks.countClusters.mockClear();
    mocks.clusterTabCounts.mockClear();
    mocks.clusterChanges.mockClear();

    mocks.progress.mockResolvedValueOnce({
      pending: 0,
      running: 0,
      done: 100,
      failed: 0,
      runState: "idle",
      groupsRevision: 2,
    });
    mocks.clusterChanges.mockResolvedValueOnce({
      kind: "delta",
      base: tok1,
      token: tok2,
      revision: 2,
      total: 99,
      counts: { all: 99, exact: 99, veryLikely: 0, possible: 0, unreviewed: 99, hold: 0, done: 1 },
      removed: [1],
      upserts: [{ index: 29, summary: makeCluster(31) }],
    });

    await fireEvent.keyDown(window, { key: "1" });
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).toBeNull());
    await waitFor(() => expect(document.querySelector('[data-cluster-id="2"].card--selected')).not.toBeNull());
    expect(mocks.clusterChanges).toHaveBeenCalledTimes(1);
    expect(mocks.clusterChanges).toHaveBeenCalledWith(
      expect.objectContaining({ review: "UNREVIEWED" }),
      tok1,
      30,
    );
    expect(mocks.listClusters).not.toHaveBeenCalled();
    expect(mocks.countClusters).not.toHaveBeenCalled();
    expect(mocks.clusterTabCounts).not.toHaveBeenCalled();
    expect(document.querySelector(".review__total")).toHaveTextContent("99");
  });

  it("navigateToGroup 뒤의 리비전 갱신은 불러온 접두사 개수(36)로 델타를 요청한다", async () => {
    const holdRows = [
      ...Array.from({ length: 35 }, (_, i) => makeCluster(200 + i)),
      makeCluster(999),
    ];
    const tokA = "a".repeat(64);
    const tokB = "b".repeat(64);
    mocks.clusterLocate.mockResolvedValueOnce({
      review: "HOLD",
      index: 35,
      total: 100,
      token: tokA,
      revision: 4,
    });
    mocks.listClusters.mockImplementation(async (q: {
      review?: string;
      limit?: number;
      onView?: (v: { token: string; revision: number; total: number }) => void;
    }) => {
      if (q.review === "HOLD") {
        q.onView?.({ token: tokA, revision: 4, total: 100 });
        return holdRows.slice(0, q.limit ?? 30);
      }
      return [cluster1, cluster2];
    });
    vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts).mockResolvedValue([
      {
        fileId: 12,
        path: "/videos/cluster_1_dup.mp4",
        memberships: [
          { groupId: 1, trust: "EXACT", isBest: false },
          { groupId: 999, trust: "EXACT", isBest: true },
        ],
      },
    ]);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    await fireEvent.click(await screen.findByRole("button", { name: "이동 →" }));
    await screen.findByText(t("review.goto_found", { tab: t("review.status_hold") }));

    mocks.listClusters.mockClear();
    mocks.countClusters.mockClear();
    mocks.clusterChanges.mockClear();
    mocks.clusterChanges.mockResolvedValueOnce({
      kind: "delta",
      base: tokA,
      token: tokB,
      revision: 5,
      total: 101,
      counts: { all: 101, exact: 101, veryLikely: 0, possible: 0, unreviewed: 0, hold: 101, done: 0 },
      removed: [999],
      upserts: [{ index: 0, summary: makeCluster(500) }],
    });

    await pushSnapshot({ pending: 0, running: 1, done: 20, failed: 0, runState: "running", groupsRevision: 5 });
    await waitFor(() => expect(mocks.clusterChanges).toHaveBeenCalledTimes(1));
    expect(mocks.clusterChanges).toHaveBeenCalledWith(
      expect.objectContaining({ review: "HOLD" }),
      tokA,
      36,
    );
    expect(mocks.listClusters).not.toHaveBeenCalled();
    expect(mocks.countClusters).not.toHaveBeenCalled();
    vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts).mockResolvedValue([]);
  });

  it("navigateToGroup은 첫 조회에서 뷰가 바뀌어 대상을 놓치면 clusterLocate를 한 번 재시도해 이동한다", async () => {
    const tokA = "a".repeat(64);
    const tokB = "b".repeat(64);
    const tokC = "c".repeat(64);
    mocks.clusterLocate
      .mockResolvedValueOnce({ review: "HOLD", index: 0, total: 2, token: tokA, revision: 4 })
      .mockResolvedValueOnce({ review: "DONE", index: 0, total: 1, token: tokC, revision: 5 });
    mocks.listClusters.mockImplementation(async (q: {
      review?: string;
      onView?: (v: { token: string; revision: number; total: number }) => void;
    }) => {
      if (q.review === "HOLD") {
        // View changed between locate (tokA, rev 4) and prefix read (tokB, rev 5): target 999 moved out.
        q.onView?.({ token: tokB, revision: 5, total: 2 });
        return [makeCluster(50), makeCluster(51)];
      }
      if (q.review === "DONE") {
        q.onView?.({ token: tokC, revision: 5, total: 1 });
        return [makeCluster(999)];
      }
      return [cluster1, cluster2];
    });
    vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts).mockResolvedValue([
      {
        fileId: 12,
        path: "/videos/cluster_1_dup.mp4",
        memberships: [
          { groupId: 1, trust: "EXACT", isBest: false },
          { groupId: 999, trust: "EXACT", isBest: true },
        ],
      },
    ]);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    await fireEvent.click(await screen.findByRole("button", { name: "이동 →" }));

    await screen.findByText(t("review.goto_found", { tab: t("review.status_done") }));
    expect(mocks.clusterLocate).toHaveBeenCalledTimes(2);
    await waitFor(() =>
      expect(document.querySelector('button.card[data-cluster-id="999"]')).toHaveAttribute(
        "aria-pressed",
        "true",
      ),
    );
    vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts).mockResolvedValue([]);
  });

  it("부분 창의 보유 행 수가 MAX_LIST_LIMIT(10,000)을 넘으면 clusterChanges를 생략하고 재조회로 폴백한다", async () => {
    const tokA = "a".repeat(64);
    const tokB = "b".repeat(64);
    const largeHold = Array.from({ length: 10_001 }, (_, i) => ({
      ...cluster1,
      clusterId: i === 10_000 ? 999 : i + 1000,
      members: i === 10_000 ? [{ ...cluster1.members[0], groupId: 999 }] : cluster1.members,
    }));

    mocks.clusterLocate.mockResolvedValueOnce({
      review: "HOLD",
      index: 10_000,
      total: 10_005,
      token: tokA,
      revision: 4,
    });
    mocks.listClusters.mockImplementation(async (q: {
      review?: string;
      offset?: number;
      limit?: number;
      onView?: (v: { token: string; revision: number; total: number }) => void;
    }) => {
      if (q.review === "HOLD") {
        const offset = q.offset ?? 0;
        const limit = q.limit ?? 30;
        q.onView?.({ token: tokA, revision: 4, total: 10_005 });
        return largeHold.slice(offset, offset + limit);
      }
      return [cluster1, cluster2];
    });
    vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts).mockResolvedValue([
      {
        fileId: 12,
        path: "/videos/cluster_1_dup.mp4",
        memberships: [
          { groupId: 1, trust: "EXACT", isBest: false },
          { groupId: 999, trust: "EXACT", isBest: true },
        ],
      },
    ]);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());
    await fireEvent.keyDown(window, { key: "j" });
    await fireEvent.click(await screen.findByRole("button", { name: "이동 →" }));
    await screen.findByText(t("review.goto_found", { tab: t("review.status_hold") }));

    mocks.listClusters.mockClear();
    mocks.countClusters.mockClear();
    mocks.clusterChanges.mockClear();
    mocks.countClusters.mockResolvedValueOnce(10_005);
    mocks.listClusters.mockImplementation(async (q: {
      offset?: number;
      limit?: number;
      onView?: (v: { token: string; revision: number; total: number }) => void;
    }) => {
      const offset = q.offset ?? 0;
      const limit = q.limit ?? 30;
      q.onView?.({ token: tokB, revision: 5, total: 10_005 });
      return largeHold.slice(offset, offset + limit);
    });

    await pushSnapshot({ pending: 0, running: 1, done: 30, failed: 0, runState: "running", groupsRevision: 5 });
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(2));
    expect(mocks.clusterChanges).not.toHaveBeenCalled();
    expect(mocks.countClusters).toHaveBeenCalledTimes(1);
    expect(mocks.listClusters).toHaveBeenNthCalledWith(
      1,
      expect.objectContaining({ review: "HOLD", offset: 0, limit: 10_000 }),
    );
    expect(mocks.listClusters).toHaveBeenNthCalledWith(
      2,
      expect.objectContaining({ review: "HOLD", offset: 10_000, limit: 1 }),
    );
    vi.mocked(conflictsCache.fetchClusterCrossGroupConflicts).mockResolvedValue([]);
  });

  it("AG-1: 일괄 삭제에서 임시 정책을 변경해 서버 보관 추천 파일을 지울 때 confirmBest=true로 전송한다", async () => {
    const c1: ContentCluster = {
      clusterId: 1,
      representativeTrust: "VERY_LIKELY",
      bestFileId: 11,
      groupBest: [
        {
          groupId: 1,
          byMode: {
            archival: 11,
            space_saving: 12,
            max_quality: 11,
            min_size: 12,
            compatible: 11,
            max_resolution: 11,
          },
          reasonByMode: {
            archival: "pixels",
            space_saving: "size",
            max_quality: "pixels",
            min_size: "size",
            compatible: "pixels",
            max_resolution: "pixels",
          },
        },
      ],
      members: [
        {
          ...cluster1.members[0],
          fileId: 11,
          groupId: 1,
          trust: "VERY_LIKELY",
          sizeBytes: 4_000_000,
        },
        {
          ...cluster1.members[1],
          fileId: 12,
          groupId: 1,
          trust: "VERY_LIKELY",
          sizeBytes: 1_000_000,
        },
      ],
    };
    mocks.countClusters.mockResolvedValue(1);
    mocks.listClusters.mockResolvedValue([c1]);
    mocks.bulkDeleteFiles.mockResolvedValue([
      { ok: true, removedFileIds: [11], reclaimedBytes: 4_000_000, detail: "deleted", rejectCode: null },
    ]);

    render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    await fireEvent.click(screen.getByTestId("bulk-delete-trash"));

    const dialog = await screen.findByRole("dialog");
    await fireEvent.change(within(dialog).getByTestId("bulk-policy-select"), {
      target: { value: "min_size" },
    });
    await fireEvent.click(within(dialog).getByRole("button", { name: /휴지통으로 이동 \(1개 그룹\)/ }));

    await waitFor(() => expect(mocks.bulkDeleteFiles).toHaveBeenCalledTimes(1));
    expect(mocks.bulkDeleteFiles).toHaveBeenCalledWith(
      [{ groupId: 1, fileIds: [11], confirmBest: true }],
      "trash",
    );
  });

  it("AG-3: 초기 목록 로딩 중에 dupesift:open-policy-cleanup 이벤트를 받아도 로딩 완료 후 일괄 삭제 대화상자를 연다", async () => {
    let resolveList!: (clusters: ContentCluster[]) => void;
    mocks.countClusters.mockResolvedValue(1);
    mocks.listClusters.mockReturnValueOnce(
      new Promise<ContentCluster[]>((resolve) => {
        resolveList = resolve;
      }),
    );

    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(1));

    // Fire command palette event while initial listClusters is still pending
    window.dispatchEvent(new CustomEvent("dupesift:open-policy-cleanup", { cancelable: true }));

    // Complete initial load
    resolveList([cluster1]);

    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByTestId("bulk-policy-select")).toBeInTheDocument();
  });

  it("AG-3: 마운트 전 예약된 정책 일괄 정리 요청을 초기 목록 로딩 완료 후 소비해 대화상자를 연다", async () => {
    let resolveList!: (clusters: ContentCluster[]) => void;
    mocks.countClusters.mockResolvedValue(1);
    mocks.listClusters.mockReturnValueOnce(
      new Promise<ContentCluster[]>((resolve) => {
        resolveList = resolve;
      }),
    );

    reviewBannerStore.requestPolicyCleanup();
    render(Page);
    await waitFor(() => expect(mocks.listClusters).toHaveBeenCalledTimes(1));

    resolveList([cluster1]);

    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByTestId("bulk-policy-select")).toBeInTheDocument();
    expect(reviewBannerStore.consumePolicyCleanup()).toBe(false);
  });

  it("saves undo batch ids per chunk during bulk delete so leaving mid-run keeps undo and final summary replaces it", async () => {
    const clusters25 = Array.from({ length: 25 }, (_, i) => makeCluster(i + 1));
    mocks.countClusters.mockResolvedValue(25);
    mocks.listClusters.mockResolvedValue(clusters25);

    let resolveChunk2!: (outcomes: DeleteOutcome[]) => void;
    let bulkCall = 0;
    mocks.bulkDeleteFiles.mockImplementation((requests: readonly DeleteBatchRequest[]) => {
      bulkCall += 1;
      if (bulkCall === 1) {
        return Promise.resolve(
          requests.map((req, idx) => ({
            ok: true,
            removedFileIds: [...req.fileIds],
            reclaimedBytes: 1_000_000,
            detail: "",
            rejectCode: null,
            batchId: 101 + idx,
          })),
        );
      }
      return new Promise<DeleteOutcome[]>((resolve) => {
        resolveChunk2 = resolve;
      });
    });

    const firstMount = render(Page);
    await waitFor(() => expect(document.querySelector('[data-cluster-id="1"]')).not.toBeNull());

    await fireEvent.click(screen.getByTestId("select-all-checkbox"));
    await fireEvent.click(screen.getByTestId("bulk-delete-trash"));
    const dialog = await screen.findByRole("dialog");
    await fireEvent.click(
      within(dialog).getByRole("button", { name: /휴지통으로 이동 \(25개 그룹\)/ }),
    );

    // Wait for chunk 1 (20 groups) to finish and chunk 2 (5 groups) to start.
    await waitFor(() => expect(mocks.bulkDeleteFiles).toHaveBeenCalledTimes(2));
    const expectedChunk1Ids = Array.from({ length: 20 }, (_, i) => 101 + i);
    expect(reviewBannerStore.get().visible).toBe(true);
    expect(reviewBannerStore.get().deleteBatchIds).toEqual(expectedChunk1Ids);
    expect(reviewBannerStore.get().detail).toContain("20/25");
    const persistedMidRun = JSON.parse(
      window.sessionStorage.getItem(REVIEW_BANNER_STORAGE_KEY) ?? "null",
    );
    expect(persistedMidRun?.deleteBatchIds).toEqual(expectedChunk1Ids);

    // Navigate away mid-run (component is destroyed while chunk 2 is still in flight).
    firstMount.unmount();

    // Return to the review page before chunk 2 finishes: banner + undo for chunk 1 must appear.
    render(Page);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: t("review.undo") })).toBeVisible(),
    );
    expect(screen.getByText(/20\/25/)).toBeVisible();

    // Chunk 2 finishes on the detached closure: final summary replaces progress banner with all 25 batch ids.
    const chunk2Requests = mocks.bulkDeleteFiles.mock.calls[1][0] as readonly DeleteBatchRequest[];
    resolveChunk2(
      chunk2Requests.map((req, idx) => ({
        ok: true,
        removedFileIds: [...req.fileIds],
        reclaimedBytes: 1_000_000,
        detail: "",
        rejectCode: null,
        batchId: 121 + idx,
      })),
    );

    const all25Ids = Array.from({ length: 25 }, (_, i) => 101 + i);
    await waitFor(() => expect(reviewBannerStore.get().deleteBatchIds).toEqual(all25Ids));
    await waitFor(() => expect(screen.getByText(/25개 그룹에서 25개 파일을 정리했습니다/)).toBeVisible());
    const persistedFinal = JSON.parse(
      window.sessionStorage.getItem(REVIEW_BANNER_STORAGE_KEY) ?? "null",
    );
    expect(persistedFinal?.deleteBatchIds).toEqual(all25Ids);

    // Clicking undo sends all 25 persisted batch ids.
    mocks.undoDeleteBatches.mockResolvedValueOnce(
      all25Ids.map(() => ({
        ok: true,
        groupId: null,
        restoredFileIds: [12],
        missingPaths: [],
        detail: "복원 완료",
        code: null,
      })),
    );
    await fireEvent.click(screen.getByRole("button", { name: t("review.undo") }));
    await waitFor(() => expect(mocks.undoDeleteBatches).toHaveBeenCalledWith(all25Ids));
    await waitFor(() => expect(screen.queryByRole("button", { name: t("review.undo") })).toBeNull());
  });

  it("restores saved delete undo from sessionStorage on reload and drops the undo handle when server reports UNDO_BATCH_SUPERSEDED", async () => {
    window.sessionStorage.setItem(
      REVIEW_BANNER_STORAGE_KEY,
      JSON.stringify({
        detail: "2개 그룹에서 2개 파일을 정리했습니다 (회수 2 MB).",
        visible: true,
        ok: true,
        deleteBatchIds: [301, 302],
        reviewUndo: null,
      }),
    );
    reviewBannerStore.reloadFromStorage();

    mocks.undoDeleteBatches.mockResolvedValueOnce([
      {
        ok: false,
        groupId: null,
        restoredFileIds: [],
        missingPaths: [],
        detail: "이후 삭제 작업이 있어 되돌릴 수 없습니다.",
        code: "UNDO_BATCH_SUPERSEDED",
      },
    ]);

    render(Page);
    const undoBtn = await screen.findByRole("button", { name: t("review.undo") });
    expect(undoBtn).toBeVisible();

    await fireEvent.click(undoBtn);

    await waitFor(() => expect(mocks.undoDeleteBatches).toHaveBeenCalledWith([301, 302]));
    await waitFor(() => expect(screen.queryByRole("button", { name: t("review.undo") })).toBeNull());
    expect(reviewBannerStore.get().deleteBatchIds).toEqual([]);
    const storedAfterRefusal = JSON.parse(
      window.sessionStorage.getItem(REVIEW_BANNER_STORAGE_KEY) ?? "null",
    );
    expect(storedAfterRefusal?.deleteBatchIds).toEqual([]);
  });

  it("preserves the onDestroy rule that clears the undo handle when leaving while undo is in progress", async () => {
    reviewBannerStore.save({
      detail: "1개 그룹 정리 완료",
      visible: true,
      ok: true,
      deleteBatchIds: [401, 402],
      reviewUndo: null,
    });

    let resolveUndo!: (outcomes: UndoOutcome[]) => void;
    mocks.undoDeleteBatches.mockImplementationOnce(
      () =>
        new Promise<UndoOutcome[]>((resolve) => {
          resolveUndo = resolve;
        }),
    );

    const view = render(Page);
    const undoBtn = await screen.findByRole("button", { name: t("review.undo") });
    await fireEvent.click(undoBtn);
    await waitFor(() => expect(mocks.undoDeleteBatches).toHaveBeenCalledWith([401, 402]));

    // Leave while undoDeleteBatches is still in flight -> onDestroy clears deleteBatchIds.
    view.unmount();
    expect(reviewBannerStore.get().deleteBatchIds).toEqual([]);
    const storedOnLeave = JSON.parse(
      window.sessionStorage.getItem(REVIEW_BANNER_STORAGE_KEY) ?? "null",
    );
    expect(storedOnLeave?.deleteBatchIds).toEqual([]);

    // Resolving the old undo after destroy must not re-populate deleteBatchIds.
    resolveUndo([
      {
        ok: false,
        groupId: null,
        restoredFileIds: [],
        missingPaths: [],
        detail: "transient error",
        code: null,
      },
    ]);
    await Promise.resolve();
    await tick();
    expect(reviewBannerStore.get().deleteBatchIds).toEqual([]);
  });
});
