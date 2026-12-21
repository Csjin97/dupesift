import { test, expect, EXPECTED_PING } from "./fixtures";
import AxeBuilder from "@axe-core/playwright";

test("options log level persists via set_settings across reload, shows operator hints, and reverts on save error", async ({ page }) => {
  await page.context().addInitScript(() => {
    Object.assign(window, { __DUPESIFT_WEB__: true });
    // Seed a stale legacy sessionStorage entry to prove the UI ignores it.
    sessionStorage.setItem("dupesift.logLevel", "error");
  });

  let currentSettings = {
    scan_folders: ["/synthetic/library"],
    exclude_rules: [],
    auto_index: true,
    run_on_boot: false,
    cpu_throttle: "balanced",
    best_copy_mode: "archival",
    idle_worker_count: null,
    cpu_cores: 4,
    indexing_enabled: true,
    hwaccel_decode: false,
    gpu_inference: false,
    hwaccel_device: null,
    decode_file_budget_minutes: 5,
    folder_match_mode: "all",
    learned_analysis_enabled: false,
    log_level: null as string | null,
    log_filter: {
      default_level: "warn",
      env_default_level: "warn" as string | null,
      has_operator_directives: true,
    },
  };
  let failNextSetSettings = false;
  const legacySetLogLevelCalls: unknown[] = [];

  await page.context().route("**/api/rpc/*", async (route) => {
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
            done: 0,
            failed: 0,
            run_state: "idle",
            groups_revision: 1,
          },
        });
        return;
      case "get_settings":
        await route.fulfill({ json: currentSettings });
        return;
      case "set_settings": {
        if (failNextSetSettings) {
          failNextSetSettings = false;
          await route.fulfill({
            status: 500,
            json: { error: "simulated reload failure" },
          });
          return;
        }
        const payload = route.request().postDataJSON();
        const savedLevel = payload.settings.log_level ?? null;
        currentSettings = {
          ...currentSettings,
          ...payload.settings,
          log_level: savedLevel,
          log_filter: {
            ...currentSettings.log_filter,
            default_level: savedLevel ?? currentSettings.log_filter.env_default_level ?? "info",
          },
        };
        await route.fulfill({ json: currentSettings });
        return;
      }
      case "set_log_level":
        legacySetLogLevelCalls.push(route.request().postDataJSON());
        await route.fulfill({ json: "ok" });
        return;
      case "list_hwaccel_devices":
      case "operation_artifact_list":
        await route.fulfill({ json: [] });
        return;
      default:
        await route.fulfill({ json: [] });
    }
  });

  await page.goto("/options#diagnostics");
  const select = page.getByTestId("log-level");
  const filterStatus = page.getByTestId("log-filter-status");
  const checkResponsive = async () => {
    for (const viewport of [{ name: "desktop", width: 1280, height: 800 }, { name: "phone", width: 390, height: 844 }]) {
      await page.setViewportSize(viewport);
      await select.scrollIntoViewIfNeeded();
      const results = await new AxeBuilder({ page: page as never }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"]).analyze();
      expect(results.violations.map((v) => `${v.id}: ${v.nodes.length}`)).toEqual([]);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    }
    await page.setViewportSize({ width: 1280, height: 800 });
  };

  // Initial load reflects server env default ("warn"), ignoring stale sessionStorage ("error").
  await expect(select).toHaveValue("warn");
  await expect(filterStatus).toContainText("warn");
  await expect(filterStatus).toContainText("RUST_LOG");
  await checkResponsive();

  // Selecting debug persists via set_settings (not legacy set_log_level) and survives reload.
  await select.selectOption("debug");
  await expect(page.getByTestId("diag-status")).toContainText("debug");
  await expect(filterStatus).toContainText("debug");
  expect(legacySetLogLevelCalls).toHaveLength(0);

  await page.reload();
  await expect(select).toHaveValue("debug");
  await expect(filterStatus).toContainText("debug");
  await checkResponsive();
  const freshSession = await page.context().newPage();
  await freshSession.route("**/api/bootstrap/state", route => route.fulfill({ json: {
    phase: "running", plan_id: null, operation_id: null, allowed_choices: [], retry_available: false,
  } }));
  await freshSession.goto("/options#diagnostics");
  await expect(freshSession.getByTestId("log-level")).toHaveValue("debug");
  await freshSession.close();

  // Saved vs applied mismatch (e.g., startup reload warning) surfaces a warning notice.
  currentSettings = {
    ...currentSettings,
    log_level: "debug",
    log_filter: {
      default_level: "info",
      env_default_level: null,
      has_operator_directives: false,
    },
  };
  await page.reload();
  await expect(page.getByTestId("log-level-mismatch")).toBeVisible();
  await expect(page.getByTestId("log-level-mismatch")).toContainText("debug");
  await expect(page.getByTestId("log-level-mismatch")).toContainText("info");

  // Restore consistent state before failure check.
  currentSettings = {
    ...currentSettings,
    log_level: "debug",
    log_filter: {
      default_level: "debug",
      env_default_level: "warn",
      has_operator_directives: true,
    },
  };
  await page.reload();

  // Save/reload failure shows an error and reverts select to the persisted value.
  failNextSetSettings = true;
  await select.selectOption("trace");
  await expect(page.getByTestId("diag-status")).toContainText("simulated reload failure");
  await expect(select).toHaveValue("debug");
  await checkResponsive();
});
