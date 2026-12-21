import type { TranslationKey } from "../i18n";
import { safeStorageGet, safeStorageRemove, safeStorageSet } from "./safe-storage";

export const DASHBOARD_POLL_STORAGE_KEY = "dupesift.dashboardPollMs";

export const DASHBOARD_POLL_OPTIONS: ReadonlyArray<{
  value: number | null;
  labelKey: TranslationKey;
  labelParams?: Record<string, number>;
}> = [
  { value: null, labelKey: "dashboard.poll_auto" },
  { value: 1000, labelKey: "dashboard.poll_seconds", labelParams: { count: 1 } },
  { value: 2000, labelKey: "dashboard.poll_seconds", labelParams: { count: 2 } },
  { value: 5000, labelKey: "dashboard.poll_seconds", labelParams: { count: 5 } },
  { value: 10_000, labelKey: "dashboard.poll_seconds", labelParams: { count: 10 } },
  { value: 30_000, labelKey: "dashboard.poll_seconds", labelParams: { count: 30 } },
];

export function coerceDashboardPollMs(value: unknown): number | null {
  const ms = typeof value === "string" ? Number(value) : value;
  if (typeof ms !== "number" || !Number.isFinite(ms)) return null;
  return DASHBOARD_POLL_OPTIONS.some((o) => o.value === ms) ? ms : null;
}

export function loadDashboardPollMs(): number | null {
  return coerceDashboardPollMs(safeStorageGet(DASHBOARD_POLL_STORAGE_KEY));
}

export function saveDashboardPollMs(ms: number | null): void {
  if (ms === null) {
    safeStorageRemove(DASHBOARD_POLL_STORAGE_KEY);
  } else {
    safeStorageSet(DASHBOARD_POLL_STORAGE_KEY, String(ms));
  }
}
