import { defineConfig, devices } from "@playwright/test";

export default defineConfig({
  testDir: "./e2e",
  forbidOnly: !!process.env.CI,
  // 재시도는 불안정한 테스트를 숨긴다. 실패는 한 번에 드러낸다.
  retries: 0,
  workers: 1,
  // 브라우저·개발 서버 예열. webServer가 뜬 뒤 테스트 전에 한 번 실행된다.
  globalSetup: "./playwright-warmup.ts",
  reporter: "list",
  use: {
    baseURL: "http://localhost:5173",
    // The UI picks its language from the browser (i18n, 2026-10-30); the specs assert Korean labels.
    locale: "ko-KR",
    // Recording a trace for every test costs memory in the runner even when it passes. CI keeps traces for
    // failures (they cannot be rerun by hand); locally rerun a failing spec with `--trace on`.
    trace: process.env.CI ? "retain-on-failure" : "off",
  },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"] } },
  ],
  webServer: {
    // The shipped build, not the dev server: specs mock RPC over the network (e2e/rpc-mock.ts, page.route),
    // so nothing needs dev mode, and the dev server's module graph and HMR are not paid for.
    // PLAYWRIGHT_SKIP_BUILD=1 reuses an existing local build (.svelte-kit/output and dist); CI builds here.
    command: process.env.PLAYWRIGHT_SKIP_BUILD
      ? "npm run preview -- --port 5173 --strictPort"
      : "npm run build && npm run preview -- --port 5173 --strictPort",
    url: "http://localhost:5173",
    reuseExistingServer: !process.env.CI,
    timeout: 120_000,
  },
});
