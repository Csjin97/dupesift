// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BootstrapError } from "#lib/ipc/bootstrap.ts";
import { localeStore, t } from "#lib/i18n/index.ts";
import type { BackupListState, RestorePreview, RestoreRequestResult } from "#lib/model/types.ts";

const mocks = vi.hoisted(() => ({
  listBackups: vi.fn(),
  previewRestore: vi.fn(),
  requestRestore: vi.fn(),
  cancelRestore: vi.fn(),
}));

vi.mock("#lib/app-data.ts", () => ({
  dataSource: {
    listBackups: (...args: unknown[]) => mocks.listBackups(...args),
    previewRestore: (...args: unknown[]) => mocks.previewRestore(...args),
    requestRestore: (...args: unknown[]) => mocks.requestRestore(...args),
    cancelRestore: (...args: unknown[]) => mocks.cancelRestore(...args),
  },
}));

import BackupsSection from "./BackupsSection.svelte";

const sampleList = (overrides: Partial<BackupListState> = {}): BackupListState => ({
  backups: [
    {
      name: "index-1700000300.db",
      kind: "after_delete",
      createdAt: 1700000300,
      sizeBytes: 2 * 1024 * 1024,
      schemaVersion: 5,
      restorable: true,
    },
    {
      name: "index-1700000200.db",
      kind: "before_update",
      createdAt: 1700000200,
      sizeBytes: 1024 * 1024,
      schemaVersion: 4,
      restorable: true,
    },
    {
      name: "pre-rebuild-1700000100.db",
      kind: "before_rebuild",
      createdAt: 1700000100,
      sizeBytes: 512 * 1024,
      schemaVersion: 3,
      restorable: true,
    },
    {
      name: "before-restore-1700000000.db",
      kind: "before_restore",
      createdAt: 1700000000,
      sizeBytes: 256 * 1024,
      schemaVersion: null,
      restorable: false,
    },
  ],
  pendingRestore: null,
  lastRestore: null,
  ...overrides,
});

const samplePreview = (overrides: Partial<RestorePreview> = {}): RestorePreview => ({
  name: "index-1700000300.db",
  backup: {
    schemaVersion: 4,
    files: 120,
    decisions: 18,
    folders: ["/synthetic/a", "/synthetic/b"],
  },
  current: {
    schemaVersion: 5,
    files: 95,
    decisions: 10,
    folders: ["/synthetic/a", "/synthetic/c"],
  },
  foldersAdded: ["/synthetic/b"],
  foldersRemoved: ["/synthetic/c"],
  needsUpdate: true,
  undoableDeletes: 3,
  refusal: null,
  ...overrides,
});

