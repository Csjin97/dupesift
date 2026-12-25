import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";
// 앱이 기대하는 프로토콜 버전을 그대로 쓴다. 숫자를 박아 두면 버전을 올릴 때 버전 차단 화면이 떠 테스트가 엉뚱하게 실패한다.

test("조회·재스캔·재시도·종료의 접수와 실패를 구분한다", async ({ page }, testInfo) => {
  page.on("pageerror", (error) => console.error("browser error:", error.message));
  await page.addInitScript(() => { Object.assign(window, { __DUPESIFT_WEB__: true }); });
  let listFails = true;
  let progressFails = false;
  let failureListFails = true;
  let statsFailures = 1;
  let statsRequests = 0;
  let shutdownFails = true;
  let rescanRelease: (() => void) | undefined;
  const rescans: string[] = [];
  const retries: string[] = [];
  const failures = Array.from({ length: 101 }, (_, i) => ({
    task_id: i + 1, path: `/synthetic/library/file-${i + 1}.mp4`,
    reason: "합성 디코드 오류", attempts: 1,
  }));
  await page.route("**/api/rpc/*", async (route) => {
    const command = route.request().url().split("/").pop();
    let body: unknown = [];
    switch (command) {
      case "ping_daemon": body = EXPECTED_PING; break;
      case "engine_status": body = { state: "running", matching: false, message: null, ffmpeg_available: true, db_accessible: true }; break;
      case "daemon_progress":
        if (progressFails) { await route.fulfill({ status: 503, json: { error: "합성 조회 오류" } }); return; }
        body = { pending: 0, running: 0, done: 1, failed: 101, run_state: "paused", groups_revision: 1 }; break;
      // The current wire shape (rpc-mock), not removed fields or PascalCase enum names.
      case "get_settings": body = { ...wireSettings(), scan_folders: ["/synthetic/library", "/synthetic/other"], cpu_cores: 2 }; break;
      case "cluster_stats":
        statsRequests += 1;
        if (listFails || statsFailures-- > 0) { await route.fulfill({ status: 503, json: { error: "합성 통계 오류" } }); return; }
        body = { cluster_count: 0, reclaimable_bytes: 1024 }; break;
      case "list_clusters": body = []; break;
      case "count_redownloads": body = 0; break;
      case "failed_tasks":
        if (failureListFails) { await route.fulfill({ status: 503, json: { error: "합성 실패 목록 오류" } }); return; }
        body = failures.slice(0, route.request().postDataJSON().limit); break;
      case "rescan_directory":
        rescans.push(route.request().postDataJSON().path);
        await new Promise<void>((resolve) => { rescanRelease = resolve; });
        body = "accepted"; break;
      case "force_rescan_directory": retries.push(route.request().postDataJSON().path); body = "accepted"; break;
      case "force_rescan_paths": {
        const paths: string[] = Array.isArray(route.request().postDataJSON()?.paths)
          ? route.request().postDataJSON().paths
          : [];
        retries.push(...paths);
        body = paths.map(() => ({ accepted: true, detail: "accepted", code: null, params: {} }));
        break;
      }
      case "shutdown_server":
        if (shutdownFails) { await route.fulfill({ status: 503, json: { error: "합성 종료 실패" } }); return; }
        body = { status: "shutting_down" }; break;
    }
    await route.fulfill({ json: body });
  });

  await page.goto("/");
  await expect(page.getByText("중복 목록을 갱신하지 못했습니다.", { exact: false })).toBeVisible({ timeout: 15_000 });
  await expect(page.getByText("검토할 중복 영상이 없습니다.")).not.toBeVisible();
  listFails = false;
  statsFailures = 0;
  await page.getByRole("button", { name: "목록 다시 불러오기" }).click();
  await expect(page.getByText("검토할 중복 영상이 없습니다.")).toBeVisible();

  await page.goto("/options");
  await page.getByRole("button", { name: "재스캔", exact: true }).first().click();
  await expect(page.getByRole("button", { name: "전체 재스캔", exact: true })).toBeDisabled();
  await expect.poll(() => rescans.length).toBe(1);
  rescanRelease?.();
  await expect(page.getByText("1개 폴더의 재스캔 요청이 접수되었습니다.", { exact: false })).toBeVisible();
  expect(rescans).toEqual(["/synthetic/library"]);

  statsFailures = 1;
  const beforeStats = statsRequests;
  await page.goto("/dashboard");
  await expect(page.getByTestId("dashboard-status")).toHaveText("일시정지");
  await expect.poll(() => statsRequests, { timeout: 15_000 }).toBeGreaterThan(beforeStats + 1);
  await expect(page.getByText("최근 정상 조회", { exact: false })).toBeVisible();
  await page.getByRole("button", { name: /실패 \d+건/ }).click();
  await expect(page.getByText("실패 목록을 불러오지 못했습니다. 다시 시도하세요.")).toBeVisible();
  await expect(page.getByText("실패 목록을 불러오는 중…")).not.toBeVisible();
  failureListFails = false;
  await page.getByRole("button", { name: "목록 다시 조회" }).click();
  await expect(page.getByText("1페이지 · 100건 표시")).toBeVisible();
  await page.getByRole("button", { name: "다음 100건" }).click();
  await expect(page.getByText("2페이지 · 1건 표시")).toBeVisible();
  await page.getByRole("checkbox", { name: "file-101.mp4 재시도 선택" }).check();
  await page.getByRole("button", { name: "선택한 1개 재시도" }).click();
  await expect(page.getByText("1개 파일의 재분석 요청이 접수되었습니다.", { exact: false })).toBeVisible();
  expect(retries).toEqual(["/synthetic/library/file-101.mp4"]);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.locator(".failures").scrollIntoViewIfNeeded();
  await expect(page.getByRole("button", { name: "재시도", exact: true })).toBeVisible();
  expect(await page.locator(".failures").evaluate((node) => node.getBoundingClientRect().right)).toBeLessThanOrEqual(390);
  await page.screenshot({ path: testInfo.outputPath("mobile.png"), fullPage: true });
  await page.setViewportSize({ width: 1280, height: 900 });
  progressFails = true;
  await page.getByRole("button", { name: "새로 고침", exact: true }).click();
  await expect(page.getByText("갱신 실패 — 이전 데이터를 표시 중입니다.", { exact: false })).toBeVisible();
  // Shutdown moved from the sidebar to Options; it opens the native confirmation modal.
  await page.goto("/options#general");
  const shutdownTrigger = page.getByRole("button", { name: "dupesift 서버 종료…", exact: true });
  await shutdownTrigger.click();
  const shutdownDialog = page.locator("dialog.shutdown-modal");
  await expect(shutdownDialog).toBeVisible();
  await expect(shutdownDialog.getByRole("button", { name: "취소", exact: true })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(shutdownDialog).not.toBeVisible();
  await expect(shutdownTrigger).toBeFocused();
  await shutdownTrigger.click();
  await shutdownDialog.getByRole("button", { name: "서버 종료", exact: true }).click();
  await expect(page.getByText("서버 종료 요청이 접수되었습니다", { exact: true })).not.toBeVisible();
  await expect(shutdownDialog.getByRole("button", { name: "서버 종료", exact: true })).toBeEnabled();
  shutdownFails = false;
  await shutdownDialog.getByRole("button", { name: "서버 종료", exact: true }).click();
  await expect(page.getByRole("heading", { name: "서버 종료 요청이 접수되었습니다" })).toBeVisible();
});
