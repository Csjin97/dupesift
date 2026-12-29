import AxeBuilder from "@axe-core/playwright";
import { test, expect, EXPECTED_PING } from "./fixtures";
import { wireSettings } from "./rpc-mock";

const VIEWPORTS = [
  { name: "1280x800", width: 1280, height: 800 },
  { name: "390x844", width: 390, height: 844 },
] as const;

const AXE_TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"];

for (const viewport of VIEWPORTS) {
  test.describe(`Backup restore & relocation suggestion (${viewport.name})`, () => {
    test("Options > Backups: lists backups, shows last result, previews with refusal/undoable checkbox, schedules and cancels restore", async ({
      page,
    }, testInfo) => {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });

      let pendingRestore: { name: string; requested_at: number } | null = null;
      const backups = [
        {
          name: "index-1700000300.db",
          kind: "after_delete",
          created_at: 1700000300,
          size_bytes: 3_145_728,
          schema_version: 5,
          restorable: true,
        },
        {
          name: "index-1700000200.db",
          kind: "before_update",
          created_at: 1700000200,
          size_bytes: 2_097_152,
          schema_version: 4,
          restorable: true,
        },
        {
          name: "before-restore-1700000100.db",
          kind: "before_restore",
          created_at: 1700000100,
          size_bytes: 1_048_576,
          schema_version: null,
          restorable: false,
        },
      ];
      const lastRestore = {
        name: "index-1700000150.db",
        ok: true,
        finished_at: 1700000180,
        before_restore: "before-restore-1700000100.db",
      };

      await page.route("**/api/rpc/*", async (route) => {
        const command = route.request().url().split("/").pop();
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
            await route.fulfill({ json: wireSettings() });
            return;
          case "daemon_progress":
            await route.fulfill({
              json: {
                pending: 0,
                running: 0,
                done: 10,
                failed: 0,
                run_state: "idle",
                groups_revision: 1,
              },
            });
            return;
          case "count_redownloads":
            await route.fulfill({ json: 0 });
            return;
          default:
            await route.fulfill({ json: [] });
        }
      });

      await page.route("**/api/bootstrap/backups", async (route) => {
        await route.fulfill({
          json: {
            backups,
            pending_restore: pendingRestore,
            last_restore: lastRestore,
          },
        });
      });

      await page.route("**/api/bootstrap/backups/preview", async (route) => {
        const body = route.request().postDataJSON() ?? {};
        if (body.name === "index-1700000200.db") {
          await route.fulfill({
            json: {
              name: body.name,
              backup: {
                schema_version: 4,
                files: 140,
                decisions: 22,
                folders: ["/synthetic/library", "/synthetic/archive"],
              },
              current: {
                schema_version: 5,
                files: 110,
                decisions: 15,
                folders: ["/synthetic/library", "/synthetic/temp"],
              },
              folders_added: ["/synthetic/archive"],
              folders_removed: ["/synthetic/temp"],
              needs_update: true,
              undoable_deletes: 3,
              refusal: null,
            },
          });
          return;
        }
        await route.fulfill({
          json: {
            name: body.name,
            backup: { schema_version: 5, files: 120, decisions: 18, folders: ["/synthetic/library"] },
            current: { schema_version: 5, files: 110, decisions: 15, folders: ["/synthetic/library"] },
            folders_added: [],
            folders_removed: [],
            needs_update: false,
            undoable_deletes: 0,
            refusal: { code: "restore.pending_deletes", params: { count: "2" } },
          },
        });
      });

      await page.route("**/api/bootstrap/backups/restore", async (route) => {
        const body = route.request().postDataJSON() ?? {};
        pendingRestore = { name: body.name, requested_at: 1700000500 };
        await route.fulfill({
          json: {
            name: body.name,
            backup: {
              schema_version: 4,
              files: 140,
              decisions: 22,
              folders: ["/synthetic/library", "/synthetic/archive"],
            },
            current: {
              schema_version: 5,
              files: 110,
              decisions: 15,
              folders: ["/synthetic/library", "/synthetic/temp"],
            },
            folders_added: ["/synthetic/archive"],
            folders_removed: ["/synthetic/temp"],
            needs_update: true,
            undoable_deletes: 3,
            refusal: null,
            restart_required: true,
          },
        });
      });

      await page.route("**/api/bootstrap/backups/cancel", async (route) => {
        pendingRestore = null;
        await route.fulfill({ json: { cancelled: true } });
      });

      await page.goto("/options#backups");
      const section = page.getByTestId("backups-section");
      await expect(section).toBeVisible();
      await expect(page.getByTestId("backup-row")).toHaveCount(3);
      await expect(page.getByTestId("last-restore-result")).toContainText("복원 완료");
      await expect(page.getByTestId("backup-restore-btn").nth(2)).toBeDisabled();

      await page.screenshot({
        path: testInfo.outputPath(`options-backups-${viewport.name}.png`),
      });

      // 1. Preview refusal (pending_deletes) disables apply
      await page.getByTestId("backup-restore-btn").nth(0).click();
      await expect(page.getByTestId("restore-preview-refusal")).toContainText("2건");
      await expect(page.getByTestId("restore-apply-btn")).toBeDisabled();
      await page.keyboard.press("Escape");
      await expect(page.getByTestId("restore-preview-dialog")).toBeHidden();

      // 2. Preview with counts, folder diff, needs_update, and undoable deletes checkbox
      await page.getByTestId("backup-restore-btn").nth(1).click();
      await expect(page.getByTestId("restore-preview-counts")).toBeVisible();
      await expect(page.getByTestId("preview-backup-files")).toHaveText("140");
      await expect(page.getByTestId("preview-current-files")).toHaveText("110");
      await expect(page.getByTestId("restore-folders-added")).toContainText("/synthetic/archive");
      await expect(page.getByTestId("restore-folders-removed")).toContainText("/synthetic/temp");
      await expect(page.getByTestId("restore-needs-update")).toBeVisible();
      await expect(page.getByTestId("restore-apply-btn")).toBeDisabled();

      const a11yPreview = await new AxeBuilder({ page }).withTags(AXE_TAGS).analyze();
      expect(a11yPreview.violations).toEqual([]);
      const overflowPreview = await page.evaluate(
        () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
      );
      expect(overflowPreview).toBeLessThanOrEqual(1);

      await page.screenshot({
        path: testInfo.outputPath(`restore-preview-${viewport.name}.png`),
      });

      // Check undoable deletes consent and apply -> restart notice
      await page.getByTestId("restore-accept-lost-undo").check();
      await expect(page.getByTestId("restore-apply-btn")).toBeEnabled();
      await page.getByTestId("restore-apply-btn").click();
      await expect(page.getByTestId("restore-restart-notice")).toBeVisible();

      await page.screenshot({
        path: testInfo.outputPath(`restore-scheduled-${viewport.name}.png`),
      });

      await page.getByTestId("restore-restart-close-btn").click();
      await expect(page.getByTestId("pending-restore-banner")).toBeVisible();
      await expect(page.getByTestId("pending-restore-banner")).toContainText("index-1700000200.db");

      // Cancel scheduled restore
      await page.getByTestId("cancel-restore-btn").click();
      await expect(page.getByTestId("pending-restore-banner")).toHaveCount(0);
      await expect(page.getByTestId("backups-status")).toContainText("취소");
    });

    test("Recovery screen (BootstrapGate) opens backups list and schedules restore without engine", async ({
      page,
    }, testInfo) => {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });

      let pendingRestore: { name: string; requested_at: number } | null = null;
      await page.route("**/api/bootstrap/state", (route) =>
        route.fulfill({
          json: {
            phase: "update_decision_recovery_required",
            plan_id: null,
            operation_id: null,
            allowed_choices: [],
            retry_available: false,
            code: "bootstrap.database_changed",
            params: {},
            message: "recovery required",
          },
        }),
      );
      await page.route("**/api/bootstrap/backups", (route) =>
        route.fulfill({
          json: {
            backups: [
              {
                name: "index-1700000000.db",
                kind: "before_update",
                created_at: 1700000000,
                size_bytes: 2_097_152,
                schema_version: 5,
                restorable: true,
              },
            ],
            pending_restore: pendingRestore,
            last_restore: null,
          },
        }),
      );
      await page.route("**/api/bootstrap/backups/preview", (route) =>
        route.fulfill({
          json: {
            name: "index-1700000000.db",
            backup: { schema_version: 5, files: 80, decisions: 9, folders: ["/synthetic/a"] },
            current: null,
            folders_added: ["/synthetic/a"],
            folders_removed: [],
            needs_update: false,
            undoable_deletes: 0,
            refusal: null,
          },
        }),
      );
      await page.route("**/api/bootstrap/backups/restore", (route) => {
        pendingRestore = { name: "index-1700000000.db", requested_at: 1700000100 };
        return route.fulfill({
          json: {
            name: "index-1700000000.db",
            backup: { schema_version: 5, files: 80, decisions: 9, folders: ["/synthetic/a"] },
            current: null,
            folders_added: ["/synthetic/a"],
            folders_removed: [],
            needs_update: false,
            undoable_deletes: 0,
            refusal: null,
            restart_required: true,
          },
        });
      });

      await page.goto("/");
      const openBtn = page.getByTestId("bootstrap-open-backups");
      await expect(openBtn).toBeVisible();
      await openBtn.click();
      await expect(page.getByTestId("backup-row")).toHaveCount(1);

      const a11yRecovery = await new AxeBuilder({ page }).withTags(AXE_TAGS).analyze();
      expect(a11yRecovery.violations).toEqual([]);
      const overflowRecovery = await page.evaluate(
        () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
      );
      expect(overflowRecovery).toBeLessThanOrEqual(1);

      await page.screenshot({
        path: testInfo.outputPath(`recovery-backups-${viewport.name}.png`),
      });

      await page.getByTestId("backup-restore-btn").click();
      await expect(page.getByTestId("preview-current-unreadable")).toBeVisible();
      await page.getByTestId("restore-apply-btn").click();
      await expect(page.getByTestId("restore-restart-notice")).toBeVisible();
    });

    test("Add folder calls suggest_relocation: yes opens prefilled RelocateFolderDialog, no/none/error do plain add", async ({
      page,
    }, testInfo) => {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });

      const oldFolder = "/synthetic/offline-drive/videos";
      const movedFolder = "/synthetic/new-drive/videos";
      const copyFolder = "/synthetic/second-copy/videos";
      const plainFolder = "/synthetic/brand-new/videos";
      let scanFolders = [oldFolder];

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
            await route.fulfill({ json: { ...wireSettings(), scan_folders: scanFolders } });
            return;
          case "set_settings": {
            const added: string[] = body.settings?.add_folders ?? [];
            scanFolders = [...scanFolders, ...added];
            await route.fulfill({ json: { ...wireSettings(), scan_folders: scanFolders } });
            return;
          }
          case "daemon_progress":
            await route.fulfill({
              json: {
                pending: 0,
                running: 0,
                done: 10,
                failed: 0,
                run_state: "idle",
                groups_revision: 1,
              },
            });
            return;
          case "suggest_relocation": {
            if (body.new === movedFolder || body.new === copyFolder) {
              await route.fulfill({
                json: {
                  accepted: true,
                  detail: "",
                  code: "RELOCATE_SUGGESTED",
                  params: { old: oldFolder, matched: "9", sampled: "10" },
                },
              });
              return;
            }
            if (body.new === plainFolder) {
              await route.fulfill({ status: 500, json: { error: "synthetic error" } });
              return;
            }
            await route.fulfill({
              json: {
                accepted: true,
                detail: "",
                code: "RELOCATE_NO_SUGGESTION",
                params: {},
              },
            });
            return;
          }
          case "relocate_folder": {
            if (body.apply) {
              scanFolders = scanFolders.map((f) => (f === oldFolder ? movedFolder : f));
            }
            await route.fulfill({
              json: {
                accepted: true,
                detail: "",
                code: body.apply ? "RELOCATE_APPLIED" : "RELOCATE_PREVIEW",
                params: { files: "19", staging: "0" },
              },
            });
            return;
          }
          case "count_redownloads":
            await route.fulfill({ json: 0 });
            return;
          default:
            await route.fulfill({ json: [] });
        }
      });

      await page.goto("/options");
      const input = page.locator("#new-folder-input");
      const addBtn = page.locator("#library .btn--add").first();

      // 1. Suggestion -> No -> plain add unchanged
      await input.fill(copyFolder);
      await addBtn.click();
      await expect(page.getByTestId("relocate-suggestion-dialog")).toBeVisible();
      await expect(page.getByTestId("relocate-suggest-question")).toContainText(oldFolder);
      await expect(page.getByTestId("relocate-suggest-question")).toContainText(copyFolder);

      const a11ySuggest = await new AxeBuilder({ page }).withTags(AXE_TAGS).analyze();
      expect(a11ySuggest.violations).toEqual([]);
      const overflowSuggest = await page.evaluate(
        () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
      );
      expect(overflowSuggest).toBeLessThanOrEqual(1);

      await page.screenshot({
        path: testInfo.outputPath(`relocate-suggestion-${viewport.name}.png`),
      });

      await page.getByTestId("relocate-suggest-no").click();
      await expect(page.getByText(copyFolder)).toBeVisible();

      // 2. Suggestion -> Yes -> prefilled RelocateFolderDialog -> check & apply
      await input.fill(movedFolder);
      await addBtn.click();
      await expect(page.getByTestId("relocate-suggestion-dialog")).toBeVisible();
      await page.getByTestId("relocate-suggest-yes").click();

      await expect(page.getByTestId("relocate-folder-dialog")).toBeVisible();
      await expect(page.getByTestId("relocate-old-path")).toHaveText(oldFolder);
      await expect(page.getByTestId("relocate-new-path-input")).toHaveValue(movedFolder);

      await page.getByTestId("relocate-check-btn").click();
      await expect(page.getByTestId("relocate-preview")).toContainText("19");
      await page.getByTestId("relocate-apply-btn").click();
      await expect(page.getByTestId("relocate-folder-dialog")).toBeHidden();
      await expect(page.getByText(movedFolder)).toBeVisible();

      // 3. Error from suggest_relocation -> plain add unchanged
      await input.fill(plainFolder);
      await addBtn.click();
      await expect(page.getByText(plainFolder)).toBeVisible();
    });

    test("Closing RelocateFolderDialog without applying reopens RelocateSuggestionDialog so user can plain-add or cancel", async ({
      page,
    }) => {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });

      const oldFolder = "/synthetic/offline-drive/videos";
      const candidateFolder = "/synthetic/reopened-copy/videos";
      let scanFolders = [oldFolder];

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
            await route.fulfill({ json: { ...wireSettings(), scan_folders: scanFolders } });
            return;
          case "set_settings": {
            const added: string[] = body.settings?.add_folders ?? [];
            scanFolders = [...scanFolders, ...added];
            await route.fulfill({ json: { ...wireSettings(), scan_folders: scanFolders } });
            return;
          }
          case "daemon_progress":
            await route.fulfill({
              json: {
                pending: 0,
                running: 0,
                done: 10,
                failed: 0,
                run_state: "idle",
                groups_revision: 1,
              },
            });
            return;
          case "suggest_relocation":
            await route.fulfill({
              json: {
                accepted: true,
                detail: "",
                code: "RELOCATE_SUGGESTED",
                params: { old: oldFolder, matched: "7", sampled: "10" },
              },
            });
            return;
          case "count_redownloads":
            await route.fulfill({ json: 0 });
            return;
          default:
            await route.fulfill({ json: [] });
        }
      });

      await page.goto("/options");
      const input = page.locator("#new-folder-input");
      const addBtn = page.locator("#library .btn--add").first();

      await input.fill(candidateFolder);
      await addBtn.click();

      const suggestDialog = page.getByTestId("relocate-suggestion-dialog");
      const relocateDialog = page.getByTestId("relocate-folder-dialog");

      await expect(suggestDialog).toBeVisible();
      await expect(page.getByTestId("relocate-suggest-question")).toContainText(oldFolder);
      await expect(page.getByTestId("relocate-suggest-question")).toContainText(candidateFolder);
      await expect(page.getByTestId("relocate-suggest-evidence")).toContainText("7");
      await expect(page.getByTestId("relocate-suggest-evidence")).toContainText("10");

      // Choose Yes -> close RelocateFolderDialog with Escape -> suggestion reopens with same details
      await page.getByTestId("relocate-suggest-yes").click();
      await expect(relocateDialog).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(relocateDialog).toBeHidden();
      await expect(suggestDialog).toBeVisible();
      await expect(page.getByTestId("relocate-suggest-question")).toContainText(oldFolder);
      await expect(page.getByTestId("relocate-suggest-question")).toContainText(candidateFolder);
      await expect(page.getByTestId("relocate-suggest-evidence")).toContainText("7");
      await expect(page.getByTestId("relocate-suggest-evidence")).toContainText("10");

      // Choose Yes again -> click Cancel button -> suggestion reopens again -> choose No (plain add)
      await page.getByTestId("relocate-suggest-yes").click();
      await expect(relocateDialog).toBeVisible();
      await relocateDialog.getByRole("button", { name: "취소" }).click();
      await expect(relocateDialog).toBeHidden();
      await expect(suggestDialog).toBeVisible();

      await page.getByTestId("relocate-suggest-no").click();
      await expect(suggestDialog).toBeHidden();
      await expect(page.getByText(candidateFolder)).toBeVisible();
    });
  });
}
