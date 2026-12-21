import { test, expect } from "./fixtures";
import { mockRpc } from "./rpc-mock";


const RANGE = /\d+:\d{2}\s*[–-]\s*\d+:\d{2}/; 

for (const viewport of [{ width: 1280, height: 800 }, { width: 390, height: 844 }]) {
  test(`missing overlap evidence never implies a full match at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await mockRpc(page, 3);
    await page.route("**/api/rpc/partial_overlaps", (route) => route.fulfill({ json: [] }));
    await page.goto("/?trust=POSSIBLE");
    await page.locator(".card").first().click();
    await expect(page.getByTestId("overlap-notice")).toHaveText("겹치는 위치를 알 수 없습니다.");
    await expect(page.getByTestId("overlap-bar")).toHaveCount(0);
    await expect(page.getByText("전체 일치", { exact: true })).toHaveCount(0);
    await expect(page.getByTestId("relation-summary")).toContainText("유사한 장면이 있을 수 있습니다.");
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(viewport.width);
  });

  test(`pages through all partial clips in start-time order without timeline sort at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await mockRpc(page, 3, { partialClipCount: 201 });
    await page.goto("/?trust=POSSIBLE");
    await page.locator(".card").first().click();
    const timeline = page.getByTestId("overlap-timeline");
    await expect(timeline.getByRole("combobox")).toHaveCount(0);
    const rows = timeline.getByTestId("overlap-range");
    await expect(rows).toHaveCount(200);
    await expect(rows.first()).toContainText("80%");
    const next = timeline.getByRole("button", { name: "다음 구간" });
    await next.click();
    await expect(timeline).toContainText("전체 201개 중 201–201");
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText("90%");
    await expect(timeline.getByTestId("overlap-bar")).toHaveCount(1);
    await expect(next).toBeDisabled();
    await timeline.getByRole("button", { name: "이전 구간" }).click();
    await expect(rows).toHaveCount(200);
  });

  test(`clip tab sorts groups by match rate and resets when switching tabs at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await mockRpc(page, 15, { extraSimilarByFileId: new Map([[4, 2]]) });
    await page.goto("/?trust=POSSIBLE");

    const sort = page.getByTestId("review-sort");
    await expect(sort.locator('option[value="match_rate_desc"]')).toHaveCount(1);
    await expect(sort.locator('option[value="match_rate_asc"]')).toHaveCount(1);

    await sort.selectOption("match_rate_desc");
    await expect(page).toHaveURL(/sort=match_rate_desc/);
    await expect(page.locator(".card").first()).toHaveAttribute("data-cluster-id", "15");

    await page.reload();
    await expect(sort).toHaveValue("match_rate_desc");
    await expect(page.locator(".card").first()).toHaveAttribute("data-cluster-id", "15");

    await sort.selectOption("match_rate_asc");
    await expect(page).toHaveURL(/sort=match_rate_asc/);
    await expect(page.locator(".card").first()).toHaveAttribute("data-cluster-id", "3");

    // Switching away from the clip tab resets match-rate sort to default and hides clip-only options.
    await page.locator(".tab", { hasText: "재인코딩" }).click();
    await expect(sort).toHaveValue("default");
    await expect(sort.locator('option[value="match_rate_desc"]')).toHaveCount(0);
    await expect(sort.locator('option[value="match_rate_asc"]')).toHaveCount(0);
    await expect(page).not.toHaveURL(/sort=match_rate_/);

    // Extra similar peers badge renders on member card #4 (count=2) and not on #3 (count=0).
    await page.locator(".card").first().click();
    const badges = page.getByTestId("member-extra-similar");
    await expect(badges).toHaveCount(1);
    await expect(badges.first()).toContainText("유사한 다른 영상 2개 더");
  });
}

test("clicking a non-default member focuses it (red border) and reframes the overlap range", async ({
  page,
}) => {
  await mockRpc(page);
  await page.goto("/");
  await page.waitForSelector(".card", { timeout: 15_000 });

  await page.locator(".tab", { hasText: "유사 (추정)" }).click();
  await expect(page.locator(".tab--active")).toContainText("유사 (추정)");
  await expect(page.locator(".review__scroll")).toHaveAttribute("aria-busy", "false");
  await page.locator(".card").first().click();

  const timeline = page.locator('[data-testid="overlap-timeline"]');
  await expect(timeline).toBeVisible({ timeout: 5_000 });
  await expect(timeline).toBeInViewport();

  const ranges = page.locator('[data-testid="overlap-range"]');
  await expect(ranges.first()).toBeVisible();
  const sourceRangeText = (await ranges.first().textContent()) ?? "";
  expect(sourceRangeText).toMatch(RANGE);

  const focusButtons = page.locator(".member__focus");
  const memberCount = await focusButtons.count();
  expect(memberCount).toBeGreaterThan(1);

  let reframed = false;
  for (let i = 0; i < memberCount; i += 1) {
    await focusButtons.nth(i).click();
    await expect(page.locator(".member--focused")).toHaveCount(1);
    const text = (await ranges.first().textContent()) ?? "";
    expect(text).toMatch(RANGE);
    if (text !== sourceRangeText) {
      reframed = true;
      break;
    }
  }
  expect(
    reframed,
    "clicking the clip member must reframe the overlap range to its own timeline",
  ).toBe(true);
});
