// @vitest-environment jsdom
import { fireEvent, render, screen } from "@testing-library/svelte";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { IpcValidationError } from "../ipc/validate";
import { errorStore } from "../stores/errorStore.svelte";
import { lockStore } from "../stores/lockStore.svelte";
import ErrorToast from "./ErrorToast.svelte";

const writeText = vi.fn().mockResolvedValue(undefined);
Object.defineProperty(navigator, "clipboard", {
  value: { writeText },
  writable: true,
  configurable: true,
});

beforeEach(() => {
  errorStore.dismissAll();
  writeText.mockClear();
});

describe("ErrorToast", () => {

  it("keeps the polite live region mounted with no toasts when the error store is empty", () => {
    const { container } = render(ErrorToast);
    const stack = container.querySelector(".toast-stack");
    expect(stack).not.toBeNull();
    expect(stack).toHaveAttribute("aria-live", "polite");
    expect(screen.queryAllByTestId("error-toast")).toHaveLength(0);
  });

  it("renders a Korean error message from the store", () => {
    errorStore.reportError(new Error("파일 처리 오류가 발생했습니다."));
    render(ErrorToast);
    expect(
      screen.getByText("파일 처리 오류가 발생했습니다."),
    ).toBeInTheDocument();
  });

  it("renders multiple toasts for multiple entries", () => {
    errorStore.reportError(new Error("오류 A"));
    errorStore.reportError(new Error("오류 B"));
    render(ErrorToast);
    expect(screen.getByText("오류 A")).toBeInTheDocument();
    expect(screen.getByText("오류 B")).toBeInTheDocument();
  });


  it("has role='status' and aria-live='polite' on the container", () => {
    errorStore.reportError(new Error("접근성 오류"));
    render(ErrorToast);
    const region = screen.getByRole("status");
    expect(region).toHaveAttribute("aria-live", "polite");
  });


  it("applies toast--error class for error severity", () => {
    errorStore.reportError(new Error("심각한 오류"));
    const { container } = render(ErrorToast);
    expect(container.querySelector(".toast--error")).not.toBeNull();
  });

  it("applies toast--warning class for warning severity (IpcValidationError)", () => {
    errorStore.reportError(
      new IpcValidationError("get_settings", "scan_folders", null),
    );
    const { container } = render(ErrorToast);
    expect(container.querySelector(".toast--warning")).not.toBeNull();
  });


  it("shows ×N badge when the same error was reported multiple times", () => {
    errorStore.reportError(new Error("반복 오류"));
    errorStore.reportError(new Error("반복 오류"));
    errorStore.reportError(new Error("반복 오류"));
    render(ErrorToast);
    expect(screen.getByText("×3")).toBeInTheDocument();
  });

  it("does not show a count badge when count is 1", () => {
    errorStore.reportError(new Error("단발 오류"));
    render(ErrorToast);
    expect(screen.queryByText(/^×\d/)).toBeNull();
  });


  it("removes the toast from the DOM when the dismiss button is clicked", async () => {
    errorStore.reportError(new Error("닫을 오류"));
    render(ErrorToast);
    expect(screen.getByText("닫을 오류")).toBeInTheDocument();

    const dismissBtn = screen.getByLabelText("오류 알림 닫기");
    await fireEvent.click(dismissBtn);

    expect(screen.queryByText("닫을 오류")).not.toBeInTheDocument();
  });

  it("only dismisses the targeted toast when multiple exist", async () => {
    errorStore.reportError(new Error("오류 1"));
    errorStore.reportError(new Error("오류 2"));
    render(ErrorToast);

    const [firstDismiss] = screen.getAllByLabelText("오류 알림 닫기");
    await fireEvent.click(firstDismiss);

    expect(screen.queryByText("오류 1")).not.toBeInTheDocument();
    expect(screen.getByText("오류 2")).toBeInTheDocument();
  });


  it("calls navigator.clipboard.writeText with the error message when '로그 복사' is clicked", async () => {
    errorStore.reportError(new Error("복사할 오류 메시지"));
    render(ErrorToast);

    const copyBtn = screen.getByLabelText("오류 메시지 클립보드에 복사");
    await fireEvent.click(copyBtn);

    expect(writeText).toHaveBeenCalledOnce();
    expect(writeText).toHaveBeenCalledWith("복사할 오류 메시지");
  });


  it("does not expose raw Windows file paths in the rendered UI", () => {
    errorStore.reportError(
      new Error("처리 실패: C:\\Users\\user\\videos\\clip.mp4"),
    );
    render(ErrorToast);
    const region = screen.getByRole("status");
    expect(region.textContent).not.toContain("C:\\Users\\user\\");
    expect(region.textContent).toContain("clip.mp4");
  });

  it("does not expose raw POSIX file paths in the rendered UI", () => {
    errorStore.reportError(
      new Error("오류: /home/user/videos/test.mp4"),
    );
    render(ErrorToast);
    const region = screen.getByRole("status");
    expect(region.textContent).not.toContain("/home/user/");
    expect(region.textContent).toContain("test.mp4");
  });

  it("sets popover='manual' and promotes the toast stack via showPopover when supported", () => {
    const showPopover = vi.fn();
    Object.defineProperty(HTMLElement.prototype, "showPopover", {
      value: showPopover,
      configurable: true,
      writable: true,
    });
    const origMatches = HTMLElement.prototype.matches;
    const matchesSpy = vi.spyOn(HTMLElement.prototype, "matches").mockImplementation(function (
      this: HTMLElement,
      selector: string,
    ) {
      if (selector === ":popover-open") return false;
      return origMatches.call(this, selector);
    });
    try {
      errorStore.reportError(new Error("탑 레이어 오류"));
      const { container } = render(ErrorToast);
      const alert = container.querySelector(".toast-stack");
      expect(alert).not.toBeNull();
      expect(alert).toHaveAttribute("popover", "manual");
      expect(showPopover).toHaveBeenCalledTimes(1);
    } finally {
      matchesSpy.mockRestore();
      delete (HTMLElement.prototype as { showPopover?: unknown }).showPopover;
    }
  });

  it("moves focus to the next remaining toast dismiss button when dismissing a focused toast", async () => {
    errorStore.reportError(new Error("첫 번째 오류"));
    errorStore.reportError(new Error("두 번째 오류"));
    render(ErrorToast);

    const dismissButtons = screen.getAllByLabelText("오류 알림 닫기");
    dismissButtons[0].focus();
    expect(document.activeElement).toBe(dismissButtons[0]);

    await fireEvent.click(dismissButtons[0]);

    const remaining = screen.getAllByLabelText("오류 알림 닫기");
    expect(remaining).toHaveLength(1);
    expect(document.activeElement).toBe(remaining[0]);
  });

  it("U-M-04: suppresses toast display and showPopover while screen lock is active", () => {
    const showPopover = vi.fn();
    Object.defineProperty(HTMLElement.prototype, "showPopover", {
      value: showPopover,
      configurable: true,
      writable: true,
    });
    const lockedSpy = vi.spyOn(lockStore, "isLocked", "get").mockReturnValue(true);
    try {
      errorStore.reportError(new Error("sensitive failure detail"));
      render(ErrorToast);
      expect(screen.queryByTestId("error-toast")).toBeNull();
      expect(showPopover).not.toHaveBeenCalled();
    } finally {
      lockedSpy.mockRestore();
      delete (HTMLElement.prototype as { showPopover?: unknown }).showPopover;
    }
  });

  it("renders auto-dismissing success/info status toasts without copy-log button and pauses dismissal on hover", async () => {
    vi.useFakeTimers();
    try {
      errorStore.notify("재스캔을 요청했습니다.", { severity: "success", durationMs: 3000 });
      const { container } = render(ErrorToast);
      const toast = screen.getByTestId("status-toast");
      expect(toast).toHaveTextContent("재스캔을 요청했습니다.");
      expect(container.querySelector(".toast--success")).not.toBeNull();
      expect(screen.queryByLabelText("오류 메시지 클립보드에 복사")).toBeNull();

      await fireEvent.pointerEnter(toast);
      await vi.advanceTimersByTimeAsync(5000);
      expect(screen.getByTestId("status-toast")).toBeInTheDocument();

      await fireEvent.pointerLeave(toast);
      await vi.advanceTimersByTimeAsync(3000);
      expect(screen.queryByTestId("status-toast")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("AG-11: re-promotes an already open popover toast stack when a new toast arrives without re-promoting on dismiss", async () => {
    let popoverOpen = false;
    const calls: string[] = [];
    const showPopover = vi.fn(() => {
      calls.push("show");
      popoverOpen = true;
    });
    const hidePopover = vi.fn(() => {
      calls.push("hide");
      popoverOpen = false;
    });
    Object.defineProperty(HTMLElement.prototype, "showPopover", {
      value: showPopover,
      configurable: true,
      writable: true,
    });
    Object.defineProperty(HTMLElement.prototype, "hidePopover", {
      value: hidePopover,
      configurable: true,
      writable: true,
    });
    const origMatches = HTMLElement.prototype.matches;
    const matchesSpy = vi.spyOn(HTMLElement.prototype, "matches").mockImplementation(function (
      this: HTMLElement,
      selector: string,
    ) {
      if (selector === ":popover-open") return popoverOpen;
      return origMatches.call(this, selector);
    });
    try {
      errorStore.reportError(new Error("첫 번째 오류"));
      render(ErrorToast);
      expect(calls).toEqual(["show"]);

      // A new error arrives while the popover is already open (e.g. after a modal dialog opened)
      errorStore.reportError(new Error("두 번째 오류"));
      await Promise.resolve();
      expect(calls).toEqual(["show", "hide", "show"]);

      // Dismissing one toast while another remains must not hide/re-show the popover
      const [firstDismiss] = screen.getAllByLabelText("오류 알림 닫기");
      await fireEvent.click(firstDismiss);
      expect(calls).toEqual(["show", "hide", "show"]);
    } finally {
      matchesSpy.mockRestore();
      delete (HTMLElement.prototype as { showPopover?: unknown }).showPopover;
      delete (HTMLElement.prototype as { hidePopover?: unknown }).hidePopover;
    }
  });
});
