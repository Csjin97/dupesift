// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { localeStore, t } from "#lib/i18n/index.ts";
import { RELOCATE_REFUSAL_CODES } from "#lib/model/types.ts";

const mocks = vi.hoisted(() => ({
  relocateFolder: vi.fn(),
  pickFolder: vi.fn(),
}));

vi.mock("#lib/app-data.ts", () => ({
  dataSource: {
    relocateFolder: (...args: unknown[]) => mocks.relocateFolder(...args),
  },
}));

vi.mock("#lib/ipc/rpc.ts", async () => {
  const actual = await vi.importActual<typeof import("#lib/ipc/rpc.ts")>("#lib/ipc/rpc.ts");
  return {
    ...actual,
    pickFolder: (...args: unknown[]) => mocks.pickFolder(...args),
  };
});

import RelocateFolderDialog from "./RelocateFolderDialog.svelte";

describe("RelocateFolderDialog", () => {
  beforeEach(async () => {
    vi.clearAllMocks();
    await localeStore.set("ko");
  });

  afterEach(() => {
    cleanup();
  });

  it("previews file count, invalidates preview on path edit, and applies relocation", async () => {
    mocks.relocateFolder
      .mockResolvedValueOnce({ accepted: true, applied: false, files: 12, staging: 2 })
      .mockResolvedValueOnce({ accepted: true, applied: false, files: 24, staging: 0 })
      .mockResolvedValueOnce({ accepted: true, applied: true, files: 24, staging: 0 });
    const onrelocated = vi.fn();

    render(RelocateFolderDialog, {
      open: true,
      oldPath: "/synthetic/old-drive/videos",
      onrelocated,
    });

    expect(screen.getByTestId("relocate-old-path")).toHaveTextContent("/synthetic/old-drive/videos");
    const input = screen.getByTestId("relocate-new-path-input") as HTMLInputElement;
    const checkBtn = screen.getByTestId("relocate-check-btn");
    const applyBtn = screen.getByTestId("relocate-apply-btn");

    expect(checkBtn).toBeDisabled();
    expect(applyBtn).toBeDisabled();

    await fireEvent.input(input, { target: { value: "  /synthetic/new-drive/videos  " } });
    expect(checkBtn).not.toBeDisabled();
    expect(applyBtn).toBeDisabled();

    await fireEvent.click(checkBtn);

    await waitFor(() => {
      expect(screen.getByTestId("relocate-preview")).toBeInTheDocument();
    });
    expect(mocks.relocateFolder).toHaveBeenNthCalledWith(
      1,
      "/synthetic/old-drive/videos",
      "/synthetic/new-drive/videos",
      false,
    );
    expect(screen.getByTestId("relocate-preview")).toHaveTextContent(
      "파일 12개의 판단·그룹을 새 위치로 옮깁니다",
    );
    expect(screen.getByTestId("relocate-preview-count")).toHaveTextContent("12");
    expect(screen.getByTestId("relocate-preview-staging")).toHaveTextContent("2");
    expect(applyBtn).not.toBeDisabled();

    // Editing the path invalidates the previous preview until checked again.
    await fireEvent.input(input, { target: { value: "/synthetic/other-drive/videos" } });
    expect(screen.queryByTestId("relocate-preview")).toBeNull();
    expect(applyBtn).toBeDisabled();

    // Submitting via form (Enter) previews the edited path.
    await fireEvent.submit(input.closest("form")!);
    await waitFor(() => {
      expect(screen.getByTestId("relocate-preview")).toHaveTextContent(
        "파일 24개의 판단·그룹을 새 위치로 옮깁니다",
      );
    });
    expect(screen.queryByTestId("relocate-preview-staging")).toBeNull();
    expect(applyBtn).not.toBeDisabled();

    await fireEvent.click(applyBtn);

    await waitFor(() => {
      expect(onrelocated).toHaveBeenCalledWith({
        oldPath: "/synthetic/old-drive/videos",
        newPath: "/synthetic/other-drive/videos",
        files: 24,
        staging: 0,
      });
    });
    expect(mocks.relocateFolder).toHaveBeenNthCalledWith(
      3,
      "/synthetic/old-drive/videos",
      "/synthetic/other-drive/videos",
      true,
    );
  });

  it("populates new path from the folder picker and clears stale preview", async () => {
    mocks.pickFolder.mockResolvedValueOnce("/synthetic/picked/videos");
    mocks.relocateFolder.mockResolvedValueOnce({
      accepted: true,
      applied: false,
      files: 5,
      staging: 0,
    });

    render(RelocateFolderDialog, {
      open: true,
      oldPath: "/synthetic/old/videos",
      onrelocated: vi.fn(),
    });

    await fireEvent.click(screen.getByTestId("relocate-browse-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("relocate-new-path-input")).toHaveValue(
        "/synthetic/picked/videos",
      );
    });
    expect(mocks.pickFolder).toHaveBeenCalledWith(undefined);

    await fireEvent.click(screen.getByTestId("relocate-check-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("relocate-preview")).toHaveTextContent(
        "파일 5개의 판단·그룹을 새 위치로 옮깁니다",
      );
    });
  });

  it("shows localized Korean refusal messages with no raw codes or English text", async () => {
    render(RelocateFolderDialog, {
      open: true,
      oldPath: "/synthetic/old/videos",
      onrelocated: vi.fn(),
    });

    const input = screen.getByTestId("relocate-new-path-input");
    const checkBtn = screen.getByTestId("relocate-check-btn");
    const applyBtn = screen.getByTestId("relocate-apply-btn");

    await fireEvent.input(input, { target: { value: "/synthetic/new/videos" } });

    for (const code of [...RELOCATE_REFUSAL_CODES, "RELOCATE_UNKNOWN_FUTURE", null]) {
      mocks.relocateFolder.mockResolvedValueOnce({ accepted: false, code });
      await fireEvent.click(checkBtn);
      await waitFor(() => {
        expect(screen.getByTestId("relocate-error")).toBeInTheDocument();
      });
      const text = screen.getByTestId("relocate-error").textContent ?? "";
      expect(text.trim().length).toBeGreaterThan(0);
      expect(text).not.toMatch(/RELOCATE_/);
      expect(text).not.toMatch(/[A-Za-z]{4,}/);
      expect(applyBtn).toBeDisabled();
    }
  });

  it("clears preview and shows refusal alert when apply is refused after preview", async () => {
    mocks.relocateFolder
      .mockResolvedValueOnce({ accepted: true, applied: false, files: 8, staging: 0 })
      .mockResolvedValueOnce({ accepted: false, code: "RELOCATE_TASK_RUNNING" });
    const onrelocated = vi.fn();

    render(RelocateFolderDialog, {
      open: true,
      oldPath: "/synthetic/old/videos",
      onrelocated,
    });

    await fireEvent.input(screen.getByTestId("relocate-new-path-input"), {
      target: { value: "/synthetic/new/videos" },
    });
    await fireEvent.click(screen.getByTestId("relocate-check-btn"));
    await screen.findByTestId("relocate-preview");

    await fireEvent.click(screen.getByTestId("relocate-apply-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("relocate-error")).toHaveTextContent(
        t("relocate_refusal.task_running"),
      );
    });
    expect(screen.queryByTestId("relocate-preview")).toBeNull();
    expect(screen.getByTestId("relocate-apply-btn")).toBeDisabled();
    expect(onrelocated).not.toHaveBeenCalled();
  });

  it("shows localized fallback on unexpected transport failure without leaking raw English error", async () => {
    mocks.relocateFolder.mockRejectedValueOnce(new Error("TypeError: Failed to fetch"));

    render(RelocateFolderDialog, {
      open: true,
      oldPath: "/synthetic/old/videos",
      onrelocated: vi.fn(),
    });

    await fireEvent.input(screen.getByTestId("relocate-new-path-input"), {
      target: { value: "/synthetic/new/videos" },
    });
    await fireEvent.click(screen.getByTestId("relocate-check-btn"));

    await waitFor(() => {
      expect(screen.getByTestId("relocate-error")).toHaveTextContent(t("relocate.request_failed"));
    });
    expect(screen.getByTestId("relocate-error").textContent).not.toContain("Failed to fetch");
  });

  it("prefills new path when initialNewPath is provided from a relocation suggestion", async () => {
    mocks.relocateFolder.mockResolvedValueOnce({
      accepted: true,
      applied: false,
      files: 11,
      staging: 0,
    });

    render(RelocateFolderDialog, {
      open: true,
      oldPath: "/synthetic/offline/videos",
      initialNewPath: "/synthetic/moved/videos",
      onrelocated: vi.fn(),
    });

    expect(screen.getByTestId("relocate-old-path")).toHaveTextContent("/synthetic/offline/videos");
    expect(screen.getByTestId("relocate-new-path-input")).toHaveValue("/synthetic/moved/videos");
    const checkBtn = screen.getByTestId("relocate-check-btn");
    expect(checkBtn).toBeEnabled();

    await fireEvent.click(checkBtn);
    await waitFor(() => {
      expect(mocks.relocateFolder).toHaveBeenCalledWith(
        "/synthetic/offline/videos",
        "/synthetic/moved/videos",
        false,
      );
    });
  });
});
