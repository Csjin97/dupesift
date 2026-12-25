import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";

// Visual regression baseline after the 2026-11 UI revamp (DESIGN.md). Synthetic data only.
// Update intentionally changed screens with: npx playwright test e2e/visual.spec.ts --update-snapshots=all
// Baselines exist only for Windows (font rendering differs per OS); Linux CI would have nothing to compare.
test.skip(process.platform !== "win32", "visual baselines are Windows-only");

function cluster(id: number) {
  return {
    cluster_id: id, learned_grades: [], representative_trust: "Exact", best_file_id: id,
    group_best: [{ group_id: id, by_mode: { archival: id, space_saving: id, max_quality: id, min_size: id, compatible: id, max_resolution: id }, reason_by_mode: { archival: "id", space_saving: "id", max_quality: "id", min_size: "id", compatible: "id", max_resolution: "id" } }],
    member_count: 2, member_trust_levels: ["Exact"], intro_outro: false, review_status: "Unreviewed",
    members: [id, id + 1].map((fileId) => ({
      trust: "Exact", group_id: id, extra_similar_count: 0,
      file: {
        file_id: fileId, path: `/synthetic/library/c${id}-${fileId}.mp4`,
        size_bytes: 1_250_000_000 + fileId, width: 1920, height: 1080, duration_ms: 5_400_000,
        bitrate_bps: 8_000_000, codec: "h264", container: "mp4",
        is_best: fileId === id, thumbnail: null, thumbnail_revision: "synthetic-v1",
      },
    })),
  };
}

const ROUTES = ["/", "/dashboard", "/options", "/redownloads"];
const VIEWPORTS = [
  { name: "desktop", width: 1280, height: 800 },
  { name: "phone", width: 390, height: 844 },
];

for (const viewport of VIEWPORTS) {
  for (const route of ROUTES) {
    const name = `${viewport.name}${route === "/" ? "-review" : route.replace("/", "-")}.png`;
    test(`visual ${viewport.name} ${route}`, async ({ page }) => {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });
      await page.route("**/api/rpc/*", async (r) => {
        const command = r.request().url().split("/").pop();
        let body: unknown = null;
        switch (command) {
          case "ping_daemon": body = EXPECTED_PING; break;
          case "engine_status": body = { state: "running", matching: false, message: null, ffmpeg_available: true, db_accessible: true }; break;
          case "get_settings": body = wireSettings(); break;
          case "daemon_progress": body = { pending: 0, running: 0, done: 4, failed: 0, run_state: "running", groups_revision: 1 }; break;
          case "cluster_stats": body = { cluster_count: 2, reclaimable_bytes: 2_500_000_000 }; break;
          case "cluster_tab_counts": body = { all: 2, exact: 2, very_likely: 0, possible: 0, unreviewed: 2, hold: 0, done: 0 }; break;
          case "list_clusters": body = [cluster(10), cluster(20)]; break;
          // Without these the options screen showed its load-error banner in the baseline.
          case "folder_stats": body = []; break;
          case "list_hwaccel_devices": body = []; break;
          case "operation_artifact_list": body = []; break;
          case "list_redownloads":
            body = [1, 2].map((id) => ({
              file_id: 9000 + id, path: `/synthetic/library/again-${id}.mp4`, size_bytes: 1_000_000_000 * id,
              deleted_at: 1700000000, deleted_path: `/synthetic/old/again-${id}.mp4`,
            }));
            break;
          case "count_redownloads": body = 2; break;
        }
        await r.fulfill({ json: body });
      });
      await page.goto(route);
      await page.waitForLoadState("networkidle");
      await expect(page.locator("h1.page-title")).toBeVisible();
      if (route === "/dashboard") {
        await expect(page.getByTestId("dashboard-status")).toHaveAttribute("role", "status");
        await expect(page.getByText(/대기 작업은 다음 시작까지/)).toBeVisible();
      }
      await expect(page).toHaveScreenshot(name, {
        fullPage: true,
        animations: "disabled",
        // Time-dependent text (freshness, clocks) varies run to run.
        mask: [page.locator("time, [data-testid='data-freshness'], [data-testid='redownload-deleted-at']")],
        maxDiffPixelRatio: 0.01,
      });
    });
  }
}
