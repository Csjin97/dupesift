import { chromium } from "@playwright/test";

export default async function warmUp(): Promise<void> {
  const started = performance.now();
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage();

    await page.goto("http://localhost:5173/", { timeout: 120_000, waitUntil: "domcontentloaded" }).catch(() => undefined);
    await page.goto("http://localhost:5173/dashboard", { timeout: 120_000, waitUntil: "domcontentloaded" }).catch(() => undefined);
  } finally {
    await browser.close();
  }
  const warmupMs = Math.round(performance.now() - started);
  console.log(`[playwright-warmup] completed in ${warmupMs}ms`);
}
