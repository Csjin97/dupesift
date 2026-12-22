import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";

function cluster(id: number) {
  return {
    cluster_id: id, learned_grades: [], representative_trust: "Exact", best_file_id: id,
    group_best: [{ group_id: id, by_mode: { archival: id, space_saving: id, max_quality: id, min_size: id, compatible: id, max_resolution: id }, reason_by_mode: { archival: "id", space_saving: "id", max_quality: "id", min_size: "id", compatible: "id", max_resolution: "id" } }],
    member_count: 2, member_trust_levels: ["Exact"], intro_outro: false, review_status: "Unreviewed",
    members: [id, id + 1].map((fileId) => ({
      trust: "Exact", group_id: id, extra_similar_count: 0,
      file: {
        file_id: fileId, path: `/synthetic/c${id}-${fileId}.mp4`,
        size_bytes: 100, width: 1920, height: 1080, duration_ms: 1000,
        bitrate_bps: 1000, codec: "h264", container: "mp4",
        is_best: fileId === id, thumbnail: null, thumbnail_revision: "synthetic-v1",
      },
    })),
  };
}

test("검토 화면의 검색어와 정렬은 URL에 남아 새로고침 뒤에도 유지된다", async ({ page }) => {
  await page.route("**/api/rpc/*", async (route) => {
    const command = route.request().url().split("/").pop();
    let body: unknown = null;
    switch (command) {
      case "ping_daemon": body = EXPECTED_PING; break;
      case "get_settings": body = wireSettings(); break;
      case "engine_status": body = { state: "running", matching: false, message: null, ffmpeg_available: true, db_accessible: true }; break;
      case "daemon_progress": body = { pending: 0, running: 0, done: 4, failed: 0, run_state: "running", groups_revision: 1 }; break;
      case "cluster_stats": body = { cluster_count: 2, reclaimable_bytes: 200 }; break;
      case "list_clusters": body = [cluster(10), cluster(20)]; break;
    }
    await route.fulfill({ json: body });
  });
  await page.goto("/");
  await page.getByTestId("review-sort").selectOption("members");
  await page.getByTestId("review-search").fill("c10");
  await expect(page).toHaveURL(/sort=members/);
  await expect(page).toHaveURL(/q=c10/);

  await page.reload();
  await expect(page.getByTestId("review-sort")).toHaveValue("members");
  await expect(page.getByTestId("review-search")).toHaveValue("c10");

  // Same-page navigation: the review link resets the view, history back restores it.
  await page.locator('a.sidebar__link[href="/"]').click();
  await expect(page.getByTestId("review-sort")).toHaveValue("default");
  await expect(page.getByTestId("review-search")).toHaveValue("");
  await page.goBack();
  await expect(page.getByTestId("review-sort")).toHaveValue("members");
  await expect(page.getByTestId("review-search")).toHaveValue("c10");
});
