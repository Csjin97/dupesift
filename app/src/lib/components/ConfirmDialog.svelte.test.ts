// @vitest-environment jsdom
import { fireEvent, render, screen } from "@testing-library/svelte";
import { describe, expect, it, vi } from "vitest";
import ConfirmDialog from "./ConfirmDialog.svelte";

const base = { open: true, title: "Reset", description: "Deletes everything.", confirmLabel: "Reset library" };

describe("ConfirmDialog", () => {
  it("keeps an irreversible action disabled until acknowledged", async () => {
    const onconfirm = vi.fn();
    render(ConfirmDialog, { props: { ...base, destructive: true, acknowledge: "I understand", onconfirm } });
    const confirm = screen.getByRole("button", { name: "Reset library" });
    expect(confirm).toBeDisabled();
    await fireEvent.click(screen.getByRole("checkbox"));
    expect(confirm).toBeEnabled();
    await fireEvent.click(confirm);
    expect(onconfirm).toHaveBeenCalledOnce();
  });

  it("does not run the action on cancel", async () => {
    const onconfirm = vi.fn();
    render(ConfirmDialog, { props: { ...base, onconfirm } });
    await fireEvent.click(screen.getByRole("button", { name: "취소" }));
    expect(onconfirm).not.toHaveBeenCalled();
  });

  it("runs a reversible action without an acknowledgement", async () => {
    const onconfirm = vi.fn();
    render(ConfirmDialog, { props: { ...base, onconfirm } });
    expect(screen.getByRole("button", { name: "취소" })).toHaveFocus();
    await fireEvent.click(screen.getByRole("button", { name: "Reset library" }));
    expect(onconfirm).toHaveBeenCalledOnce();
  });
});
