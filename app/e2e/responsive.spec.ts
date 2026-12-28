import type { Page } from "@playwright/test";
import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";

// Fluid responsive layout checks across phone (narrow, standard, landscape), tablet, and desktop.
// Ensures no horizontal page overflow, no unintended right-edge clipping of visible content,
// and that key controls remain visible and reachable across routes and dialogs.

const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64",
);

const LONG_DIR = "/synthetic/very/deeply/nested/media_archive_2026/recordings/camera_roll_backup";
const LONG_FILE_A = "2026-11-18_ultra_long_unbroken_video_recording_filename_without_spaces_1080p_h264_master.mp4";
const LONG_FILE_B = "2026-11-18_ultra_long_unbroken_video_recording_filename_without_spaces_720p_reencode.mp4";

const CLUSTERS = [
  {
    cluster_id: 1,
    origin: "learned",
    learned_grades: [{ file_a: 1, file_b: 2, grade: "NEEDS_REVIEW" }],
    representative_trust: "VeryLikely",
    best_file_id: 1,
    group_best: [
      {
        group_id: 1,
        by_mode: {
          archival: 1,
          space_saving: 1,
          max_quality: 1,
          min_size: 2,
          compatible: 1,
          max_resolution: 1,
        },
        reason_by_mode: {
          archival: "pixels",
          space_saving: "pixels",
          max_quality: "pixels",
          min_size: "size",
          compatible: "pixels",
          max_resolution: "pixels",
        },
      },
    ],
    member_count: 3,
    member_trust_levels: ["VeryLikely", "Possible"],
    intro_outro: false,
    review_status: "Unreviewed",
    members: [
      {
        trust: "VeryLikely",
        group_id: 1,
        extra_similar_count: 0,
        file: {
          file_id: 1,
          path: `${LONG_DIR}/${LONG_FILE_A}`,
          size_bytes: 2_450_000_000,
          width: 1920,
          height: 1080,
          duration_ms: 5_400_000,
          bitrate_bps: 12_500_000,
          codec: "h264",
          container: "mp4",
          is_best: true,
          thumbnail: null,
          thumbnail_revision: "syn-v1",
        },
      },
      {
        trust: "VeryLikely",
        group_id: 1,
        extra_similar_count: 0,
        file: {
          file_id: 2,
          path: `${LONG_DIR}/sub_copy/${LONG_FILE_B}`,
          size_bytes: 1_120_000_000,
          width: 1280,
          height: 720,
          duration_ms: 5_395_000,
          bitrate_bps: 4_800_000,
          codec: "hevc",
          container: "mkv",
          is_best: false,
          thumbnail: null,
          thumbnail_revision: "syn-v1",
        },
      },
      {
        trust: "Possible",
        group_id: 1,
        extra_similar_count: 0,
        file: {
          file_id: 3,
          path: `${LONG_DIR}/clips/short_clip_excerpt_with_long_name.mp4`,
          size_bytes: 340_000_000,
          width: 1280,
          height: 720,
          duration_ms: 900_000,
          bitrate_bps: 3_200_000,
          codec: "h264",
          container: "mp4",
          is_best: false,
          thumbnail: null,
          thumbnail_revision: "syn-v1",
        },
      },
    ],
  },
];

