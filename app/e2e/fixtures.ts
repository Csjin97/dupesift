import { readFileSync } from "node:fs";
import { test as base, expect } from "@playwright/test";

const EXPECTED_PROTOCOL_VERSION = Number(
  /EXPECTED_PROTOCOL_VERSION\s*=\s*(\d+)/.exec(
    readFileSync(new URL("../src/daemon.ts", import.meta.url), "utf8"),
  )![1],
);

export const EXPECTED_PING = { product: "dupesift", protocol_version: EXPECTED_PROTOCOL_VERSION };

export const test = base.extend<{ bootstrapReady: void }>({
  bootstrapReady: [async ({ page }, use) => {
    await page.addInitScript(() => { Object.assign(window, { __DUPESIFT_WEB__: true }); });
    await page.route("**/api/bootstrap/state", route => route.fulfill({ json: {
      phase: "running", plan_id: null, operation_id: null, allowed_choices: [], retry_available: false,
    } }));
    await page.route("**/api/bootstrap/backups", route => route.fulfill({ json: {
      backups: [], pending_restore: null, last_restore: null,
    } }));
    await use();
  }, { auto: true }],
});
export { expect };
