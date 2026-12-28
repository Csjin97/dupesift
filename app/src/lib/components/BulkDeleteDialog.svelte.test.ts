// @vitest-environment jsdom
import { fireEvent, render, screen } from "@testing-library/svelte";
import { describe, expect, it, vi } from "vitest";
import BulkDeleteDialog from "./BulkDeleteDialog.svelte";
import { t } from "#lib/i18n/index.ts";
import type { CrossGroupConflict } from "#lib/model/types.ts";

const plan = {
  perCluster: [{ cluster: { clusterId: 1 } as never, selected: new Set([2]) }],
  toDelete: [{
    fileId: 2, path: "/v/shared.mp4", sizeBytes: 100, width: 1920, height: 1080,
    durationMs: 60_000, bitrateBps: 1_000, codec: "h264", container: "mp4",
    thumbnailUrl: null, thumbnailRevision: "r1",
  }],
  kept: [],
  skippedClusterIds: [],
  reclaimedBytes: 100,
  clusterCount: 1,
};

const conflict: CrossGroupConflict = {
  fileId: 2,
  path: "/v/shared.mp4",
  memberships: [
    { groupId: 42, trust: "VERY_LIKELY", isBest: false },
    { groupId: 99, trust: "VERY_LIKELY", isBest: true },
  ],
};

