import AxeBuilder from "@axe-core/playwright";
import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";

async function mockOptionsRpc(page: import("@playwright/test").Page): Promise<void> {
  let settings = {
    ...wireSettings(),
    scan_folders: ["/synthetic/library"],
    exclude_rules: ["*.tmp"],
  };
  await page.route("**/api/rpc/*", async (route) => {
    const command = route.request().url().split("/").pop();
    switch (command) {
      case "ping_daemon":
        await route.fulfill({ json: EXPECTED_PING });
        return;
      case "engine_status":
        await route.fulfill({
          json: {
            state: "running",
            matching: false,
            message: null,
            ffmpeg_available: true,
            db_accessible: true,
          },
        });
        return;
      case "daemon_progress":
        await route.fulfill({
          json: {
            pending: 0,
            running: 0,
            done: 4,
            failed: 0,
            run_state: "running",
            groups_revision: 1,
          },
        });
        return;
      case "get_settings":
        await route.fulfill({ json: settings });
        return;
      case "set_settings": {
        const payload = route.request().postDataJSON();
        settings = { ...settings, ...payload.settings };
        await route.fulfill({ json: settings });
        return;
      }
      case "cluster_stats":
        await route.fulfill({ json: { cluster_count: 0, reclaimable_bytes: 0 } });
        return;
      case "folder_stats":
      case "list_clusters":
      case "list_hwaccel_devices":
      case "operation_artifact_list":
        await route.fulfill({ json: [] });
        return;
      default:
        await route.fulfill({ json: [] });
    }
  });
}

