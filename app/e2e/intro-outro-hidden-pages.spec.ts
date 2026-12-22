import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";

const PNG = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
function cluster(id: number) {
  return {
    cluster_id: id, learned_grades: [], representative_trust: "Possible", best_file_id: id * 10,
    group_best: [{ group_id: id, by_mode: { archival: id * 10, space_saving: id * 10, max_quality: id * 10, min_size: id * 10, compatible: id * 10, max_resolution: id * 10 }, reason_by_mode: { archival: "id", space_saving: "id", max_quality: "id", min_size: "id", compatible: "id", max_resolution: "id" } }],
    member_count: 2, member_trust_levels: ["Possible"], intro_outro: id <= 60, review_status: "Unreviewed",
    members: [id * 10, id * 10 + 1].map((fileId) => ({
      trust: "Possible", group_id: id, extra_similar_count: 0,
      file: { file_id: fileId, path: `/synthetic/p${id}-${fileId}.mp4`, size_bytes: 100, width: 1920, height: 1080,
        duration_ms: 60000, bitrate_bps: 1000, codec: "h264", container: "mp4", is_best: fileId === id * 10, thumbnail: null, thumbnail_revision: "synthetic-v1" },
    })),
  };
}
test("인트로·아웃트로 묶음이 앞 페이지를 채워도 다음 페이지를 불러와 보여 준다", async ({ page }) => {
  const all = Array.from({ length: 800 }, (_, i) => cluster(i + 1));
  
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
      case "thumbnail": out = PNG; break;
    }
    await route.fulfill({ json: out });
  });
  await page.goto("/");
  await page.locator(".tab", { hasText: "유사 (추정)" }).click();
  await expect(page.locator(".review__total")).toHaveText(/(^|\/ )800개 그룹$/);
  // 앞 60개가 모두 인트로·아웃트로라 처음 30개가 다 숨겨져도, 다음 페이지를 불러와 보이는 카드가 나온다.
  await expect(page.locator(".card").first()).toBeVisible({ timeout: 10_000 });
  await expect(page.getByText(/인트로\/아웃트로 겹침 \d+건 숨김/)).toBeVisible();
});
