// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { MissingHold } from "#lib/model/types.ts";

const mocks = vi.hoisted(() => ({
  listMissingHolds: vi.fn(),
  resolveMissingHold: vi.fn(),
}));

vi.mock("#lib/app-data.ts", () => ({
  dataSource: mocks,
}));

import MissingHoldsDialog, { isStaleError } from "./MissingHoldsDialog.svelte";

const sampleHold1: MissingHold = {
  dirKey: "c:/videos/empty_dir_1",
  dirPath: "C:/Videos/empty_dir_1",
  fileCount: 3,
  revision: 1,
  firstSeenAt: 1700000000,
  lastSeenAt: 1700001000,
  lastOnlineAt: 1699990000,
};

const sampleHold2: MissingHold = {
  dirKey: "c:/videos/empty_dir_2",
  dirPath: "C:/Videos/empty_dir_2",
  fileCount: 1,
  revision: 2,
  firstSeenAt: 1700000500,
  lastSeenAt: 1700001500,
  lastOnlineAt: null,
};

describe("isStaleError", () => {
  it("detects error with MISSING_HOLD_STALE code", () => {
    const err = Object.assign(new Error("some error"), { code: "MISSING_HOLD_STALE" });
    expect(isStaleError(err)).toBe(true);
  });

  it("returns false for non-stale errors or errors without MISSING_HOLD_STALE code", () => {
    expect(isStaleError(new Error("Network timeout"))).toBe(false);
    expect(isStaleError(new Error("MISSING_HOLD_STALE"))).toBe(false);
    expect(isStaleError({ code: "OTHER_ERROR" })).toBe(false);
    expect(isStaleError(null)).toBe(false);
    expect(isStaleError(undefined)).toBe(false);
  });
});

