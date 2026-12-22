import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";

const PNG = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
function cluster(id: number) {
  return {
    cluster_id: id, learned_grades: [], representative_trust: "Possible", best_file_id: id * 10,
    group_best: [{ group_id: id, by_mode: { archival: id * 10, space_saving: id * 10, max_quality: id * 10, min_size: id * 10, compatible: id * 10, max_resolution: id * 10 }, reason_by_mode: { archival: "id", space_saving: "id", max_quality: "id", min_size: "id", compatible: "id", max_resolution: "id" } }],
    member_count: 2, member_trust_levels: ["Possible"], intro_outro: false, review_status: "Unreviewed",
    members: [id * 10, id * 10 + 1].map((fileId) => ({
      trust: "Possible", group_id: id, extra_similar_count: 0,
      file: { file_id: fileId, path: `/synthetic/p${id}-${fileId}.mp4`, size_bytes: 100, width: 1920, height: 1080,
        duration_ms: 60000, bitrate_bps: 1000, codec: "h264", container: "mp4", is_best: fileId === id * 10, thumbnail: null, thumbnail_revision: "synthetic-v1" },
    })),
  };
}
test("유사(추정) 800개: 개별 선택·썸네일·더 불러오기", async ({ page }) => {
  const all = Array.from({ length: 800 }, (_, i) => cluster(i + 1));
  let thumbCalls = 0;
  await page.route("**/api/thumbnail/*", async (route) => {
    thumbCalls += 1;
    await route.fulfill({
      status: 200,
      contentType: "image/png",
      body: Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64"),
    });
  });
  await page.route("**/api/rpc/*", async (route) => {
    const command = route.request().url().split("/").pop();
    const body = route.request().postDataJSON() ?? {};
    let out: unknown = [];
    switch (command) {
      case "ping_daemon": out = EXPECTED_PING; break;
      case "get_settings": out = wireSettings(); break;
      case "engine_status": out = { state: "running", matching: false, message: null, ffmpeg_available: true, db_accessible: true }; break;
      case "daemon_progress": out = { pending: 0, running: 0, done: 10, failed: 0, run_state: "idle", groups_revision: 1 }; break;
      case "cluster_stats": out = { cluster_count: 800, reclaimable_bytes: 100 }; break;
      case "list_clusters": out = all.slice(body.offset ?? 0, (body.offset ?? 0) + (body.limit ?? 30)); break;
      case "thumbnail": thumbCalls += 1; out = PNG; break;
    }
    await route.fulfill({ json: out });
  });
  await page.goto("/");
  await page.locator(".tab", { hasText: "유사 (추정)" }).click();
  await expect(page.locator(".review__total")).toHaveText(/(^|\/ )800개 그룹$/);
  const boxes = page.getByTestId("cluster-select-checkbox");
  await boxes.nth(2).check();
  await expect(page.getByTestId("bulk-action-bar")).toContainText("1개 그룹 선택됨");
  await expect(page.locator(".card img").first()).toBeVisible();
  expect(thumbCalls).toBeGreaterThan(0);
  await page.locator(".review__scroll").hover();
  for (let i = 0; i < 20; i += 1) await page.mouse.wheel(0, 3000);
  await expect.poll(async () => await boxes.count()).toBeGreaterThan(0);
  // 스크롤로 더 불러온 뒤 "불러온 그룹 전체 선택"은 처음 30개보다 많이 고른다.
  await page.getByTestId("select-all-checkbox").check();
  const selected = Number((await page.getByTestId("bulk-action-bar").textContent())?.match(/(\d+)개 그룹 선택됨/)?.[1]);
  expect(selected).toBeGreaterThan(30);
});

