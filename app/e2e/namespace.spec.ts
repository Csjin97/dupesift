import { test, expect } from "./fixtures";
import { mockRpc } from "./rpc-mock";

for (const viewport of [{ width: 1280, height: 800 }, { width: 390, height: 844 }]) {
  test(`dupesift namespace and navigation at ${viewport.width}px`, async ({ page }, testInfo) => {
    await page.setViewportSize(viewport);
    await mockRpc(page);
    await page.goto("/");
    const brand = page.getByLabel("dupesift", { exact: true });
    await expect(brand).toBeVisible();
    await expect(brand.locator(".sidebar__brand-mark")).toHaveText("D");
    await expect(page).toHaveTitle(/dupesift/);
    await page.getByRole("link", { name: /설정/ }).click();
    await expect(page).toHaveURL(/\/options/);
    await expect(page).toHaveTitle(/dupesift/);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    // The app shell scrolls internally; offscreen .sr-only labels must not extend the document height.
    expect(await page.evaluate(() => document.documentElement.scrollHeight <= window.innerHeight + 2)).toBe(true);
    await page.screenshot({ path: testInfo.outputPath(`namespace-${viewport.width}.png`), fullPage: true });
  });
}
