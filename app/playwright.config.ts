import { defineConfig, devices } from "@playwright/test";

export default defineConfig({
  testDir: "./e2e",
  forbidOnly: !!process.env.CI,

  retries: 0,
  workers: 1,

  globalSetup: "./playwright-warmup.ts",
  reporter: "list",
  use: {
    baseURL: "http://localhost:5173",

    locale: "ko-KR",

    trace: process.env.CI ? "retain-on-failure" : "off",
  },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"] } },
  ],
  webServer: {

    command: process.env.PLAYWRIGHT_SKIP_BUILD
      ? "npm run preview -- --port 5173 --strictPort"
      : "npm run build && npm run preview -- --port 5173 --strictPort",
    url: "http://localhost:5173",
    reuseExistingServer: !process.env.CI,
    timeout: 120_000,
  },
});
