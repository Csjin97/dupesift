import { test, expect } from "./fixtures";
import { mockRpc } from "./rpc-mock";

test("deciding a cluster moves it to its status tab and opens the next one", async ({ page }) => {
  await mockRpc(page);
  await page.goto("/");
  await page.evaluate(() => localStorage.removeItem("dupesift.reviewTab"));
  await page.reload();
  await page.waitForSelector(".card", { timeout: 15_000 });
  await expect(page.locator(".review__scroll")).toHaveAttribute("aria-busy", "false");

  const total = page.locator(".review__total");
  // "30 / 120개 그룹" while more pages remain: the group total is the number before "개 그룹".
  const before = Number((await total.textContent())?.match(/(\d+)개 그룹/)?.[1]);
  await page.locator(".card").first().click();
  const title = page.locator(".compare__title");
  const first = await title.textContent();

  await page.getByRole("button", { name: /^(둘 다|모두) 보관$/ }).click();
  await expect(total).toHaveText(new RegExp(`(^|/ )${before - 1}개 그룹$`));
  await expect(title).not.toHaveText(first ?? "");

  await page.getByRole("button", { name: "완료" }).click();
  await expect(total).toHaveText("1개 그룹");
  // 마지막 탭을 기억한다.
  await page.reload();
  // The tab label carries its count, e.g. "완료 (0)".
  await expect(page.locator(".tab--current")).toHaveText(/^완료( \(\d+\))?$/);
});

test("J/K keyboard shortcuts navigate review clusters inside AppShell", async ({ page }) => {
  await mockRpc(page, 12);
  await page.goto("/");
  await page.evaluate(() => localStorage.removeItem("dupesift.reviewTab"));
  await page.reload();
  await page.waitForSelector(".card", { timeout: 15_000 });
  await expect(page.locator(".review__scroll")).toHaveAttribute("aria-busy", "false");

  // Confirm AppShell's closed shutdown alertdialog is present in DOM and does not block shortcuts.
  await expect(page.locator('dialog.shutdown-done-card[role="alertdialog"]')).toHaveCount(1);
  await expect(page.locator('dialog.shutdown-done-card[open]')).toHaveCount(0);

  await page.keyboard.press("j");
  const title = page.locator(".compare__title");
  await expect(title).toBeVisible();
  const first = await title.textContent();

  await page.keyboard.press("j");
  await expect(title).not.toHaveText(first ?? "");

  await page.keyboard.press("k");
  await expect(title).toHaveText(first ?? "");

  await page.keyboard.press("Escape");
  await expect(title).toHaveCount(0);
});
