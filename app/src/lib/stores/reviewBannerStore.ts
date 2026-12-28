import {
  safeSessionStorageGet,
  safeSessionStorageRemove,
  safeSessionStorageSet,
} from "#lib/data/safe-storage.ts";
import type { ReviewDecision, ReviewPairDecision } from "#lib/model/types.ts";

/** Pair decisions read just before the last review decision; undo writes them back as they were. */
export interface ReviewUndo {
  groups: number[][];
  decisions: ReviewPairDecision[];
}

/**
 * The review page's result banner. The page is destroyed when the user opens another screen,
 * but the server-side undo stays valid, so the banner and its undo come back with the page.
 * Persisted in tab-scoped sessionStorage so reloads keep the undo without leaking into other tabs.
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

export const REVIEW_BANNER_STORAGE_KEY = "dupesift.reviewBanner.v1";

const VALID_DECISIONS: ReadonlySet<string> = new Set<ReviewDecision>([
  "not_duplicate",
  "keep_both",
  "hold",
]);

const EMPTY: ReviewBanner = {
  detail: "",
  visible: false,
  ok: true,
  deleteBatchIds: [],
  reviewUndo: null,
};

function isBannerEmpty(banner: ReviewBanner): boolean {
  return (
    !banner.visible &&
    banner.deleteBatchIds.length === 0 &&
    banner.reviewUndo === null &&
    banner.decision === undefined
  );
}

function parseReviewUndo(raw: unknown): ReviewUndo | null {
  if (raw === null || raw === undefined || typeof raw !== "object") return null;
  const candidate = raw as Record<string, unknown>;
  if (!Array.isArray(candidate.groups) || !Array.isArray(candidate.decisions)) {
    return null;
  }
  const groups: number[][] = [];
  for (const group of candidate.groups) {
    if (
      !Array.isArray(group) ||
      !group.every((id) => typeof id === "number" && Number.isSafeInteger(id))
    ) {
      return null;
    }
    groups.push([...group]);
  }
  const decisions: ReviewPairDecision[] = [];
  for (const item of candidate.decisions) {
    if (item === null || typeof item !== "object") return null;
    const entry = item as Record<string, unknown>;
    if (
      typeof entry.fileA !== "number" ||
      !Number.isSafeInteger(entry.fileA) ||
      typeof entry.fileB !== "number" ||
      !Number.isSafeInteger(entry.fileB) ||
      typeof entry.decision !== "string" ||
      !VALID_DECISIONS.has(entry.decision)
    ) {
      return null;
    }
    decisions.push({
      fileA: entry.fileA,
      fileB: entry.fileB,
      decision: entry.decision as ReviewDecision,
    });
  }
  return { groups, decisions };
}

function parseDecisionBanner(raw: unknown): { detail: string; ok: boolean } | undefined {
  if (raw === null || raw === undefined || typeof raw !== "object") return undefined;
  const candidate = raw as Record<string, unknown>;
  if (typeof candidate.detail !== "string" || typeof candidate.ok !== "boolean") {
    return undefined;
  }
  return { detail: candidate.detail, ok: candidate.ok };
}

function parseStoredBanner(raw: string | null): ReviewBanner {
  if (!raw) return EMPTY;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
      return EMPTY;
    }
    const o = parsed as Record<string, unknown>;
    if (
      typeof o.detail !== "string" ||
      typeof o.visible !== "boolean" ||
      typeof o.ok !== "boolean" ||
      !Array.isArray(o.deleteBatchIds)
    ) {
      return EMPTY;
    }
    const deleteBatchIds = o.deleteBatchIds.filter(
      (id): id is number => typeof id === "number" && Number.isSafeInteger(id) && id >= 0,
    );
    const reviewUndo = parseReviewUndo(o.reviewUndo);
    const decision = parseDecisionBanner(o.decision);
    const next: ReviewBanner = {
      detail: o.detail,
      visible: o.visible,
      ok: o.ok,
      deleteBatchIds,
      reviewUndo,
      ...(decision !== undefined ? { decision } : {}),
    };
    return isBannerEmpty(next) ? EMPTY : next;
  } catch {
    return EMPTY;
  }
}

function normalizeBanner(next: ReviewBanner): ReviewBanner {
  const deleteBatchIds = next.deleteBatchIds.filter(
    (id) => typeof id === "number" && Number.isSafeInteger(id) && id >= 0,
  );
  const normalized: ReviewBanner = {
    detail: next.detail,
    visible: next.visible,
    ok: next.ok,
    deleteBatchIds,
    reviewUndo: next.reviewUndo
      ? {
          groups: next.reviewUndo.groups.map((g) => [...g]),
          decisions: next.reviewUndo.decisions.map((d) => ({ ...d })),
        }
      : null,
    ...(next.decision !== undefined ? { decision: { ...next.decision } } : {}),
  };
  return isBannerEmpty(normalized) ? EMPTY : normalized;
}

function persistBanner(banner: ReviewBanner): void {
  if (isBannerEmpty(banner)) {
    safeSessionStorageRemove(REVIEW_BANNER_STORAGE_KEY);
    return;
  }
  safeSessionStorageSet(REVIEW_BANNER_STORAGE_KEY, JSON.stringify(banner));
}

function loadFromSessionStorage(): ReviewBanner {
  return parseStoredBanner(safeSessionStorageGet(REVIEW_BANNER_STORAGE_KEY));
}

type BannerListener = (banner: ReviewBanner) => void;
const listeners = new Set<BannerListener>();

function notifyListeners(banner: ReviewBanner): void {
  for (const listener of listeners) {
    listener(banner);
  }
}

let saved: ReviewBanner = loadFromSessionStorage();
let pendingPolicyCleanup = false;

export const reviewBannerStore = {
  get(): ReviewBanner {
    return saved;
  },
  save(next: ReviewBanner): void {
    saved = normalizeBanner(next);
    persistBanner(saved);
    notifyListeners(saved);
  },
  reset(): void {
    saved = EMPTY;
    pendingPolicyCleanup = false;
    safeSessionStorageRemove(REVIEW_BANNER_STORAGE_KEY);
    notifyListeners(saved);
  },
  reloadFromStorage(): ReviewBanner {
    saved = loadFromSessionStorage();
    notifyListeners(saved);
    return saved;
  },
  subscribe(listener: BannerListener): () => void {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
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
