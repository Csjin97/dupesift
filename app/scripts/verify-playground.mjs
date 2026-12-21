
import { readFileSync } from "node:fs";
import { chromium } from "playwright";

// playground는 개발 서버(`npm run dev`)에서만 열린다.
const baseUrl = process.argv[2] ?? "http://localhost:5173";
const shot = process.argv[3] ?? "playground-verify.png";
const url = `${baseUrl}/playground`;

const tokensSource = readFileSync(new URL("../src/tokens.ts", import.meta.url), "utf8");
function countExportedTokens(exportName) {
  const match = new RegExp(`export const ${exportName} = \\[([\\s\\S]*?)\\] as const;`).exec(tokensSource);
  if (!match) throw new Error(`Could not parse ${exportName} from src/tokens.ts`);
  return [...match[1].matchAll(/"[^"]+"/g)].length;
}

const EXPECTED = {
  primaryHex: "#da291c",
  primaryRgb: "rgb(218, 41, 28)",
  colorSwatches: countExportedTokens("COLOR_TOKENS"),
  typeRows: countExportedTokens("TYPOGRAPHY_TOKENS"),
  ctaRadius: "6px",
};

const browser = await chromium.launch({ headless: false });
const page = await browser.newPage({ viewport: { width: 1280, height: 1600 } });

const consoleErrors = [];
page.on("console", (m) => {
  if (m.type() === "error") consoleErrors.push(m.text());
});
page.on("pageerror", (e) => consoleErrors.push(String(e)));

const failures = [];
function check(name, ok, detail) {
  if (ok) {
    console.log(`  PASS  ${name}`);
  } else {
    failures.push(`${name} — ${detail}`);
    console.log(`  FAIL  ${name} — ${detail}`);
  }
}

await page.goto(url, { waitUntil: "networkidle" });
await page.waitForSelector(".pg-swatch");

const primaryVar = (
  await page.evaluate(() =>
    getComputedStyle(document.documentElement).getPropertyValue("--color-primary"),
  )
).trim();
check(
  "--color-primary resolves to spec hex",
  primaryVar === EXPECTED.primaryHex,
  `got "${primaryVar}"`,
);

const firstChipBg = await page.evaluate(() => {
  const chip = document.querySelector(".pg-swatch__chip");
  return chip ? getComputedStyle(chip).backgroundColor : "<none>";
});
check(
  "primary swatch paints Rosso Corsa",
  firstChipBg === EXPECTED.primaryRgb,
  `got "${firstChipBg}"`,
);

const swatchCount = await page.locator(".pg-swatch").count();
check(
  "all colour swatches render",
  swatchCount === EXPECTED.colorSwatches,
  `got ${swatchCount}`,
);
const typeRows = await page.locator(".pg-type__row").count();
check("all typography specimens render", typeRows === EXPECTED.typeRows, `got ${typeRows}`);

const ctaRadius = await page.evaluate(() => {
  const btn = document.querySelector(".btn--primary");
  return btn ? getComputedStyle(btn).borderRadius : "<none>";
});
check("primary CTA uses --radius-md corners", ctaRadius === EXPECTED.ctaRadius, `got "${ctaRadius}"`);

const badgeRadius = await page.evaluate(() => {
  const badge = document.querySelector(".badge");
  return badge ? getComputedStyle(badge).borderRadius : "<none>";
});
check("badge keeps pill radius", badgeRadius === "9999px", `got "${badgeRadius}"`);

check("no console/page errors", consoleErrors.length === 0, consoleErrors.join(" | "));

await page.screenshot({ path: shot, fullPage: true });
console.log(`\nScreenshot: ${shot}`);

await browser.close();

if (failures.length > 0) {
  console.error(`\n${failures.length} check(s) failed.`);
  process.exit(1);
}
console.log("\nAll playground checks passed.");
