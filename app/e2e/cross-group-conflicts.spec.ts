import { test, expect } from "./fixtures";
import { mockRpc, type MockCrossGroupConflict } from "./rpc-mock";

test("surfaces cross-group conflicts through the batched RPC path in CompareView, DeleteDialog, and BulkDeleteDialog", async ({ page }) => {
  const conflicts: MockCrossGroupConflict[] = [
    {
      file_id: 2,
      path: "/synthetic/c1/f2.mp4",
      memberships: [
        { group_id: 1, trust: "Exact", is_best: false },
        { group_id: 2, trust: "VeryLikely", is_best: true },
      ],
    },
    {
      file_id: 4,
      path: "/synthetic/c2/f4.mp4",
      memberships: [
        { group_id: 2, trust: "VeryLikely", is_best: false },
        { group_id: 1, trust: "Exact", is_best: true },
      ],
    },
  ];
  const requestedBatches: number[][] = [];

  await mockRpc(page, 6, {
    conflicts,
    onCrossGroupConflicts: (groupIds) => requestedBatches.push(groupIds),
  });
  await page.goto("/");
  await page.evaluate(() => localStorage.removeItem("dupesift.reviewTab"));
  await page.reload();
  await page.waitForSelector(".card", { timeout: 15_000 });
  await expect(page.locator(".review__scroll")).toHaveAttribute("aria-busy", "false");

  // 1. Selecting cluster #1 triggers cross_group_conflicts and displays the warning in CompareView.
  await page.locator('button.card[data-cluster-id="1"]').click();
  await expect(page.getByTestId("cross-group-conflict-warn")).toContainText("그룹 #2에서 보관 추천");
  expect(requestedBatches.some((ids) => ids.includes(1))).toBe(true);

  // 2. DeleteDialog shows the conflict warning and blocks confirmation until acknowledged.
  await page.getByTestId("compare-delete-trigger").click();
  const singleDialog = page.getByRole("dialog");
  await expect(singleDialog).toContainText("그룹 #2에서 보관 추천");
  const singleConfirm = singleDialog.getByRole("button", { name: "휴지통으로 이동" });
  await expect(singleConfirm).toBeDisabled();
  await singleDialog.getByRole("checkbox").check();
  await expect(singleConfirm).toBeEnabled();
  await singleDialog.getByRole("button", { name: "취소" }).click();
  await expect(singleDialog).toHaveCount(0);

  // 3. Selecting multiple clusters and opening BulkDeleteDialog fetches conflicts via the batched path.
  await page.locator('input[type="checkbox"][data-cluster-id="1"]').check();
  await page.locator('input[type="checkbox"][data-cluster-id="2"]').check();
  await page.getByTestId("bulk-delete-trash").click();

  const bulkDialog = page.getByRole("dialog");
  await expect(bulkDialog.getByTestId("bulk-cross-group-conflicts")).toContainText("f2.mp4");
  await expect(bulkDialog.getByTestId("bulk-cross-group-conflicts")).toContainText("f4.mp4");
  const bulkConfirm = bulkDialog.getByRole("button", { name: /휴지통으로 이동/ });
  await expect(bulkConfirm).toBeDisabled();
  await bulkDialog.getByRole("checkbox").check();
  await expect(bulkConfirm).toBeEnabled();
  await bulkDialog.getByRole("button", { name: "취소" }).click();
});
