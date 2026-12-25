// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Redownload } from "#lib/model/types.ts";
import { t } from "#lib/i18n/index.ts";

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 4; i += 1) await Promise.resolve();
  await tick();
}

const mocks = vi.hoisted(() => ({
  listRedownloads: vi.fn(),
  deleteRedownloaded: vi.fn(),
  keepRedownloads: vi.fn(),
  undoKeepRedownloads: vi.fn(),
  undoLastDelete: vi.fn(),
  fetchThumbnail: vi.fn(async function (
    this: unknown,
    _fileId: number,
    _signal?: AbortSignal,
    _revision?: string,
    _timestampMs?: number,
  ): Promise<string | null> {
    return null;
  }),
}));
vi.mock("#lib/app-data.ts", () => ({ dataSource: mocks }));

import Redownloads from "./+page.svelte";

const item = (fileId: number, name: string, sizeBytes: number): Redownload => ({
  fileId,
  path: `/synthetic/library/${name}`,
  sizeBytes,
  deletedAt: 1,
  deletedPath: `/synthetic/old/${name}`,
});

const items = [item(1, "a.mp4", 1_000), item(2, "b.mp4", 2_000), item(3, "c.mp4", 3_000)];

function outcome(removedFileIds: number[], ok = true, batchId?: number) {
  return {
    ok,
    removedFileIds,
    reclaimedBytes: 0,
    detail: "",
    rejectCode: null,
    ...(batchId !== undefined ? { batchId } : {}),
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  mocks.listRedownloads.mockResolvedValue(items);
});

afterEach(() => {
  cleanup();
  // Prototype spies (showModal) are restored even when a test fails before its own restore.
  vi.restoreAllMocks();
});

async function loaded(): Promise<void> {
  render(Redownloads);
  await screen.findByRole("checkbox", { name: /a\.mp4/ });
}

it("deletes the checked files together after one confirmation", async () => {
  await loaded();
  const bulk = screen.getByTestId("redownload-delete-selected");
  expect(bulk).toBeDisabled();

  await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
  await fireEvent.click(screen.getByRole("checkbox", { name: /c\.mp4/ }));
  expect(screen.getByTestId("redownload-selection")).toHaveTextContent("2");
  expect(bulk).toBeEnabled();

  mocks.deleteRedownloaded.mockResolvedValueOnce(outcome([1, 3]));
  mocks.listRedownloads.mockResolvedValueOnce([items[1]]);
  await fireEvent.click(bulk);
  expect(screen.getByRole("dialog")).toHaveTextContent("2");
  await fireEvent.click(screen.getByTestId("redownload-confirm"));

  await waitFor(() => expect(mocks.deleteRedownloaded).toHaveBeenCalledWith([1, 3], false));
  await waitFor(() => expect(screen.queryByRole("checkbox", { name: /a\.mp4/ })).toBeNull());
  expect(screen.getByTestId("redownload-delete-selected")).toBeDisabled();
});

it("select all toggles every listed file and shows a mixed state for a partial selection", async () => {
  await loaded();
  const all = screen.getByTestId("redownload-select-all") as HTMLInputElement;
  await fireEvent.click(screen.getByRole("checkbox", { name: /b\.mp4/ }));
  expect(all.indeterminate).toBe(true);

  await fireEvent.click(all);
  for (const name of [/a\.mp4/, /b\.mp4/, /c\.mp4/]) {
    expect(screen.getByRole("checkbox", { name })).toBeChecked();
  }
  expect(all.checked).toBe(true);

  await fireEvent.click(all);
  for (const name of [/a\.mp4/, /b\.mp4/, /c\.mp4/]) {
    expect(screen.getByRole("checkbox", { name })).not.toBeChecked();
  }
});

it("reports a partial delete instead of claiming every file went away", async () => {
  await loaded();
  await fireEvent.click(screen.getByTestId("redownload-select-all"));
  mocks.deleteRedownloaded.mockResolvedValueOnce(outcome([2]));
  mocks.listRedownloads.mockResolvedValueOnce([items[0], items[2]]);
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  await fireEvent.click(screen.getByTestId("redownload-confirm"));

  await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("3"));
  expect(screen.getByRole("alert")).toHaveTextContent("1");
  // Files still listed stay selected so the user can retry them.
  expect(screen.getByRole("checkbox", { name: /a\.mp4/ })).toBeChecked();
});

