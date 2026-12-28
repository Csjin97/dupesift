import type { Page } from "@playwright/test";
import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";

// Regression tests for extreme long content, large member/group/folder counts, and large numbers
// across desktop (1280x800), phone (390x844), and short viewports.

const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64",
);

const LONG_DIR_NOSPACE =
  "/synthetic/archive_2026_extremely_deep_nested_directory_hierarchy_without_any_spaces_for_testing_ui_overflow_clipping_behavior_across_all_routes_and_dialogs_in_dupesift_media_library_volume_alpha_001/camera_roll_originals_backup_20261224";
const LONG_DIR_SPACES =
  "/synthetic/My Ultra Deep Media Archive Collection 2026/Vacation Recordings With Very Long Folder Names That Keep Going On And On Forever/Summer Trip Footage Backup Volume Number One Hundred Twenty Three/Raw Camera Files";
const LONG_FILE_NOSPACE_A =
  "20261224_ultra_long_unbroken_video_recording_filename_with_zero_spaces_and_hundreds_of_characters_to_stress_truncation_wrapping_flex_containers_and_dialogs_4k_uhd_60fps_hevc_10bit_hdr_master_copy_final_v001.mp4";
const LONG_FILE_NOSPACE_B =
  "20261224_ultra_long_unbroken_video_recording_filename_with_zero_spaces_and_hundreds_of_characters_to_stress_truncation_wrapping_flex_containers_and_dialogs_1080p_reencoded_h264_smaller_bitrate_copy_v002.mkv";
const LONG_FILE_SPACES =
  "2026 12 24 Extremely Long Video Recording File Name With Plenty Of Spaces Between Words To Verify Wrapping And Truncation Behavior In Cards Tables Toolbars And Confirmation Dialogs Master Cut Final Version 001.mp4";

