/**
 * 대시보드 전용 UI 환경설정.
 *
 * 데몬 설정(`WireSettings`)이 아니라 브라우저 로컬 값이다. 폴링 주기는 화면을 보는
 * 사람의 취향이고 엔진 동작을 바꾸지 않으므로 IPC·DB 스키마를 건드리지 않는다.
 */

import type { TranslationKey } from "../i18n";
import { safeStorageGet, safeStorageRemove, safeStorageSet } from "./safe-storage";

export const DASHBOARD_POLL_STORAGE_KEY = "dupesift.dashboardPollMs";

/** `null`은 기존 자동 주기(활성 800ms / 유휴 5s)를 그대로 쓴다는 뜻이다. */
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