it("permanent bulk delete needs the acknowledgement", async () => {
  await loaded();
  await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  await fireEvent.click(screen.getByRole("checkbox", { name: "영구 삭제" }));
  expect(screen.getByTestId("redownload-confirm")).toBeDisabled();
  expect(screen.getByTestId("redownload-confirm")).toHaveClass("btn--danger");
  await fireEvent.click(screen.getByRole("checkbox", { name: /되돌릴 수 없음/ }));
  mocks.deleteRedownloaded.mockResolvedValueOnce(outcome([1]));
  await fireEvent.click(screen.getByTestId("redownload-confirm"));
  await waitFor(() => expect(mocks.deleteRedownloaded).toHaveBeenCalledWith([1], true));
});

it("opens native modal dialog via showModal with autofocus on Cancel and blocks cancel/close while deleting", async () => {
  await loaded();
  const showModalSpy = vi.spyOn(HTMLDialogElement.prototype, "showModal");
  let releaseDelete!: (val: ReturnType<typeof outcome>) => void;
  mocks.deleteRedownloaded.mockImplementationOnce(
    () => new Promise((resolve) => { releaseDelete = resolve; }),
  );
  mocks.listRedownloads.mockResolvedValueOnce(items.slice(1));

  await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));

  expect(showModalSpy).toHaveBeenCalledTimes(1);
  const dialog = screen.getByRole("dialog") as HTMLDialogElement;
  expect(dialog.hasAttribute("open")).toBe(true);
  expect(dialog.getAttribute("closedby")).toBe("any");
  const cancelBtn = screen.getByRole("button", { name: "취소" });
  expect(cancelBtn).toHaveFocus();
  expect(cancelBtn).toHaveClass("btn--outline");
  expect(dialog.querySelector(".dlg__actions")).toContainElement(cancelBtn);

  await fireEvent.click(screen.getByTestId("redownload-confirm"));
  expect(cancelBtn).toBeDisabled();
  expect(dialog.getAttribute("closedby")).toBe("none");

  // Cancel event (Esc) and Cancel button must not close the dialog while deletion is in flight.
  const cancelEvent = new Event("cancel", { cancelable: true });
  dialog.dispatchEvent(cancelEvent);
  expect(cancelEvent.defaultPrevented).toBe(true);
  await fireEvent.click(cancelBtn);
  expect(screen.getByRole("dialog")).toBeInTheDocument();

  releaseDelete(outcome([1]));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
});

it("does not nest a second <main> landmark inside AppShell", async () => {
  const { container } = render(Redownloads);
  await screen.findByRole("checkbox", { name: /a\.mp4/ });
  expect(container.querySelector("main")).toBeNull();
});

it("U-H-04: shows delete failure alert inside the open confirmation dialog instead of behind it", async () => {
  await loaded();
  mocks.deleteRedownloaded.mockRejectedValueOnce(new Error("synthetic disk busy"));
  await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  await fireEvent.click(screen.getByTestId("redownload-confirm"));

  const dialog = await screen.findByRole("dialog");
  await waitFor(() => {
    const alert = dialog.querySelector('[role="alert"]');
    expect(alert).not.toBeNull();
    expect(alert).toHaveTextContent("synthetic disk busy");
  });
});

it("U-M-09: offers undo banner after trash delete, wraps row checkboxes in label, and shows retry on load error without empty state", async () => {
  // 1) Initial load error shows retry button and does not display the empty-list state
  mocks.listRedownloads.mockRejectedValueOnce(new Error("synthetic offline"));
  render(Redownloads);
  await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("synthetic offline"));
  expect(screen.queryByText("다시 나타난 영상이 없습니다.")).toBeNull();

  mocks.listRedownloads.mockResolvedValueOnce(items);
  await fireEvent.click(screen.getByRole("button", { name: "다시 시도" }));
  const checkbox = await screen.findByRole("checkbox", { name: /a\.mp4/ });

  // 2) Row checkbox is wrapped in a <label> for 44x44 touch-target compliance
  expect(checkbox.closest("label")).not.toBeNull();

  // 3) Trash deletion shows status banner with undo button
  mocks.deleteRedownloaded.mockResolvedValueOnce(outcome([1], true, 77));
  mocks.listRedownloads.mockResolvedValueOnce(items.slice(1));
  await fireEvent.click(checkbox);
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  await fireEvent.click(screen.getByTestId("redownload-confirm"));

  const status = await screen.findByTestId("redownload-status");
  expect(status).toHaveTextContent(/1개 파일을 휴지통으로 이동/);

  mocks.undoLastDelete.mockResolvedValueOnce({
    ok: true,
    groupId: null,
    restoredFileIds: [1],
    missingPaths: [],
    detail: "1개 파일을 복원했습니다.",
  });
  mocks.listRedownloads.mockResolvedValueOnce(items);
  await fireEvent.click(screen.getByRole("button", { name: "실행 취소" }));
  await waitFor(() => expect(mocks.undoLastDelete).toHaveBeenCalledTimes(1));
  expect(mocks.undoLastDelete).toHaveBeenCalledWith(77);
  await screen.findByRole("checkbox", { name: /a\.mp4/ });
});

