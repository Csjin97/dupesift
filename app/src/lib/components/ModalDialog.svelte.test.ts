// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, describe, expect, it, vi } from "vitest";
import ConfirmDialog from "./ConfirmDialog.svelte";
import DeleteDialog from "./DeleteDialog.svelte";
import type { DeletionAssessment } from "#lib/model/safe-delete.ts";

const assessment: DeletionAssessment = {
  plan: { mode: "trash", groupId: 1, toDelete: [], kept: [], reclaimedBytes: 0 },
  issues: [],
  canProceed: true,
  requiresExtraConfirm: false,
};

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("ModalDialog native <dialog> parity (U-M-12)", () => {
  it("opens via showModal, sets aria-labelledby/describedby/modal, and restores focus on close", async () => {
    const showModalSpy = vi.spyOn(HTMLDialogElement.prototype, "showModal");
    const trigger = document.createElement("button");
    trigger.textContent = "Open";
    document.body.appendChild(trigger);
    trigger.focus();
    expect(document.activeElement).toBe(trigger);

    render(ConfirmDialog, {
      props: {
        open: true,
        title: "Confirm title",
        description: "Confirm description",
        confirmLabel: "Proceed",
        onconfirm: vi.fn(),
      },
    });

    expect(showModalSpy).toHaveBeenCalledTimes(1);
    const dialog = screen.getByRole("dialog") as HTMLDialogElement;
    expect(dialog.tagName).toBe("DIALOG");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(dialog.getAttribute("aria-labelledby")).toBeTruthy();
    expect(dialog.getAttribute("aria-describedby")).toBeTruthy();
    expect(dialog.getAttribute("closedby")).toBe("any");

    const cancelBtn = screen.getByRole("button", { name: "취소" });
    cancelBtn.focus();
    expect(document.activeElement).toBe(cancelBtn);

    await fireEvent.click(cancelBtn);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(document.activeElement).toBe(trigger);
    trigger.remove();
  });

  it("blocks Escape cancel and sets closedby=none while busy, and allows cancel when idle", () => {
    const view = render(DeleteDialog, {
      props: { open: true, assessment, mode: "trash", busy: true, onconfirm: vi.fn() },
    });
    const dialog = screen.getByRole("dialog") as HTMLDialogElement;
    expect(dialog.getAttribute("closedby")).toBe("none");

    const blockedCancel = new Event("cancel", { cancelable: true });
    dialog.dispatchEvent(blockedCancel);
    expect(blockedCancel.defaultPrevented).toBe(true);
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    view.unmount();

    render(DeleteDialog, {
      props: { open: true, assessment, mode: "trash", busy: false, onconfirm: vi.fn() },
    });
    const idleDialog = screen.getByRole("dialog") as HTMLDialogElement;
    expect(idleDialog.getAttribute("closedby")).toBe("any");

    const allowedCancel = new Event("cancel", { cancelable: true });
    idleDialog.dispatchEvent(allowedCancel);
    expect(allowedCancel.defaultPrevented).toBe(false);
    idleDialog.close();
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});