describe("BackupsSection & RestorePreviewDialog", () => {
  beforeEach(async () => {
    vi.clearAllMocks();
    await localeStore.set("ko");
  });

  afterEach(() => {
    cleanup();
  });

  it("renders all backup kinds, sizes, non-restorable state, last restore result, and pending restore with cancel", async () => {
    mocks.listBackups
      .mockResolvedValueOnce(
        sampleList({
          pendingRestore: {
            name: "index-1700000300.db",
            requestedAt: 1700000400,
          },
          lastRestore: {
            name: "index-1700000200.db",
            ok: true,
            code: null,
            reason: null,
            finishedAt: 1700000250,
            beforeRestore: "before-restore-1700000250.db",
          },
        }),
      )
      .mockResolvedValueOnce(sampleList());
    mocks.cancelRestore.mockResolvedValueOnce({ cancelled: true });

    render(BackupsSection);

    const rows = await screen.findAllByTestId("backup-row");
    expect(rows).toHaveLength(4);
    expect(rows[0]).toHaveTextContent(t("backups.kind_after_delete"));
    expect(rows[0]).toHaveTextContent("2.0 MB");
    expect(rows[1]).toHaveTextContent(t("backups.kind_before_update"));
    expect(rows[2]).toHaveTextContent(t("backups.kind_before_rebuild"));
    expect(rows[3]).toHaveTextContent(t("backups.kind_before_restore"));
    expect(rows[3]).toHaveTextContent(t("backups.not_restorable"));

    const restoreBtns = screen.getAllByTestId("backup-restore-btn");
    expect(restoreBtns[0]).toBeEnabled();
    expect(restoreBtns[3]).toBeDisabled();

    const lastResult = screen.getByTestId("last-restore-result");
    expect(lastResult).toHaveTextContent(t("backups.last_ok"));
    expect(lastResult).toHaveTextContent("before-restore-1700000250.db");

    const pendingBanner = screen.getByTestId("pending-restore-banner");
    expect(pendingBanner).toHaveTextContent("index-1700000300.db");
    await fireEvent.click(screen.getByTestId("cancel-restore-btn"));

    await waitFor(() => expect(mocks.cancelRestore).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(screen.queryByTestId("pending-restore-banner")).toBeNull());
    expect(screen.getByTestId("backups-status")).toHaveTextContent(t("backups.cancel_done"));
  });

  it("renders failed lastRestore with localized code message without exposing raw codes", async () => {
    mocks.listBackups.mockResolvedValueOnce(
      sampleList({
        lastRestore: {
          name: "index-1700000300.db",
          ok: false,
          code: "restore.backup_changed",
          reason: "raw backend english reason",
          finishedAt: 1700000350,
          beforeRestore: null,
        },
      }),
    );

    render(BackupsSection);

    const lastResult = await screen.findByTestId("last-restore-result");
    expect(lastResult).toHaveTextContent(t("backups.last_failed"));
    expect(lastResult).toHaveTextContent(t("server_errors.restore.backup_changed"));
    expect(lastResult.textContent).not.toContain("restore.backup_changed");
    expect(lastResult.textContent).not.toContain("raw backend english");
  });

  it("shows preview counts, folder diff, needs-update note, requires undoable-delete checkbox, and shows restart notice on apply", async () => {
    const preview = samplePreview();
    const applied: RestoreRequestResult = { ...preview, restartRequired: true };
    mocks.listBackups
      .mockResolvedValueOnce(sampleList())
      .mockResolvedValueOnce(
        sampleList({
          pendingRestore: { name: "index-1700000300.db", requestedAt: 1700000500 },
        }),
      );
    mocks.previewRestore.mockResolvedValueOnce(preview);
    mocks.requestRestore.mockResolvedValueOnce(applied);
    const onstatus = vi.fn();

    render(BackupsSection, { onstatus });

    const restoreBtns = await screen.findAllByTestId("backup-restore-btn");
    await fireEvent.click(restoreBtns[0]);

    await screen.findByTestId("restore-preview-counts");
    expect(screen.getByTestId("preview-backup-files")).toHaveTextContent("120");
    expect(screen.getByTestId("preview-current-files")).toHaveTextContent("95");
    expect(screen.getByTestId("preview-backup-decisions")).toHaveTextContent("18");
    expect(screen.getByTestId("preview-current-decisions")).toHaveTextContent("10");
    expect(screen.getByTestId("restore-folders-added")).toHaveTextContent("/synthetic/b");
    expect(screen.getByTestId("restore-folders-removed")).toHaveTextContent("/synthetic/c");
    expect(screen.getByTestId("restore-needs-update")).toHaveTextContent(
      t("backups.preview_needs_update"),
    );

    const applyBtn = screen.getByTestId("restore-apply-btn");
    expect(applyBtn).toBeDisabled();

    const checkbox = screen.getByTestId("restore-accept-lost-undo") as HTMLInputElement;
    expect(screen.getByTestId("restore-undoable-box")).toHaveTextContent("3");
    await fireEvent.click(checkbox);
    expect(applyBtn).toBeEnabled();

    await fireEvent.click(applyBtn);

    await screen.findByTestId("restore-restart-notice");
    expect(mocks.requestRestore).toHaveBeenCalledWith("index-1700000300.db", true);
    expect(onstatus).toHaveBeenCalledWith(t("backups.saved_pill"));
    await waitFor(() => expect(screen.getByTestId("pending-restore-banner")).toBeInTheDocument());
  });

  it("blocks apply on preview refusal and displays localized error when requestRestore fails with 409", async () => {
    mocks.listBackups.mockResolvedValueOnce(sampleList());
    mocks.previewRestore
      .mockResolvedValueOnce(
        samplePreview({
          undoableDeletes: 0,
          needsUpdate: false,
          refusal: { code: "restore.pending_deletes", params: { count: "2" } },
        }),
      )
      .mockResolvedValueOnce(
        samplePreview({
          current: null,
          undoableDeletes: 0,
          needsUpdate: false,
          refusal: null,
        }),
      );
    mocks.requestRestore.mockRejectedValueOnce(
      new BootstrapError(409, "update running", "restore.update_running", {}),
    );

    render(BackupsSection);
    const restoreBtns = await screen.findAllByTestId("backup-restore-btn");

    // 1. Preview refusal blocks apply
    await fireEvent.click(restoreBtns[0]);
    const refusalEl = await screen.findByTestId("restore-preview-refusal");
    expect(refusalEl).toHaveTextContent("2");
    expect(refusalEl.textContent).not.toContain("restore.pending_deletes");
    expect(screen.getByTestId("restore-apply-btn")).toBeDisabled();

    await fireEvent.click(screen.getByRole("button", { name: t("common.cancel") }));

    // 2. Clean preview with unreadable current DB, then 409 on apply
    await fireEvent.click(restoreBtns[1]);
    await screen.findByTestId("preview-current-unreadable");
    const applyBtn = screen.getByTestId("restore-apply-btn");
    expect(applyBtn).toBeEnabled();
    await fireEvent.click(applyBtn);

    const errEl = await screen.findByTestId("restore-preview-error");
    expect(errEl).toHaveTextContent(t("server_errors.restore.update_running"));
  });

  it("calls onauthrequired when backup listing returns 401", async () => {
    mocks.listBackups.mockRejectedValueOnce(new BootstrapError(401, "unauthorized"));
    const onauthrequired = vi.fn();
    render(BackupsSection, { onauthrequired });
    await waitFor(() => expect(onauthrequired).toHaveBeenCalledTimes(1));
  });
});
