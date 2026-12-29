import { readFileSync } from "node:fs";
import { test as base, expect } from "@playwright/test";

// Read from the source text: importing src/daemon.ts pulls in Svelte runes ($state), which do not
// load in the Playwright runner. scripts/verify-doc-baseline.ps1 reads it the same way.
const EXPECTED_PROTOCOL_VERSION = Number(
  /EXPECTED_PROTOCOL_VERSION\s*=\s*(\d+)/.exec(
    readFileSync(new URL("../src/daemon.ts", import.meta.url), "utf8"),
  )![1],
);

/** The `ping_daemon` body of a compatible server (mirrors `EXPECTED_PING` in src/daemon.ts). */
export const EXPECTED_PING = { product: "dupesift", protocol_version: EXPECTED_PROTOCOL_VERSION };

// 기존 화면 테스트는 정상 실행된 서버를 전제한다. 시작 단계는 별도 테스트가 맡는다.
// The real server injects `window.__DUPESIFT_WEB__` (assets.rs); `vite preview` does not, and without it
// settings come from localStorage defaults instead of the mocked `get_settings`.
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
