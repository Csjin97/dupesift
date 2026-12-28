import AxeBuilder from "@axe-core/playwright";
import { test, expect } from "./fixtures";
import { mockRpc } from "./rpc-mock";

const viewports = [{ name: "desktop", width: 1280, height: 800 }, { name: "phone", width: 390, height: 844 }];

test("comparison loading and late response cannot overwrite a keyboard-selected member", async ({ page }) => {
  await mockRpc(page, 3);
  let releaseOld!: () => void;
  let finishOld!: () => void;
  const oldGate = new Promise<void>((resolveGate) => { releaseOld = resolveGate; });
  const oldFinished = new Promise<void>((resolveFinished) => { finishOld = resolveFinished; });
  let oldPair: { left_file_id: number; right_file_id: number } | null = null;
  await page.route("**/api/rpc/comparison_evidence", async (route) => {
    const pair = route.request().postDataJSON() as { left_file_id: number; right_file_id: number };
    const first = oldPair === null;
    if (first) { oldPair = pair; await oldGate; }
    await route.fulfill({ json: {
      left: { file_id: pair.left_file_id, timestamp_ms: 2000, thumbnail_revision: "left-2000" },
      right: { file_id: pair.right_file_id, timestamp_ms: first ? 7000 : 9000, thumbnail_revision: "right-scene" }, kind: "scene_match",
      segments: [{
        left_start_ms: 2000,
        left_end_ms: 22000,
        right_start_ms: first ? 7000 : 9000,
        right_end_ms: first ? 27000 : 29000,
        matched_scenes: 4,
        total_scenes: 4,
        intro_outro: false,
      }],
      summary: {
        picture_source: "phash",
        matched_scenes: 4,
        total_scenes: 4,
        audio_status: "unavailable",
        continuity: "continuous",
        max_gap_ms: 0,
        static_background_caution: false,
      },
      differing_scenes: [],
    } }).catch(() => {});
    if (first) finishOld();
  });
  await page.goto("/");
  await page.locator(".tab", { hasText: "유사 (추정)" }).click();
  await expect(page.locator(".review__scroll")).toHaveAttribute("aria-busy", "false");
  await page.locator(".card").first().click();
  const panel = page.getByTestId("comparison-evidence");
  await expect(panel).toContainText("일치 장면 확인 중…");
  await expect(panel).toHaveAttribute("aria-busy", "true");
  await expect(panel.getByRole("button", { name: "다시 시도" })).toHaveCount(0);
  const pair = oldPair!;
  for (const button of await page.locator(".member__focus").all()) {
    const label = (await button.textContent()) ?? "";
    if (label.includes(`f${pair.left_file_id}.mp4`) || label.includes(`f${pair.right_file_id}.mp4`)) continue;
    await button.focus();
    await page.keyboard.press("Enter");
    break;
  }
  await expect(panel.getByTestId("comparison-frame-right")).toContainText("00:09.000");
  await expect(panel).toHaveAttribute("aria-busy", "false");
  await expect(panel.getByRole("button", { name: "다시 시도" })).toHaveCount(0);
  releaseOld();
  await oldFinished;
  await expect(panel.getByTestId("comparison-frame-right")).toContainText("00:09.000");
  await expect(panel.getByTestId("comparison-frame-right").locator("img")).toHaveAttribute("src", /timestamp_ms=9000/);
});

