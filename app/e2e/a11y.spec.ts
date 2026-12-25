import AxeBuilder from "@axe-core/playwright";
import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";

// WCAG 2 A/AA automated checks per route at desktop and phone widths (plan.md 5, approved 2026-11-12).
// Automated rules catch only part of WCAG; keyboard and screen-reader flows still need manual review.

function cluster(id: number) {
  return {
    cluster_id: id, learned_grades: [], representative_trust: "Exact", best_file_id: id,
    group_best: [{ group_id: id, by_mode: { archival: id, space_saving: id, max_quality: id, min_size: id, compatible: id, max_resolution: id }, reason_by_mode: { archival: "id", space_saving: "id", max_quality: "id", min_size: "id", compatible: "id", max_resolution: "id" } }],
    member_count: 2, member_trust_levels: ["Exact"], intro_outro: false, review_status: "Unreviewed",
    members: [id, id + 1].map((fileId) => ({
      trust: "Exact", group_id: id, extra_similar_count: 0,
      file: {
        file_id: fileId, path: `/synthetic/c${id}-${fileId}.mp4`,
        size_bytes: 100, width: 1920, height: 1080, duration_ms: 1000,
        bitrate_bps: 1000, codec: "h264", container: "mp4",
        is_best: fileId === id, thumbnail: null, thumbnail_revision: "synthetic-v1",
      },
    })),
  };
}

const ROUTES = ["/", "/dashboard", "/options", "/licenses", "/redownloads"];
const VIEWPORTS = [
  { name: "desktop", width: 1280, height: 800 },
  { name: "phone", width: 390, height: 844 },
];

const AXE_TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"];

async function expectNoA11yViolations(page: import("@playwright/test").Page): Promise<void> {
  const results = await new AxeBuilder({ page: page as never }).withTags(AXE_TAGS).analyze();
  const summary = results.violations.map(
    (v) => `${v.id} (${v.impact}): ${v.nodes.length} node(s) — ${v.nodes[0]?.target.join(" ")}`,
  );
  expect(summary, summary.join("\n")).toEqual([]);
}

async function installA11yRoutes(page: import("@playwright/test").Page): Promise<void> {
  await page.route("**/api/rpc/*", async (r) => {
    const command = r.request().url().split("/").pop();
    let body: unknown = null;
    switch (command) {
      case "ping_daemon": body = EXPECTED_PING; break;
      case "engine_status": body = { state: "running", matching: false, message: null, ffmpeg_available: true, db_accessible: true }; break;
      case "get_settings": body = wireSettings(); break;
      case "daemon_progress":
        body = {
          pending: 0, running: 0, done: 4, failed: 1,
          run_state: "running", groups_revision: 1, missing_holds: 1,
        };
        break;
      case "cluster_stats": body = { cluster_count: 2, reclaimable_bytes: 200 }; break;
      case "cluster_tab_counts": body = { all: 2, exact: 2, very_likely: 0, possible: 0, unreviewed: 2, hold: 0, done: 0 }; break;
      case "list_clusters": body = [cluster(10), cluster(20)]; break;
      case "partial_overlaps": body = []; break;
      case "cross_group_conflicts": body = []; break;
      case "failed_tasks":
        body = [{ task_id: 1, path: "/synthetic/broken.mp4", reason: "decode failed", attempts: 1 }];
        break;
      case "list_missing_holds":
        body = [{
          dir_key: "/synthetic/missing",
          dir_path: "/synthetic/missing",
          file_count: 2,
          revision: 1,
          first_seen_at: 1700000000,
          last_seen_at: 1700000100,
          last_online_at: 1699999000,
        }];
        break;
      case "list_directories":
        body = {
          current_path: "/synthetic",
          parent_path: "/",
          base_path: "/synthetic",
          entries: [{ name: "movies", path: "/synthetic/movies", has_subdirs: false }],
          exists: true,
          readable: true,
          error: null,
        };
        break;
      case "list_redownloads":
        // Data rows, so the table, checkboxes and confirmation dialog are checked, not only the empty state.
        body = [1, 2].map((id) => ({
          file_id: 9000 + id, path: `/synthetic/library/again-${id}.mp4`, size_bytes: 1_000_000 * id,
          deleted_at: 1700000000, deleted_path: `/synthetic/old/again-${id}.mp4`,
        }));
        break;
      case "count_redownloads": body = 2; break;
      case "folder_stats": body = []; break;
      case "list_hwaccel_devices": body = []; break;
      case "operation_artifact_list": body = []; break;
    }
    await r.fulfill({ json: body });
  });
}

