import { test, expect } from "./fixtures";
import { mockRpc } from "./rpc-mock";

const viewports = [
  { name: "desktop", width: 1280, height: 800 },
  { name: "phone", width: 390, height: 844 },
];

for (const viewport of viewports) {
  test(`keeps bulk-delete undo across mid-run navigation and reload at ${viewport.name}`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    // 66 clusters = 22 Exact + 22 VeryLikely + 22 Possible -> Exact tab has 22 deletable groups (> BULK_DELETE_CHUNK=20).
    await mockRpc(page, 66);

    let bulkChunkCount = 0;
    let releaseChunk2!: () => void;
    const chunk2Gate = new Promise<void>((resolve) => {
      releaseChunk2 = resolve;
    });
    let nextBatchId = 101;
    const undoneBatchRequests: number[][] = [];

    await page.route("**/api/rpc/bulk_delete_files", async (route) => {
      const payload = route.request().postDataJSON() as {
        groupRequests: Array<{ group_id: number; file_ids: number[] }>;
      };
      bulkChunkCount += 1;
      if (bulkChunkCount === 2) {
        await chunk2Gate;
      }
      const results = payload.groupRequests.map((req) => ({
        ok: true,
        removed_file_ids: req.file_ids,
        reclaimed_bytes: 1_000_000,
        detail: "",
        batch_id: nextBatchId++,
        reject_code: null,
        code: null,
        params: {},
      }));
      await route.fulfill({ json: results });
    });

    await page.route("**/api/rpc/undo_delete_batches", async (route) => {
      const payload = route.request().postDataJSON() as { batchIds: number[] };
      undoneBatchRequests.push(payload.batchIds);
      await route.fulfill({
        json: payload.batchIds.map(() => ({
          ok: true,
          group_id: null,
          restored_file_ids: [2],
          missing_paths: [],
          code: null,
          params: {},
          detail: "복원되었습니다.",
        })),
      });
    });

    // Start from /dashboard so browser Back performs a SvelteKit SPA navigation away from / mid-run.
    await page.goto("/dashboard");
    await expect(page.getByTestId("dashboard-status")).toBeVisible();
    await page.locator('a[href="/"]:visible').first().click();
    await expect(page).toHaveURL(/\/(\?.*)?$/);
    await expect(page.locator(".card").first()).toBeVisible();

    // Switch to Exact tab (all 22 Exact groups load on page 1, spanning 2 bulk chunks: 20 + 2).
    await page.locator(".tab", { hasText: "완전 동일" }).click();
    await expect(page.locator(".review__scroll")).toHaveAttribute("aria-busy", "false");
    await expect(page.getByTestId("select-all-checkbox")).toBeVisible();
    await page.getByTestId("select-all-checkbox").check();
    await page.getByTestId("bulk-delete-trash").click();

    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();
    await dialog.getByRole("button", { name: /휴지통으로 이동 \(22개 그룹\)/ }).click();

    // Wait until chunk 1 (20 groups) finished and chunk 2 (2 groups) is in flight.
    await expect.poll(() => bulkChunkCount).toBe(2);

    // Leave the review page mid-run via client-side navigation.
    await page.goBack();
    await expect(page).toHaveURL(/\/dashboard/);

    // Return to the review page while chunk 2 is still running: chunk 1's undo banner must be shown.
    await page.locator('a[href="/"]:visible').first().click();
    await expect(page).toHaveURL(/\/(\?.*)?$/);
    const banner = page.locator(".undo-banner").first();
    await expect(banner).toContainText("20/22");
    await expect(banner.getByRole("button", { name: "실행 취소" })).toBeVisible();

    // Release chunk 2: final summary replaces progress banner with all 22 groups.
    releaseChunk2();
    await expect(banner).toContainText("22개 그룹에서 22개 파일을 정리했습니다");
    await expect(banner.getByRole("button", { name: "실행 취소" })).toBeVisible();

    // Verify no horizontal overflow on desktop or mobile.
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
    ).toBe(true);

    // Full tab reload restores the banner and undo button from sessionStorage.
    await page.reload();
    const reloadedBanner = page.locator(".undo-banner").first();
    await expect(reloadedBanner).toContainText("22개 그룹에서 22개 파일을 정리했습니다");
    const undoButton = reloadedBanner.getByRole("button", { name: "실행 취소" });
    await expect(undoButton).toBeVisible();

    // Clicking undo sends all 22 batch ids (101..122) and drops the undo button.
    await undoButton.click();
    await expect.poll(() => undoneBatchRequests.length).toBe(1);
    expect(undoneBatchRequests[0]).toEqual(Array.from({ length: 22 }, (_, i) => 101 + i));
    await expect(reloadedBanner.getByRole("button", { name: "실행 취소" })).toHaveCount(0);
  });
}

test("drops persisted undo handle when server rejects with UNDO_BATCH_SUPERSEDED after reload", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await mockRpc(page, 6);

  await page.route("**/api/rpc/undo_delete_batches", async (route) => {
    await route.fulfill({
      json: [
        {
          ok: false,
          group_id: null,
          restored_file_ids: [],
          missing_paths: [],
          code: "UNDO_BATCH_SUPERSEDED",
          params: {},
          detail: "이후 삭제 작업이 있어 되돌릴 수 없습니다.",
        },
      ],
    });
  });

  await page.goto("/");
  await expect(page.locator(".card").first()).toBeVisible();

  await page.evaluate(() => {
    window.sessionStorage.setItem(
      "dupesift.reviewBanner.v1",
      JSON.stringify({
        detail: "2개 그룹에서 2개 파일을 정리했습니다 (회수 2 MB).",
        visible: true,
        ok: true,
        deleteBatchIds: [501, 502],
        reviewUndo: null,
      }),
    );
  });

  await page.reload();
  const banner = page.locator(".undo-banner").first();
  await expect(banner.getByRole("button", { name: "실행 취소" })).toBeVisible();
  await banner.getByRole("button", { name: "실행 취소" }).click();

  await expect(banner).toContainText("이후에 다른 삭제가 있어 이 삭제를 되돌릴 수 없습니다.");
  await expect(banner.getByRole("button", { name: "실행 취소" })).toHaveCount(0);

  // Reloading again confirms the dropped undo handle stays cleared in sessionStorage.
  await page.reload();
  await expect(page.locator(".undo-banner").first().getByRole("button", { name: "실행 취소" })).toHaveCount(0);
});