test.describe("options single-section tabs, history, deep links, and mobile strip", () => {
  test("shows one section at a time, syncs URL hash across reload and back/forward, and preserves unsaved input", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await mockOptionsRpc(page);
    await page.goto("/options");

    const tablist = page.getByRole("tablist");
    await expect(tablist).toHaveAttribute("aria-orientation", "vertical");
    await expect(page.getByRole("tab")).toHaveCount(6);
    await expect(page.getByRole("tab", { name: "라이브러리" })).toHaveAttribute("aria-selected", "true");
    await expect(page.locator("#library")).toBeVisible();
    await expect(page.locator("#scan")).toBeHidden();
    await expect(page.locator("#performance")).toBeHidden();
    await expect(page.locator("#general")).toBeHidden();
    await expect(page.locator("#security")).toBeHidden();
    await expect(page.locator("#info")).toBeHidden();

    // Type an unsaved folder draft, switch to scan, trigger a save so save-status stays visible, then switch to security.
    const folderInput = page.locator("#new-folder-input");
    await folderInput.fill("/synthetic/unsaved-path");

    await page.getByRole("tab", { name: "검사" }).click();
    await expect(page).toHaveURL(/\/options#scan$/);
    await expect(page.locator("#scan")).toBeVisible();
    await expect(page.locator("#library")).toBeHidden();

    await page.getByTestId("learned-analysis-toggle").click();
    await expect(page.getByTestId("save-status")).toBeVisible();

    await page.getByRole("tab", { name: "보안" }).click();
    await expect(page).toHaveURL(/\/options#security$/);
    await expect(page.locator("#security")).toBeVisible();
    await expect(page.getByTestId("save-status")).toBeVisible();
    const pwInput = page.locator("#lock-new-password");
    await pwInput.fill("draft-pw-123");

    // Back -> #scan, Back -> /options (default library), Forward -> #scan, Forward -> #security.
    await page.goBack();
    await expect(page).toHaveURL(/\/options#scan$/);
    await expect(page.locator("#scan")).toBeVisible();

    await page.goBack();
    await expect(page).toHaveURL(/\/options$/);
    await expect(page.locator("#library")).toBeVisible();
    await expect(folderInput).toHaveValue("/synthetic/unsaved-path");

    await page.goForward();
    await page.goForward();
    await expect(page).toHaveURL(/\/options#security$/);
    await expect(pwInput).toHaveValue("draft-pw-123");

    // Reload preserves selected section from URL hash.
    await page.reload();
    await expect(page).toHaveURL(/\/options#security$/);
    await expect(page.getByRole("tab", { name: "보안" })).toHaveAttribute("aria-selected", "true");
    await expect(page.locator("#security")).toBeVisible();
    await expect(page.locator("#library")).toBeHidden();
  });

  test("keyboard arrow/Home/End navigation moves tab focus and Enter/Space activates", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await mockOptionsRpc(page);
    await page.goto("/options");

    const libraryTab = page.getByRole("tab", { name: "라이브러리" });
    const scanTab = page.getByRole("tab", { name: "검사" });
    const infoTab = page.getByRole("tab", { name: "정보" });

    await libraryTab.focus();
    await page.keyboard.press("ArrowDown");
    await expect(scanTab).toBeFocused();
    await expect(libraryTab).toHaveAttribute("aria-selected", "true");

    await page.keyboard.press("Enter");
    await expect(scanTab).toHaveAttribute("aria-selected", "true");
    await expect(page).toHaveURL(/\/options#scan$/);
    await expect(page.locator("#scan")).toBeVisible();

    await page.keyboard.press("End");
    await expect(infoTab).toBeFocused();
    await page.keyboard.press("Space");
    await expect(infoTab).toHaveAttribute("aria-selected", "true");
    await expect(page).toHaveURL(/\/options#info$/);
    await expect(page.locator("#info")).toBeVisible();
  });

  test("deep links (#folders, #exclusions, #diagnostics, #licenses, aliases) and Ctrl+K command palette work", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await mockOptionsRpc(page);

    for (const [hash, expectedSection, targetSelector] of [
      ["#folders", "라이브러리", "#library"],
      ["#exclusions", "라이브러리", "#exclusions"],
      ["#best-copy", "검사", "#best-copy"],
      ["#auth", "보안", "#auth"],
      ["#diagnostics", "정보", "#diagnostics"],
      ["#licenses", "정보", "#licenses"],
    ] as const) {
      await page.goto(`/options${hash}`);
      await expect(page.getByRole("tab", { name: expectedSection })).toHaveAttribute("aria-selected", "true");
      await expect(page.locator(targetSelector)).toBeVisible();
      await expect(page.locator(targetSelector)).toBeInViewport();
    }

    // /licenses redirect lands on info section with #licenses visible.
    await page.goto("/licenses");
    await expect(page).toHaveURL(/\/options#licenses$/);
    await expect(page.getByRole("tab", { name: "정보" })).toHaveAttribute("aria-selected", "true");
    await expect(page.locator("#licenses")).toBeVisible();

    // Ctrl+K command palette "설정 열기" from /options#licenses resets to default library section.
    await page.keyboard.press("Control+k");
    await expect(page.getByTestId("command-palette")).toBeVisible();
    await page.getByTestId("cmd-item-nav-options").click();
    await expect(page).toHaveURL(/\/options$/);
    await expect(page.getByRole("tab", { name: "라이브러리" })).toHaveAttribute("aria-selected", "true");
    await expect(page.locator("#library")).toBeVisible();
  });

  test("mobile 390x844 renders single-row horizontal scrollable tabs above bottom nav with zero a11y violations", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await mockOptionsRpc(page);
    await page.goto("/options");

    const tablist = page.getByRole("tablist");
    await expect(tablist).toHaveAttribute("aria-orientation", "horizontal");

    const metrics = await page.evaluate(() => {
      const strip = document.querySelector(".settings-nav") as HTMLElement;
      const tabs = Array.from(strip.querySelectorAll<HTMLElement>('[role="tab"]'));
      const bottomNav = document.querySelector("nav.sidebar__nav") as HTMLElement;
      const stripRect = strip.getBoundingClientRect();
      const bottomRect = bottomNav.getBoundingClientRect();
      const tops = tabs.map((t) => Math.round(t.getBoundingClientRect().top));
      return {
        docOverflow: document.documentElement.scrollWidth > window.innerWidth,
        uniqueRows: new Set(tops).size,
        stripBottom: stripRect.bottom,
        bottomNavTop: bottomRect.top,
        overflowX: getComputedStyle(strip).overflowX,
      };
    });

    expect(metrics.docOverflow).toBe(false);
    expect(metrics.uniqueRows).toBe(1);
    expect(metrics.overflowX).toBe("auto");
    expect(metrics.stripBottom).toBeLessThan(metrics.bottomNavTop);

    // Clicking the last tab scrolls it into view and switches section cleanly.
    await page.getByRole("tab", { name: "정보" }).click();
    await expect(page).toHaveURL(/\/options#info$/);
    await expect(page.locator("#info")).toBeVisible();

    const axe = await new AxeBuilder({ page: page as never })
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"])
      .analyze();
    expect(axe.violations.map((v) => `${v.id}: ${v.nodes.length}`)).toEqual([]);
  });
});
