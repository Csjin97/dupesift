// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import CommandPalette from "./CommandPalette.svelte";
import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
import { progressStore } from "#lib/stores/progressStore.svelte.ts";
import * as settingsModule from "#lib/data/settings.ts";
import * as rpcModule from "#lib/ipc/rpc.ts";

const { mockGoto } = vi.hoisted(() => ({
  mockGoto: vi.fn(),
}));

vi.mock("$app/navigation", () => ({
  goto: mockGoto,
}));

vi.mock("$app/state", () => ({
  page: {
    url: new URL("http://localhost/dashboard"),
  },
}));

describe("CommandPalette", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    mockGoto.mockReset();
    mockGoto.mockResolvedValue(undefined);
    settingsStore.reset();
    progressStore.clearSnapshot();
  });

  afterEach(() => {
    cleanup();
  });

  it("renders accessible combobox/listbox and navigates via ArrowDown + Enter", async () => {
    render(CommandPalette, { props: { open: true } });

    const input = screen.getByTestId("command-palette-input");
    expect(input).toHaveAttribute("role", "combobox");
    expect(input).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("listbox")).toBeInTheDocument();

    await fireEvent.keyDown(input, { key: "ArrowDown" });
    await fireEvent.keyDown(input, { key: "Enter" });

    await waitFor(() => expect(mockGoto).toHaveBeenCalledWith("/"));
  });

  it("shows dynamic review search action when typing a group ID or filename", async () => {
    render(CommandPalette, { props: { open: true } });

    const input = screen.getByTestId("command-palette-input");
    await fireEvent.input(input, { target: { value: "#102" } });

    const searchCmd = screen.getByTestId("cmd-item-search-review-query");
    expect(searchCmd).toHaveTextContent("#102");

    await fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(mockGoto).toHaveBeenCalledWith("/?q=%23102"));
  });

  it("switches keep policy and persists via updateSettings", async () => {
    const updateSpy = vi
      .spyOn(settingsModule, "updateSettings")
      .mockImplementation(async (updater) => updater(settingsStore.current));

    render(CommandPalette, { props: { open: true } });
    await fireEvent.click(screen.getByTestId("cmd-item-policy-max_quality"));

    await waitFor(() => expect(updateSpy).toHaveBeenCalledTimes(1));
    expect(settingsStore.current.bestCopyMode).toBe("max_quality");
  });

  it("invokes rescanDirectory for registered folders", async () => {
    settingsStore.update({
      ...settingsStore.current,
      scanFolders: ["/synthetic/a", "/synthetic/b"],
    });
    const rescanSpy = vi.spyOn(rpcModule, "rescanDirectory").mockResolvedValue("ok");
    const refreshSpy = vi.spyOn(progressStore, "refreshAfterControl").mockResolvedValue(undefined);

    render(CommandPalette, { props: { open: true } });
    await fireEvent.click(screen.getByTestId("cmd-item-action-rescan-all"));

    await waitFor(() => expect(rescanSpy).toHaveBeenCalledTimes(2));
    expect(rescanSpy).toHaveBeenNthCalledWith(1, "/synthetic/a");
    expect(rescanSpy).toHaveBeenNthCalledWith(2, "/synthetic/b");
    expect(refreshSpy).toHaveBeenCalledTimes(1);
  });

  it("triggers indexing start/pause command", async () => {
    const runSpy = vi.spyOn(rpcModule, "runCommand").mockResolvedValue("ok");
    const refreshSpy = vi.spyOn(progressStore, "refreshAfterControl").mockResolvedValue(undefined);

    render(CommandPalette, { props: { open: true } });
    await fireEvent.click(screen.getByTestId("cmd-item-action-toggle-indexing"));

    await waitFor(() => expect(runSpy).toHaveBeenCalledWith("start"));
    expect(refreshSpy).toHaveBeenCalledTimes(1);
  });
});