it("clears canUndo when a subsequent delete throws and never leaves stale undo after undo throws", async () => {
  await loaded();

  // First trash delete succeeds and offers undo for this page's batch
  mocks.deleteRedownloaded.mockResolvedValueOnce(outcome([1], true, 81));
  mocks.listRedownloads.mockResolvedValueOnce(items.slice(1));
  await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  await fireEvent.click(screen.getByTestId("redownload-confirm"));
  await screen.findByRole("button", { name: "실행 취소" });

  // Second delete throws -> must clear canUndo immediately so stale undo is not offered
  mocks.deleteRedownloaded.mockRejectedValueOnce(new Error("network drop"));
  await fireEvent.click(screen.getByRole("checkbox", { name: /b\.mp4/ }));
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  await fireEvent.click(screen.getByTestId("redownload-confirm"));
  await screen.findByTestId("redownload-dialog-error");
  await fireEvent.click(screen.getByRole("button", { name: "취소" }));
  expect(screen.queryByRole("button", { name: "실행 취소" })).toBeNull();

  // Another trash delete succeeds -> undo throws -> must clear canUndo so undo cannot pop another page's batch
  mocks.deleteRedownloaded.mockResolvedValueOnce(outcome([2], true, 82));
  mocks.listRedownloads.mockResolvedValueOnce([items[2]]);
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  await fireEvent.click(screen.getByTestId("redownload-confirm"));
  const undoBtn = await screen.findByRole("button", { name: "실행 취소" });

  mocks.undoLastDelete.mockRejectedValueOnce(new Error("undo timeout"));
  await fireEvent.click(undoBtn);
  await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("undo timeout"));
  expect(mocks.undoLastDelete).toHaveBeenCalledWith(82);
  expect(screen.queryByRole("button", { name: "실행 취소" })).toBeNull();
});

it("does not offer undo when deleteRedownloaded reports undoable=false, missing batchId, or removes nothing", async () => {
  await loaded();
  mocks.deleteRedownloaded.mockResolvedValueOnce({
    ...outcome([1], true, 90),
    params: { undoable: "false" },
  });
  mocks.listRedownloads.mockResolvedValueOnce(items.slice(1));
  await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  await fireEvent.click(screen.getByTestId("redownload-confirm"));

  await screen.findByTestId("redownload-status");
  expect(screen.queryByRole("button", { name: "실행 취소" })).toBeNull();

  // Missing batchId must also not offer undo
  mocks.deleteRedownloaded.mockResolvedValueOnce(outcome([2], true));
  mocks.listRedownloads.mockResolvedValueOnce([items[2]]);
  await fireEvent.click(screen.getByRole("checkbox", { name: /b\.mp4/ }));
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  await fireEvent.click(screen.getByTestId("redownload-confirm"));

  await waitFor(() => expect(screen.queryByRole("checkbox", { name: /b\.mp4/ })).toBeNull());
  expect(screen.queryByRole("button", { name: "실행 취소" })).toBeNull();
  expect(mocks.undoLastDelete).not.toHaveBeenCalled();
});