for (const viewport of VIEWPORTS) {
  for (const route of ROUTES) {
    test(`a11y ${viewport.name} ${route}`, async ({ page }) => {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });
      await installA11yRoutes(page);
      await page.goto(route);
      await page.waitForLoadState("networkidle");
      await expectNoA11yViolations(page);
    });
  }

  test(`a11y ${viewport.name} interactive overlays (CompareView, DeleteDialog, BulkDeleteDialog)`, async ({ page }) => {
    await page.setViewportSize({ width: viewport.width, height: viewport.height });
    await installA11yRoutes(page);
    await page.goto("/");
    await page.waitForLoadState("networkidle");

    // Open CompareView
    await page.locator('button.card[data-cluster-id="10"]').click();
    await expect(page.getByTestId("compare-delete-trigger")).toBeVisible();
    await expectNoA11yViolations(page);

    if (process.env.DUPESIFT_REVIEW_SCREENSHOTS) await page.screenshot({ path: `../test-results/ui-ux/${viewport.name}-compare.png` });
    // Open DeleteDialog
    await page.getByTestId("compare-delete-trigger").click();
    await expect(page.getByRole("dialog")).toBeVisible();
    await expect(page.getByRole("dialog").locator(".dlg__reason")).toBeVisible();
    if (process.env.DUPESIFT_REVIEW_SCREENSHOTS) await page.screenshot({ path: `../test-results/ui-ux/${viewport.name}-delete.png` });
    await expectNoA11yViolations(page);
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);

    // Close CompareView so the list is visible on both desktop and phone before opening BulkDeleteDialog
    const closeBtn = page.locator(".compare__close");
    if (await closeBtn.isVisible()) {
      await closeBtn.click();
    }
    await page.getByTestId("select-all-checkbox").click();
    await page.getByTestId("bulk-delete-trash").click();
    await expect(page.getByRole("dialog")).toBeVisible();
    await expectNoA11yViolations(page);
  });

  test(`a11y ${viewport.name} dashboard overlays (FailureAccordion, MissingHoldsDialog)`, async ({ page }) => {
    await page.setViewportSize({ width: viewport.width, height: viewport.height });
    await installA11yRoutes(page);
    await page.goto("/dashboard");
    await page.waitForLoadState("networkidle");

    // Expand FailureAccordion
    await page.locator(".failures__toggle").click();
    await expect(page.locator(".failures__list")).toBeVisible();
    await expectNoA11yViolations(page);

    // Open MissingHoldsDialog
    await page.getByTestId("missing-hold-notice").click();
    await expect(page.getByTestId("missing-holds-dialog")).toBeVisible();
    await expectNoA11yViolations(page);
  });

  test(`a11y ${viewport.name} re-download rows and delete confirmation`, async ({ page }) => {
    await page.setViewportSize({ width: viewport.width, height: viewport.height });
    await installA11yRoutes(page);
    await page.goto("/redownloads");
    await expect(page.getByRole("checkbox", { name: "again-1.mp4 선택" })).toBeVisible();
    await expectNoA11yViolations(page);

    await page.getByTestId("redownload-select-all").check();
    await page.getByTestId("redownload-delete-selected").click();
    await expect(page.getByRole("dialog")).toBeVisible();
    await expectNoA11yViolations(page);
  });
}
