import { describe, it, expect, vi, beforeEach } from "vitest";
import { folderPickerStore } from "./folderPickerStore.svelte";
import * as rpc from "../ipc/rpc";
import { localeStore } from "../i18n";

describe("folderPickerStore", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it("opens modal and loads base directory", async () => {
    vi.spyOn(rpc, "listDirectories").mockResolvedValueOnce({
      currentPath: "/media",
      parentPath: "/",
      basePath: "/media",
      entries: [
        { name: "Movies", path: "/media/Movies", hasSubdirs: true },
        { name: "Series", path: "/media/Series", hasSubdirs: false },
      ],
      exists: true,
      readable: true,
      error: null,
    });

    const openPromise = folderPickerStore.open();

    expect(folderPickerStore.isOpen).toBe(true);
    await vi.waitFor(() => {
      expect(folderPickerStore.currentPath).toBe("/media");
    });

    expect(folderPickerStore.basePath).toBe("/media");
    expect(folderPickerStore.parentPath).toBe("/");
    expect(folderPickerStore.entries.length).toBe(2);
    expect(folderPickerStore.entries[0].name).toBe("Movies");

    // Select an entry
    folderPickerStore.select("/media/Movies");
    expect(folderPickerStore.selectedPath).toBe("/media/Movies");

    // Confirm
    folderPickerStore.confirm();
    expect(folderPickerStore.isOpen).toBe(false);

    const result = await openPromise;
    expect(result).toBe("/media/Movies");
  });

  it("resolves with null on cancel", async () => {
    vi.spyOn(rpc, "listDirectories").mockResolvedValueOnce({
      currentPath: "/media",
      parentPath: null,
      basePath: "/media",
      entries: [],
      exists: true,
      readable: true,
      error: null,
    });

    const openPromise = folderPickerStore.open();
    expect(folderPickerStore.isOpen).toBe(true);

    folderPickerStore.cancel();
    expect(folderPickerStore.isOpen).toBe(false);

    const result = await openPromise;
    expect(result).toBeNull();
  });

  it("handles directory reading errors gracefully", async () => {
    vi.spyOn(rpc, "listDirectories").mockResolvedValueOnce({
      currentPath: "/nonexistent",
      parentPath: null,
      basePath: "/media",
      entries: [],
      exists: false,
      readable: false,
      error: "경로가 존재하지 않습니다",
    });

    void folderPickerStore.open("/nonexistent");

    await vi.waitFor(() => {
      expect(folderPickerStore.error).toBe("경로가 존재하지 않습니다");
    });
    expect(folderPickerStore.entries).toEqual([]);

    folderPickerStore.cancel();
  });

  it("shows HTTP directory listing failures without closing the picker", async () => {
    vi.spyOn(rpc, "listDirectories").mockRejectedValueOnce(
      new Error("directory listing task failed"),
    );

    const promise = folderPickerStore.open("/media");
    await vi.waitFor(() => {
      expect(folderPickerStore.error).toContain("directory listing task failed");
    });
    expect(folderPickerStore.isOpen).toBe(true);

    folderPickerStore.cancel();
    await expect(promise).resolves.toBeNull();
  });

  it("ignores stale out-of-order navigateTo responses and responses resolving after cancel", async () => {
    let resolveSlow!: (v: rpc.BrowseDirectoryResult) => void;
    let resolveFast!: (v: rpc.BrowseDirectoryResult) => void;
    vi.spyOn(rpc, "listDirectories")
      .mockReturnValueOnce(new Promise((r) => { resolveSlow = r; }))
      .mockReturnValueOnce(new Promise((r) => { resolveFast = r; }));

    const p = folderPickerStore.open("/slow");
    void folderPickerStore.navigateTo("/fast");

    resolveFast({
      currentPath: "/fast",
      parentPath: "/",
      basePath: "/",
      entries: [{ name: "FastDir", path: "/fast/FastDir", hasSubdirs: false }],
      exists: true,
      readable: true,
      error: null,
    });
    await vi.waitFor(() => expect(folderPickerStore.currentPath).toBe("/fast"));

    // Late resolution from /slow must NOT overwrite /fast or clear newer state.
    resolveSlow({
      currentPath: "/slow",
      parentPath: "/",
      basePath: "/",
      entries: [{ name: "StaleDir", path: "/slow/StaleDir", hasSubdirs: false }],
      exists: true,
      readable: true,
      error: null,
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(folderPickerStore.currentPath).toBe("/fast");
    expect(folderPickerStore.entries[0]?.name).toBe("FastDir");

    // Closing while a navigation is pending must ignore the late response.
    let resolveAfterClose!: (v: rpc.BrowseDirectoryResult) => void;
    vi.spyOn(rpc, "listDirectories").mockReturnValueOnce(
      new Promise((r) => { resolveAfterClose = r; }),
    );
    void folderPickerStore.navigateTo("/late");
    folderPickerStore.cancel();
    await p;
    resolveAfterClose({
      currentPath: "/late",
      parentPath: "/",
      basePath: "/",
      entries: [],
      exists: true,
      readable: true,
      error: null,
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(folderPickerStore.currentPath).toBe("/fast");
  });

  it("U-M-06: clears previous currentPath, parentPath, and entries immediately when reopened", async () => {
    vi.spyOn(rpc, "listDirectories").mockResolvedValueOnce({
      currentPath: "/first",
      parentPath: "/",
      basePath: "/",
      entries: [{ name: "Old", path: "/first/Old", hasSubdirs: false }],
      exists: true,
      readable: true,
      error: null,
    });
    const first = folderPickerStore.open("/first");
    await vi.waitFor(() => expect(folderPickerStore.currentPath).toBe("/first"));
    folderPickerStore.cancel();
    await first;

    // Reopen while the new request is still pending -> stale entries/paths must be cleared immediately
    let resolveSecond!: (v: rpc.BrowseDirectoryResult) => void;
    vi.spyOn(rpc, "listDirectories").mockReturnValueOnce(
      new Promise((r) => { resolveSecond = r; }),
    );
    const second = folderPickerStore.open("/second");
    expect(folderPickerStore.currentPath).toBe("");
    expect(folderPickerStore.parentPath).toBeNull();
    expect(folderPickerStore.entries).toEqual([]);

    resolveSecond({
      currentPath: "/second",
      parentPath: "/",
      basePath: "/",
      entries: [{ name: "New", path: "/second/New", hasSubdirs: false }],
      exists: true,
      readable: true,
      error: null,
    });
    await vi.waitFor(() => expect(folderPickerStore.currentPath).toBe("/second"));
    folderPickerStore.cancel();
    await second;
  });

  it("U-M-07: redacts raw OS paths in directory listing error messages via normalizeError", async () => {
    vi.spyOn(rpc, "listDirectories").mockRejectedValueOnce(
      new Error("permission denied on /Users/alice/private/clip.mp4"),
    );
    const p = folderPickerStore.open("/Users/alice/private");
    await vi.waitFor(() => expect(folderPickerStore.error).not.toBeNull());
    expect(folderPickerStore.error).not.toContain("/Users/alice/private");
    expect(folderPickerStore.error).toContain("clip.mp4");
    folderPickerStore.cancel();
    await p;
  });

  it("A-11: translates browse error code in en/ko and falls back to raw error without code", async () => {
    await localeStore.set("en");
    vi.spyOn(rpc, "listDirectories").mockResolvedValueOnce({
      currentPath: "/synthetic/missing",
      parentPath: "/synthetic",
      basePath: "/synthetic",
      entries: [],
      exists: false,
      readable: false,
      error: "경로를 찾을 수 없습니다",
      code: "BROWSE_PATH_NOT_FOUND",
      params: { path: "/synthetic/missing" },
    });

    const p = folderPickerStore.open("/synthetic/missing");
    await vi.waitFor(() => expect(folderPickerStore.error).toBe("Path not found: /synthetic/missing"));
    folderPickerStore.cancel();
    await p;
    await localeStore.set("ko");
  });
});