async function mockResponsiveRpc(page: Page): Promise<void> {
  const nowSec = Math.floor(Date.now() / 1000);
  const folders = [
    {
      root_path: `${LONG_DIR}/primary_videos_archive`,
      files_seen: 12480,
      bytes_seen: 4_820_000_000_000,
      last_scan_at: nowSec - 3600,
    },
  ];
  const settings = {
    ...wireSettings(),
    scan_folders: folders.map((f) => f.root_path),
    exclude_rules: ["$RECYCLE.BIN", "very_long_exclude_pattern_for_temporary_transcode_files_*"],
    learned_analysis_enabled: true,
  };

  await page.route("**/api/thumbnail/*", (route) =>
    route.fulfill({ status: 200, contentType: "image/png", body: PNG }),
  );
  await page.route("**/api/rpc/*", async (route) => {
    const command = route.request().url().split("/").pop();
    let body: unknown = [];
    switch (command) {
      case "ping_daemon": body = EXPECTED_PING; break;
      case "engine_status": body = { state: "running", matching: false, message: null, ffmpeg_available: true, db_accessible: true }; break;
      case "get_settings": body = settings; break;
      case "daemon_progress":
        body = {
          pending: 12,
          running: 2,
          done: 1280,
          failed: 1,
          run_state: "running",
          groups_revision: 1,
          missing_holds: 1,
          precise_phase: "extracting",
          precise_pending: 40,
          precise_done: 120,
          precise_failed: 2,
          precise_paused: false,
          scan_discovered: 1295,
          cpu_usage_permille: 452,
          rss_bytes: 512_000_000,
          pending_bytes: 14_000_000_000,
          partial_pending: 4,
          partial_running: 0,
          partial_done: 120,
          partial_skipped: { too_short: 7 },
          partial_failed: 0,
        };
        break;
      case "cluster_stats": body = { cluster_count: CLUSTERS.length, reclaimable_bytes: 1_460_000_000 }; break;
      case "cluster_tab_counts": body = { all: 1, exact: 0, very_likely: 1, possible: 0, unreviewed: 1, hold: 0, done: 0 }; break;
      case "list_clusters": body = CLUSTERS; break;
      case "partial_overlaps":
        body = [
          {
            clip_file_id: 3,
            source_file_id: 1,
            matched_scenes: 8,
            clip_scenes: 10,
            start_ms: 120_000,
            end_ms: 1_020_000,
            clip_start_ms: 0,
            clip_end_ms: 900_000,
            intro_outro: false,
          },
        ];
        break;
      case "cross_group_conflicts":
        body = [
          {
            file_id: 2,
            path: `${LONG_DIR}/sub_copy/${LONG_FILE_B}`,
            memberships: [
              { group_id: 1, trust: "VeryLikely", is_best: false },
              { group_id: 99, trust: "Exact", is_best: true },
            ],
          },
        ];
        break;
      case "comparison_evidence":
        body = {
          left: { file_id: 1, timestamp_ms: 2000, thumbnail_revision: "syn-left" },
          right: { file_id: 2, timestamp_ms: 7000, thumbnail_revision: "syn-right" },
          kind: "learned_alignment",
          alignment: { left_end_ms: 5000, right_end_ms: 10000, matched_scenes: 3, clip_scenes: 4 },
          segments: [
            {
              left_start_ms: 2000,
              left_end_ms: 5000,
              right_start_ms: 7000,
              right_end_ms: 10000,
              matched_scenes: 3,
              total_scenes: 4,
              intro_outro: false,
            },
          ],
          summary: {
            picture_source: "learned",
            matched_scenes: 3,
            total_scenes: 4,
            audio_status: "confirmed",
            audio_similarity_x1000: 890,
            continuity: "continuous",
            max_gap_ms: 0,
            static_background_caution: false,
          },
          differing_scenes: [],
        };
        break;
      case "folder_stats": body = folders; break;
      case "failed_tasks":
        body = [
          {
            task_id: 101,
            path: `${LONG_DIR}/${LONG_FILE_A}`,
            reason: "ffmpeg decode failed: corrupt bitstream at packet 48192",
            attempts: 3,
          },
        ];
        break;
      case "list_missing_holds":
        body = [
          {
            dir_key: "dir-1",
            dir_path: `${LONG_DIR}/offline_usb_drive_volume`,
            file_count: 142,
            revision: 1,
            first_seen_at: nowSec - 7200,
            last_seen_at: nowSec - 600,
            last_online_at: nowSec - 86400,
          },
        ];
        break;
      case "list_redownloads":
        body = [
          {
            file_id: 501,
            path: `${LONG_DIR}/${LONG_FILE_A}`,
            size_bytes: 1_890_000_000,
            deleted_at: nowSec - 86400,
            deleted_path: `/synthetic/old_archive/${LONG_FILE_B}`,
          },
        ];
        break;
      case "count_redownloads": body = 1; break;
      case "list_directories":
        body = {
          base_path: "/synthetic",
          current_path: `${LONG_DIR}`,
          parent_path: "/synthetic/very/deeply/nested",
          exists: true,
          readable: true,
          error: null,
          entries: [
            { name: "extremely_long_subdirectory_name_for_responsive_layout_check", path: `${LONG_DIR}/extremely_long_subdirectory_name_for_responsive_layout_check`, has_subdirs: true },
          ],
        };
        break;
      case "list_hwaccel_devices": body = []; break;
      case "operation_artifact_list": body = []; break;
    }
    await route.fulfill({ json: body });
  });
}

async function assertNoHorizontalOverflow(page: Page, contextLabel: string): Promise<void> {
  const result = await page.evaluate(() => {
    const vw = window.innerWidth;
    const docScroll = document.documentElement.scrollWidth;
    const offenders: string[] = [];

    for (const el of document.querySelectorAll("*")) {
      if (!(el instanceof HTMLElement)) continue;
      if (el.classList.contains("sr-only") || el.classList.contains("splitter")) continue;
      const style = getComputedStyle(el);
      if (style.display === "none" || style.visibility === "hidden") continue;
      const rect = el.getBoundingClientRect();
      if (rect.width === 0 || rect.height === 0) continue;

      const isIntentionalHScroll = style.overflowX === "auto" || style.overflowX === "scroll";
      const isEllipsis = style.textOverflow === "ellipsis" && style.whiteSpace === "nowrap";
      const isScrollableField = el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement;

      if (!isIntentionalHScroll && !isEllipsis && !isScrollableField && el.scrollWidth - el.clientWidth > 2) {
        offenders.push(`clip:<${el.tagName.toLowerCase()} class="${el.className}"> ${Math.round(el.scrollWidth)}>${Math.round(el.clientWidth)}`);
      }

      if (rect.right > vw + 1.5 && rect.left < vw) {
        let p = el.parentElement;
        let insideHScroll = false;
        while (p) {
          const ps = getComputedStyle(p);
          if (ps.overflowX === "auto" || ps.overflowX === "scroll") {
            insideHScroll = true;
            break;
          }
          p = p.parentElement;
        }
        if (!insideHScroll) {
          offenders.push(`right:<${el.tagName.toLowerCase()} class="${el.className}"> ${Math.round(rect.right)}>${vw}`);
        }
      }
    }

    return { vw, docScroll, offenders: offenders.slice(0, 10) };
  });

  expect(result.docScroll, `${contextLabel}: documentElement.scrollWidth (${result.docScroll}) > innerWidth (${result.vw})`).toBeLessThanOrEqual(result.vw);
  expect(result.offenders, `${contextLabel}: overflowing/clipped elements:\n${result.offenders.join("\n")}`).toEqual([]);
}