describe("MissingHoldsDialog", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  afterEach(() => {
    cleanup();
  });

  it("loads and displays empty message when no holds are returned", async () => {
    mocks.listMissingHolds.mockResolvedValueOnce([]);
    render(MissingHoldsDialog, { open: true });

    await waitFor(() => {
      expect(screen.getByTestId("missing-holds-empty")).toBeInTheDocument();
    });
    expect(mocks.listMissingHolds).toHaveBeenCalledTimes(1);
  });

  it("renders holds list with details and formatted timestamps", async () => {
    mocks.listMissingHolds.mockResolvedValueOnce([sampleHold1, sampleHold2]);
    render(MissingHoldsDialog, { open: true });

    await waitFor(() => {
      expect(screen.getAllByTestId("missing-hold-item")).toHaveLength(2);
    });

    expect(screen.getByText("C:/Videos/empty_dir_1")).toBeInTheDocument();
    expect(screen.getByText("C:/Videos/empty_dir_2")).toBeInTheDocument();
    expect(screen.getByText("3개 파일")).toBeInTheDocument();
    expect(screen.getByText("1개 파일")).toBeInTheDocument();
    // sampleHold2 has lastOnlineAt: null -> unknown
    expect(screen.getByText("알 수 없음")).toBeInTheDocument();
  });

  it("resolves a hold with confirm_removed and keeps remaining items", async () => {
    mocks.listMissingHolds.mockResolvedValueOnce([sampleHold1, sampleHold2]);
    mocks.resolveMissingHold.mockResolvedValueOnce(undefined);
    const onresolved = vi.fn();

    render(MissingHoldsDialog, { open: true, onresolved });

    await waitFor(() => {
      expect(screen.getAllByTestId("missing-hold-item")).toHaveLength(2);
    });

    const confirmBtns = screen.getAllByTestId("missing-hold-confirm-removed");
    await fireEvent.click(confirmBtns[0]);

    await waitFor(() => {
      expect(mocks.resolveMissingHold).toHaveBeenCalledWith(
        sampleHold1.dirKey,
        sampleHold1.revision,
        "confirm_removed",
      );
    });

    await waitFor(() => {
      expect(screen.getAllByTestId("missing-hold-item")).toHaveLength(1);
    });
    expect(screen.queryByText("C:/Videos/empty_dir_1")).not.toBeInTheDocument();
    expect(screen.getByText("C:/Videos/empty_dir_2")).toBeInTheDocument();
    expect(onresolved).toHaveBeenCalledTimes(1);
  });

  it("resolves a hold with keep action", async () => {
    mocks.listMissingHolds.mockResolvedValueOnce([sampleHold1]);
    mocks.resolveMissingHold.mockResolvedValueOnce(undefined);
    const onresolved = vi.fn();

    render(MissingHoldsDialog, { open: true, onresolved });

    await waitFor(() => {
      expect(screen.getAllByTestId("missing-hold-item")).toHaveLength(1);
    });

    const keepBtn = screen.getByTestId("missing-hold-keep");
    await fireEvent.click(keepBtn);

    await waitFor(() => {
      expect(mocks.resolveMissingHold).toHaveBeenCalledWith(
        sampleHold1.dirKey,
        sampleHold1.revision,
        "keep",
      );
    });

    await waitFor(() => {
      expect(screen.getByTestId("missing-holds-empty")).toBeInTheDocument();
    });
    expect(onresolved).toHaveBeenCalledTimes(1);
  });

  it("handles stale reject by displaying notice and reloading the list", async () => {
    mocks.listMissingHolds.mockResolvedValueOnce([sampleHold1]);
    const staleErr = Object.assign(new Error("The folder changed. The list was reloaded."), {
      code: "MISSING_HOLD_STALE",
    });
    mocks.resolveMissingHold.mockRejectedValueOnce(staleErr);

    const refreshedHold: MissingHold = {
      ...sampleHold1,
      revision: 2,
      fileCount: 4,
    };
    mocks.listMissingHolds.mockResolvedValueOnce([refreshedHold]);
    const onresolved = vi.fn();

    render(MissingHoldsDialog, { open: true, onresolved });

    await waitFor(() => {
      expect(screen.getAllByTestId("missing-hold-item")).toHaveLength(1);
    });

    const keepBtn = screen.getByTestId("missing-hold-keep");
    await fireEvent.click(keepBtn);

    await waitFor(() => {
      expect(screen.getByTestId("missing-hold-stale-notice")).toBeInTheDocument();
    });

    // Verify it reloaded listMissingHolds
    expect(mocks.listMissingHolds).toHaveBeenCalledTimes(2);
    expect(onresolved).toHaveBeenCalledTimes(1);

    await waitFor(() => {
      expect(screen.getByText("4개 파일")).toBeInTheDocument();
    });
  });

  it("asserts onresolved runs on stale", async () => {
    mocks.listMissingHolds.mockResolvedValueOnce([sampleHold1]);
    const staleErr = Object.assign(new Error("stale"), { code: "MISSING_HOLD_STALE" });
    mocks.resolveMissingHold.mockRejectedValueOnce(staleErr);
    mocks.listMissingHolds.mockResolvedValueOnce([]);
    const onresolved = vi.fn();

    render(MissingHoldsDialog, { open: true, onresolved });

    await waitFor(() => {
      expect(screen.getAllByTestId("missing-hold-item")).toHaveLength(1);
    });

    await fireEvent.click(screen.getByTestId("missing-hold-confirm-removed"));

    await waitFor(() => {
      expect(onresolved).toHaveBeenCalledTimes(1);
    });
  });

  it("displays generic error if resolve fails with non-stale error", async () => {
    mocks.listMissingHolds.mockResolvedValueOnce([sampleHold1]);
    mocks.resolveMissingHold.mockRejectedValueOnce(new Error("Disk IO error"));

    render(MissingHoldsDialog, { open: true });

    await waitFor(() => {
      expect(screen.getAllByTestId("missing-hold-item")).toHaveLength(1);
    });

    const confirmBtn = screen.getByTestId("missing-hold-confirm-removed");
    await fireEvent.click(confirmBtn);

    await waitFor(() => {
      expect(screen.getByTestId("missing-hold-error")).toHaveTextContent("Disk IO error");
    });
    expect(mocks.listMissingHolds).toHaveBeenCalledTimes(1);
  });

  it("disables closing while a resolve request is in flight", async () => {
    mocks.listMissingHolds.mockResolvedValueOnce([sampleHold1]);
    let resolveReq!: () => void;
    mocks.resolveMissingHold.mockImplementationOnce(
      () => new Promise<void>((resolve) => { resolveReq = resolve; }),
    );

    render(MissingHoldsDialog, { open: true });

    await waitFor(() => {
      expect(screen.getAllByTestId("missing-hold-item")).toHaveLength(1);
    });

    await fireEvent.click(screen.getByTestId("missing-hold-keep"));

    const keepBtn = screen.getByTestId("missing-hold-keep");
    const confirmRemovedBtn = screen.getByTestId("missing-hold-confirm-removed");
    expect(keepBtn).toHaveAttribute("aria-busy", "true");
    expect(confirmRemovedBtn).toHaveAttribute("aria-busy", "false");
    expect(keepBtn).toBeDisabled();
    expect(confirmRemovedBtn).toBeDisabled();

    const closeBtn = screen.getByRole("button", { name: "닫기" });
    expect(closeBtn).toBeDisabled();
    await fireEvent.keyDown(document.body, { key: "Escape" });
    expect(screen.getByTestId("missing-holds-dialog")).toBeInTheDocument();

    resolveReq();
    await waitFor(() => {
      expect(closeBtn).toBeEnabled();
    });
  });
});
