import { test, expect } from "./fixtures";
import AxeBuilder from "@axe-core/playwright";

// Startup screen when the configured file belongs to another application: pick a new location,
// check it, save it, and see the restart notice. Desktop and phone widths.
for (const viewport of [
  { name: "desktop-1280", width: 1280, height: 800 },
  { name: "phone-390", width: 390, height: 844 },
]) {
  test(`foreign database picker at ${viewport.name}`, async ({ page }) => {
    await page.setViewportSize({ width: viewport.width, height: viewport.height });
    // Registered after the fixture's running state, so this route wins.
    await page.route("**/api/bootstrap/state", (route) =>
      route.fulfill({
        json: {
          phase: "update_decision_recovery_required",
          plan_id: null,
          operation_id: null,
          allowed_choices: [],
          retry_available: false,
          message: "foreign",
          code: "storage.foreign_database",
          db_location: { path: "/synthetic/data/a-very-long-folder-name-for-wrapping/dupesift.db", source: "default" },
        },
      }),
    );
    const posted: string[] = [];
    await page.route("**/api/bootstrap/db-location/*", async (route) => {
      const action = route.request().url().split("/").pop()!;
      posted.push(action);
      await route.fulfill({
        json: {
          path: "/synthetic/library/dupesift.db",
          code: "db_location.new",
          params: {},
          selectable: true,
          ...(action === "select" ? { restart_required: true } : {}),
        },
      });
    });

    await page.goto("/");
    const input = page.locator("#db-location-path");
    await expect(input).toBeVisible();
    const use = page.locator(".db-location__actions .btn--emphasis");
    await expect(use).toBeDisabled();
    await input.fill("/synthetic/library");
    await page.locator(".db-location__actions .btn--outline").click();
    await expect(page.locator(".db-location__result")).toContainText("/synthetic/library/dupesift.db");
    await expect(use).toBeEnabled();

    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow, "no horizontal scroll").toBeLessThanOrEqual(0);
    const axe = await new AxeBuilder({ page: page as never }).include(".startup").analyze();
    expect(axe.violations.map((v) => v.id)).toEqual([]);

    await use.click();
    await expect(page.locator(".db-location [role=status]")).toContainText("/synthetic/library/dupesift.db");
    await expect(input).toHaveCount(0);
    expect(posted).toEqual(["inspect", "select"]);
  });
}