const VIEWPORTS = [
  { name: "phone-320", width: 320, height: 568 },
  { name: "phone-360", width: 360, height: 740 },
  { name: "phone-390", width: 390, height: 844 },
  { name: "phone-landscape-740", width: 740, height: 360 },
  { name: "tablet-768", width: 768, height: 1024 },
  { name: "desktop-1280", width: 1280, height: 800 },
];

for (const vp of VIEWPORTS) {
  test.describe(`responsive ${vp.name} (${vp.width}x${vp.height})`, () => {
    test("review list, detail compare view, and delete dialog fit without horizontal overflow", async ({ page }) => {
      await page.setViewportSize({ width: vp.width, height: vp.height });
      await mockResponsiveRpc(page);

      await page.goto("/");
      await expect(page.locator(".card").first()).toBeVisible();
      await expect(page.getByTestId("review-search")).toBeVisible();
      await expect(page.getByTestId("review-sort")).toBeVisible();
      await assertNoHorizontalOverflow(page, `${vp.name} /`);

      // Open group detail (CompareView)
      await page.locator(".card").first().click();
      await expect(page.locator(".compare")).toBeVisible();
      await expect(page.getByTestId("compare-delete-trigger")).toBeVisible();
      await assertNoHorizontalOverflow(page, `${vp.name} / detail`);

      // Open DeleteDialog
      await page.getByTestId("compare-delete-trigger").click();
      await expect(page.locator(".dlg__content[open]")).toBeVisible();
      await assertNoHorizontalOverflow(page, `${vp.name} / delete-dialog`);
    });

    test("dashboard, failures accordion, and missing holds dialog fit without horizontal overflow", async ({ page }) => {
      await page.setViewportSize({ width: vp.width, height: vp.height });
      await mockResponsiveRpc(page);

      await page.goto("/dashboard");
      await expect(page.getByTestId("dashboard-status")).toBeVisible();
      await expect(page.getByTestId("dashboard-folders")).toBeVisible();
      await assertNoHorizontalOverflow(page, `${vp.name} /dashboard`);

      // Expand failures accordion
      await page.locator(".failures__toggle").click();
      await expect(page.locator(".failures__list")).toBeVisible();
      await assertNoHorizontalOverflow(page, `${vp.name} /dashboard failures`);

      // Open MissingHoldsDialog
      await page.getByTestId("missing-hold-notice").click();
      await expect(page.getByTestId("missing-holds-dialog")).toBeVisible();
      await assertNoHorizontalOverflow(page, `${vp.name} /dashboard missing-holds`);
    });

    test("options, folder picker modal, and redownloads fit without horizontal overflow", async ({ page }) => {
      await page.setViewportSize({ width: vp.width, height: vp.height });
      await mockResponsiveRpc(page);

      await page.goto("/options");
      // The mocked long folder path and exclude rule, not the default "$RECYCLE.BIN" entry alone.
      await expect(page.locator("#library .opt-list li", { hasText: "primary_videos_archive" })).toBeVisible();
      await expect(page.getByText("very_long_exclude_pattern_for_temporary_transcode_files_*")).toBeVisible();
      await assertNoHorizontalOverflow(page, `${vp.name} /options`);

      // Open FolderPickerModal
      await page.locator("#library .opt-row button").first().click();
      await expect(page.locator(".fpm-modal[open]")).toBeVisible();
      await expect(page.locator(".fpm-list li").first()).toBeVisible();
      await assertNoHorizontalOverflow(page, `${vp.name} /options folder-picker`);

      // Navigate to /redownloads
      await page.goto("/redownloads");
      await expect(page.getByTestId("redownload-delete-selected")).toBeVisible();
      await assertNoHorizontalOverflow(page, `${vp.name} /redownloads`);
    });
  });
}