it("shows UNDO_BATCH_SUPERSEDED error alert when another delete happened after redownloads delete", async () => {
  await loaded();
  mocks.deleteRedownloaded.mockResolvedValueOnce(outcome([1], true, 95));
  mocks.listRedownloads.mockResolvedValueOnce(items.slice(1));
  await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  await fireEvent.click(screen.getByTestId("redownload-confirm"));
  const undoBtn = await screen.findByRole("button", { name: "실행 취소" });

  const supersededDetail = t("undo_messages.batch_superseded");
  mocks.undoLastDelete.mockResolvedValueOnce({
    ok: false,
    groupId: null,
    restoredFileIds: [],
    missingPaths: [],
    code: "UNDO_BATCH_SUPERSEDED",
    detail: supersededDetail,
  });
  mocks.listRedownloads.mockResolvedValueOnce(items.slice(1));

  await fireEvent.click(undoBtn);
  await waitFor(() => expect(mocks.undoLastDelete).toHaveBeenCalledWith(95));
  await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent(supersededDetail));
  expect(screen.queryByRole("button", { name: "실행 취소" })).toBeNull();
  expect(screen.queryByRole("checkbox", { name: /a\.mp4/ })).toBeNull();
});

it.each([
  ["UNDO_FILES_MISSING", []],
  ["UNDO_LINK_TRASH_UNRECOVERABLE", []],
  ["UNDO_RESTORED_SOME_SKIPPED", [1]],
  ["UNDO_RESTORED_SOME_LINK_KEPT", [1]],
] as const)(
  "keeps the same batch id for retry when undoLastDelete returns %s",
  async (code, restoredFileIds) => {
    await loaded();
    mocks.deleteRedownloaded.mockResolvedValueOnce(outcome([1, 2], true, 96));
    mocks.listRedownloads.mockResolvedValueOnce([items[2]]);
    await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
    await fireEvent.click(screen.getByRole("checkbox", { name: /b\.mp4/ }));
    await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
    await fireEvent.click(screen.getByTestId("redownload-confirm"));
    const undoBtn = await screen.findByRole("button", { name: "실행 취소" });

    mocks.undoLastDelete.mockResolvedValueOnce({
      ok: false,
      groupId: null,
      restoredFileIds: [...restoredFileIds],
      missingPaths: ["/synthetic/library/b.mp4"],
      code,
      detail: `retryable ${code}`,
    });
    mocks.listRedownloads.mockResolvedValueOnce(
      restoredFileIds.length > 0 ? [items[0], items[2]] : [items[2]],
    );

    await fireEvent.click(undoBtn);
    await waitFor(() => expect(mocks.undoLastDelete).toHaveBeenCalledWith(96));
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent(`retryable ${code}`));

    // Same batch id stays available in the error banner for retry.
    const retryUndoBtn = await screen.findByRole("button", { name: "실행 취소" });
    mocks.undoLastDelete.mockResolvedValueOnce({
      ok: true,
      groupId: null,
      restoredFileIds: [2],
      missingPaths: [],
      code: "UNDO_RESTORED_ALL",
      detail: "restored all",
    });
    mocks.listRedownloads.mockResolvedValueOnce(items);

    await fireEvent.click(retryUndoBtn);
    await waitFor(() => expect(mocks.undoLastDelete).toHaveBeenCalledTimes(2));
    expect(mocks.undoLastDelete.mock.calls).toEqual([[96], [96]]);
    await waitFor(() => expect(screen.getByTestId("redownload-status")).toHaveTextContent("restored all"));
    expect(screen.queryByRole("button", { name: "실행 취소" })).toBeNull();
  },
);

it.each([
  "UNDO_NO_HISTORY",
  "UNDO_LATEST_IRREVERSIBLE",
] as const)(
  "clears undo button when undoLastDelete returns terminal code %s",
  async (code) => {
    await loaded();
    mocks.deleteRedownloaded.mockResolvedValueOnce(outcome([1], true, 97));
    mocks.listRedownloads.mockResolvedValueOnce(items.slice(1));
    await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
    await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
    await fireEvent.click(screen.getByTestId("redownload-confirm"));
    const undoBtn = await screen.findByRole("button", { name: "실행 취소" });

    mocks.undoLastDelete.mockResolvedValueOnce({
      ok: false,
      groupId: null,
      restoredFileIds: [],
      missingPaths: [],
      code,
      detail: `terminal ${code}`,
    });
    mocks.listRedownloads.mockResolvedValueOnce(items.slice(1));

    await fireEvent.click(undoBtn);
    await waitFor(() => expect(mocks.undoLastDelete).toHaveBeenCalledWith(97));
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent(`terminal ${code}`));
    expect(screen.queryByRole("button", { name: "실행 취소" })).toBeNull();
  },
);

