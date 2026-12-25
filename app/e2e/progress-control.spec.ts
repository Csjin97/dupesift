import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";
// 앱이 기대하는 프로토콜 버전을 그대로 쓴다. 숫자를 박아 두면 버전을 올릴 때 버전 차단 화면이 떠 테스트가 엉뚱하게 실패한다.

test("제어 상태, 완료 후 새 작업, 같은 개수의 결과 변경을 반영한다", async ({ page }) => {
  let state = "running";
  let pending = 0;
  let revision = 1;
  let engine = "running";
  let matching = false;
  let pass: Record<string, number | string> = {};
  const commands: string[] = [];
  await page.route("**/api/rpc/*", async (route) => {
    const command = route.request().url().split("/").pop();
    let body: unknown = [];
    switch (command) {
      case "ping_daemon": body = EXPECTED_PING; break;
      case "get_settings": body = wireSettings(); break;
      case "engine_status": body = { state: engine, matching, message: engine === "failed" ? "합성 엔진 오류" : null, ffmpeg_available: true, db_accessible: true }; break;
      case "daemon_progress": body = {
        pending, running: 0, done: 1000, failed: 0,
        run_state: state, groups_revision: revision, ...pass,
      }; break;
      case "run_command": {
        const action = route.request().postDataJSON().command as string;
        commands.push(action);
        state = action === "pause" ? "paused" : action === "stop" ? "idle" : "running";
        body = "accepted";
        break;
      }
      case "cluster_stats": body = { cluster_count: 1, reclaimable_bytes: 100 }; break;
      case "count_redownloads": body = 0; break;
      case "list_clusters": body = [{
        cluster_id: 1, learned_grades: [], representative_trust: "Exact", best_file_id: 1,
        group_best: [{ group_id: 1, by_mode: { archival: 1, space_saving: 1, max_quality: 1, min_size: 1, compatible: 1, max_resolution: 1 }, reason_by_mode: { archival: "id", space_saving: "id", max_quality: "id", min_size: "id", compatible: "id", max_resolution: "id" } }],
        member_count: 2, member_trust_levels: ["Exact"], intro_outro: false, review_status: "Unreviewed",
        members: [1, 2].map((id) => ({
          trust: "Exact", group_id: 1, extra_similar_count: 0,
          file: {
            file_id: id, path: `/synthetic/revision-${revision}-${id}.mp4`,
            size_bytes: revision * 100, width: 1920, height: 1080, duration_ms: 1000,
            bitrate_bps: 1000, codec: "h264", container: "mp4",
            is_best: id === 1, thumbnail: null, thumbnail_revision: String(revision),
          },
        })),
      }]; break;
      case "thumbnail": body = null; break;
    }
    await route.fulfill({ json: body });
  });
  await page.goto("/dashboard");
  await expect(page.getByTestId("dashboard-percent")).toHaveText("100");
  matching = true;
  await page.getByRole("button", { name: "새로 고침", exact: true }).click();
  await expect(page.getByTestId("dashboard-status")).toHaveText("중복 매칭 중");
  await expect(page.getByTestId("dashboard-percent")).toHaveText("99");
  matching = false;
  await page.getByRole("button", { name: "일시정지", exact: true }).click();
  await expect(page.getByTestId("dashboard-status")).toHaveText("일시정지");
  await page.getByRole("button", { name: "재개", exact: true }).click();
  pending = 1;
  await page.getByRole("button", { name: "새로 고침", exact: true }).click();
  await expect(page.getByTestId("dashboard-percent")).toHaveText("99");
  await expect(page.getByTestId("dashboard-status")).toHaveText("인덱싱 중");
  page.on("dialog", (dialog) => dialog.accept());
  await page.getByRole("button", { name: "전체 정지", exact: true }).click();
  await expect(page.getByTestId("dashboard-status")).toHaveText("정지됨");
  engine = "failed";
  await page.getByRole("button", { name: "새로 고침", exact: true }).click();
  await expect(page.getByTestId("dashboard-status")).toHaveText("엔진 오류 · 작업 중단");
  await expect(page.getByRole("button", { name: "시작", exact: true })).toBeDisabled();
  engine = "running";
  await page.getByRole("button", { name: "새로 고침", exact: true }).click();
  await page.getByRole("button", { name: "시작", exact: true }).click();
  await expect(page.getByTestId("dashboard-status")).toHaveText("인덱싱 중");
  expect(commands).toEqual(["pause", "start", "stop", "start"]);
  pending = 0;
  pass = { pass_started_at: 0, last_pass_finished_at: 1_800_000_000, last_pass_processed: 0, last_pass_outcome: "completed" };
  await page.getByRole("button", { name: "새로 고침", exact: true }).click();
  await expect(page.getByTestId("dashboard-status")).toHaveText("검사 완료 · 대기 중");
  await expect(page.getByTestId("dashboard-pass")).toContainText("변경 없음");
  pass = { pass_started_at: 1_800_000_100, pass_done: 1, pass_total: 4 };
  pending = 3;
  await page.getByRole("button", { name: "새로 고침", exact: true }).click();
  await expect(page.getByTestId("dashboard-percent")).toHaveText("25");
  await expect(page.getByTestId("dashboard-pass")).toHaveText("이번 검사 1 / 4개");
  pending = 0;
  pass = {};
  await page.goto("/");
  await expect(page.locator(".card__sub")).toContainText("최대 100 B 정리");
  revision = 2;
  await expect(page.locator(".card__sub")).toContainText("최대 200 B 정리", { timeout: 10_000 });
});
