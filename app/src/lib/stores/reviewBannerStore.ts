import type { ReviewPairDecision } from "#lib/model/types.ts";

/** Pair decisions read just before the last review decision; undo writes them back as they were. */
export interface ReviewUndo {
  groups: number[][];
  decisions: ReviewPairDecision[];
}

/**
 * The review page's result banner. The page is destroyed when the user opens another screen,
 * but the server-side undo stays valid, so the banner and its undo come back with the page.
 */
export interface ReviewBanner {
  detail: string;
  visible: boolean;
  ok: boolean;
  /** Journal batch ids the banner's undo restores, oldest first (empty: no delete undo). */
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
let pendingPolicyCleanup = false;

export const reviewBannerStore = {
  get(): ReviewBanner {
    return saved;
  },
  save(next: ReviewBanner): void {
    saved = next;
  },
  reset(): void {
    saved = EMPTY;
    pendingPolicyCleanup = false;
  },
  requestPolicyCleanup(): void {
    pendingPolicyCleanup = true;
  },
  consumePolicyCleanup(): boolean {
    if (!pendingPolicyCleanup) return false;
    pendingPolicyCleanup = false;
    return true;
  },
};