it("UX-11: shows deletedAt timestamp, copy/open-folder controls, and target file list in confirm dialog", async () => {
  await loaded();
  expect(screen.getAllByTestId("redownload-deleted-at")).toHaveLength(3);
  expect(screen.getAllByTestId("redownload-copy-path")).toHaveLength(3);
  expect(screen.getAllByTestId("redownload-open-folder")).toHaveLength(3);

  await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
  await fireEvent.click(screen.getByRole("checkbox", { name: /b\.mp4/ }));
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  const list = screen.getByTestId("redownload-confirm-list");
  expect(list).toHaveTextContent("a.mp4");
  expect(list).toHaveTextContent("b.mp4");
  expect(list).not.toHaveTextContent("c.mp4");
});

it("keeps delete undo available after keeping another row", async () => {
  await loaded();
  await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  mocks.deleteRedownloaded.mockResolvedValueOnce({ ...outcome([1], true, 77), undoable: true });
  mocks.listRedownloads.mockResolvedValueOnce(items.slice(1));
  await fireEvent.click(screen.getByTestId("redownload-confirm"));
  await screen.findByTestId("redownload-status");
  mocks.keepRedownloads.mockResolvedValueOnce({ files: 1, token: "row" });
  mocks.listRedownloads.mockResolvedValueOnce(items.slice(2));
  await fireEvent.click(screen.getAllByTestId("redownload-keep-row")[0]);
  await screen.findByText(t("redownloads.undo_keep"));
  expect(screen.getByTestId("redownload-status")).toHaveTextContent(t("review.undo"));
});

it("keeps selected files via keep_redownloads, reloads the list, and removes kept rows", async () => {
  await loaded();
  expect(screen.getByTestId("redownload-keep-hint")).toBeInTheDocument();
  const keepSelected = screen.getByTestId("redownload-keep-selected");
  expect(keepSelected).toBeDisabled();

  await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
  await fireEvent.click(screen.getByRole("checkbox", { name: /c\.mp4/ }));
  expect(keepSelected).toBeEnabled();

  mocks.keepRedownloads.mockResolvedValueOnce({ files: 2, token: "pair" });
  mocks.listRedownloads.mockResolvedValueOnce([items[1]]);
  await fireEvent.click(keepSelected);

  await waitFor(() => expect(mocks.keepRedownloads).toHaveBeenCalledWith([1, 3]));
  await waitFor(() => expect(screen.queryByRole("checkbox", { name: /a\.mp4/ })).toBeNull());
  expect(screen.queryByRole("checkbox", { name: /c\.mp4/ })).toBeNull();
  expect(screen.getByRole("checkbox", { name: /b\.mp4/ })).toBeInTheDocument();
  expect(screen.getByTestId("redownload-keep-selected")).toBeDisabled();
  expect(screen.getByTestId("redownload-keep-status")).toHaveTextContent("2");
  mocks.listRedownloads.mockResolvedValueOnce(items);
  await fireEvent.click(screen.getByText(t("redownloads.undo_keep")));
  await screen.findByRole("checkbox", { name: /a\.mp4/ });
  expect(mocks.undoKeepRedownloads).toHaveBeenCalledWith("pair");
});

it("keeps a single row via its row action button", async () => {
  await loaded();
  const keepButtons = screen.getAllByTestId("redownload-keep-row");
  expect(keepButtons).toHaveLength(3);

  let finish!: () => void;
  mocks.keepRedownloads.mockReturnValueOnce(new Promise(resolve => {
    finish = () => resolve({ files: 1, token: "one" });
  }));
  mocks.listRedownloads.mockResolvedValueOnce([items[0], items[2]]);
  await fireEvent.click(keepButtons[1]);
  expect(keepButtons.map(btn => btn.getAttribute("aria-busy"))).toEqual(["false", "true", "false"]);
  expect(screen.getByTestId("redownload-keep-selected")).toHaveAttribute("aria-busy", "false");
  finish();

  await waitFor(() => expect(mocks.keepRedownloads).toHaveBeenCalledWith([2]));
  await waitFor(() => expect(screen.queryByRole("checkbox", { name: /b\.mp4/ })).toBeNull());
  expect(screen.getByTestId("redownload-keep-status")).toHaveTextContent("1");
  mocks.undoKeepRedownloads.mockRejectedValueOnce(new Error("expired"));
  await fireEvent.click(screen.getByText(t("redownloads.undo_keep")));
  await screen.findByText(t("redownloads.keep_undo_failed"));
  expect(screen.queryByText(t("redownloads.undo_keep"))).toBeNull();
});

