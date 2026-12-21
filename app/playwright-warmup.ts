import { chromium } from "@playwright/test";

// 첫 테스트가 브라우저 실행과 Vite 첫 컴파일 시간을 떠안아 30초 제한을 넘는 일이 반복됐다
// (`browserContext.newPage` 시간 초과). 테스트 전에 한 번 띄워 디스크 캐시와 개발 서버를 데운다.
export default async function warmUp(): Promise<void> {
  const started = performance.now();
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage();
    // 첫 테스트(bootstrap.spec.ts)가 방문하는 '/' 및 대시보드 화면을 미리 열어 Vite가 사전 컴파일하도록 한다.
    await page.goto("http://localhost:5173/", { timeout: 120_000, waitUntil: "domcontentloaded" }).catch(() => undefined);
    await page.goto("http://localhost:5173/dashboard", { timeout: 120_000, waitUntil: "domcontentloaded" }).catch(() => undefined);
  } finally {
    await browser.close();
  }
  const warmupMs = Math.round(performance.now() - started);
  console.log(`[playwright-warmup] completed in ${warmupMs}ms`);
}
