// @vitest-environment jsdom
import { render, screen, waitFor } from "@testing-library/svelte";
import { describe, expect, it, vi } from "vitest";
import { tick } from "svelte";
import Thumbnail from "./Thumbnail.svelte";
import { RpcDataSource } from "#lib/data/rpc-datasource.ts";

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

describe("Thumbnail lazy-fetch loading state", () => {
  it("keeps decorative placeholders out of the accessibility tree", () => {
    const { container } = render(Thumbnail, {
      props: { src: null, alt: "", fileId: 1 },
    });
    const placeholder = container.querySelector(".thumb__placeholder");
    expect(placeholder).toBeInTheDocument();
    expect(placeholder).not.toHaveAttribute("role");
    expect(placeholder).not.toHaveAttribute("aria-label");
  });

  it("shows a pending indicator (not the bare placeholder) while fetchThumbnail is in flight", async () => {
    const { promise } = deferred<string | null>();
    const fetchThumbnail = vi.fn(() => promise);
    const { container } = render(Thumbnail, {
      props: { src: null, alt: "video.mp4", fileId: 1, fetchThumbnail },
    });

    await waitFor(() => expect(screen.getByText("준비 중")).toBeInTheDocument());
    expect(screen.queryByTestId("thumb-placeholder")).not.toBeInTheDocument();
    expect(container.querySelector("img")).not.toBeInTheDocument();
  });

  it("falls back to the non-play placeholder icon once the fetch resolves with no thumbnail", async () => {
    const { promise, resolve } = deferred<string | null>();
    const fetchThumbnail = vi.fn(() => promise);
    const { container } = render(Thumbnail, {
      props: { src: null, alt: "video.mp4", fileId: 1, fetchThumbnail },
    });

    await waitFor(() => expect(screen.getByText("준비 중")).toBeInTheDocument());
    resolve(null);

    await waitFor(() => expect(screen.getByTestId("thumb-placeholder")).toBeInTheDocument());
    expect(screen.queryByText("▶")).not.toBeInTheDocument();
    expect(container.querySelector(".thumb__placeholder svg")).not.toBeNull();
    expect(screen.queryByText("준비 중")).not.toBeInTheDocument();
  });

  it("renders the resolved thumbnail as an <img>, with no placeholder left", async () => {
    const { promise, resolve } = deferred<string | null>();
    const fetchThumbnail = vi.fn(() => promise);
    const { container } = render(Thumbnail, {
      props: { src: null, alt: "video.mp4", fileId: 1, fetchThumbnail },
    });

    await waitFor(() => expect(screen.getByText("준비 중")).toBeInTheDocument());
    resolve("data:image/svg+xml;utf8,<svg/>");

    await waitFor(() => expect(container.querySelector("img")).toBeInTheDocument());
    expect(screen.queryByText("준비 중")).not.toBeInTheDocument();
    expect(screen.queryByTestId("thumb-placeholder")).not.toBeInTheDocument();
    expect(container.querySelector(".thumb__placeholder")).not.toBeInTheDocument();
  });

  it("delays the pending indicator so a quick fetch does not flash it", async () => {
    const { promise, resolve } = deferred<string | null>();
    const fetchThumbnail = vi.fn(() => promise);
    render(Thumbnail, {
      props: { src: null, alt: "video.mp4", fileId: 1, fetchThumbnail },
    });
    await tick();
    expect(screen.queryByText("준비 중")).not.toBeInTheDocument();
    expect(screen.queryByTestId("thumb-placeholder")).not.toBeInTheDocument();
    resolve("data:image/svg+xml;utf8,<svg/>");
    await waitFor(() => expect(document.querySelector("img")).toBeInTheDocument());
    expect(screen.queryByText("준비 중")).not.toBeInTheDocument();
  });

  it("retries a failed (e.g. 401) image after the session is restored", async () => {
    const { container } = render(Thumbnail, {
      props: { src: "/api/thumbnail/7", alt: "video.mp4" },
    });
    container.querySelector("img")!.dispatchEvent(new Event("error"));
    await waitFor(() => expect(container.querySelector("img")).not.toBeInTheDocument());
    window.dispatchEvent(new CustomEvent("dupesift-auth-restored"));
    await waitFor(() => expect(container.querySelector("img")).toBeInTheDocument());
  });

  it("falls back to the placeholder when the image URL fails to load", async () => {
    const { container } = render(Thumbnail, {
      props: { src: "/api/thumbnail/missing", alt: "video.mp4" },
    });
    const img = container.querySelector("img")!;
    img.dispatchEvent(new Event("error"));
    await waitFor(() => expect(screen.getByTestId("thumb-placeholder")).toBeInTheDocument());
    expect(screen.queryByText("▶")).not.toBeInTheDocument();
    expect(container.querySelector("img")).not.toBeInTheDocument();
  });

  it("renders the eagerly-known thumbnail immediately when `src` is given (no fetch)", () => {
    const fetchThumbnail = vi.fn();
    const { container } = render(Thumbnail, {
      props: { src: "data:image/svg+xml;utf8,<svg/>", alt: "video.mp4", fileId: 7, fetchThumbnail },
    });

    expect(container.querySelector("img")).toBeInTheDocument();
    expect(fetchThumbnail).not.toHaveBeenCalled();
    expect(screen.queryByText("준비 중")).not.toBeInTheDocument();
  });

  it("resolves synchronously via resolveThumbnailUrl without calling async fetchThumbnail", () => {
    const resolveThumbnailUrl = vi.fn((id: number, rev?: string) => `/api/thumbnail/${id}?rev=${rev}`);
    const fetchThumbnail = vi.fn();
    const { container } = render(Thumbnail, {
      props: { src: null, alt: "video.mp4", fileId: 7, revision: "r3", resolveThumbnailUrl, fetchThumbnail },
    });

    const img = container.querySelector("img");
    expect(img).toBeInTheDocument();
    expect(img?.getAttribute("src")).toBe("/api/thumbnail/7?rev=r3");
    expect(resolveThumbnailUrl).toHaveBeenCalledWith(7, "r3", undefined);
    expect(fetchThumbnail).not.toHaveBeenCalled();
  });

  it("falls back to the placeholder without throwing when RpcDataSource.thumbnailUrl gets an invalid timestampMs", async () => {
    const ds = new RpcDataSource();
    const { container } = render(Thumbnail, {
      props: {
        src: null,
        alt: "video.mp4",
        fileId: 7,
        revision: "r3",
        timestampMs: -1,
        resolveThumbnailUrl: (id, rev, ts) => ds.thumbnailUrl(id, rev, ts),
        fetchThumbnail: (id, signal, rev, ts) => ds.fetchThumbnail(id, signal, rev, ts),
      },
    });

    await waitFor(() => expect(screen.getByTestId("thumb-placeholder")).toBeInTheDocument());
    expect(container.querySelector("img")).not.toBeInTheDocument();
  });

  it("passes an abort signal to the thumbnail request", async () => {
    const { promise, resolve } = deferred<string | null>();
    const fetchThumbnail = vi.fn((_id: number) => promise);

    const first = render(Thumbnail, {
      props: { src: null, alt: "video-a.mp4", fileId: 10, fetchThumbnail },
    });
    expect(fetchThumbnail).toHaveBeenCalledWith(10, expect.any(AbortSignal), "", undefined);
    resolve("data:image/jpeg;base64,thumb-10");
    await waitFor(() => expect(first.container.querySelector("img")).toBeInTheDocument());
  });

  it("clears pending state when fileId becomes null while a lazy fetch is in flight", async () => {
    const { promise } = deferred<string | null>();
    const fetchThumbnail = vi.fn(() => promise);
    const view = render(Thumbnail, {
      props: { src: null, alt: "video.mp4", fileId: 1, fetchThumbnail },
    });

    await waitFor(() => expect(screen.getByText("준비 중")).toBeInTheDocument());
    await view.rerender({ src: null, alt: "video.mp4", fileId: null, fetchThumbnail });

    await waitFor(() => expect(screen.getByTestId("thumb-placeholder")).toBeInTheDocument());
    expect(screen.queryByText("준비 중")).not.toBeInTheDocument();
  });
});

