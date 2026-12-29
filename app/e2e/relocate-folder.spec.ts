import AxeBuilder from "@axe-core/playwright";
import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";

const VIEWPORTS = [
  { name: "1280x800", width: 1280, height: 800 },
  { name: "390x844", width: 390, height: 844 },
] as const;

for (const viewport of VIEWPORTS) {
  test.describe(`Folder relocation UI (${viewport.name})`, () => {
    test("previews, handles refusal, applies relocation, and passes a11y", async ({
      page,
    }, testInfo) => {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });

      const oldFolder = "/synthetic/offline-drive/videos";
      const onlineFolder = "/synthetic/still-online/videos";
      const newFolder = "/synthetic/mounted-drive/videos";
      let scanFolders = [oldFolder, "/synthetic/other-archive"];

      await page.route("**/api/rpc/*", async (route) => {
        const command = route.request().url().split("/").pop();
        const body = route.request().postDataJSON() ?? {};

        switch (command) {
          case "ping_daemon":
            await route.fulfill({ json: EXPECTED_PING });
            return;
          case "engine_status":
            await route.fulfill({
              json: {
                state: "running",
                matching: false,
                message: null,
                ffmpeg_available: true,
                db_accessible: true,
              },
            });
            return;
          case "get_settings":
            await route.fulfill({
              json: { ...wireSettings(), scan_folders: scanFolders },
            });
            return;
          case "daemon_progress":
            await route.fulfill({
              json: {
                pending: 0,
                running: 0,
                done: 12,
                failed: 0,
                run_state: "idle",
                groups_revision: 1,
              },
            });
            return;
          case "list_hwaccel_devices":
          case "operation_artifact_list":
          case "folder_stats":
            await route.fulfill({ json: [] });
            return;
          case "count_redownloads":
            await route.fulfill({ json: 0 });
            return;
          case "list_directories":
            await route.fulfill({
              json: {
                current_path: "/synthetic/mounted-drive",
                parent_path: "/synthetic",
                base_path: "/synthetic",
                entries: [
                  { name: "videos", path: newFolder, has_subdirs: false },
                ],
                exists: true,
                readable: true,
                error: null,
              },
            });
            return;
          case "relocate_folder": {
            const target = typeof body.new === "string" ? body.new : "";
            const apply = Boolean(body.apply);
            if (target === onlineFolder) {
              await route.fulfill({
                json: {
                  accepted: false,
                  detail: "the old folder is still reachable; the new one is a copy",
                  code: "RELOCATE_SOURCE_ONLINE",
                  params: {},
                },
              });
              return;
            }
            if (target === newFolder) {
              if (apply) {
                scanFolders = scanFolders.map((f) => (f === oldFolder ? newFolder : f));
              }
              await route.fulfill({
                json: {
                  accepted: true,
                  detail: "",
                  code: apply ? "RELOCATE_APPLIED" : "RELOCATE_PREVIEW",
                  params: { files: "18", staging: "2" },
                },
              });
              return;
            }
            await route.fulfill({
              json: {
                accepted: false,
                detail: "the new folder cannot be read",
                code: "RELOCATE_TARGET_UNREADABLE",
                params: {},
              },
            });
            return;
          }
          default:
            await route.fulfill({ json: [] });
        }
      });

      await page.goto("/options");
      await expect(page.getByText(oldFolder)).toBeVisible();

      const relocateButtons = page.getByTestId("relocate-folder-btn");
      await expect(relocateButtons).toHaveCount(2);
      await expect(relocateButtons.first()).toHaveText("위치 변경");

      // Screenshot 1: folder row with "위치 변경" next to remove.
      await page.screenshot({
        path: testInfo.outputPath(`relocate-row-${viewport.name}.png`),
      });

      // Open dialog for the first folder.
      await relocateButtons.first().click();
      const dialog = page.getByTestId("relocate-folder-dialog");
      await expect(dialog).toBeVisible();
      await expect(page.getByTestId("relocate-old-path")).toHaveText(oldFolder);

      // Verify refusal flow (Korean message, no raw code, no English detail).
      const pathInput = page.getByTestId("relocate-new-path-input");
      await pathInput.fill(onlineFolder);
      await page.getByTestId("relocate-check-btn").click();
      const refusal = page.getByTestId("relocate-error");
      await expect(refusal).toBeVisible();
      await expect(refusal).toContainText("기존 폴더에 아직 접근할 수 있습니다");
      await expect(refusal).not.toContainText("RELOCATE_");
      await expect(refusal).not.toContainText("reachable");
      await expect(page.getByTestId("relocate-apply-btn")).toBeDisabled();

      // Screenshot 2: refusal state.
      await page.screenshot({
        path: testInfo.outputPath(`relocate-refusal-${viewport.name}.png`),
      });

      // Pick new path using the existing FolderPickerModal.
      await page.getByTestId("relocate-browse-btn").click();
      await expect(page.getByRole("button", { name: "videos" })).toBeVisible();
      await page.getByRole("button", { name: "videos" }).click();
      await page.getByRole("button", { name: "이 폴더 선택" }).click();
      await expect(pathInput).toHaveValue(newFolder);

      // Run preview (apply=false).
      await page.getByTestId("relocate-check-btn").click();
      const preview = page.getByTestId("relocate-preview");
      await expect(preview).toBeVisible();
      await expect(preview).toContainText("파일 18개의 판단·그룹을 새 위치로 옮깁니다");
      await expect(page.getByTestId("relocate-apply-btn")).toBeEnabled();

      // Verify WCAG 2 A/AA accessibility on the open dialog in preview state.
      const a11y = await new AxeBuilder({ page })
        .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
        .analyze();
      expect(a11y.violations).toEqual([]);

      // Verify no horizontal overflow inside dialog or viewport.
      const overflow = await page.evaluate(
        () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
      );
      expect(overflow).toBeLessThanOrEqual(1);

      // Screenshot 3: preview state.
      await page.screenshot({
        path: testInfo.outputPath(`relocate-preview-${viewport.name}.png`),
      });

      // Apply relocation (apply=true): dialog closes, folder list refreshes.
      await page.getByTestId("relocate-apply-btn").click();
      await expect(dialog).not.toBeVisible();
      await expect(page.getByText(newFolder)).toBeVisible();
      await expect(page.getByText(oldFolder)).not.toBeVisible();
      await expect(page.getByTestId("save-status")).toContainText("폴더 위치 변경됨 (파일 18개)");

      // Screenshot 4: applied state with refreshed folder list.
      await page.screenshot({
        path: testInfo.outputPath(`relocate-applied-${viewport.name}.png`),
      });
    });
  });
}