test.describe("responsive regressions (2026-12-11 consensus)", () => {
  test("HIGH-1: review splitter re-clamps on viewport shrink and collapses cleanly", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await mockResponsiveRpc(page);
    await page.goto("/");
    await page.locator(".card").first().click();
    await expect(page.locator(".compare")).toBeVisible();

    const splitter = page.locator("#review-splitter");
    const box = await splitter.boundingBox();
    expect(box).toBeTruthy();
    // Drag splitter right to ~540px list width on 1280px viewport.
    const startX = box!.x + box!.width / 2;
    const startY = box!.y + box!.height / 2;
    await page.mouse.move(startX, startY);
    await page.mouse.down();
    await page.mouse.move(224 + 540, startY, { steps: 5 });
    await page.mouse.up();

    for (const width of [900, 861, 860]) {
      await page.setViewportSize({ width, height: 800 });
      await expect.poll(
        async () => {
          const metrics = await page.evaluate(() => {
            const main = document.querySelector(".shell__main") as HTMLElement;
            const closeBtn = document.querySelector(".compare__close") as HTMLElement;
            return {
              vw: window.innerWidth,
              mainScrollW: main.scrollWidth,
              mainClientW: main.clientWidth,
              closeRight: closeBtn.getBoundingClientRect().right,
            };
          });
          return {
            vwMatches: metrics.vw === width,
            mainOverflow: Math.max(0, metrics.mainScrollW - (metrics.mainClientW + 1)),
            closeOverflow: Math.max(0, metrics.closeRight - (metrics.vw + 1)),
          };
        },
        { message: `width ${width}: splitter did not re-clamp without overflow` },
      ).toEqual({
        vwMatches: true,
        mainOverflow: 0,
        closeOverflow: 0,
      });
    }
  });

  test("HIGH-2 + MED-6: ClusterCard thumbnails stay >= 44px and badges stay bounded inside 140px", async ({ page }) => {
    await mockResponsiveRpc(page);
    await page.route("**/api/rpc/list_clusters", async (route) => {
      await route.fulfill({
        json: [
          {
            ...CLUSTERS[0],
            member_trust_levels: ["Exact", "VeryLikely", "Possible"],
            members: [
              ...CLUSTERS[0].members,
              {
                ...CLUSTERS[0].members[0],
                trust: "Exact",
                file: { ...CLUSTERS[0].members[0].file, file_id: 4, is_best: false },
              },
            ],
          },
        ],
      });
    });

    for (const vp of [
      { width: 390, height: 844 },
      { width: 480, height: 800 },
      { width: 721, height: 800 },
      { width: 840, height: 800 },
    ]) {
      await page.setViewportSize(vp);
      await page.goto("/");
      await expect(page.locator(".card").first()).toBeVisible();
      const metrics = await page.evaluate(() => {
        const card = document.querySelector(".card") as HTMLElement;
        const meta = card.querySelector(".card__meta") as HTMLElement;
        const badges = card.querySelector(".card__badges") as HTMLElement;
        const visibleThumbs = Array.from(card.querySelectorAll<HTMLElement>(".card__thumb-item"))
          .filter((el) => getComputedStyle(el).display !== "none")
          .map((el) => el.getBoundingClientRect().width);
        const cardRect = card.getBoundingClientRect();
        const metaRect = meta.getBoundingClientRect();
        return {
          metaTopOverflow: cardRect.top - metaRect.top,
          metaBottomOverflow: metaRect.bottom - cardRect.bottom,
          badgesScrollW: badges.scrollWidth,
          badgesClientW: badges.clientWidth,
          badgesScrollH: badges.scrollHeight,
          badgesClientH: badges.clientHeight,
          minThumbW: Math.min(...visibleThumbs),
        };
      });
      expect(metrics.metaTopOverflow, `${vp.width}px top overflow`).toBeLessThanOrEqual(0.5);
      expect(metrics.metaBottomOverflow, `${vp.width}px bottom overflow`).toBeLessThanOrEqual(0.5);
      expect(metrics.badgesScrollW, `${vp.width}px badges horizontal clip`).toBeLessThanOrEqual(metrics.badgesClientW + 1);
      expect(metrics.badgesScrollH, `${vp.width}px badges vertical clip`).toBeLessThanOrEqual(metrics.badgesClientH + 1);
      expect(metrics.minThumbW, `${vp.width}px thumbnail width`).toBeGreaterThanOrEqual(44);
      if (vp.width <= 721) {
        await expect(page.locator(".card__badge-more").first()).toBeVisible();
      }
    }
  });

  test("HIGH-3: redownloads confirmation dialog wraps long filenames without horizontal overflow", async ({ page }) => {
    await mockResponsiveRpc(page);
    for (const vp of [
      { width: 360, height: 800 },
      { width: 390, height: 844 },
      { width: 1280, height: 800 },
    ]) {
      await page.setViewportSize(vp);
      await page.goto("/redownloads");
      await expect(page.locator(".row-actions button").last()).toBeVisible();
      await page.locator(".row-actions button").last().click();
      await expect(page.getByTestId("redownload-confirm-list")).toBeVisible();
      const itemMetrics = await page.evaluate(() => {
        const item = document.querySelector(".dlg__row") as HTMLElement;
        return { scrollW: item.scrollWidth, clientW: item.clientWidth };
      });
      expect(itemMetrics.scrollW, `${vp.width}px dialog item overflow`).toBeLessThanOrEqual(itemMetrics.clientW + 1);
      await assertNoHorizontalOverflow(page, `redownload-dlg ${vp.width}x${vp.height}`);
    }
  });

  test("MED-2 (HIGH): bulk bar stays single-row (<= 68px) with bottom scroll clearance", async ({ page }) => {
    await mockResponsiveRpc(page);
    for (const vp of [
      { width: 360, height: 800 },
      { width: 390, height: 844 },
      { width: 844, height: 390 },
    ]) {
      await page.setViewportSize(vp);
      await page.goto("/");
      await expect(page.getByTestId("cluster-select-checkbox").first()).toBeVisible();
      await page.getByTestId("cluster-select-checkbox").first().check();
      const bar = page.getByTestId("bulk-action-bar");
      await expect(bar).toBeVisible();
      const metrics = await page.evaluate(() => {
        const barEl = document.querySelector('[data-testid="bulk-action-bar"]') as HTMLElement;
        const scrollEl = document.querySelector('[data-testid="review-scroll"]') as HTMLElement;
        return {
          barHeight: barEl.getBoundingClientRect().height,
          scrollPadBottom: parseFloat(getComputedStyle(scrollEl).paddingBottom),
        };
      });
      expect(metrics.barHeight, `${vp.width}x${vp.height} bulk bar min height`).toBeGreaterThanOrEqual(44);
      expect(metrics.barHeight, `${vp.width}x${vp.height} bulk bar height`).toBeLessThanOrEqual(68);
      expect(metrics.scrollPadBottom, `${vp.width}x${vp.height} scroll clearance`).toBeGreaterThanOrEqual(72);
    }
  });

  test("HIGH-4b: 200% text-only zoom scales rem typography and VirtualList row height without clipping or overlap", async ({ page }) => {
    await mockResponsiveRpc(page);
    await page.route("**/api/rpc/list_clusters", async (route) => {
      await route.fulfill({
        json: [
          CLUSTERS[0],
          {
            ...CLUSTERS[0],
            cluster_id: 2,
            best_file_id: 11,
            group_best: [
              {
                group_id: 2,
                by_mode: {
                  archival: 11,
                  space_saving: 11,
                  max_quality: 11,
                  min_size: 12,
                  compatible: 11,
                  max_resolution: 11,
                },
                reason_by_mode: {
                  archival: "pixels",
                  space_saving: "pixels",
                  max_quality: "pixels",
                  min_size: "size",
                  compatible: "pixels",
                  max_resolution: "pixels",
                },
              },
            ],
            members: CLUSTERS[0].members.map((m, idx) => ({
              ...m,
              group_id: 2,
              file: { ...m.file, file_id: 11 + idx, is_best: idx === 0 },
            })),
          },
        ],
      });
    });

    for (const vp of [
      { width: 1280, height: 800 },
      { width: 390, height: 844 },
    ]) {
      await page.setViewportSize(vp);
      await page.goto("/");
      await expect(page.locator(".card")).toHaveCount(2);
      await page.addStyleTag({ content: "html { font-size: 200% !important; }" });
      const readZoomMetrics = () =>
        page.evaluate(() => {
          const bodyFontPx = parseFloat(getComputedStyle(document.body).fontSize);
          const cards = Array.from(document.querySelectorAll<HTMLElement>(".card"));
          const card0 = cards[0].getBoundingClientRect();
          const card1 = cards[1].getBoundingClientRect();
          const meta0 = (cards[0].querySelector(".card__meta") as HTMLElement).getBoundingClientRect();
          const brand = document.querySelector(".sidebar__brand") as HTMLElement | null;
          return {
            bodyFontPx,
            docScrollW: document.documentElement.scrollWidth,
            vw: window.innerWidth,
            card0H: card0.height,
            rowGap: card1.top - card0.bottom,
            metaTopOverflow: card0.top - meta0.top,
            metaBottomOverflow: meta0.bottom - card0.bottom,
            brandClip: brand ? brand.scrollWidth - brand.clientWidth : 0,
          };
        });
      await expect.poll(
        async () => {
          const m = await readZoomMetrics();
          return m.bodyFontPx >= 26 && m.card0H >= 240 && m.rowGap >= 0;
        },
        { message: `${vp.width}px 200% zoom did not scale card rows without overlap` },
      ).toBe(true);

      const metrics = await readZoomMetrics();
      expect(metrics.bodyFontPx, `${vp.width}px 200% body font-size`).toBeCloseTo(28, 0);
      expect(metrics.docScrollW, `${vp.width}px 200% doc overflow`).toBeLessThanOrEqual(metrics.vw);
      expect(metrics.card0H, `${vp.width}px 200% scaled card height`).toBeGreaterThanOrEqual(240);
      expect(metrics.rowGap, `${vp.width}px 200% rows must not overlap`).toBeGreaterThanOrEqual(0);
      expect(metrics.metaTopOverflow, `${vp.width}px 200% meta top clip`).toBeLessThanOrEqual(0.5);
      expect(metrics.metaBottomOverflow, `${vp.width}px 200% meta bottom clip`).toBeLessThanOrEqual(0.5);
      expect(metrics.brandClip, `${vp.width}px 200% sidebar brand clip`).toBeLessThanOrEqual(1);
    }
  });
});