describe("Thumbnail revision (IPC v42)", () => {
  it("separates timestamp slots, aborts the old fetch and ignores its late response", async () => {
    const oldFetch = deferred<string | null>();
    const newFetch = deferred<string | null>();
    const fetchThumbnail = vi.fn().mockReturnValueOnce(oldFetch.promise).mockReturnValueOnce(newFetch.promise);
    const view = render(Thumbnail, { props: { src: null, alt: "scene", fileId: 1, revision: "r1", timestampMs: 2000, fetchThumbnail } });
    await waitFor(() => expect(fetchThumbnail).toHaveBeenCalledTimes(1));
    const oldSignal = fetchThumbnail.mock.calls[0][1] as AbortSignal;
    expect(fetchThumbnail.mock.calls[0][3]).toBe(2000);
    await view.rerender({ src: null, alt: "scene", fileId: 1, revision: "r1", timestampMs: 7000, fetchThumbnail });
    await waitFor(() => expect(fetchThumbnail).toHaveBeenCalledTimes(2));
    expect(oldSignal.aborted).toBe(true);
    newFetch.resolve("/api/thumbnail/1?timestamp_ms=7000");
    await waitFor(() => expect(view.container.querySelector("img")?.getAttribute("src")).toContain("7000"));
    oldFetch.resolve("/api/thumbnail/1?timestamp_ms=2000");
    await Promise.resolve();
    await tick();
    expect(view.container.querySelector("img")?.getAttribute("src")).toContain("7000");
  });

  it("same_file_id_new_revision_refetches_thumbnail", async () => {
    const fetchThumbnail = vi
      .fn<(fileId: number, signal?: AbortSignal) => Promise<string | null>>()
      .mockResolvedValueOnce("data:image/png;base64,old")
      .mockResolvedValueOnce("data:image/png;base64,new");
    const view = render(Thumbnail, {
      props: { src: null, alt: "v", fileId: 1, revision: "r1", fetchThumbnail },
    });
    await waitFor(() =>
      expect(view.container.querySelector("img")?.getAttribute("src")).toContain("old"),
    );
    await view.rerender({ src: null, alt: "v", fileId: 1, revision: "r2", fetchThumbnail });
    await waitFor(() =>
      expect(view.container.querySelector("img")?.getAttribute("src")).toContain("new"),
    );
    expect(fetchThumbnail).toHaveBeenCalledTimes(2);
  });

  it("old_thumbnail_response_cannot_overwrite_new_revision", async () => {
    const oldFetch = deferred<string | null>();
    const newFetch = deferred<string | null>();
    const fetchThumbnail = vi
      .fn<(fileId: number, signal?: AbortSignal) => Promise<string | null>>()
      .mockReturnValueOnce(oldFetch.promise)
      .mockReturnValueOnce(newFetch.promise);
    const view = render(Thumbnail, {
      props: { src: null, alt: "v", fileId: 1, revision: "r1", fetchThumbnail },
    });
    await view.rerender({ src: null, alt: "v", fileId: 1, revision: "r2", fetchThumbnail });
    newFetch.resolve("data:image/png;base64,new");
    await waitFor(() =>
      expect(view.container.querySelector("img")?.getAttribute("src")).toContain("new"),
    );
    // 이전 revision 응답이 늦게 와도 화면의 새 이미지를 덮지 않는다.
    oldFetch.resolve("data:image/png;base64,old");
    await Promise.resolve();
    await new Promise((r) => setTimeout(r, 0));
    expect(view.container.querySelector("img")?.getAttribute("src")).toContain("new");
  });
});
