import { test, expect, EXPECTED_PING } from "./fixtures";

test("learned analysis toggle, pause/resume, cleanup gating, and dashboard learned sub-phase", async ({ page }) => {
  await page.addInitScript(() => {
    Object.assign(window, { __DUPESIFT_WEB__: true });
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
    log_level: null,
    log_filter: {
      default_level: "info",
      env_default_level: null,
      has_operator_directives: false,
    },
  };
  let precisePaused = false;
  let precisePhase: "idle" | "extracting" | "verifying" | "unavailable" = "extracting";
  let preciseUnavailableReason: string | null = null;
  const savedStates: boolean[] = [];
  const pauseCalls: boolean[] = [];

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
            pending: precisePhase === "extracting" ? 4 : 0,
            running: precisePhase === "extracting" ? 1 : 0,
            done: 10,
            failed: 0,
            run_state: "running",
            groups_revision: 1,
            precise_pending: precisePhase === "extracting" ? 4 : 0,
            precise_done: 6,
            precise_failed: 0,
            precise_phase: precisePaused ? "idle" : precisePhase,
            precise_unavailable_reason: preciseUnavailableReason,
            precise_last_pass_finished_at: 0,
            precise_paused: precisePaused,
          },
        });
        return;
      case "get_settings":
        await route.fulfill({ json: currentSettings });
        return;
      case "set_settings": {
        const payload = route.request().postDataJSON();
        currentSettings = { ...currentSettings, ...payload.settings };
        savedStates.push(Boolean(currentSettings.learned_analysis_enabled));
        await route.fulfill({ json: currentSettings });
        return;
      }
      case "set_precise_paused": {
        const payload = route.request().postDataJSON();
        precisePaused = Boolean(payload.paused);
        pauseCalls.push(precisePaused);
        await route.fulfill({ json: precisePaused });
        return;
      }
      case "list_hwaccel_devices":
      case "operation_artifact_list":
        await route.fulfill({ json: [] });
        return;
      case "clear_learned_embeddings":
        await route.fulfill({ json: 6 });
        return;
      case "count_redownloads":
        await route.fulfill({ json: 0 });
        return;
      default:
        await route.fulfill({ json: [] });
    }
  });

  await page.goto("/options");
  await expect(page.locator('.settings-nav [role="tab"]')).toHaveCount(6);

  await page.getByRole("tab", { name: "성능" }).click();
  await page.locator("#performance summary").click();
  for (const viewport of [{ width: 1280, height: 800 }, { width: 390, height: 844 }]) {
    await page.setViewportSize(viewport);
    for (const id of ["hwaccel", "gpu-inference"]) {
      const label = page.getByTestId(id).locator("..");
      await expect(label).toBeVisible();
      const bounds = await label.boundingBox();
      expect(bounds!.x).toBeGreaterThanOrEqual(0);
      expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(viewport.width);
    }
  }
  await page.getByTestId("gpu-inference").check();
  await expect.poll(() => [currentSettings.hwaccel_decode, currentSettings.gpu_inference]).toEqual([false, true]);
  await expect(page.getByTestId("hwaccel-device")).toBeDisabled();
  await page.getByTestId("hwaccel").check();
  await expect.poll(() => currentSettings.hwaccel_decode).toBe(true);
  await page.getByTestId("gpu-inference").uncheck();
  await expect.poll(() => [currentSettings.hwaccel_decode, currentSettings.gpu_inference]).toEqual([true, false]);
  await expect(page.getByTestId("hwaccel-device")).toBeEnabled();

  await page.getByRole("tab", { name: "검사" }).click();
  const backfillNotice = page.getByText(/기존 라이브러리에서 켜면 모든 파일을 다시 분석합니다/);
  for (const viewport of [{ width: 1280, height: 800 }, { width: 390, height: 844 }]) {
    await page.setViewportSize(viewport);
    await backfillNotice.scrollIntoViewIfNeeded();
    await expect(backfillNotice).toBeVisible();
    await backfillNotice.evaluate(node => node.scrollIntoView({ block: "center", behavior: "instant" }));
    await expect(backfillNotice).toBeInViewport();
    await page.screenshot({ animations: "disabled", path: test.info().outputPath(`learned-toggle-${viewport.width}.png`) });
  }

  // Enable learned analysis toggle.
  await page.getByTestId("learned-analysis-toggle").click();
  await expect.poll(() => savedStates.at(-1)).toBe(true);

  // Learned progress card appears with pause button; clicking it calls set_precise_paused.
  await expect(page.getByTestId("precise-progress")).toBeVisible();
  await page.getByTestId("precise-pause-resume").click();
  await expect.poll(() => pauseCalls.at(-1)).toBe(true);

  // Learned cleanup is blocked while learned analysis is active.
  await page.getByRole("tab", { name: "정보" }).click();
  await expect(page.getByTestId("learned-cleanup-btn")).toBeDisabled();
  await expect(page.getByTestId("learned-cleanup-blocked")).toBeVisible();

  // Dashboard shows one unified pipeline with the learned sub-phase strip.
  precisePaused = false;
  precisePhase = "verifying";
  await page.goto("/dashboard");
  await expect(page.getByTestId("dashboard-learned-subphase")).toBeVisible();
  await expect(page.getByTestId("dashboard-learned-phase-verifying")).toBeVisible();
  await expect(page.getByTestId("dashboard-learned-count")).toContainText("6 / 6");

  // Unavailable phase surfaces redacted warning reason inside the unified progress card.
  precisePhase = "unavailable";
  preciseUnavailableReason = "model file missing";
  await page.getByRole("button", { name: /새로 고침|Refresh/ }).click();
  await expect(page.getByTestId("dashboard-learned-phase-unavailable")).toBeVisible();
  await expect(page.getByTestId("dashboard-learned-unavailable-reason")).toContainText("model file missing");

  // Turning off learned analysis re-enables learned cleanup.
  await page.goto("/options#scan");
  await page.getByTestId("learned-analysis-toggle").click();
  await expect.poll(() => savedStates.at(-1)).toBe(false);
  await page.getByRole("tab", { name: "정보" }).click();
  await expect(page.getByTestId("learned-cleanup-btn")).toBeEnabled();
});
