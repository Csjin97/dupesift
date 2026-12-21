// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import {
  DASHBOARD_POLL_STORAGE_KEY,
  coerceDashboardPollMs,
  loadDashboardPollMs,
  saveDashboardPollMs,
} from "./dashboard-prefs";

describe("dashboard poll preference", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("accepts only offered option values", () => {
    expect(coerceDashboardPollMs("2000")).toBe(2000);
    expect(coerceDashboardPollMs(10_000)).toBe(10_000);
    expect(coerceDashboardPollMs("1234")).toBeNull();
    expect(coerceDashboardPollMs("nope")).toBeNull();
    expect(coerceDashboardPollMs(null)).toBeNull();
  });

  it("round-trips a stored value and clears on auto", () => {
    saveDashboardPollMs(5000);
    expect(loadDashboardPollMs()).toBe(5000);

    saveDashboardPollMs(null);
    expect(localStorage.getItem(DASHBOARD_POLL_STORAGE_KEY)).toBeNull();
    expect(loadDashboardPollMs()).toBeNull();
  });

  it("falls back to auto when storage holds junk", () => {
    localStorage.setItem(DASHBOARD_POLL_STORAGE_KEY, "9999");
    expect(loadDashboardPollMs()).toBeNull();
  });
});
