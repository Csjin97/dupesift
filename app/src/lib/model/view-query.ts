import type { ReviewStatus, TrustLevel } from "./types";

// Review list view state kept in the URL so reload and back keep it (DESIGN.md "상태 화면").
// Defaults are omitted, so the plain URL stays clean.

export type TrustFilter = TrustLevel | "ALL";
export type ReviewFilter = ReviewStatus | "ALL";
export type SortMode =
  | "default"
  | "reclaimable"
  | "max_size"
  | "members"
  | "match_rate_desc"
  | "match_rate_asc";

export interface ReviewView {
  trust: TrustFilter;
  review: ReviewFilter;
  query: string;
  sort: SortMode;
  onlyWithSelected?: boolean;
  hideResolved?: boolean;
}

const TRUSTS: readonly TrustFilter[] = ["ALL", "EXACT", "VERY_LIKELY", "POSSIBLE"];
const REVIEWS: readonly ReviewFilter[] = ["ALL", "UNREVIEWED", "HOLD", "DONE"];
const SORTS: readonly SortMode[] = [
  "default",
  "reclaimable",
  "max_size",
  "members",
  "match_rate_desc",
  "match_rate_asc",
];

function pick<T extends string>(values: readonly T[], raw: string | null): T | undefined {
  return values.find((v) => v === raw);
}

/** Values present and valid in the URL; unknown values are ignored. */
// Read-only param types: SvelteKit 3 exposes page.url.searchParams as ReadonlyURLSearchParams.
export function readReviewView(params: Pick<URLSearchParams, "get">): Partial<ReviewView> {
  const view: Partial<ReviewView> = {};
  const trust = pick(TRUSTS, params.get("trust"));
  const review = pick(REVIEWS, params.get("review"));
  const sort = pick(SORTS, params.get("sort"));
  const query = params.get("q");
  if (trust) view.trust = trust;
  if (review) view.review = review;
  if (sort) view.sort = sort;
  if (query) view.query = query;
  if (params.get("selected") === "1") view.onlyWithSelected = true;
  if (params.get("hideResolved") === "1") view.hideResolved = true;
  return view;
}

/** `params` with this view written in and every default removed; other keys are kept. */
export function writeReviewView(params: Pick<URLSearchParams, "toString">, view: ReviewView): URLSearchParams {
  const next = new URLSearchParams(params.toString());
  const set = (key: string, value: string, fallback: string) => {
    if (value === fallback) next.delete(key);
    else next.set(key, value);
  };
  set("trust", view.trust, "ALL");
  set("review", view.review, "UNREVIEWED");
  set("sort", view.sort, "default");
  set("q", view.query.trim(), "");
  set("selected", view.onlyWithSelected ? "1" : "", "");
  set("hideResolved", view.hideResolved ? "1" : "", "");
  return next;
}