test.describe("coarse-pointer touch regressions (HIGH-5 + MED-8)", () => {
  test.use({ hasTouch: true, isMobile: true });

  for (const vp of [
    { width: 390, height: 844 },
    { width: 768, height: 1024 },
    { width: 844, height: 390 },
  ]) {
    test(`touch targets >= 44x44 and tap status popover at ${vp.width}x${vp.height}`, async ({ page }) => {
      await page.setViewportSize(vp);
      await mockResponsiveRpc(page);

      await page.goto("/");
      await expect(page.locator(".card").first()).toBeVisible();

      const reviewTargets = await page.evaluate(() => {
        const selectors = [
          ".review__search",
          ".review__sort",
          ...(window.innerWidth > 720
            ? [".sidebar__toggle"]
            : [".sidebar__cmd", ".sidebar__status", "nav.sidebar__nav a.sidebar__link"]),
        ];
        return selectors.flatMap((sel) =>
          Array.from(document.querySelectorAll<HTMLElement>(sel)).map((el) => {
            const r = el.getBoundingClientRect();
            return { sel, w: r.width, h: r.height };
          }),
        );
      });
      for (const item of reviewTargets) {
        expect(item.w, `${vp.width}x${vp.height} ${item.sel} width`).toBeGreaterThanOrEqual(43.5);
        expect(item.h, `${vp.width}x${vp.height} ${item.sel} height`).toBeGreaterThanOrEqual(43.5);
      }

      if (vp.width <= 720) {
        const statusBtn = page.locator("button.sidebar__status");
        await statusBtn.click();
        await expect(statusBtn).toHaveAttribute("aria-expanded", "true");
        const tipBounds = await page.evaluate(() => {
          const tip = document.querySelector("#sidebar-status-tip") as HTMLElement;
          const r = tip.getBoundingClientRect();
          return { left: r.left, right: r.right, width: r.width, vw: window.innerWidth };
        });
        expect(tipBounds.width).toBeGreaterThan(0);
        expect(tipBounds.left).toBeGreaterThanOrEqual(0);
        expect(tipBounds.right).toBeLessThanOrEqual(tipBounds.vw + 1);
        await page.keyboard.press("Escape");
        await expect(statusBtn).toHaveAttribute("aria-expanded", "false");
      }

      // Open BulkDeleteDialog and verify .dlg__exclude-btn touch size (conflict mocked on file_id 2)
      await page.getByTestId("cluster-select-checkbox").first().check();
      await page.getByTestId("bulk-delete-trash").click();
      await expect(page.getByTestId("bulk-exclude-conflicts")).toBeVisible();
      const bulkBtn = await page.getByTestId("bulk-exclude-conflicts").boundingBox();
      expect(bulkBtn!.width, `${vp.width}x${vp.height} .dlg__exclude-btn width`).toBeGreaterThanOrEqual(43.5);
      expect(bulkBtn!.height, `${vp.width}x${vp.height} .dlg__exclude-btn height`).toBeGreaterThanOrEqual(43.5);
      await page.keyboard.press("Escape");

      // Open CompareView and verify touch targets
      await page.locator(".card").first().click();
      await expect(page.locator(".compare")).toBeVisible();
      const compareTargets = await page.evaluate(() => {
        return [".member__keep-only", ".compare__step-btn"].map((sel) => {
          const el = document.querySelector(sel) as HTMLElement;
          const r = el.getBoundingClientRect();
          return { sel, w: r.width, h: r.height };
        });
      });
      for (const item of compareTargets) {
        expect(item.w, `${vp.width}x${vp.height} ${item.sel} width`).toBeGreaterThanOrEqual(43.5);
        expect(item.h, `${vp.width}x${vp.height} ${item.sel} height`).toBeGreaterThanOrEqual(43.5);
      }

      // Dashboard coarse targets
      await page.goto("/dashboard");
      await expect(page.getByTestId("partial-skipped-toggle")).toBeVisible();
      const dashTargets = await page.evaluate(() => {
        return [".dash__breakdown-btn", ".panel__link"].map((sel) => {
          const el = document.querySelector(sel) as HTMLElement;
          const r = el.getBoundingClientRect();
          return { sel, w: r.width, h: r.height };
        });
      });
      for (const item of dashTargets) {
        expect(item.w, `${vp.width}x${vp.height} ${item.sel} width`).toBeGreaterThanOrEqual(43.5);
        expect(item.h, `${vp.width}x${vp.height} ${item.sel} height`).toBeGreaterThanOrEqual(43.5);
      }
    });
  }
});

