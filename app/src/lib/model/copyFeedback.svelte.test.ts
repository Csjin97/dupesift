// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createCopyFeedback } from "./copyFeedback.svelte";

describe("createCopyFeedback clipboard fallback", () => {
  const originalClipboard = navigator.clipboard;
  const originalExecCommand = document.execCommand;

  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    Object.defineProperty(navigator, "clipboard", {
      value: originalClipboard,
      configurable: true,
    });
    document.execCommand = originalExecCommand;
  });

  it("falls back to document.execCommand('copy') when navigator.clipboard is unavailable (HTTP LAN)", async () => {
    Object.defineProperty(navigator, "clipboard", {
      value: undefined,
      configurable: true,
    });
    const execSpy = vi.fn(() => true);
    document.execCommand = execSpy;

    const fb = createCopyFeedback(500);
    expect(() => fb.copy(7, "/media/video.mp4")).not.toThrow();
    await Promise.resolve();
    await Promise.resolve();

    expect(execSpy).toHaveBeenCalledWith("copy");
    expect(fb.copiedId).toBe(7);
  });

  it("warns without throwing synchronously when neither Clipboard API nor execCommand works", async () => {
    Object.defineProperty(navigator, "clipboard", {
      value: undefined,
      configurable: true,
    });
    document.execCommand = vi.fn(() => false);
    const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});

    const fb = createCopyFeedback(500);
    expect(() => fb.copy(9, "/media/video.mp4")).not.toThrow();
    await new Promise((resolve) => setTimeout(resolve, 0));

    expect(fb.copiedId).toBeNull();
    expect(warnSpy).toHaveBeenCalledTimes(1);
  });
});
