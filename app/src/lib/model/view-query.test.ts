import { describe, expect, it } from "vitest";
import { readReviewView, writeReviewView } from "./view-query";

describe("review view in the URL", () => {
  it("round-trips non-default values and keeps other keys", () => {
    const params = writeReviewView(new URLSearchParams("mock=1"), {
      trust: "EXACT", review: "HOLD", query: " movie ", sort: "members",
    });
    expect(params.toString()).toBe("mock=1&trust=EXACT&review=HOLD&sort=members&q=movie");
    expect(readReviewView(params)).toEqual({ trust: "EXACT", review: "HOLD", query: "movie", sort: "members" });
  });

  it("round-trips clip match rate sort modes", () => {
    for (const sort of ["match_rate_desc", "match_rate_asc"] as const) {
      const params = writeReviewView(new URLSearchParams(), {
        trust: "POSSIBLE", review: "UNREVIEWED", query: "", sort,
      });
      expect(params.toString()).toBe(`trust=POSSIBLE&sort=${sort}`);
      expect(readReviewView(params)).toEqual({ trust: "POSSIBLE", sort });
    }
  });

  it("drops defaults and ignores unknown values", () => {
    const params = writeReviewView(new URLSearchParams("trust=EXACT&q=x"), {
      trust: "ALL", review: "UNREVIEWED", query: "", sort: "default",
    });
    expect(params.toString()).toBe("");
    expect(readReviewView(new URLSearchParams("trust=bogus&sort=up&overlapSort=high&review=DONE"))).toEqual({ review: "DONE" });
  });

  it("U-L-04: round-trips onlyWithSelected and hideResolved flags in URL query", () => {
    const params = writeReviewView(new URLSearchParams(), {
      trust: "ALL", review: "UNREVIEWED", query: "", sort: "default",
      onlyWithSelected: true, hideResolved: true,
    });
    expect(params.toString()).toBe("selected=1&hideResolved=1");
    expect(readReviewView(params)).toEqual({ onlyWithSelected: true, hideResolved: true });

    const cleared = writeReviewView(params, {
      trust: "ALL", review: "UNREVIEWED", query: "", sort: "default",
      onlyWithSelected: false, hideResolved: false,
    });
    expect(cleared.toString()).toBe("");
  });

  it("round-trips review=ALL for cross-tab command palette search", () => {
    const params = writeReviewView(new URLSearchParams(), {
      trust: "ALL", review: "ALL", query: "clip", sort: "default",
    });
    expect(params.toString()).toBe("review=ALL&q=clip");
    expect(readReviewView(params)).toEqual({ review: "ALL", query: "clip" });
  });
});