test.describe("mobile bottom navigation bar (<= 720px)", () => {
  test("keeps desktop sidebar navigation intact at 1280x800", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await mockResponsiveRpc(page);
    await page.goto("/");
    await expect(page.locator(".card").first()).toBeVisible();

    const metrics = await page.evaluate(() => {
      const nav = document.querySelector("nav.sidebar__nav") as HTMLElement;
      const rect = nav.getBoundingClientRect();
      const style = getComputedStyle(nav);
      const clearance = getComputedStyle(document.documentElement)
        .getPropertyValue("--mobile-nav-clearance")
        .trim();
      return {
        position: style.position,
        left: rect.left,
        right: rect.right,
        bottom: rect.bottom,
        vh: window.innerHeight,
        clearance,
      };
    });
    expect(metrics.position).not.toBe("fixed");
    expect(metrics.left).toBeLessThan(60);
    expect(metrics.right).toBeLessThan(340);
    expect(metrics.bottom).toBeLessThan(metrics.vh - 100);
    expect(metrics.clearance).toBe("0px");
    await expect(page.locator(".sidebar__toggle")).toBeVisible();
  });

  for (const vp of [
    { name: "phone-320", width: 320, height: 568 },
    { name: "phone-390", width: 390, height: 844 },
  ]) {
    test(`bottom nav geometry, touch targets, aria-current, and keyboard nav at ${vp.name}`, async ({ page }) => {
      await page.setViewportSize({ width: vp.width, height: vp.height });
      await mockResponsiveRpc(page);
      await page.goto("/");
      await expect(page.locator(".card").first()).toBeVisible();

      // Single semantic <nav> landmark fixed to the bottom of the viewport
      const nav = page.getByRole("navigation", { name: "주 메뉴" });
      await expect(nav).toHaveCount(1);
      await expect(nav).toBeVisible();

      // Top bar keeps brand and command palette trigger accessible even at 320px
      await expect(page.getByTestId("command-palette-trigger")).toBeVisible();

      const layout = await page.evaluate(() => {
        const navEl = document.querySelector("nav.sidebar__nav") as HTMLElement;
        const mainEl = document.querySelector("main#main-content") as HTMLElement;
        const navStyle = getComputedStyle(navEl);
        const navRect = navEl.getBoundingClientRect();
        const mainRect = mainEl.getBoundingClientRect();
        const scrollPadBottom = parseFloat(getComputedStyle(document.documentElement).scrollPaddingBottom);
        const links = Array.from(navEl.querySelectorAll<HTMLAnchorElement>("a.sidebar__link")).map((a) => {
          const r = a.getBoundingClientRect();
          return {
            href: a.getAttribute("href"),
            ariaCurrent: a.getAttribute("aria-current"),
            w: r.width,
            h: r.height,
          };
        });
        return {
          position: navStyle.position,
          navTop: navRect.top,
          navBottom: navRect.bottom,
          navLeft: navRect.left,
          navRight: navRect.right,
          navHeight: navRect.height,
          mainBottom: mainRect.bottom,
          vw: window.innerWidth,
          vh: window.innerHeight,
          scrollPadBottom,
          links,
        };
      });

      expect(layout.position).toBe("fixed");
      expect(layout.navLeft).toBeLessThanOrEqual(1);
      expect(layout.navRight).toBeGreaterThanOrEqual(layout.vw - 1);
      expect(Math.abs(layout.navBottom - layout.vh)).toBeLessThanOrEqual(1);
      expect(layout.mainBottom, "main content must end above the fixed bottom bar").toBeLessThanOrEqual(layout.navTop + 1);
      expect(layout.scrollPadBottom).toBeGreaterThanOrEqual(layout.navHeight - 1);

      expect(layout.links).toHaveLength(3);
      for (const link of layout.links) {
        expect(link.w, `${link.href} width >= 44px`).toBeGreaterThanOrEqual(44);
        expect(link.h, `${link.href} height >= 44px`).toBeGreaterThanOrEqual(44);
      }
      expect(layout.links.find((l) => l.href === "/")?.ariaCurrent).toBe("page");
      expect(layout.links.find((l) => l.href === "/dashboard")?.ariaCurrent).toBeNull();
      expect(layout.links.find((l) => l.href === "/options")?.ariaCurrent).toBeNull();

      // Keyboard navigation via focus + Enter on native links
      const dashLink = nav.locator('a[href="/dashboard"]');
      await dashLink.focus();
      await expect(dashLink).toBeFocused();
      await page.keyboard.press("Enter");
      await expect(page).toHaveURL(/\/dashboard$/);
      await expect(dashLink).toHaveAttribute("aria-current", "page");
      await expect(nav.locator('a[href="/"]')).not.toHaveAttribute("aria-current", "page");

      const optLink = nav.locator('a[href="/options"]');
      await optLink.focus();
      await expect(optLink).toBeFocused();
      await page.keyboard.press("Enter");
      await expect(page).toHaveURL(/\/options$/);
      await expect(optLink).toHaveAttribute("aria-current", "page");

      // Sub-route (/redownloads) marks dashboard with aria-current="location"
      await page.goto("/redownloads");
      await expect(dashLink).toHaveAttribute("aria-current", "location");
    });
  }

  test("bottom bar does not obscure bulk CTA, compare footer CTA, dialogs, command palette, or toasts at 390x844", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await mockResponsiveRpc(page);
    await page.goto("/");
    await expect(page.locator(".card").first()).toBeVisible();

    // 1. Bulk action CTA bar sits strictly above the bottom nav bar
    await page.getByTestId("cluster-select-checkbox").first().check();
    await expect(page.getByTestId("bulk-action-bar")).toBeVisible();
    const bulkCheck = await page.evaluate(() => {
      const navRect = (document.querySelector("nav.sidebar__nav") as HTMLElement).getBoundingClientRect();
      const bulkRect = (document.querySelector('[data-testid="bulk-action-bar"]') as HTMLElement).getBoundingClientRect();
      return { bulkBottom: bulkRect.bottom, navTop: navRect.top };
    });
    expect(bulkCheck.bulkBottom).toBeLessThanOrEqual(bulkCheck.navTop + 1);
    await page.getByTestId("cluster-select-checkbox").first().uncheck();

    // 2. CompareView fixed footer CTA sits strictly above the bottom nav bar
    await page.locator(".card").first().click();
    await expect(page.getByTestId("compare-delete-trigger")).toBeVisible();
    const compareCheck = await page.evaluate(() => {
      const navRect = (document.querySelector("nav.sidebar__nav") as HTMLElement).getBoundingClientRect();
      const footRect = (document.querySelector(".compare__foot") as HTMLElement).getBoundingClientRect();
      const btnRect = (document.querySelector('[data-testid="compare-delete-trigger"]') as HTMLElement).getBoundingClientRect();
      return { footBottom: footRect.bottom, btnBottom: btnRect.bottom, navTop: navRect.top };
    });
    expect(compareCheck.footBottom).toBeLessThanOrEqual(compareCheck.navTop + 1);
    expect(compareCheck.btnBottom).toBeLessThanOrEqual(compareCheck.navTop + 1);

    // 3. DeleteDialog opens in top layer above the bottom bar
    await page.getByTestId("compare-delete-trigger").click();
    const deleteDialog = page.locator("dialog.dlg__content[open]");
    await expect(deleteDialog).toBeVisible();
    const dialogHit = await page.evaluate(() => {
      const dlg = document.querySelector("dialog.dlg__content[open]") as HTMLElement;
      const r = dlg.getBoundingClientRect();
      const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return hit !== null && dlg.contains(hit);
    });
    expect(dialogHit).toBe(true);
    await page.keyboard.press("Escape");
    await expect(deleteDialog).toHaveCount(0);

    // 4. CommandPalette opens via top-bar trigger in top layer above the bottom bar
    await page.getByTestId("command-palette-trigger").click();
    const palette = page.getByTestId("command-palette");
    await expect(palette).toBeVisible();
    const paletteHit = await page.evaluate(() => {
      const dlg = document.querySelector('[data-testid="command-palette"]') as HTMLElement;
      const r = dlg.getBoundingClientRect();
      const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return hit !== null && dlg.contains(hit);
    });
    expect(paletteHit).toBe(true);
    await page.keyboard.press("Escape");
    await expect(palette).toBeHidden();

    // 5. ErrorToast sits above the bottom bar without overlapping it
    await page.evaluate(() => {
      window.dispatchEvent(new ErrorEvent("error", { message: "synthetic toast clearance check" }));
    });
    const toast = page.getByTestId("error-toast").first();
    await expect(toast).toBeVisible();
    const toastCheck = await page.evaluate(() => {
      const navRect = (document.querySelector("nav.sidebar__nav") as HTMLElement).getBoundingClientRect();
      const toastRect = (document.querySelector('[data-testid="error-toast"]') as HTMLElement).getBoundingClientRect();
      return { toastBottom: toastRect.bottom, navTop: navRect.top };
    });
    expect(toastCheck.toastBottom, "toast must stay above the mobile bottom bar").toBeLessThanOrEqual(toastCheck.navTop + 1);
  });

  test("AG-3, AG-5, AG-6, AG-11: phone touch targets >=44px, CommandPalette input >=16px, cross-route policy cleanup, and toast re-promotion above modal", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await mockResponsiveRpc(page);
    await page.goto("/dashboard");
    await expect(page.locator("h1.page-title")).toBeVisible();

    // AG-5 & AG-6: open CommandPalette on phone (fine pointer) and verify input font-size >= 16px and controls >= 44px
    await page.getByTestId("command-palette-trigger").click();
    const palette = page.getByTestId("command-palette");
    await expect(palette).toBeVisible();

    const paletteMetrics = await page.evaluate(() => {
      const input = document.querySelector('[data-testid="command-palette-input"]') as HTMLElement;
      const item = document.querySelector('[data-testid="cmd-item-action-policy-cleanup"]') as HTMLElement;
      const navLink = document.querySelector('nav.sidebar__nav a') as HTMLElement;
      return {
        inputFontSize: parseFloat(getComputedStyle(input).fontSize),
        itemHeight: item.getBoundingClientRect().height,
        navHeight: navLink.getBoundingClientRect().height,
      };
    });
    expect(paletteMetrics.inputFontSize, "CommandPalette input font-size must be >= 16px on phone").toBeGreaterThanOrEqual(16);
    expect(paletteMetrics.itemHeight, "CommandPalette item must be >= 44px on phone").toBeGreaterThanOrEqual(44);
    expect(paletteMetrics.navHeight, "Bottom nav link must be >= 44px on phone").toBeGreaterThanOrEqual(44);

    // AG-3: trigger policy cleanup from /dashboard -> navigates to / and opens BulkDeleteDialog after clusters load
    await page.getByTestId("cmd-item-action-policy-cleanup").click();
    await expect(page).toHaveURL(/\/$/);
    const bulkDialog = page.locator("dialog.dlg__content[open]");
    await expect(bulkDialog).toBeVisible();
    await expect(bulkDialog.getByTestId("bulk-policy-select")).toBeVisible();

    const policySelectHeight = await page.evaluate(() => {
      const el = document.querySelector('[data-testid="bulk-policy-select"]') as HTMLElement;
      return el.getBoundingClientRect().height;
    });
    expect(policySelectHeight, "Policy select must be >= 44px on phone").toBeGreaterThanOrEqual(44);

    await page.keyboard.press("Escape");
    await expect(bulkDialog).toHaveCount(0);

    // AG-11: toast already open -> open modal dialog -> dispatch new error -> toast re-promotes above modal
    await page.evaluate(() => {
      window.dispatchEvent(new ErrorEvent("error", { message: "first synthetic error" }));
    });
    await expect(page.getByTestId("error-toast").first()).toBeVisible();

    await page.getByTestId("open-policy-bulk-cleanup").click();
    await expect(bulkDialog).toBeVisible();

    await page.evaluate(() => {
      const stack = document.querySelector(".toast-stack") as HTMLElement | null;
      (window as unknown as { __toastRePromoted?: string[] }).__toastRePromoted = [];
      stack?.addEventListener("beforetoggle", (ev) => {
        const te = ev as ToggleEvent;
        (window as unknown as { __toastRePromoted?: string[] }).__toastRePromoted?.push(
          `${te.oldState}->${te.newState}`,
        );
      });
      window.dispatchEvent(new ErrorEvent("error", { message: "second synthetic error above modal" }));
    });
    const secondToast = page.getByTestId("error-toast").filter({ hasText: "second synthetic error above modal" });
    await expect(secondToast).toBeVisible();

    const toastState = await page.evaluate(() => {
      const stack = document.querySelector(".toast-stack") as HTMLElement | null;
      const toasts = document.querySelectorAll<HTMLElement>('[data-testid="error-toast"]');
      const last = toasts[toasts.length - 1];
      const r = last.getBoundingClientRect();
      const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return {
        popoverOpen: stack?.matches(":popover-open") ?? false,
        transitions: (window as unknown as { __toastRePromoted?: string[] }).__toastRePromoted ?? [],
        hitTag: hit?.tagName ?? null,
        hitClass: hit?.className ?? null,
        inStack: hit !== null && stack !== null && stack.contains(hit),
        rect: { top: r.top, bottom: r.bottom, left: r.left, right: r.right },
      };
    });
    expect(toastState.popoverOpen, `toast popover must remain open: ${JSON.stringify(toastState)}`).toBe(true);
    expect(
      toastState.transitions,
      `toast stack must hide and re-show popover to re-promote above modal: ${JSON.stringify(toastState)}`,
    ).toEqual(["open->closed", "closed->open"]);
  });
});
