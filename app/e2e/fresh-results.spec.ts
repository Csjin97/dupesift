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

test("새로 찾은 묶음은 보고 있는 순서를 흔들지 않고 갱신 버튼으로 받는다", async ({ page }) => {
  let revision = 1;
  // 인덱싱 중 새 묶음(30)이 서버 순서의 맨 앞에 생긴다.
  const lists: Record<number, number[]> = { 1: [10, 20], 2: [30, 20, 10] };
  await page.route("**/api/rpc/*", async (route) => {
    const command = route.request().url().split("/").pop();
    let body: unknown = [];
    switch (command) {
      case "ping_daemon": body = EXPECTED_PING; break;
      case "get_settings": body = wireSettings(); break;
      case "engine_status": body = { state: "running", matching: false, message: null, ffmpeg_available: true, db_accessible: true }; break;
      case "daemon_progress": body = { pending: 0, running: 0, done: 10, failed: 0, run_state: "running", groups_revision: revision }; break;
      case "cluster_stats": body = { cluster_count: lists[revision].length, reclaimable_bytes: 100 }; break;
      case "list_clusters": body = lists[revision].map(cluster); break;
      case "thumbnail": body = null; break;
    }
    await route.fulfill({ json: body });
  });
  const titles = page.locator(".card__title");
  await page.goto("/");
  await expect(titles).toHaveText(["c10-10.mp4", "c20-20.mp4"]);

  revision = 2;
  const fresh = page.getByRole("button", { name: "새 결과 1개 · 갱신" });
  await expect(fresh).toBeVisible({ timeout: 10_000 });
  await expect(titles).toHaveText(["c10-10.mp4", "c20-20.mp4"]);

  await fresh.click();
  await expect(titles).toHaveText(["c30-30.mp4", "c20-20.mp4", "c10-10.mp4"]);
  await expect(fresh).toBeHidden();
});

test("전체 목록은 변경분을 적용하고 깨진 응답이면 전체 재조회한다", async ({ page }) => {
  let revision = 1;
  let pages = 0;
  let changes = 0;
  const token = (n: number) => String(n).repeat(64);
  await page.route("**/api/rpc/*", async (route) => {
    const command = route.request().url().split("/").pop();
    let body: unknown = [];
    switch (command) {
      case "ping_daemon": body = EXPECTED_PING; break;
      case "get_settings": body = wireSettings(); break;
      case "engine_status": body = { state: "running", matching: false, message: null, ffmpeg_available: true, db_accessible: true }; break;
      case "daemon_progress": body = { pending: 0, running: 0, done: 10, failed: 0, run_state: "running", groups_revision: revision }; break;
      case "cluster_stats": body = { cluster_count: revision === 1 ? 2 : 1, reclaimable_bytes: 100 }; break;
      case "cluster_tab_counts": body = { all: 2, exact: 2, very_likely: 0, possible: 0, unreviewed: 2, hold: 0, done: 0 }; break;
      case "list_clusters": {
        pages++;
        expect(route.request().postDataJSON().with_view).toBe(true);
        const items = (revision === 1 ? [10, 20] : [20]).map(cluster);
        body = { view_token: token(revision), total: items.length, revision, items };
        break;
      }
      case "cluster_changes":
        changes++;
        expect(route.request().postDataJSON().base_token).toBe(token(revision - 1));
        if (revision === 3) {
          await route.fulfill({ contentType: "application/json", body: "{" });
          return;
        }
        body = {
          kind: "delta", base_token: token(1), next_token: token(2), revision, total: 1,
          removed_ids: [10], upserts: [],
          tab_counts: { all: 1, exact: 1, very_likely: 0, possible: 0, unreviewed: 1, hold: 1, done: 0 },
        };
        break;
      case "thumbnail": body = null; break;
    }
    await route.fulfill({ json: body });
  });
  await page.goto("/");
  const titles = page.locator(".card__title");
  await expect(titles).toHaveText(["c10-10.mp4", "c20-20.mp4"]);
  const initial = pages;
  revision = 2;
  await expect(titles).toHaveText(["c20-20.mp4"], { timeout: 10000 });
  expect(changes).toBe(1);
  expect(pages).toBe(initial);
  revision = 3;
  await expect.poll(() => pages, { timeout: 10000 }).toBe(initial + 1);
  expect(changes).toBe(2);
  await expect(titles).toHaveText(["c20-20.mp4"]);
});
