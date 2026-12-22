import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";

// A graded learned group with the most badges a card can carry (two trust levels, the learned
// grade, intro/outro) must keep its title and summary inside the fixed-height row at phone width.
function cluster(id: number, grade: "CONFIRMED" | "NEEDS_REVIEW") {
  return {
    cluster_id: id,
    origin: "learned",
    learned_grades: [{ file_a: id, file_b: id + 1, grade }],
    representative_trust: "VeryLikely", best_file_id: id,
    group_best: [{ group_id: id, by_mode: { archival: id, space_saving: id, max_quality: id, min_size: id, compatible: id, max_resolution: id }, reason_by_mode: { archival: "size", space_saving: "size", max_quality: "size", min_size: "size", compatible: "size", max_resolution: "size" } }],
    member_count: 3, member_trust_levels: ["VeryLikely", "Possible"], intro_outro: true,
    review_status: "Unreviewed",
    members: [id, id + 1, id + 2].map((fileId, i) => ({
      trust: i === 2 ? "Possible" : "VeryLikely", group_id: id, extra_similar_count: 0,
      file: {
        file_id: fileId, path: `/synthetic/learned-${id}-${fileId}-with-a-long-file-name.mp4`,
        size_bytes: 100 + fileId, width: 1920, height: 1080, duration_ms: 1000,
        bitrate_bps: 1000, codec: "h264", container: "mp4",
        is_best: fileId === id, thumbnail: null, thumbnail_revision: "synthetic-v1",
      },
    })),
  };
}

for (const viewport of [{ width: 1280, height: 800 }, { width: 390, height: 844 }]) {
  test(`learned grade badge fits the card at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await page.route("**/api/rpc/*", async (route) => {
      const command = route.request().url().split("/").pop();
      let body: unknown = [];
      switch (command) {
        case "ping_daemon": body = EXPECTED_PING; break;
        case "get_settings": body = wireSettings(); break;
        case "engine_status": body = { state: "running", matching: false, message: null, ffmpeg_available: true, db_accessible: true }; break;
        case "daemon_progress": body = { pending: 0, running: 0, done: 6, failed: 0, run_state: "idle", groups_revision: 1 }; break;
        case "cluster_stats": body = { cluster_count: 2, reclaimable_bytes: 200 }; break;
        case "list_clusters": body = [cluster(10, "NEEDS_REVIEW"), cluster(20, "CONFIRMED")]; break;
        case "thumbnail": body = null; break;
      }
      await route.fulfill({ json: body });
    });
    await page.goto("/");
    // Intro/outro groups are hidden by default; show them so the card carries every badge.
    await page.getByRole("checkbox", { name: "인트로/아웃트로 겹침 표시" }).check();

    const grades = page.getByTestId("cluster-learned-grade");
    await expect(grades).toHaveCount(2);
    await expect(grades.nth(0)).toHaveAttribute("data-grade", "NEEDS_REVIEW");
    await expect(grades.nth(1)).toHaveAttribute("data-grade", "CONFIRMED");
    await expect(page.getByTestId("cluster-learned-badge")).toHaveCount(0);

    // Title and summary stay inside the card (no wrapped badge rows pushing them out).
    const cards = page.locator(".card");
    for (let i = 0; i < 2; i++) {
      const card = await cards.nth(i).boundingBox();
      const title = await cards.nth(i).locator(".card__title").boundingBox();
      const sub = await cards.nth(i).locator(".card__sub").boundingBox();
      expect(card && title && sub).toBeTruthy();
      expect(title!.y + title!.height).toBeLessThanOrEqual(card!.y + card!.height + 0.5);
      expect(sub!.y + sub!.height).toBeLessThanOrEqual(card!.y + card!.height + 0.5);
    }
  });
}
