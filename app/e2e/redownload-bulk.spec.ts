import { test, expect } from "./fixtures";
import { mockRpc, type MockRedownload } from "./rpc-mock";

const redownloads: MockRedownload[] = [1, 2, 3].map((id) => ({
  file_id: 9000 + id,
  path: `/synthetic/library/again-${id}.mp4`,
  size_bytes: 1_000_000 * id,
  deleted_at: 1700000000,
  deleted_path: `/synthetic/old/again-${id}.mp4`,
}));

for (const viewport of [{ width: 1280, height: 800 }, { width: 390, height: 844 }]) {
  test(`selects and deletes re-appeared videos together at ${viewport.width}x${viewport.height}`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await mockRpc(page, 3, { redownloads });
    await page.goto("/redownloads");
    await expect(page.locator('a[href="/dashboard"][aria-current="location"]')).toHaveCount(1);

    const pick = (n: number) => page.getByRole("checkbox", { name: `again-${n}.mp4 선택` });
    await expect(pick(1)).toBeVisible();
    const bulk = page.getByTestId("redownload-delete-selected");
    await expect(bulk).toBeDisabled();

    // One file, then select all, then the whole selection in one confirmation.
    await pick(2).check();
    await expect(page.getByTestId("redownload-selection")).toContainText("1개 선택");
    await page.getByTestId("redownload-select-all").check();
    await expect(page.getByTestId("redownload-selection")).toContainText("3개 선택");
    await bulk.click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toContainText("영상 3개");
    await expect(dialog.locator(".dlg__title")).toBeVisible();
    await expect(dialog.locator(".dlg__list .dlg__row")).toHaveCount(3);
    await page.getByTestId("redownload-confirm").click();

    await expect(page.getByText("다시 나타난 영상이 없습니다.")).toBeVisible();
    // Nothing overflows sideways on the phone layout.
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow).toBeLessThanOrEqual(0);

    // Undo names the batch this screen deleted and brings all three rows back.
    await page.getByTestId("redownload-status").getByRole("button", { name: "실행 취소" }).click();
    for (const n of [1, 2, 3]) await expect(pick(n)).toBeVisible();
  });

  test(`keeps re-appeared videos per row and in bulk and clears dashboard banner at ${viewport.width}x${viewport.height}`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await mockRpc(page, 3, { redownloads });
    await page.goto("/dashboard");

    const banner = page.getByTestId("redownload-notice");
    await expect(banner).toContainText("3개의");
    await banner.click();
    await expect(page).toHaveURL(/\/redownloads/);
    await expect(page.getByTestId("redownload-keep-hint")).toBeVisible();

    const pick = (n: number) => page.getByRole("checkbox", { name: `again-${n}.mp4 선택` });
    await expect(pick(1)).toBeVisible();
    await expect(page.getByTestId("redownload-keep-selected")).toBeDisabled();

    // Keep one row directly.
    await page.getByTestId("redownload-keep-row").first().click();
    await expect(pick(1)).toHaveCount(0);
    await page.getByTestId("redownload-keep-status").getByRole("button").click();
    await expect(page.getByTestId("redownload-keep-row")).toHaveCount(3);
    await page.getByTestId("redownload-keep-row").first().click();
    await expect(page.getByTestId("redownload-keep-row")).toHaveCount(2);
    await expect(pick(2)).toBeVisible();

    // Keep the remaining rows together via select-all.
    await page.getByTestId("redownload-select-all").check();
    await page.getByTestId("redownload-keep-selected").click();
    await expect(page.getByText("다시 나타난 영상이 없습니다.")).toBeVisible();

    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow).toBeLessThanOrEqual(0);

    // Dashboard banner updates after keeping.
    await page.getByRole("link", { name: "← 대시보드" }).click();
    await expect(page).toHaveURL(/\/dashboard/);
    await expect(page.getByTestId("redownload-notice")).toHaveCount(0);
  });
}
