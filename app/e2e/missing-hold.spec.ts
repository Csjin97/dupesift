import { test, expect, EXPECTED_PING } from "./fixtures";
import { mockRpc, type MockMissingHold } from "./rpc-mock";

const holds: MockMissingHold[] = [
  {
    dir_key: "c:/videos/series/season1",
    dir_path: "C:/Videos/Series/Season1",
    file_count: 12,
    revision: 1,
    first_seen_at: 1700000000,
    last_seen_at: 1700001000,
    last_online_at: 1699990000,
  },
  {
    dir_key: "c:/videos/movies/old_archive",
    dir_path: "C:/Videos/Movies/Old_Archive",
    file_count: 2,
    revision: 1,
    first_seen_at: 1700000500,
    last_seen_at: 1700001500,
    last_online_at: null,
  },
];

test.describe("Missing Hold Dialog and Notice", () => {
  test("displays notice, opens dialog, and verifies responsive layout at 1280x800", async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await mockRpc(page, 10, { missingHolds: holds });

    await page.goto("/dashboard");

    const notice = page.getByTestId("missing-hold-notice");
    await expect(notice).toBeVisible();
    await expect(notice).toContainText("확인이 필요한 빈 폴더 2개");

    // Open dialog
    await notice.click();

    const dialog = page.getByTestId("missing-holds-dialog");
    await expect(dialog).toBeVisible();

    const items = page.getByTestId("missing-hold-item");
    await expect(items).toHaveCount(2);
    await expect(page.getByText("C:/Videos/Series/Season1")).toBeVisible();
    await expect(items.nth(0).getByText("12개 파일")).toBeVisible();
    await expect(page.getByText("C:/Videos/Movies/Old_Archive")).toBeVisible();
    await expect(items.nth(1).getByText("2개 파일", { exact: true })).toBeVisible();

    // Screenshot at 1280x800
    // In the test output folder, which CI uploads on failure.
    await page.screenshot({ path: testInfo.outputPath("missing-hold-dialog-1280x800.png") });

    // Resolve first hold (Confirm Removed)
    const confirmButtons = page.getByTestId("missing-hold-confirm-removed");
    await confirmButtons.first().click();

    await expect(page.getByTestId("missing-hold-item")).toHaveCount(1);
    await expect(page.getByText("C:/Videos/Series/Season1")).not.toBeVisible();
    await expect(page.getByText("C:/Videos/Movies/Old_Archive")).toBeVisible();
  });

  test("verifies mobile layout at 390x844", async ({ page }, testInfo) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await mockRpc(page, 10, { missingHolds: holds });

    await page.goto("/dashboard");

    const notice = page.getByTestId("missing-hold-notice");
    await expect(notice).toBeVisible();
    await notice.click();

    const dialog = page.getByTestId("missing-holds-dialog");
    await expect(dialog).toBeVisible();

    // Verify buttons are rendered in mobile stacked layout
    const keepButtons = page.getByTestId("missing-hold-keep");
    await expect(keepButtons.first()).toBeVisible();

    // Screenshot at 390x844
    await page.screenshot({ path: testInfo.outputPath("missing-hold-dialog-390x844.png") });
  });

  test("reloads holds list when resolve fails with stale revision", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    let currentHolds = [...holds];

    await page.route("**/api/rpc/*", async (route) => {
      const command = route.request().url().split("/").pop();
      if (command === "ping_daemon") {
        await route.fulfill({ json: EXPECTED_PING });
        return;
      }
      if (command === "engine_status") {
        await route.fulfill({ json: { state: "running", matching: false, message: null, ffmpeg_available: true, db_accessible: true } });
        return;
      }
      if (command === "daemon_progress") {
        await route.fulfill({ json: { pending: 0, running: 0, done: 10, failed: 0, run_state: "idle", groups_revision: 1, missing_holds: currentHolds.length } });
        return;
      }
      if (command === "list_missing_holds") {
        await route.fulfill({ json: currentHolds });
        return;
      }
      if (command === "resolve_missing_hold") {
        // Return stale error and simulate updated server state
        currentHolds = [
          {
            dir_key: "c:/videos/series/season1",
            dir_path: "C:/Videos/Series/Season1",
            file_count: 15,
            revision: 2,
            first_seen_at: 1700000000,
            last_seen_at: 1700002000,
            last_online_at: 1699990000,
          },
        ];
        await route.fulfill({
          status: 400,
          json: {
            error: "missing hold changed; reload the list",
            code: "MISSING_HOLD_STALE",
            params: {},
          },
        });
        return;
      }
      if (command === "count_redownloads") {
        await route.fulfill({ json: 0 });
        return;
      }
      await route.fulfill({ json: [] });
    });

    await page.goto("/dashboard");
    await page.getByTestId("missing-hold-notice").click();

    await expect(page.getByTestId("missing-holds-dialog")).toBeVisible();
    await expect(page.getByText("12개 파일")).toBeVisible();

    // Click confirm removed, server returns MISSING_HOLD_STALE
    await page.getByTestId("missing-hold-confirm-removed").first().click();

    // Stale notice should appear
    await expect(page.getByTestId("missing-hold-stale-notice")).toBeVisible();
    await expect(page.getByTestId("missing-hold-stale-notice")).toHaveText("폴더 상태가 바뀌었습니다. 목록을 새로 불러왔습니다.");

    // Dialog list should now show the reloaded hold with 15 files
    await expect(page.getByText("15개 파일")).toBeVisible();
  });
});