for (const viewport of viewports) {
  for (const state of ["scene", "learned", "static_caution", "none", "error"] as const) {
    test(`comparison ${state} ${viewport.name}`, async ({ page }) => {
      await page.setViewportSize(viewport);
      await mockRpc(page, 3, { comparisonEvidence: state });
      await page.goto("/");
      await page.locator(".tab", { hasText: "유사 (추정)" }).click();
      await expect(page.locator(".review__scroll")).toHaveAttribute("aria-busy", "false");
      await page.locator(".card").first().click();
      const panel = page.getByTestId("comparison-evidence");
      await expect(panel).toBeVisible();
      await expect(panel).toHaveAttribute("aria-busy", "false");
      if (state === "scene") {
        const left = panel.getByTestId("comparison-frame-left");
        const right = panel.getByTestId("comparison-frame-right");
        await expect(left).toContainText("00:02.000");
        await expect(right).toContainText("00:07.000");
        await expect(left.locator("img")).toHaveAttribute("src", /timestamp_ms=2000/);
        await expect(right.locator("img")).toHaveAttribute("src", /timestamp_ms=7000/);
        await expect(panel.getByTestId("dual-time-axis")).toBeVisible();
        await expect(panel.getByTestId("evidence-summary")).toBeVisible();
        // Segment jump updates both thumbnails in sync.
        await panel.getByTestId("segment-jump-1").click();
        await expect(left).toContainText("01:10.000");
        await expect(right).toContainText("01:00.000");
        await expect(left.locator("img")).toHaveAttribute("src", /timestamp_ms=70000/);
        await expect(right.locator("img")).toHaveAttribute("src", /timestamp_ms=60000/);
        // Reset back to segment 0 before switching comparison member.
        await panel.getByTestId("segment-jump-0").click();
        const before = await right.locator("img").getAttribute("src");
        const leftName = await left.locator(".evidence__filename").innerText();
        const rightName = await right.locator(".evidence__filename").innerText();
        // Native focus buttons remain keyboard-operable when the comparison stacks on a phone.
        const buttons = page.locator(".member__focus");
        let selected = false;
        for (let index = 0; index < await buttons.count(); index++) {
          const label = (await buttons.nth(index).textContent()) ?? "";
          if (label.includes(leftName) || label.includes(rightName)) continue;
          await buttons.nth(index).focus();
          await page.keyboard.press("Enter");
          selected = true;
          break;
        }
        expect(selected).toBe(true);
        await expect(right.locator("img")).not.toHaveAttribute("src", before!);
        await expect(right.locator("img")).toHaveAttribute("src", /timestamp_ms=7000/);
      } else if (state === "static_caution") {
        await expect(panel.getByTestId("static-background-caution")).toBeVisible();
        await expect(panel.getByTestId("differing-scene-active")).toBeVisible();
        const left = panel.getByTestId("comparison-frame-left");
        const right = panel.getByTestId("comparison-frame-right");
        await expect(left).toContainText("00:55.000");
        await expect(right).toContainText("00:52.000");
        await expect(left.locator("img")).toHaveAttribute("src", /timestamp_ms=55000/);
        await expect(right.locator("img")).toHaveAttribute("src", /timestamp_ms=52000/);
        await panel.getByTestId("differing-scene-btn-1").click();
        await expect(left).toContainText("01:50.000");
        await expect(right).toContainText("01:35.000");
      } else if (state === "learned") {
        await expect(page.getByTestId("evidence-learned-badge")).toHaveText("심층 분석으로 발견");
        const sceneCount = panel.getByText(/클립 장면 4개 중 3개 일치/);
        await expect(sceneCount).toBeVisible();
        expect(await sceneCount.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
        await expect(panel).toContainText("00:07.000–00:10.000");
        await panel.scrollIntoViewIfNeeded();
        await page.screenshot({ path: test.info().outputPath(`learned-${viewport.name}.png`) });
      } else if (state === "none") {
        await expect(panel).toContainText("일치 장면 근거 없음");
        await expect(panel.getByText("대표 이미지", { exact: true })).toHaveCount(2);
      } else {
        await expect(panel).toContainText("일치 장면을 불러오지 못했습니다.");
        await expect(panel.getByRole("button", { name: "다시 시도" })).toBeEnabled();
      }
      await panel.scrollIntoViewIfNeeded();
      const results = await new AxeBuilder({ page: page as never }).include("[data-testid='comparison-evidence']")
        .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"]).analyze();
      expect(results.violations.map((v) => `${v.id}: ${v.nodes.length}`)).toEqual([]);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    });
  }
}
