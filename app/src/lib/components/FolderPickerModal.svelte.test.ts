// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import FolderPickerModal from "./FolderPickerModal.svelte";
import { folderPickerStore } from "#lib/stores/folderPickerStore.svelte.ts";
import * as rpc from "#lib/ipc/rpc.ts";

describe("FolderPickerModal keyboard interactions", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    folderPickerStore.cancel();
    cleanup();
  });

  it("navigates into a folder on Enter without closing/confirming the modal", async () => {
    vi.spyOn(rpc, "listDirectories")
      .mockResolvedValueOnce({
        currentPath: "/media",
        parentPath: "/",
        basePath: "/media",
        entries: [{ name: "Movies", path: "/media/Movies", hasSubdirs: true }],
        exists: true,
        readable: true,
        error: null,
      })
      .mockResolvedValueOnce({
        currentPath: "/media/Movies",
        parentPath: "/media",
        basePath: "/media",
        entries: [],
        exists: true,
        readable: true,
        error: null,
      });

    render(FolderPickerModal);
    let resolved: string | null | undefined;
    const promise = folderPickerStore.open("/media").then((v) => {
      resolved = v;
    });

    const option = await screen.findByText("Movies");
    const row = option.closest('button, [role="option"]') as HTMLElement;
    expect(row).not.toBeNull();

    await fireEvent.keyDown(row, { key: "Enter" });

    await waitFor(() => expect(folderPickerStore.currentPath).toBe("/media/Movies"));
    expect(folderPickerStore.isOpen).toBe(true);
    expect(resolved).toBeUndefined();

    folderPickerStore.cancel();
    await promise;
  });

  it("keeps conservatively unknown subdirectories after the eager scan cap navigable", async () => {
    const entries = Array.from({ length: 100 }, (_, index) => ({
      name: `Known ${index}`,
      path: `/media/Known-${index}`,
      hasSubdirs: false,
    }));
    entries.push({
      name: "Unknown",
      path: "/media/Unknown",
      hasSubdirs: true,
    });
    vi.spyOn(rpc, "listDirectories")
      .mockResolvedValueOnce({
        currentPath: "/media",
        parentPath: "/",
        basePath: "/media",
        entries,
        exists: true,
        readable: true,
        error: null,
      })
      .mockResolvedValueOnce({
        currentPath: "/media/Unknown",
        parentPath: "/media",
        basePath: "/media",
        entries: [],
        exists: true,
        readable: true,
        error: null,
      });

    render(FolderPickerModal);
    const promise = folderPickerStore.open("/media");
    const option = await screen.findByText("Unknown");
    const row = option.closest('button, [role="option"]') as HTMLElement;
    expect(row).not.toBeNull();
    await fireEvent.keyDown(row, { key: "Enter" });

    await waitFor(() => expect(folderPickerStore.currentPath).toBe("/media/Unknown"));
    folderPickerStore.cancel();
    await promise;
  });

  it("does not confirm when pressing Enter on the Cancel button", async () => {
    vi.spyOn(rpc, "listDirectories").mockResolvedValueOnce({
      currentPath: "/media",
      parentPath: "/",
      basePath: "/media",
      entries: [],
      exists: true,
      readable: true,
      error: null,
    });

    render(FolderPickerModal);
    let resolved: string | null | undefined;
    const promise = folderPickerStore.open("/media").then((v) => {
      resolved = v;
    });

    await waitFor(() => expect(folderPickerStore.currentPath).toBe("/media"));
    const cancelBtn = screen.getByRole("button", { name: "취소" });
    await fireEvent.keyDown(cancelBtn, { key: "Enter" });
    await Promise.resolve();

    // Keydown on Cancel must never trigger confirm().
    expect(resolved).toBeUndefined();
    expect(folderPickerStore.isOpen).toBe(true);

    folderPickerStore.cancel();
    await promise;
  });

  it("provides accessible names for nav buttons and directory list without nesting interactive controls", async () => {
    vi.spyOn(rpc, "listDirectories").mockResolvedValueOnce({
      currentPath: "/media",
      parentPath: "/",
      basePath: "/media",
      entries: [{ name: "Movies", path: "/media/Movies", hasSubdirs: true }],
      exists: true,
      readable: true,
      error: null,
    });

    const { container } = render(FolderPickerModal);
    const promise = folderPickerStore.open("/media");

    await screen.findByText("Movies");
    const homeBtn = screen.getByRole("button", { name: "Media Library 기본 경로로 이동" });
    const parentBtn = screen.getByRole("button", { name: "상위 폴더로 이동" });
    expect(homeBtn).toHaveAttribute("aria-label", "Media Library 기본 경로로 이동");
    expect(parentBtn).toHaveAttribute("aria-label", "상위 폴더로 이동");

    const list = screen.getByRole("list", { name: "탐색 폴더 선택" });
    expect(list).toBeInTheDocument();

    // No interactive button may be nested inside another interactive control (WCAG / axe nested-interactive).
    expect(container.querySelectorAll('button button, [role="option"] button')).toHaveLength(0);
    expect(container.querySelector(".fpm-chosen-val")).toHaveAttribute("translate", "no");

    folderPickerStore.cancel();
    await promise;
  });

  it("disables confirmation and ignores confirm() when the current path reports an error", async () => {
    vi.spyOn(rpc, "listDirectories").mockResolvedValueOnce({
      currentPath: "/nonexistent",
      parentPath: "/",
      basePath: "/media",
      entries: [],
      exists: false,
      readable: false,
      error: "경로를 찾을 수 없습니다",
    });

    render(FolderPickerModal);
    let resolved: string | null | undefined;
    const promise = folderPickerStore.open("/nonexistent").then((v) => {
      resolved = v;
    });

    await waitFor(() => expect(folderPickerStore.error).toBe("경로를 찾을 수 없습니다"));
    const confirmBtn = screen.getByRole("button", { name: "이 폴더 선택" });
    expect(confirmBtn).toBeDisabled();

    folderPickerStore.confirm();
    await Promise.resolve();
    expect(resolved).toBeUndefined();
    expect(folderPickerStore.isOpen).toBe(true);

    folderPickerStore.cancel();
    await promise;
  });

  it("C5-12 (A-19): restores focus to the previously focused trigger after closing", async () => {
    vi.spyOn(rpc, "listDirectories").mockResolvedValueOnce({
      currentPath: "/media",
      parentPath: "/",
      basePath: "/media",
      entries: [],
      exists: true,
      readable: true,
      error: null,
    });

    const trigger = document.createElement("button");
    trigger.textContent = "Browse";
    document.body.appendChild(trigger);
    trigger.focus();
    expect(document.activeElement).toBe(trigger);

    try {
      render(FolderPickerModal);
      const promise = folderPickerStore.open("/media");
      await waitFor(() => expect(folderPickerStore.currentPath).toBe("/media"));

      const cancelBtn = screen.getByRole("button", { name: "취소" });
      cancelBtn.focus();
      expect(document.activeElement).toBe(cancelBtn);

      await fireEvent.click(cancelBtn);
      await promise;
      await waitFor(() => expect(document.activeElement).toBe(trigger));
    } finally {
      trigger.remove();
    }
  });
});
