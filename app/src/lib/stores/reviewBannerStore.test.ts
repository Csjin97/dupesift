// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  REVIEW_BANNER_STORAGE_KEY,
  reviewBannerStore,
  type ReviewBanner,
} from "./reviewBannerStore";

describe("reviewBannerStore", () => {
  beforeEach(() => {
    window.sessionStorage.clear();
    window.localStorage.clear();
    reviewBannerStore.reset();
  });

  it("persists banner and undo batch ids to sessionStorage only (per-tab isolation)", () => {
    const banner: ReviewBanner = {
      detail: "20개 그룹 정리 진행 중",
      visible: true,
      ok: true,
      deleteBatchIds: [101, 102, 103],
      reviewUndo: {
        groups: [[11, 12]],
        decisions: [{ fileA: 11, fileB: 12, decision: "hold" }],
      },
      decision: { detail: "보류로 변경", ok: true },
    };

    reviewBannerStore.save(banner);

    expect(window.localStorage.getItem(REVIEW_BANNER_STORAGE_KEY)).toBeNull();
    const raw = window.sessionStorage.getItem(REVIEW_BANNER_STORAGE_KEY);
    expect(raw).not.toBeNull();
    expect(JSON.parse(raw!)).toEqual(banner);
  });

  it("restores persisted banner on reloadFromStorage and on cold module load", async () => {
    reviewBannerStore.save({
      detail: "일괄 정리 완료",
      visible: true,
      ok: true,
      deleteBatchIds: [41, 42],
      reviewUndo: null,
    });

    const reloaded = reviewBannerStore.reloadFromStorage();
    expect(reloaded.visible).toBe(true);
    expect(reloaded.detail).toBe("일괄 정리 완료");
    expect(reloaded.deleteBatchIds).toEqual([41, 42]);

    // Cold re-import simulates a full browser tab reload with fresh JS memory.
    vi.resetModules();
    const freshMod = await import("./reviewBannerStore");
    expect(freshMod.reviewBannerStore.get()).toEqual({
      detail: "일괄 정리 완료",
      visible: true,
      ok: true,
      deleteBatchIds: [41, 42],
      reviewUndo: null,
    });
  });

  it("removes sessionStorage entry on reset and when saving an empty hidden banner", () => {
    reviewBannerStore.save({
      detail: "deleted",
      visible: true,
      ok: true,
      deleteBatchIds: [7],
      reviewUndo: null,
    });
    expect(window.sessionStorage.getItem(REVIEW_BANNER_STORAGE_KEY)).not.toBeNull();

    reviewBannerStore.save({
      detail: "",
      visible: false,
      ok: true,
      deleteBatchIds: [],
      reviewUndo: null,
    });
    expect(window.sessionStorage.getItem(REVIEW_BANNER_STORAGE_KEY)).toBeNull();

    reviewBannerStore.save({
      detail: "deleted",
      visible: true,
      ok: true,
      deleteBatchIds: [8],
      reviewUndo: null,
    });
    reviewBannerStore.reset();
    expect(window.sessionStorage.getItem(REVIEW_BANNER_STORAGE_KEY)).toBeNull();
    expect(reviewBannerStore.get().deleteBatchIds).toEqual([]);
    expect(reviewBannerStore.get().visible).toBe(false);
  });

  it("falls back safely on corrupt or partially malformed sessionStorage values", () => {
    window.sessionStorage.setItem(REVIEW_BANNER_STORAGE_KEY, "{not-valid-json");
    expect(reviewBannerStore.reloadFromStorage()).toEqual({
      detail: "",
      visible: false,
      ok: true,
      deleteBatchIds: [],
      reviewUndo: null,
    });

    window.sessionStorage.setItem(
      REVIEW_BANNER_STORAGE_KEY,
      JSON.stringify({
        detail: "ok",
        visible: true,
        ok: true,
        deleteBatchIds: [12, -5, 1.5, "bad", 34],
        reviewUndo: { groups: "broken", decisions: [] },
        decision: { detail: 123, ok: true },
      }),
    );
    const restored = reviewBannerStore.reloadFromStorage();
    expect(restored.deleteBatchIds).toEqual([12, 34]);
    expect(restored.reviewUndo).toBeNull();
    expect(restored.decision).toBeUndefined();
  });

  it("notifies subscribers on save/reset and stops notifying after unsubscribe", () => {
    const received: ReviewBanner[] = [];
    const unsubscribe = reviewBannerStore.subscribe((banner) => {
      received.push(banner);
    });

    reviewBannerStore.save({
      detail: "chunk 1",
      visible: true,
      ok: true,
      deleteBatchIds: [1],
      reviewUndo: null,
    });
    reviewBannerStore.reset();
    unsubscribe();
    reviewBannerStore.save({
      detail: "after unsubscribe",
      visible: true,
      ok: true,
      deleteBatchIds: [2],
      reviewUndo: null,
    });

    expect(received).toHaveLength(2);
    expect(received[0].deleteBatchIds).toEqual([1]);
    expect(received[1].deleteBatchIds).toEqual([]);
  });
});