describe("BulkDeleteDialog cross-group conflict", () => {
  it.each(["hard_link", "symbolic_link"] as const)("requires confirmation even without conflicts for %s", async mode => {
    render(BulkDeleteDialog, { props: { open: true, plan, mode, onconfirm: vi.fn() } });
    const confirm = screen.getByRole("button", { name: new RegExp(t("delete_dialog.btn_hard_link")) });
    expect(confirm).toBeDisabled();
    await fireEvent.click(screen.getByRole("checkbox"));
    expect(confirm).toBeEnabled();
  });

  it("requires fresh acknowledgement after changing the operation", async () => {
    render(BulkDeleteDialog, {
      props: { open: true, plan, mode: "trash", conflicts: [conflict], onconfirm: vi.fn() },
    });
    await fireEvent.click(screen.getByRole("checkbox"));
    expect(screen.getByRole("button", { name: /휴지통으로 이동/ })).toBeEnabled();
    await fireEvent.change(screen.getByTestId("bulk-delete-mode"), { target: { value: "permanent" } });
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    expect(screen.getByRole("button", { name: /영구 삭제/ })).toBeDisabled();
  });

  it("focuses Cancel on open so an arrow key cannot switch the delete mode", () => {
    render(BulkDeleteDialog, {
      props: { open: true, plan, mode: "trash", onconfirm: vi.fn() },
    });
    expect(screen.getByRole("button", { name: t("common.cancel") })).toHaveFocus();
  });

  it("prevents changing the operation or closing while a request is running", async () => {
    render(BulkDeleteDialog, {
      props: { open: true, plan, mode: "hard_link", busy: true, onconfirm: vi.fn() },
    });
    expect(screen.getByTestId("bulk-delete-mode")).toBeDisabled();
    expect(screen.getByRole("button", { name: "취소" })).toBeDisabled();
    await fireEvent.keyDown(document.body, { key: "Escape" });
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });

  it("shows the other group's keep recommendation and requires explicit acknowledgement", async () => {
    render(BulkDeleteDialog, {
      props: { open: true, plan, mode: "trash", conflicts: [conflict], onconfirm: vi.fn() },
    });

    const conflictItem = screen.getByText(/shared\.mp4.*그룹 #99에서 보관 추천/);
    expect(conflictItem).toBeInTheDocument();
    expect(conflictItem).toHaveAttribute("translate", "no");
    const confirm = screen.getByRole("button", { name: /휴지통으로 이동/ });
    expect(confirm).toBeDisabled();
    await fireEvent.click(screen.getByLabelText(/보관 추천 경고를 확인/));
    expect(confirm).toBeEnabled();
  });

  it("makes the scrollable details preview keyboard focusable", async () => {
    render(BulkDeleteDialog, {
      props: { open: true, plan, mode: "trash", onconfirm: vi.fn() },
    });
    await fireEvent.click(screen.getByRole("button", { name: t("bulk_dialog.toggle_details_expand") }));
    const preview = document.querySelector(".dlg__bulk-preview");
    expect(preview).toHaveAttribute("tabindex", "0");
  });

  it("opens the file list by default only for permanent deletion", async () => {
    render(BulkDeleteDialog, {
      props: { open: true, plan, mode: "permanent", onconfirm: vi.fn() },
    });
    expect(document.querySelector(".dlg__bulk-preview")).toBeInTheDocument();
    await fireEvent.change(screen.getByTestId("bulk-delete-mode"), { target: { value: "trash" } });
    expect(document.querySelector(".dlg__bulk-preview")).not.toBeInTheDocument();
  });

  it("shows how many groups a running delete has finished", () => {
    render(BulkDeleteDialog, {
      props: {
        open: true, plan, mode: "trash", busy: true,
        progress: { done: 20, total: 45 }, onconfirm: vi.fn(),
      },
    });
    expect(screen.getByTestId("bulk-delete-progress")).toHaveTextContent(
      t("bulk_dialog.progress", { done: 20, total: 45 }),
    );
  });

  it("does not crash with each_key_duplicate when expanding details with duplicate fileIds", async () => {
    const dupPlan = {
      ...plan,
      toDelete: [plan.toDelete[0], { ...plan.toDelete[0] }],
      kept: [
        { ...plan.toDelete[0], fileId: 1, path: "/v/best.mp4" },
        { ...plan.toDelete[0], fileId: 1, path: "/v/best.mp4" },
      ],
    };
    render(BulkDeleteDialog, {
      props: { open: true, plan: dupPlan, mode: "trash", onconfirm: vi.fn() },
    });
    await fireEvent.click(screen.getByRole("button", { name: t("bulk_dialog.toggle_details_expand") }));
    expect(document.querySelector(".dlg__bulk-preview")).toBeInTheDocument();
  });

  it("UX-04: paginates grouped preview at 50 clusters per page instead of rendering thousands of nodes", async () => {
    const clusters = Array.from({ length: 120 }, (_, i) => {
      const id = i + 1;
      const keep = { ...plan.toDelete[0], fileId: id * 10, path: `/synthetic/a/keep_${id}.mp4` };
      const del = { ...plan.toDelete[0], fileId: id * 10 + 1, path: `/synthetic/b/del_${id}.mp4` };
      return {
        cluster: {
          clusterId: id,
          representativeTrust: "EXACT",
          bestFileId: keep.fileId,
          members: [
            { ...keep, trust: "EXACT", groupId: id },
            { ...del, trust: "EXACT", groupId: id },
          ],
        } as never,
        selected: new Set([del.fileId]),
      };
    });
    const largePlan = {
      perCluster: clusters,
      toDelete: clusters.map((c) => (c.cluster as { members: typeof plan.toDelete }).members[1]),
      kept: clusters.map((c) => (c.cluster as { members: typeof plan.toDelete }).members[0]),
      skippedClusterIds: [],
      reclaimedBytes: 12_000,
      clusterCount: 120,
    };
    render(BulkDeleteDialog, {
      props: { open: true, plan: largePlan, mode: "trash", onconfirm: vi.fn() },
    });
    await fireEvent.click(screen.getByRole("button", { name: t("bulk_dialog.toggle_details_expand") }));
    expect(document.querySelectorAll(".dlg__bulk-group")).toHaveLength(50);
    const pager = screen.getByTestId("bulk-preview-pager");
    expect(pager).toHaveTextContent("1–50");
    await fireEvent.click(screen.getByRole("button", { name: t("bulk_dialog.preview_next") }));
    expect(pager).toHaveTextContent("51–100");
    expect(document.querySelectorAll(".dlg__bulk-group")).toHaveLength(50);
  });

  it("UX-04: lets users exclude conflicting clusters and proceed with remaining groups", async () => {
    const onconfirm = vi.fn();
    const keep1 = { ...plan.toDelete[0], fileId: 1, path: "/v/keep1.mp4" };
    const del1 = { ...plan.toDelete[0], fileId: 2, path: "/v/shared.mp4" };
    const keep2 = { ...plan.toDelete[0], fileId: 3, path: "/v/keep2.mp4" };
    const del2 = { ...plan.toDelete[0], fileId: 4, path: "/v/clean.mp4" };
    const twoClusterPlan = {
      perCluster: [
        { cluster: { clusterId: 1, members: [keep1, del1] } as never, selected: new Set([2]) },
        { cluster: { clusterId: 2, members: [keep2, del2] } as never, selected: new Set([4]) },
      ],
      toDelete: [del1, del2],
      kept: [keep1, keep2],
      skippedClusterIds: [],
      reclaimedBytes: 200,
      clusterCount: 2,
    };
    render(BulkDeleteDialog, {
      props: { open: true, plan: twoClusterPlan, mode: "trash", conflicts: [conflict], onconfirm },
    });
    const confirmBtn = screen.getByRole("button", { name: /휴지통으로 이동/ });
    expect(confirmBtn).toBeDisabled();

    await fireEvent.click(screen.getByTestId("bulk-exclude-conflicts"));
    expect(confirmBtn).toBeEnabled();
    expect(confirmBtn).toHaveTextContent(/1개 그룹/);

    await fireEvent.click(confirmBtn);
    expect(onconfirm).toHaveBeenCalledTimes(1);
    const excluded = onconfirm.mock.calls[0][0] as ReadonlySet<number>;
    expect([...excluded]).toEqual([1]);
  });

  it("supports switching keep policy preview and per-group queue exclusion", async () => {
    const onpolicychange = vi.fn();
    const onconfirm = vi.fn();
    const keep1 = { ...plan.toDelete[0], fileId: 1, path: "/v/keep1.mp4", sizeBytes: 500 };
    const del1 = { ...plan.toDelete[0], fileId: 2, path: "/v/del1.mp4", sizeBytes: 100 };
    const keep2 = { ...plan.toDelete[0], fileId: 3, path: "/v/keep2.mp4", sizeBytes: 500 };
    const del2 = { ...plan.toDelete[0], fileId: 4, path: "/v/del2.mp4", sizeBytes: 200 };
    const twoClusterPlan = {
      perCluster: [
        { cluster: { clusterId: 1, members: [keep1, del1] } as never, selected: new Set([2]) },
        { cluster: { clusterId: 2, members: [keep2, del2] } as never, selected: new Set([4]) },
      ],
      toDelete: [del1, del2],
      kept: [keep1, keep2],
      skippedClusterIds: [],
      reclaimedBytes: 300,
      clusterCount: 2,
    };

    render(BulkDeleteDialog, {
      props: {
        open: true,
        plan: twoClusterPlan,
        mode: "trash",
        policy: "max_quality",
        defaultPolicy: "archival",
        onpolicychange,
        onconfirm,
      },
    });

    expect(screen.getByTestId("bulk-policy-custom-hint")).toBeInTheDocument();
    const policySelect = screen.getByTestId("bulk-policy-select");
    await fireEvent.change(policySelect, { target: { value: "space_saving" } });
    expect(onpolicychange).toHaveBeenCalledWith("space_saving");

    // Expand details and manually exclude cluster #1 from the queue
    await fireEvent.click(screen.getByRole("button", { name: t("bulk_dialog.toggle_details_expand") }));
    const toggleBtn = screen.getByTestId("bulk-toggle-cluster-1");
    await fireEvent.click(toggleBtn);
    expect(screen.getByTestId("bulk-manual-excluded-note")).toBeInTheDocument();

    const confirmBtn = screen.getByRole("button", { name: /휴지통으로 이동/ });
    expect(confirmBtn).toHaveTextContent(/1개 그룹/);

    await fireEvent.click(confirmBtn);
    expect(onconfirm).toHaveBeenCalledTimes(1);
    expect([...(onconfirm.mock.calls[0][0] as ReadonlySet<number>)]).toEqual([1]);
  });

  it("AG-4: keeps details expanded while resetting acknowledgement when plan changes in-place", async () => {
    const nextPlan = {
      ...plan,
      reclaimedBytes: 2048,
      toDelete: [{ ...plan.toDelete[0], sizeBytes: 2048 }],
    };
    const conflict = {
      fileId: 2,
      path: "/v/dup.mp4",
      memberships: [{ groupId: 99, trust: "EXACT" as const, isBest: true }],
    };
    const { rerender } = render(BulkDeleteDialog, {
      props: {
        open: true,
        plan,
        mode: "trash",
        conflicts: [conflict],
        onconfirm: vi.fn(),
      },
    });

    await fireEvent.click(screen.getByRole("button", { name: t("bulk_dialog.toggle_details_expand") }));
    expect(document.querySelector(".dlg__bulk-preview")).toBeInTheDocument();

    const checkbox = screen.getByLabelText(/보관 추천 경고를 확인/) as HTMLInputElement;
    await fireEvent.click(checkbox);
    expect(checkbox.checked).toBe(true);

    await rerender({
      open: true,
      plan: nextPlan,
      mode: "trash",
      conflicts: [conflict],
      onconfirm: vi.fn(),
    });

    expect(document.querySelector(".dlg__bulk-preview")).toBeInTheDocument();
    expect((screen.getByLabelText(/보관 추천 경고를 확인/) as HTMLInputElement).checked).toBe(false);
  });
});