it("shows an error alert via the existing error path when keep_redownloads fails", async () => {
  await loaded();
  mocks.keepRedownloads.mockRejectedValueOnce(new Error("synthetic keep failed"));
  await fireEvent.click(screen.getAllByTestId("redownload-keep-row")[0]);

  await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("synthetic keep failed"));
  expect(screen.getByRole("checkbox", { name: /a\.mp4/ })).toBeInTheDocument();
});

it("C5-6 (A-7): disables row/bulk actions while undoBusy is true and ignores late refresh after unmount", async () => {
  let resolveUndo!: (v: { ok: boolean; groupId: null; restoredFileIds: number[]; missingPaths: string[]; detail: string }) => void;

  await loaded();

  // Delete a.mp4 so Undo button appears
  mocks.deleteRedownloaded.mockResolvedValueOnce(outcome([1], true, 88));
  mocks.listRedownloads.mockResolvedValueOnce([items[1], items[2]]);
  await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));
  await fireEvent.click(screen.getByTestId("redownload-delete-selected"));
  await fireEvent.click(screen.getByTestId("redownload-confirm"));
  const undoBtn = await screen.findByRole("button", { name: "실행 취소" });

  // Start undo and hold undoLastDelete in flight: row keep/delete buttons must be disabled while undoBusy
  mocks.undoLastDelete.mockReturnValueOnce(new Promise((r) => { resolveUndo = r; }));
  let resolveLateRefresh!: (v: Redownload[]) => void;
  mocks.listRedownloads.mockReturnValueOnce(new Promise<Redownload[]>((r) => { resolveLateRefresh = r; }));

  await fireEvent.click(undoBtn);
  await waitFor(() => expect(resolveUndo).toBeDefined());
  expect(mocks.undoLastDelete).toHaveBeenCalledWith(88);
  for (const btn of screen.getAllByTestId("redownload-keep-row")) {
    expect(btn).toBeDisabled();
  }
  expect(screen.getByTestId("redownload-select-all")).toBeDisabled();

  resolveUndo({
    ok: true,
    groupId: null,
    restoredFileIds: [1],
    missingPaths: [],
    detail: "restored",
  });
  await waitFor(() => expect(resolveLateRefresh).toBeDefined());

  // Unmount before refresh resolves -> late resolution must not throw or leave stale error state
  cleanup();
  resolveLateRefresh(items);
  await flushMicrotasks();
  expect(screen.queryByRole("checkbox")).toBeNull();
});

it("C5-6: ignores an older overlapping listRedownloads response that resolves after a newer refresh", async () => {
  await loaded();

  // Trigger a refresh failure so the retry button is visible alongside the current list.
  mocks.keepRedownloads.mockResolvedValueOnce({ files: 1, token: "first" });
  mocks.listRedownloads.mockRejectedValueOnce(new Error("transient refresh error"));
  await fireEvent.click(screen.getAllByTestId("redownload-keep-row")[0]);
  const retryBtn = await screen.findByRole("button", { name: t("redownloads.retry_btn") });

  // Start refresh #1 via Retry and hold it in flight.
  let resolveOlderRefresh!: (v: Redownload[]) => void;
  mocks.listRedownloads.mockReturnValueOnce(
    new Promise<Redownload[]>((resolve) => { resolveOlderRefresh = resolve; }),
  );
  await fireEvent.click(retryBtn);
  await waitFor(() => expect(resolveOlderRefresh).toBeDefined());

  // While refresh #1 is still pending, keep b.mp4 -> triggers refresh #2 which resolves first with [c.mp4].
  mocks.keepRedownloads.mockResolvedValueOnce({ files: 1, token: "second" });
  mocks.listRedownloads.mockResolvedValueOnce([items[2]]);
  await fireEvent.click(screen.getAllByTestId("redownload-keep-row")[1]);
  await waitFor(() => expect(screen.queryByRole("checkbox", { name: /b\.mp4/ })).toBeNull());
  expect(screen.queryByRole("checkbox", { name: /a\.mp4/ })).toBeNull();
  expect(screen.getByRole("checkbox", { name: /c\.mp4/ })).toBeInTheDocument();

  // Older refresh #1 now resolves with the stale full list -> must be ignored by refreshGeneration guard.
  resolveOlderRefresh(items);
  await flushMicrotasks();

  expect(screen.queryByRole("checkbox", { name: /a\.mp4/ })).toBeNull();
  expect(screen.queryByRole("checkbox", { name: /b\.mp4/ })).toBeNull();
  expect(screen.getByRole("checkbox", { name: /c\.mp4/ })).toBeInTheDocument();
});

