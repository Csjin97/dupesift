// @vitest-environment jsdom
import { fireEvent, render } from "@testing-library/svelte";
import { afterEach, describe, expect, it, vi } from "vitest";
import VirtualListHarness from "./VirtualList.test-harness.svelte";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("VirtualList scroll scheduling", () => {
  it("같은 프레임의 연속 scroll을 최신 위치 한 번으로 합친다", async () => {
    const scheduled: FrameRequestCallback[] = [];
    const requestAnimationFrame = vi.fn((callback: FrameRequestCallback) => {
      scheduled.push(callback);
      return 7;
    });
    vi.stubGlobal("requestAnimationFrame", requestAnimationFrame);
    vi.stubGlobal("cancelAnimationFrame", vi.fn());
    const onscroll = vi.fn();
    const { container } = render(VirtualListHarness, {
      props: { items: Array.from({ length: 100 }, (_, i) => i), onscroll },
    });
    const viewport = container.querySelector<HTMLDivElement>(".vlist");
    expect(viewport).not.toBeNull();
    if (!viewport) return;

    viewport.scrollTop = 100;
    await fireEvent.scroll(viewport);
    viewport.scrollTop = 240;
    await fireEvent.scroll(viewport);

    expect(requestAnimationFrame).toHaveBeenCalledTimes(1);
    expect(onscroll).not.toHaveBeenCalled();

    scheduled[0]?.(16);

    expect(onscroll).toHaveBeenCalledTimes(1);
    expect(onscroll).toHaveBeenCalledWith(240);
  });

  it("정리될 때 예약된 scroll 프레임을 취소한다", async () => {
    vi.stubGlobal("requestAnimationFrame", vi.fn(() => 11));
    const cancelAnimationFrame = vi.fn();
    vi.stubGlobal("cancelAnimationFrame", cancelAnimationFrame);
    const { container, unmount } = render(VirtualListHarness, {
      props: { items: [1, 2, 3] },
    });
    const viewport = container.querySelector<HTMLDivElement>(".vlist");
    expect(viewport).not.toBeNull();
    if (!viewport) return;

    await fireEvent.scroll(viewport);
    unmount();

    expect(cancelAnimationFrame).toHaveBeenCalledWith(11);
  });

  it("scrollTop is updated synchronously on scroll to avoid 1-frame tearing (UI-04)", async () => {
    vi.stubGlobal("requestAnimationFrame", vi.fn(() => 99));
    vi.stubGlobal("cancelAnimationFrame", vi.fn());
    const { container } = render(VirtualListHarness, {
      props: { items: Array.from({ length: 100 }, (_, i) => i) },
    });
    const viewport = container.querySelector<HTMLDivElement>(".vlist");
    expect(viewport).not.toBeNull();
    if (!viewport) return;

    // rowHeight 100, overscan 4: row 10 is the first visible one, so the slice starts at row 6.
    viewport.scrollTop = 1000;
    await fireEvent.scroll(viewport);

    // requestAnimationFrame never runs here, so this offset can only come from the synchronous update.
    const slice = container.querySelector<HTMLDivElement>(".vlist__window");
    expect(slice?.style.transform).toBe("translateY(600px)");
    expect(slice?.querySelector(".vlist__row")?.textContent?.trim()).toBe("6");
  });
});

describe("VirtualList scroll restore (back navigation)", () => {
  const rows = (n: number) => Array.from({ length: n }, (_, i) => i);

  it("restores the saved position once the rows are there", () => {
    vi.stubGlobal("requestAnimationFrame", vi.fn(() => 1));
    vi.stubGlobal("cancelAnimationFrame", vi.fn());
    const { container } = render(VirtualListHarness, { props: { items: rows(100), initialScrollTop: 2500 } });
    expect(container.querySelector<HTMLDivElement>(".vlist")?.scrollTop).toBe(2500);
  });

  it("stops restoring when the list is shorter than the saved position", async () => {
    vi.stubGlobal("requestAnimationFrame", vi.fn(() => 1));
    vi.stubGlobal("cancelAnimationFrame", vi.fn());
    const { container, rerender } = render(VirtualListHarness, { props: { items: rows(10), initialScrollTop: 5000 } });
    const viewport = container.querySelector<HTMLDivElement>(".vlist");
    expect(viewport?.scrollTop).toBe(1000);
    await rerender({ items: rows(10), initialScrollTop: 5000 }); // same length: give up
    if (viewport) viewport.scrollTop = 300; // the user scrolls
    await rerender({ items: rows(12), initialScrollTop: 5000 });
    expect(viewport?.scrollTop).toBe(300);
  });

  it("scrolls an off-screen index into view via scrollToIndex", () => {
    vi.stubGlobal("requestAnimationFrame", vi.fn(() => 1));
    vi.stubGlobal("cancelAnimationFrame", vi.fn());
    const { container, component } = render(VirtualListHarness, { props: { items: rows(50) } });
    const viewport = container.querySelector<HTMLDivElement>(".vlist")!;
    Object.defineProperty(viewport, "clientHeight", { value: 300, configurable: true });
    viewport.scrollTop = 0;

    component.scrollToIndex(20);
    // Row 20 spans 2000..2100; with clientHeight 300, bottom-aligned scrollTop is 1800.
    expect(viewport.scrollTop).toBe(1800);

    // Scrolling back up to row 5 (500..600) aligns top to 500.
    component.scrollToIndex(5);
    expect(viewport.scrollTop).toBe(500);
  });
});
