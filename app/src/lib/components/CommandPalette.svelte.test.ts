// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import CommandPalette from "./CommandPalette.svelte";
import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
import { progressStore } from "#lib/stores/progressStore.svelte.ts";
import { errorStore } from "#lib/stores/errorStore.svelte.ts";
import { reviewBannerStore } from "#lib/stores/reviewBannerStore.ts";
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
    errorStore.dismissAll();
    reviewBannerStore.reset();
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
    const label = searchCmd.querySelector(".cmd-palette__item-label");
    expect(label?.getAttribute("title")).toContain("#102");

    await fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(mockGoto).toHaveBeenCalledWith("/?q=%23102&review=ALL"));
  });

  it("switches keep policy, persists via updateSettings, and shows a success toast", async () => {
    const updateSpy = vi
      .spyOn(settingsModule, "updateSettings")
      .mockImplementation(async (updater) => updater(settingsStore.current));

    render(CommandPalette, { props: { open: true } });
    await fireEvent.click(screen.getByTestId("cmd-item-policy-max_quality"));

    await waitFor(() => expect(updateSpy).toHaveBeenCalledTimes(1));
    expect(settingsStore.current.bestCopyMode).toBe("max_quality");
    expect(errorStore.notices).toHaveLength(1);
    expect(errorStore.notices[0].severity).toBe("success");
    expect(errorStore.notices[0].message).toContain("최고 화질 우선");
  });

  it("invokes rescanDirectory for registered folders and shows a success toast", async () => {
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
    expect(errorStore.notices).toHaveLength(1);
    expect(errorStore.notices[0].message).toContain("2개 폴더");
  });

  it("triggers indexing start/pause command and shows a success toast", async () => {
    const runSpy = vi.spyOn(rpcModule, "runCommand").mockResolvedValue("ok");
    const refreshSpy = vi.spyOn(progressStore, "refreshAfterControl").mockResolvedValue(undefined);

    render(CommandPalette, { props: { open: true } });
    await fireEvent.click(screen.getByTestId("cmd-item-action-toggle-indexing"));

    await waitFor(() => expect(runSpy).toHaveBeenCalledWith("start"));
    expect(refreshSpy).toHaveBeenCalledTimes(1);
    expect(errorStore.notices).toHaveLength(1);
    expect(errorStore.notices[0].severity).toBe("success");
  });

  it("AG-3: records a pending policy cleanup request when review route listener is not yet mounted", async () => {
    render(CommandPalette, { props: { open: true } });
    await fireEvent.click(screen.getByTestId("cmd-item-action-policy-cleanup"));

    await waitFor(() => expect(mockGoto).toHaveBeenCalledWith("/"));
    expect(reviewBannerStore.consumePolicyCleanup()).toBe(true);
    expect(reviewBannerStore.consumePolicyCleanup()).toBe(false);
  });
});