function buildStressClusters() {
  const bigMembers = Array.from({ length: 65 }, (_, idx) => {
    const fileId = 1000 + idx;
    const isSpaced = idx % 2 === 1;
    const dir = isSpaced
      ? `${LONG_DIR_SPACES}/Copy Folder ${idx + 1}`
      : `${LONG_DIR_NOSPACE}/copy_variant_${String(idx + 1).padStart(3, "0")}`;
    const fname = idx === 0
      ? LONG_FILE_NOSPACE_A
      : isSpaced
        ? `${idx + 1} ${LONG_FILE_SPACES}`
        : `v${idx + 1}_${LONG_FILE_NOSPACE_B}`;
    return {
      trust: idx === 0 ? "Exact" : idx < 30 ? "VeryLikely" : "Possible",
      group_id: 987654321,
      extra_similar_count: idx === 1 ? 123456 : 0,
      file: {
        file_id: fileId,
        path: `${dir}/${fname}`,
        size_bytes: idx === 0 ? 987_654_321_098_765 : 123_456_789_012 + idx * 1_000_000_000,
        width: idx === 0 ? 7680 : 1920,
        height: idx === 0 ? 4320 : 1080,
        duration_ms: 18_000_000,
        bitrate_bps: idx === 0 ? 999_999_000 : 45_000_000,
        codec: idx % 2 === 0 ? "hevc_main10_hdr10plus" : "h264_high_profile",
        container: idx % 2 === 0 ? "matroska" : "mp4",
        is_best: idx === 0,
        thumbnail: null,
        thumbnail_revision: "stress-v1",
      },
    };
  });

  const bigCluster = {
    cluster_id: 987654321,
    origin: "learned",
    learned_grades: [{ file_a: 1000, file_b: 1001, grade: "NEEDS_REVIEW" }],
    representative_trust: "Possible",
    best_file_id: 1000,
    group_best: [
      {
        group_id: 987654321,
        by_mode: {
          archival: 1000,
          space_saving: 1001,
          max_quality: 1000,
          min_size: 1002,
          compatible: 1003,
          max_resolution: 1000,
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
    member_count: bigMembers.length,
    member_trust_levels: ["Exact", "VeryLikely", "Possible"],
    intro_outro: false,
    review_status: "Unreviewed",
    members: bigMembers,
  };

  const moreClusters = Array.from({ length: 39 }, (_, i) => {
    const cid = 900000 + i;
    const f1 = 20000 + i * 2;
    const f2 = f1 + 1;
    const trust = i % 3 === 0 ? "Exact" : i % 3 === 1 ? "VeryLikely" : "Possible";
    return {
      cluster_id: cid,
      origin: i % 3 === 0 ? "learned" : "phash",
      learned_grades: i % 3 === 0 ? [{ file_a: f1, file_b: f2, grade: "CONFIRMED" }] : [],
      representative_trust: trust,
      best_file_id: f1,
      group_best: [
        {
          group_id: cid,
          by_mode: {
            archival: f1,
            space_saving: f1,
            max_quality: f1,
            min_size: f2,
            compatible: f1,
            max_resolution: f1,
          },
          reason_by_mode: {
            archival: "size",
            space_saving: "size",
            max_quality: "size",
            min_size: "size",
            compatible: "size",
            max_resolution: "size",
          },
        },
      ],
      member_count: 2,
      member_trust_levels: [trust],
      intro_outro: false,
      review_status: "Unreviewed",
      members: [
        {
          trust,
          group_id: cid,
          extra_similar_count: 0,
          file: {
            file_id: f1,
            path: `${i % 2 === 0 ? LONG_DIR_NOSPACE : LONG_DIR_SPACES}/${LONG_FILE_NOSPACE_A}`,
            size_bytes: 50_000_000_000,
            width: 3840,
            height: 2160,
            duration_ms: 7_200_000,
            bitrate_bps: 35_000_000,
            codec: "hevc",
            container: "mp4",
            is_best: true,
            thumbnail: null,
            thumbnail_revision: "stress-v1",
          },
        },
        {
          trust,
          group_id: cid,
          extra_similar_count: 0,
          file: {
            file_id: f2,
            path: `${i % 2 === 0 ? LONG_DIR_NOSPACE : LONG_DIR_SPACES}/${LONG_FILE_SPACES}`,
            size_bytes: 25_000_000_000,
            width: 1920,
            height: 1080,
            duration_ms: 7_200_000,
            bitrate_bps: 15_000_000,
            codec: "h264",
            container: "mkv",
            is_best: false,
            thumbnail: null,
            thumbnail_revision: "stress-v1",
          },
        },
      ],
    };
  });

  return [bigCluster, ...moreClusters];
}

async function mockOverflowStressRpc(page: Page): Promise<void> {
  const nowSec = Math.floor(Date.now() / 1000);
  const clusters = buildStressClusters();
  const folders = Array.from({ length: 20 }, (_, i) => ({
    root_path:
      i % 2 === 0
        ? `${LONG_DIR_NOSPACE}/watched_root_${String(i + 1).padStart(2, "0")}`
        : `${LONG_DIR_SPACES}/Watched Folder Root Number ${i + 1}`,
    files_seen: 12_345_678 + i * 111_111,
    bytes_seen: 98_765_432_109_876 - i * 1_000_000_000_000,
    last_scan_at: nowSec - 3600 * (i + 1),
  }));
  const excludes = Array.from({ length: 15 }, (_, i) =>
    i % 2 === 0
      ? `**/${"very_long_unbroken_exclude_glob_pattern_segment_".repeat(5)}${i}_*`
      : `**/Exclude Folder Pattern With Spaces Number ${i} ${"Long Word ".repeat(18)}*`,
  );
  const settings = {
    ...wireSettings(),
    scan_folders: folders.map((f) => f.root_path),
    exclude_rules: excludes,
    learned_analysis_enabled: true,
    hwaccel_decode: true,
    gpu_inference: true,
  };
  const conflicts = Array.from({ length: 18 }, (_, i) => ({
    file_id: i === 0 ? 1001 : 20001 + (i - 1) * 2,
    path: `${LONG_DIR_NOSPACE}/conflict_${i}_${LONG_FILE_NOSPACE_B}`,
    memberships: [
      { group_id: i === 0 ? 987654321 : 900000 + i - 1, trust: "VeryLikely", is_best: false },
      { group_id: 777000 + i, trust: "Exact", is_best: true },
    ],
  }));

  await page.route("**/api/thumbnail/*", (route) =>
    route.fulfill({ status: 200, contentType: "image/png", body: PNG }),
  );
  await page.route("**/api/rpc/*", async (route) => {
    const command = route.request().url().split("/").pop();
    const req = route.request().postDataJSON() ?? {};
    let body: unknown = [];
    switch (command) {
      case "ping_daemon": body = EXPECTED_PING; break;
      case "engine_status": body = { state: "running", matching: false, message: null, ffmpeg_available: true, db_accessible: true }; break;
      case "get_settings": body = settings; break;
      case "daemon_progress":
        body = {
          pending: 12_345_678,
          running: 999_999,
          done: 987_654_321,
          failed: 123_456,
          run_state: "running",
          groups_revision: 1,
          missing_holds: 10,
          precise_phase: "unavailable",
          precise_pending: 87_654_321,
          precise_done: 12_345_678,
          precise_failed: 12_345,
          precise_paused: false,
          precise_unavailable_reason: `Model file missing at ${LONG_DIR_NOSPACE}/${LONG_FILE_NOSPACE_A}`,
          gpu_inference_fallback_reason: `DirectML adapter init failed for ${LONG_DIR_NOSPACE}/onnxruntime_directml_provider.dll`,
          scan_discovered: 999_999_999,
          cpu_usage_permille: 998,
          rss_bytes: 98_765_432_100,
          pending_bytes: 987_654_321_098_765,
          current_files: [
            `${LONG_DIR_NOSPACE}/${LONG_FILE_NOSPACE_A}`,
            `${LONG_DIR_SPACES}/${LONG_FILE_SPACES}`,
          ],
          partial_pending: 456_789,
          partial_running: 123,
          partial_done: 12_345_678,
          partial_skipped: { too_short: 987_654, black_frames: 123_456 },
          partial_failed: 45_678,
        };
        break;
      case "cluster_stats": body = { cluster_count: 999_999, reclaimable_bytes: 987_654_321_098_765 }; break;
      case "cluster_tab_counts":
        body = { all: 999_999, exact: 333_333, very_likely: 333_333, possible: 333_333, unreviewed: 888_888, hold: 55_555, done: 55_556 };
        break;
      case "list_clusters": {
        const offset = req.offset ?? 0;
        const limit = req.limit ?? 30;
        body = clusters.slice(offset, offset + limit);
        break;
      }
      case "partial_overlaps":
        body = Array.from({ length: 55 }, (_, i) => ({
          clip_file_id: 1001 + i,
          source_file_id: 1000,
          matched_scenes: 8,
          clip_scenes: 10,
          start_ms: (i % 10) * 120_000,
          end_ms: (i % 10) * 120_000 + 600_000,
          clip_start_ms: 0,
          clip_end_ms: 600_000,
          intro_outro: false,
        }));
        break;
      case "cross_group_conflicts": body = conflicts; break;
      case "comparison_evidence":
        body = {
          left: { file_id: 1000, timestamp_ms: 2000, thumbnail_revision: "stress-left" },
          right: { file_id: 1001, timestamp_ms: 7000, thumbnail_revision: "stress-right" },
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
            audio_similarity_x1000: 870,
            continuity: "continuous",
            max_gap_ms: 0,
            static_background_caution: false,
          },
          differing_scenes: [],
        };
        break;
      case "folder_stats": body = folders; break;
      case "failed_tasks":
        body = Array.from({ length: 20 }, (_, i) => ({
          task_id: 100 + i,
          path: i % 2 === 0 ? `${LONG_DIR_NOSPACE}/${LONG_FILE_NOSPACE_A}` : `${LONG_DIR_SPACES}/${LONG_FILE_SPACES}`,
          reason: `ffmpeg_decode_error_unbroken_token_${"x".repeat(220)} at packet 999999999`,
          attempts: 9999,
        }));
        break;
      case "list_missing_holds":
        body = Array.from({ length: 10 }, (_, i) => ({
          dir_key: `dir-${i}`,
          dir_path: i % 2 === 0 ? `${LONG_DIR_NOSPACE}/offline_drive_${i}` : `${LONG_DIR_SPACES}/Offline Drive ${i}`,
          file_count: 12_345_678,
          revision: 1,
          first_seen_at: nowSec - 7200,
          last_seen_at: nowSec - 600,
          last_online_at: nowSec - 86400,
        }));
        break;
      case "list_redownloads":
        body = Array.from({ length: 15 }, (_, i) => ({
          file_id: 500 + i,
          path: i % 2 === 0 ? `${LONG_DIR_NOSPACE}/${LONG_FILE_NOSPACE_A}` : `${LONG_DIR_SPACES}/${LONG_FILE_SPACES}`,
          size_bytes: 987_654_321_098,
          deleted_at: nowSec - 86400,
          deleted_path: `${LONG_DIR_NOSPACE}/deleted_old/${LONG_FILE_NOSPACE_B}`,
        }));
        break;
      case "count_redownloads": body = 15; break;
      case "list_directories":
        body = {
          base_path: LONG_DIR_NOSPACE,
          current_path: `${LONG_DIR_NOSPACE}/sub_level`,
          parent_path: LONG_DIR_NOSPACE,
          exists: true,
          readable: true,
          error: null,
          entries: Array.from({ length: 25 }, (_, i) => ({
            name: i % 2 === 0 ? `dir_${i}_${LONG_FILE_NOSPACE_A}` : `Folder ${i} ${LONG_FILE_SPACES}`,
            path: `${LONG_DIR_NOSPACE}/dir_${i}_${LONG_FILE_NOSPACE_A}`,
            has_subdirs: true,
          })),
        };
        break;
      case "list_hwaccel_devices":
        body = [{
          id: "dev-1",
          label: `GPU Adapter ${"VeryLongDeviceIdentifierWithoutSpaces".repeat(5)}`,
          available: false,
          reason: `Unavailable at ${LONG_DIR_NOSPACE}/renderD128`,
        }];
        break;
      case "operation_artifact_list":
        body = Array.from({ length: 10 }, (_, i) => ({
          artifact_id: `art-${i}`,
          kind: i % 2 === 0 ? "backup" : "original_archive",
          size_bytes: 98_765_432_100,
          cleanup_allowed: i % 2 === 0,
          blocked_reason: i % 2 === 0 ? null : "current_reference",
        }));
        break;
    }
    await route.fulfill({ json: body });
  });
}

async function assertNoLayoutClipping(page: Page, label: string): Promise<void> {
  const result = await page.evaluate(() => {
    const vw = window.innerWidth;
    const docScrollW = document.documentElement.scrollWidth;
    const offenders: string[] = [];

    for (const el of document.querySelectorAll("*")) {
      if (!(el instanceof HTMLElement)) continue;
      if (
        el.id === "svelte-announcer" ||
        el.classList.contains("sr-only") ||
        el.classList.contains("splitter") ||
        el.classList.contains("review__rem-probe")
      ) continue;
      if (el.closest("[hidden]")) continue;
      const closedDetails = el.closest("details:not([open])");
      if (closedDetails && el !== closedDetails && !el.closest("summary")) continue;

      const style = getComputedStyle(el);
      if (style.display === "none" || style.visibility === "hidden") continue;
      const rect = el.getBoundingClientRect();
      if (rect.width <= 1 && rect.height <= 1) continue;

      const isIntentionalHScroll = style.overflowX === "auto" || style.overflowX === "scroll";
      const isEllipsis = style.textOverflow === "ellipsis" && style.whiteSpace === "nowrap";
      const isField = el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement;

      if (!isIntentionalHScroll && !isEllipsis && !isField && el.scrollWidth - el.clientWidth > 2) {
        offenders.push(`clip:<${el.tagName.toLowerCase()} class="${el.className}"> ${Math.round(el.scrollWidth)}>${Math.round(el.clientWidth)}`);
      }

      if (isEllipsis && el.scrollWidth > el.clientWidth + 2) {
        let cur: HTMLElement | null = el;
        let hasTitle = false;
        while (cur) {
          if (cur.getAttribute("title")) {
            hasTitle = true;
            break;
          }
          cur = cur.parentElement;
        }
        if (!hasTitle && el.textContent?.trim()) {
          offenders.push(`no-title:<${el.tagName.toLowerCase()} class="${el.className}"> "${el.textContent.trim().slice(0, 32)}"`);
        }
      }
    }

    return { vw, docScrollW, offenders: offenders.slice(0, 10) };
  });

  expect(result.docScrollW, `${label}: horizontal page overflow`).toBeLessThanOrEqual(result.vw);
  expect(result.offenders, `${label}: clipped or untitled truncated elements:\n${result.offenders.join("\n")}`).toEqual([]);
}

const VIEWPORTS = [
  { name: "desktop-1280x800", width: 1280, height: 800 },
  { name: "phone-390x844", width: 390, height: 844 },
  { name: "short-1280x500", width: 1280, height: 500 },
  { name: "short-390x540", width: 390, height: 540 },
];

for (const vp of VIEWPORTS) {
  test.describe(`overflow stress ${vp.name}`, () => {
    test("review, bulk dialog, compare view, delete dialog, and command palette keep controls visible and scrollable", async ({ page }) => {
      await page.setViewportSize({ width: vp.width, height: vp.height });
      await mockOverflowStressRpc(page);

      await page.goto("/");
      await expect(page.locator(".card").first()).toBeVisible();
      await assertNoLayoutClipping(page, `${vp.name} /`);

      // Select all -> trust tabs must never crush vertically and vlist must remain usable
      await page.getByTestId("select-all-checkbox").check();
      await expect(page.getByTestId("bulk-action-bar")).toBeVisible();
      const reviewHeights = await page.evaluate(() => ({
        tabsH: document.querySelector(".review__tabs:not(.review__tabs--status)")!.getBoundingClientRect().height,
        vlistH: document.querySelector(".vlist")!.getBoundingClientRect().height,
      }));
      expect(reviewHeights.tabsH, `${vp.name}: trust tabs crushed`).toBeGreaterThanOrEqual(36);
      expect(reviewHeights.vlistH, `${vp.name}: virtual list crushed`).toBeGreaterThanOrEqual(140);
      await assertNoLayoutClipping(page, `${vp.name} / bulk`);

      // BulkDeleteDialog with 18 conflicts + expanded preview must not crush preview list
      await page.getByTestId("bulk-delete-trash").click();
      await expect(page.locator("dialog.dlg__content[open]")).toBeVisible();
      await page.locator(".dlg__toggle-btn").last().click();
      await expect(page.locator(".dlg__bulk-preview")).toBeVisible();
      const bulkPreviewH = await page.locator(".dlg__bulk-preview").evaluate((el) => el.getBoundingClientRect().height);
      expect(bulkPreviewH, `${vp.name}: .dlg__bulk-preview crushed`).toBeGreaterThanOrEqual(80);
      await assertNoLayoutClipping(page, `${vp.name} / bulk-dialog`);
      await page.keyboard.press("Escape");
      await page.getByTestId("select-all-checkbox").uncheck();

      // CompareView with 65 members + 55 overlaps: timeline stays bounded and delete dialog list never collapses
      await page.locator(".card").first().click();
      await expect(page.locator(".compare")).toBeVisible();
      await expect(page.getByTestId("compare-diff-toggle")).toBeVisible();
      const timelineH = await page.getByTestId("overlap-timeline").evaluate((el) => el.getBoundingClientRect().height);
      expect(timelineH, `${vp.name}: 55-overlap timeline must stay bounded`).toBeLessThanOrEqual(620);
      await assertNoLayoutClipping(page, `${vp.name} / compare`);

      await page.getByTestId("compare-delete-trigger").click();
      await expect(page.locator("dialog.dlg__content[open] .dlg__list")).toBeVisible();
      const deleteListH = await page.locator("dialog.dlg__content[open] .dlg__list").evaluate((el) => el.getBoundingClientRect().height);
      expect(deleteListH, `${vp.name}: DeleteDialog .dlg__list crushed`).toBeGreaterThanOrEqual(80);
      await assertNoLayoutClipping(page, `${vp.name} / delete-dialog`);
      await page.keyboard.press("Escape");

      // CommandPalette footer stays inside viewport with all commands AND long search query has title
      await page.getByTestId("command-palette-trigger").click();
      await expect(page.getByTestId("command-palette-input")).toBeVisible();
      const footRect = await page.locator(".cmd-palette__foot").evaluate((el) => el.getBoundingClientRect());
      expect(footRect.bottom, `${vp.name}: command palette footer pushed below viewport`).toBeLessThanOrEqual(vp.height + 1);
      await page.getByTestId("command-palette-input").fill(LONG_FILE_NOSPACE_A);
      await assertNoLayoutClipping(page, `${vp.name} / command-palette`);
      await page.keyboard.press("Escape");
    });

    test("dashboard, options (all tabs + folder picker), and redownloads stay unclipped with long paths and large numbers", async ({ page }) => {
      await page.setViewportSize({ width: vp.width, height: vp.height });
      await mockOverflowStressRpc(page);

      // Dashboard: 9-digit tile counters and 200+ char subphase reasons stay inside their cards
      await page.goto("/dashboard");
      await expect(page.getByTestId("dashboard-folders")).toBeVisible();
      await assertNoLayoutClipping(page, `${vp.name} /dashboard`);

      // Expand failures accordion
      await page.locator(".failures__toggle").click();
      await expect(page.locator(".failures__list")).toBeVisible();
      await assertNoLayoutClipping(page, `${vp.name} /dashboard failures`);

      // Options: Library + FolderPickerModal + Performance (long GPU fallback path inside opt-toggle)
      await page.goto("/options");
      await expect(page.locator("#library .opt-list li").first()).toBeVisible();
      await assertNoLayoutClipping(page, `${vp.name} /options library`);

      // FolderPickerModal with 200+ char basePath keeps directory list usable
      await page.locator("#library .opt-row button").first().click();
      await expect(page.locator(".fpm-modal[open]")).toBeVisible();
      const fpmBodyH = await page.locator(".fpm-body").evaluate((el) => el.getBoundingClientRect().height);
      expect(fpmBodyH, `${vp.name}: .fpm-body crushed`).toBeGreaterThanOrEqual(100);
      await assertNoLayoutClipping(page, `${vp.name} /options folder-picker`);
      await page.keyboard.press("Escape");

      // Performance tab with advanced details open (contains 200+ char fallback path)
      await page.locator("#tab-performance").click();
      const adv = page.locator("#panel-performance details.opt-advanced");
      if (!(await adv.evaluate((el: HTMLDetailsElement) => el.open))) {
        await adv.locator("summary").click();
      }
      await expect(page.getByTestId("gpu-inference-fallback")).toBeVisible();
      await assertNoLayoutClipping(page, `${vp.name} /options performance`);

      // Redownloads + confirmation dialog with 15 long files
      await page.goto("/redownloads");
      await expect(page.getByTestId("redownload-delete-selected")).toBeVisible();
      await assertNoLayoutClipping(page, `${vp.name} /redownloads`);
      await page.getByTestId("redownload-select-all").check();
      await page.getByTestId("redownload-delete-selected").click();
      await expect(page.getByTestId("redownload-confirm-list")).toBeVisible();
      const redownloadListH = await page.getByTestId("redownload-confirm-list").evaluate((el) => el.getBoundingClientRect().height);
      expect(redownloadListH, `${vp.name}: redownload confirm list crushed`).toBeGreaterThanOrEqual(80);
      await assertNoLayoutClipping(page, `${vp.name} /redownloads dialog`);
    });
  });
}
