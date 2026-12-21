import type { ReviewPairDecision } from "#lib/model/types.ts";

export interface ReviewUndo {
  groups: number[][];
  decisions: ReviewPairDecision[];
}

export interface ReviewBanner {
  detail: string;
  visible: boolean;
  ok: boolean;

  deleteBatchIds: readonly number[];
  reviewUndo: ReviewUndo | null;
  decision?: { detail: string; ok: boolean };
}

const EMPTY: ReviewBanner = {
  detail: "",
  visible: false,
  ok: true,
  deleteBatchIds: [],
  reviewUndo: null,
};

let saved: ReviewBanner = EMPTY;

export const reviewBannerStore = {
  get(): ReviewBanner {
    return saved;
  },
  save(next: ReviewBanner): void {
    saved = next;
  },
  reset(): void {
    saved = EMPTY;
  },
};
