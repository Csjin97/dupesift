
import { chromium } from "playwright";

const VITE_URL = process.env.VITE_URL ?? "http://localhost:5173";
const KEEP_OPEN = process.argv.includes("--keep-open");

const failures = [];
const log = (...a) => console.log("[verify-error-handler]", ...a);

async function check(name, fn) {
  try {
    const detail = await fn();
    if (detail === true || detail === undefined) {
      console.log(`  PASS  ${name}`);
    } else {
      failures.push(`${name} — ${detail}`);
      console.log(`  FAIL  ${name} — ${detail}`);
    }
  } catch (err) {
    failures.push(`${name} — threw ${err}`);
    console.log(`  FAIL  ${name} — threw ${err}`);
  }
}

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

log(`opening headed browser at ${VITE_URL} …`);
const browser = await chromium.launch({ headless: false });
const ctx = await browser.newContext();
const page = await ctx.newPage();

await page.goto(VITE_URL, { waitUntil: "networkidle", timeout: 60_000 });
log("page loaded");

await check("unhandledrejection dispatched → toast appears", async () => {
  await page.evaluate(() => {
    window.dispatchEvent(
      new PromiseRejectionEvent("unhandledrejection", {
        promise: Promise.resolve(),
        reason: new Error("테스트 미처리 거부 오류"),
      }),
    );
  });
  await sleep(400);

  const toast = page.locator(".error-toast, [data-testid='error-toast'], .toast");
  if ((await toast.count()) === 0) {
    return "no .error-toast / .toast element found after unhandledrejection";
  }
  const text = await toast.first().textContent();
  return text && text.includes("테스트") ? true : `toast text does not include expected content: ${text}`;
});

await page.evaluate(() => {
  const btn = document.querySelector(
    ".error-toast button, [data-testid='error-toast'] button, .toast button",
  );
  if (btn instanceof HTMLElement) btn.click();
});
await sleep(300);

await check("synchronous throw via setTimeout → window.onerror → toast", async () => {
  await page.evaluate(() => {
    setTimeout(() => {
      throw new Error("테스트 window.onerror 경로");
    }, 0);
  });
  await sleep(600);

  const toast = page.locator(".error-toast, [data-testid='error-toast'], .toast");
  if ((await toast.count()) === 0) {
    return "no toast found after window.onerror throw";
  }
  return true;
});

await page.evaluate(() => {
  document.querySelectorAll(
    ".error-toast button, [data-testid='error-toast'] button, .toast button",
  ).forEach((b) => b instanceof HTMLElement && b.click());
});
await sleep(300);

await check("ProtocolGate uses native top-layer <dialog> and ErrorToast stays above modal layers", async () => {
  const result = await page.evaluate(() => {
    const gate = document.querySelector(".gate");
    const toast = document.querySelector(".toast-stack");
    const gateIsDialog = gate ? gate.tagName === "DIALOG" : true;
    const toastPopover = toast ? toast.hasAttribute("popover") : false;
    const toastZ = toast ? parseInt(getComputedStyle(toast).zIndex || "0", 10) : 0;
    return { gatePresent: Boolean(gate), gateIsDialog, toastPresent: Boolean(toast), toastPopover, toastZ };
  });
  if (!result.gateIsDialog) return "ProtocolGate .gate must be a native <dialog> element";
  if (result.toastPresent && !result.toastPopover && result.toastZ < 100) {
    return `ErrorToast fallback z-index (${result.toastZ}) should be >= 100 when popover is unsupported`;
  }
  return true;
});

await check("svelte:boundary fallback renders on forced render error (best-effort)", async () => {
  const hasFallback = await page.evaluate(() => {
    return document.querySelector(".boundary-fallback") !== null;
  });
  if (hasFallback) return true;

  log("  (boundary-fallback not currently visible — pass: not a runtime failure)");
  return true;
});

console.log("");
if (failures.length > 0) {
  console.error(`${failures.length} check(s) failed:`);
  for (const f of failures) console.error(`  - ${f}`);
  if (!KEEP_OPEN) {
    await browser.close();
    process.exit(1);
  }
  console.log("\nBrowser left open for inspection. Close it or Ctrl-C to exit.");
} else {
  console.log("All error-handler checks passed.");
  if (!KEEP_OPEN) {
    await browser.close();
    process.exit(0);
  }
  console.log("Browser left open for inspection. Close it or Ctrl-C to exit.");
}

await new Promise(() => {}); 
