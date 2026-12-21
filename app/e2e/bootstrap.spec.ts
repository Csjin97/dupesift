import { test, expect, type Page } from "@playwright/test";
import { getCpuSnapshot, getHeavyProcessCounts, sampleCpuUsage } from "./metrics";

test("시작 인증·결정·복구 재시도·종료를 일반 RPC 없이 제공한다", async ({ context }) => {
  const t0 = performance.now();
  const cpu0 = getCpuSnapshot();
  let page: Page;
  try {
    page = await context.newPage();
  } finally {
    const newPageMs = Math.round(performance.now() - t0);
    const cpu1 = getCpuSnapshot();
    const cpuPercent = await sampleCpuUsage(cpu0, cpu1);
    const procs = getHeavyProcessCounts();
    console.log(
      `[e2e-metrics] first_test_newPage_ms=${newPageMs} cpu_percent=${cpuPercent}% heavy_processes=${JSON.stringify(procs)}`,
    );
  }
  let phase = "awaiting_update_decision";
  let allowed = false;
  let stopped = false;
  let retryBody: unknown;
  let loggedIn = false;
  const rpc: string[] = [];
  await page.route("**/api/login", async route => {
    loggedIn = route.request().postDataJSON()?.token === "synthetic-token";
    await route.fulfill(loggedIn ? { json: { status: "ok" } } : { status: 401 });
  });
  await page.route("**/api/rpc/*", async route => {
    rpc.push(route.request().url());
    await route.fulfill({ status: 503 });
  });
  await page.route("**/api/bootstrap/*", async route => {
    const request = route.request();
    if (!loggedIn) {
      await route.fulfill({ status: 401 }); return;
    }
    if (request.url().endsWith("/decide")) {
      expect(request.postDataJSON()).toEqual({ plan_id: "synthetic-plan", choice: "migrate" });
      phase = "update_decision_recovery_required";
      allowed = true;
    } else if (request.url().endsWith("/retry")) {
      retryBody = request.postDataJSON(); phase = "applying_update";
    } else if (request.url().endsWith("/shutdown")) stopped = true;
    await route.fulfill({ json: {
      phase, plan_id: "synthetic-plan", operation_id: "synthetic-op", retry_available: allowed,
      allowed_choices: phase === "awaiting_update_decision" ? ["migrate", "rebuild"] : [],
    } });
  });
  await page.goto("/");
  await page.getByLabel("API 토큰").fill("synthetic-token");
  await expect(page.getByRole("button", { name: "연결", exact: true })).toHaveClass(/btn--emphasis/);
  await page.getByRole("button", { name: "연결", exact: true }).click();
  await expect(page.getByRole("button", { name: "기존 분석 유지" })).toHaveAttribute("aria-busy", "false");
  await page.getByRole("button", { name: "기존 분석 유지" }).click();
  await page.getByRole("button", { name: "기존 작업 재시도" }).click();
  await expect(page.getByRole("heading", { name: "라이브러리 업데이트 중" })).toBeVisible();
  expect(retryBody).toEqual({ plan_id: "synthetic-plan", operation_id: "synthetic-op" });
  expect(rpc).toHaveLength(0);
  await page.getByRole("button", { name: "서버 종료" }).click();
  await expect(page.getByRole("heading", { name: "서버 종료를 요청했습니다" })).toBeVisible();
  expect(stopped).toBe(true);
});
