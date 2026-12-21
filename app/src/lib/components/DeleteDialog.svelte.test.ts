// @vitest-environment jsdom
import { fireEvent, render, screen } from "@testing-library/svelte";
import { describe, expect, it, vi } from "vitest";
import DeleteDialog from "./DeleteDialog.svelte";
import type { DeletionAssessment } from "#lib/model/safe-delete.ts";

const assessment: DeletionAssessment = {
  plan: { mode: "trash", groupId: 1, toDelete: [], kept: [], reclaimedBytes: 0 },
  issues: [],
  canProceed: true,
  requiresExtraConfirm: true,
};

describe("DeleteDialog operation confirmation", () => {
  it("requires fresh acknowledgement after changing the operation", async () => {
    render(DeleteDialog, {
      props: { open: true, assessment, mode: "trash", onconfirm: vi.fn() },
    });
    await fireEvent.click(screen.getByRole("checkbox"));
    expect(screen.getByRole("button", { name: "휴지통으로 이동" })).toBeEnabled();
    await fireEvent.change(screen.getByTestId("delete-mode"), { target: { value: "symbolic_link" } });
    expect(screen.getByRole("checkbox")).not.toBeChecked();
    expect(screen.getByRole("button", { name: "링크로 대체" })).toBeDisabled();
  });

  it("prevents changing the operation or closing while a request is running", async () => {
    render(DeleteDialog, {
      props: { open: true, assessment, mode: "hard_link", busy: true, onconfirm: vi.fn() },
    });
    expect(screen.getByTestId("delete-mode")).toBeDisabled();
    expect(screen.getByRole("button", { name: "취소" })).toBeDisabled();
    await fireEvent.keyDown(document.body, { key: "Escape" });
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });

  it("renders NONE_SELECTED hint in neutral style and real errors in error style", () => {
    const blocked: DeletionAssessment = {
      plan: null,
      issues: [
        { level: "hint", code: "NONE_SELECTED", message: "삭제할 파일을 선택하세요." },
        { level: "error", code: "DELETE_ALL", message: "최소 한 개는 남겨 두어야 합니다." },
      ],
      canProceed: false,
      requiresExtraConfirm: false,
    };
    render(DeleteDialog, {
      props: { open: true, assessment: blocked, mode: "trash", onconfirm: vi.fn() },
    });
    const hint = screen.getByText("삭제할 파일을 선택하세요.");
    expect(hint).toHaveClass("dlg__issue--hint");
    expect(hint).not.toHaveClass("dlg__issue--error");

    const error = screen.getByText("최소 한 개는 남겨 두어야 합니다.");
    expect(error).toHaveClass("dlg__issue--error");
  });

  it("focuses Cancel on open so an arrow key cannot switch the delete mode", () => {
    render(DeleteDialog, {
      props: { open: true, assessment, mode: "trash", onconfirm: vi.fn() },
    });
    expect(screen.getByRole("button", { name: "취소" })).toHaveFocus();
  });

  it("makes the scrollable file list keyboard focusable with an accessible label", () => {
    render(DeleteDialog, {
      props: { open: true, assessment, mode: "trash", onconfirm: vi.fn() },
    });
    const list = document.querySelector(".dlg__list");
    expect(list).toHaveAttribute("tabindex", "0");
    expect(list?.getAttribute("aria-label")?.trim()).toBeTruthy();
  });

  it("renders PERMANENT warning in error style rather than calm info style", () => {
    const permanentAssessment: DeletionAssessment = {
      ...assessment,
      issues: [{ level: "warning", code: "PERMANENT", message: "영구 삭제는 되돌릴 수 없습니다." }],
    };
    render(DeleteDialog, {
      props: { open: true, assessment: permanentAssessment, mode: "permanent", onconfirm: vi.fn() },
    });
    const issue = screen.getByText(/영구 삭제는 되돌릴 수 없습니다/);
    expect(issue).toHaveClass("dlg__issue--error");
    expect(issue).not.toHaveClass("dlg__issue--warn");
  });
});
