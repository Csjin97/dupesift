// @vitest-environment jsdom
import { fireEvent, render, screen } from "@testing-library/svelte";
import { describe, expect, it, vi } from "vitest";
import FailureAccordion from "./FailureAccordion.svelte";
import type { FailedTask } from "#lib/model/types.ts";

const tasks: FailedTask[] = [
  {
    taskId: 1002,
    path: "C:/videos/corrupt-finale.mkv",
    reason: "decode error: invalid NAL unit",
    attempts: 3,
  },
  {
    taskId: 1001,
    path: "C:/videos/archive/old-codec.avi",
    reason: "no decoder for codec 'mpeg2video'",
    attempts: 1,
  },
];

describe("FailureAccordion", () => {
  it("renders nothing when there are no failures", () => {
    const { container } = render(FailureAccordion, { props: { tasks: [] } });
    expect(container.querySelector(".failures")).toBeNull();
  });

  it("shows the failure count collapsed and hides the rows until expanded", () => {
    const { container } = render(FailureAccordion, { props: { tasks } });
    expect(screen.getByText("실패 2건")).toBeInTheDocument();
    expect(
      screen.queryByText("decode error: invalid NAL unit"),
    ).not.toBeInTheDocument();
    const toggle = container.querySelector(".failures__toggle");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).not.toHaveAttribute("aria-label");
  });

  it("reveals each failed file with its reason and attempts on expand", async () => {
    let open = false;
    const { container, rerender } = render(FailureAccordion, {
      props: {
        tasks,
        open,
        ontoggle: () => {
          open = !open;
          rerender({ tasks, open });
        },
      },
    });
    const toggle = container.querySelector(".failures__toggle")!;
    await fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("corrupt-finale.mkv")).toBeInTheDocument();
    expect(screen.getByText("old-codec.avi")).toBeInTheDocument();
    expect(screen.getByText("3회 시도")).toBeInTheDocument();

    const detailBtns = screen.getAllByText("상세보기");
    expect(detailBtns[0]).toHaveAttribute("aria-expanded", "false");
    await fireEvent.click(detailBtns[0]);
    expect(screen.getByRole("button", { name: "닫기" })).toHaveAttribute("aria-expanded", "true");
    expect(container.querySelector(".failures__page-info")).toHaveAttribute("aria-live", "polite");
    expect(screen.getByText("전체 에러 로그")).toBeInTheDocument();
    expect(screen.getAllByText("decode error: invalid NAL unit")).toHaveLength(2);
  });

  it("prunes stale selection and expansion state when tasks change", async () => {
    const { rerender } = render(FailureAccordion, {
      props: {
        tasks,
        open: true,
        onretry: vi.fn(),
      },
    });

    await fireEvent.click(screen.getByRole("checkbox", { name: /corrupt-finale\.mkv/ }));
    expect(screen.getByRole("button", { name: "선택한 1개 재시도" })).toBeEnabled();
    await fireEvent.click(screen.getAllByRole("button", { name: "상세보기" })[0]);
    expect(screen.getByText("전체 에러 로그")).toBeInTheDocument();

    await rerender({ tasks: [tasks[1]], open: true, onretry: vi.fn() });
    expect(screen.getByRole("button", { name: "선택한 0개 재시도" })).toBeDisabled();
    expect(screen.queryByText("전체 에러 로그")).not.toBeInTheDocument();

    await rerender({ tasks, open: true, onretry: vi.fn() });
    expect(screen.getByRole("button", { name: "선택한 0개 재시도" })).toBeDisabled();
    expect(screen.queryByText("전체 에러 로그")).not.toBeInTheDocument();
  });

  it("labels a lost-payload row instead of showing an empty name", async () => {
    let open = false;
    const { container, rerender } = render(FailureAccordion, {
      props: {
        tasks: [{ taskId: 9, path: "", reason: "task failed", attempts: 1 }],
        open,
        ontoggle: () => {
          open = !open;
          rerender({
            tasks: [{ taskId: 9, path: "", reason: "task failed", attempts: 1 }],
            open,
          });
        },
      },
    });
    const toggle = container.querySelector(".failures__toggle")!;
    await fireEvent.click(toggle);
    expect(screen.getByText("(알 수 없는 경로)")).toBeInTheDocument();
  });

  it("supports select-all and retry-all for retryable tasks", async () => {
    const onretry = vi.fn();
    render(FailureAccordion, {
      props: {
        tasks,
        open: true,
        onretry,
      },
    });
    const retryAllBtn = screen.getByRole("button", { name: "현재 페이지 전체 재시도" });
    await fireEvent.click(retryAllBtn);
    expect(onretry).toHaveBeenCalledWith(tasks);

    const selectAll = screen.getByRole("checkbox", { name: /전체 선택/ });
    await fireEvent.click(selectAll);
    const retrySelectedBtn = screen.getByRole("button", { name: "선택한 2개 재시도" });
    expect(retrySelectedBtn).toBeEnabled();
  });

  it("uses neutral header styling when failure count is 0 with a status message, and alert styling when count > 0", () => {
    const { container, unmount } = render(FailureAccordion, {
      props: { tasks: [], failedCount: 0, message: "재시도 요청됨" },
    });
    expect(container.querySelector(".failures__title")).not.toHaveClass("failures__title--alert");
    expect(container.querySelector(".failures__chevron")).not.toHaveClass("failures__chevron--alert");
    unmount();

    const { container: alertContainer } = render(FailureAccordion, {
      props: { tasks },
    });
    expect(alertContainer.querySelector(".failures__title")).toHaveClass("failures__title--alert");
    expect(alertContainer.querySelector(".failures__chevron")).toHaveClass("failures__chevron--alert");
  });
});