it("C5-12 (A-19): restores focus to the trigger button after closing the redownloads confirm dialog", async () => {
  await loaded();
  await fireEvent.click(screen.getByRole("checkbox", { name: /a\.mp4/ }));

  const deleteSelectedBtn = screen.getByTestId("redownload-delete-selected") as HTMLButtonElement;
  deleteSelectedBtn.focus();
  expect(document.activeElement).toBe(deleteSelectedBtn);

  await fireEvent.click(deleteSelectedBtn);
  const cancelBtn = await screen.findByRole("button", { name: "취소" });
  cancelBtn.focus();
  expect(document.activeElement).toBe(cancelBtn);

  await fireEvent.click(cancelBtn);
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(document.activeElement).toBe(deleteSelectedBtn);
});

it("A-3: invokes dataSource.fetchThumbnail with dataSource bound as this", async () => {
  const receivers: unknown[] = [];
  mocks.fetchThumbnail.mockImplementation(async function (this: unknown, fileId: number) {
    receivers.push(this);
    return `data:image/svg+xml;utf8,<svg data-id="${fileId}"/>`;
  });
  const { container } = render(Redownloads);
  await screen.findByRole("checkbox", { name: /a\.mp4/ });

  await waitFor(() => expect(container.querySelectorAll("img.thumb__img")).toHaveLength(items.length));
  expect(receivers.length).toBeGreaterThanOrEqual(items.length);
  for (const receiver of receivers) {
    expect(receiver).toBe(mocks);
  }
});

it("displays only parentDir in .path below the filename while preserving full path in title", async () => {
  const { container } = render(Redownloads);
  await screen.findByRole("checkbox", { name: /a\.mp4/ });

  const pathEl = container.querySelector(".details .path")!;
  expect(pathEl.textContent?.trim()).toBe("/synthetic/library");
  expect(pathEl.getAttribute("title")).toBe("/synthetic/library/a.mp4");
});

it("virtualizes large redownload lists with VirtualList and keeps loading=lazy thumbnails", async () => {
  const many = Array.from({ length: 120 }, (_, i) => item(i + 1, `video-${i + 1}.mp4`, 1_000));
  mocks.listRedownloads.mockResolvedValueOnce(many);
  mocks.fetchThumbnail.mockImplementation(async (fileId: number) => `data:image/svg+xml;utf8,<svg data-id="${fileId}"/>`);

  const { container } = render(Redownloads);
  await screen.findByRole("checkbox", { name: /video-1\.mp4/ });

  // VirtualList mounts only the visible window + overscan, not all 120 rows.
  const rows = container.querySelectorAll(".vlist__row");
  expect(rows.length).toBeGreaterThan(0);
  expect(rows.length).toBeLessThan(20);
  expect(rows[0]).toHaveAttribute("aria-setsize", "120");

  // Rendered thumbnails keep loading="lazy".
  await waitFor(() => expect(container.querySelectorAll("img.thumb__img").length).toBe(rows.length));
  for (const img of container.querySelectorAll("img.thumb__img")) {
    expect(img).toHaveAttribute("loading", "lazy");
  }

  // Select-all selects all 120 items even though only a window is mounted.
  await fireEvent.click(screen.getByTestId("redownload-select-all"));
  expect(screen.getByTestId("redownload-selection")).toHaveTextContent("120");
  // Single-scroller class is active whenever the virtualized list is shown.
  expect(container.querySelector("section.page")).toHaveClass("page--virtual");
});
