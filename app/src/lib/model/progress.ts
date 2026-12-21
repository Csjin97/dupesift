
import type { ProgressSnapshot } from "./types";
import { t, formatNumber, formatTime, type TranslationKey } from "../i18n";


export interface ProgressSample {

  timestampMs: number;

  snapshot: ProgressSnapshot;
}


export function totalTasks(s: ProgressSnapshot): number {
  return s.pending + s.running + s.done + s.failed;
}


export function completedFraction(s: ProgressSnapshot): number {
  const total = totalTasks(s);
  return total === 0 ? 0 : (s.done + s.failed) / total;
}


export function isPassOpen(s: ProgressSnapshot): boolean {
  return (s.passStartedAt ?? 0) > 0;
}


/**
 * 대시보드 큰 퍼센트. 열린 검사 회차가 있으면 그 회차의 비율이고, 끝나기 전에는 99에서 멈춘다.
 * 회차 정보가 없으면(이전 데몬) 라이브러리 누적 비율로 돌아간다.
 */
export function dashboardPercent(s: ProgressSnapshot, busy: boolean): number {
  if (isPassOpen(s)) {
    const total = s.passTotal ?? 0;
    return total === 0 ? 0 : Math.min(99, Math.floor(((s.passDone ?? 0) / total) * 100));
  }
  return Math.min(busy ? 99 : 100, Math.round(completedFraction(s) * 100));
}


/** 마지막 회차 요약. 회차가 끝난 적이 없으면 null. */
export function lastPassLabel(s: ProgressSnapshot): string | null {
  const finished = s.lastPassFinishedAt ?? 0;
  if (finished <= 0) return null;
  const at = new Date(finished * 1000);
  const hhmm = formatTime(at, { hour12: false });
  const processed = s.lastPassProcessed ?? 0;
  const failed = s.lastPassFailed ?? 0;
  const counts = [
    processed > 0 ? t("progress_model.processed_count", { count: formatNumber(processed) }) : null,
    failed > 0 ? t("progress_model.failed_count", { count: formatNumber(failed) }) : null,
  ].filter((part) => part !== null);
  switch (s.lastPassOutcome) {
    case "failed":
      return [t("progress_model.pass_finished_failed", { time: hhmm }), ...counts].join(" · ");
    case "cancelled":
      return [t("progress_model.pass_finished_cancelled", { time: hhmm }), ...counts].join(" · ");
    default:
      return `${t("progress_model.pass_finished_default", { time: hhmm })} · ${counts.length > 0 ? counts.join(" · ") : t("progress_model.pass_no_changes")}`;
  }
}


export function isScanning(s: ProgressSnapshot): boolean {
  return s.pending + s.running > 0;
}


export function isFolderScanning(s: ProgressSnapshot): boolean {
  return s.folderScanning ?? false;
}


export function partialOutstanding(s: ProgressSnapshot): number {
  return (s.partialPending ?? 0) + (s.partialRunning ?? 0);
}


export const PARTIAL_SKIP_REASON_KEYS: Record<string, TranslationKey> = {
  "unsupported-codec": "progress_model.skip_unsupported_codec",
  "decode-failed": "progress_model.skip_decode_failed",
  "duration-cap": "progress_model.skip_duration_cap",
  unprobeable: "progress_model.skip_unprobeable",
  "no-scenes": "progress_model.skip_no_scenes",
  "exact-full-dup": "progress_model.skip_exact_full_dup",
  "retry-exhausted": "progress_model.skip_retry_exhausted",
};


export const PARTIAL_SKIP_REASON_LABELS: Record<string, string> = new Proxy(
  {},
  {
    get(_target, prop: string) {
      const key = PARTIAL_SKIP_REASON_KEYS[prop];
      return key ? t(key) : undefined;
    },
  },
);

export function partialSkippedTotal(s: ProgressSnapshot): number {
  const m = s.partialSkipped;
  if (!m) return 0;
  let total = 0;
  for (const n of Object.values(m)) total += n;
  return total;
}


export function partialSkippedBreakdown(s: ProgressSnapshot): string {
  const m = s.partialSkipped;
  if (!m) return "";
  return Object.entries(m)
    .filter(([, n]) => n > 0)
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    .map(([reason, n]) => `${PARTIAL_SKIP_REASON_LABELS[reason] ?? reason} ${n}`)
    .join(", ");
}


export function partialFailedTotal(s: ProgressSnapshot): number {
  return s.partialFailed ?? 0;
}


export function formatEta(seconds: number): string {
  if (seconds < 60) return t("common.seconds", { count: seconds });
  if (seconds < 3600) {
    const m = Math.floor(seconds / 60);
    const s = seconds % 60;
    return s === 0 ? t("common.minutes", { count: m }) : `${t("common.minutes", { count: m })} ${t("common.seconds", { count: s })}`;
  }
  const h = Math.floor(seconds / 3600);
  const m = Math.round((seconds % 3600) / 60);
  return m === 0 ? t("common.hours", { count: h }) : `${t("common.hours", { count: h })} ${t("common.minutes", { count: m })}`;
}


export function remaining(s: ProgressSnapshot): number {
  return s.pending + s.running;
}


export const THROUGHPUT_SERIES_WINDOW = 8;


export function drainRateSeries(
  samples: readonly ProgressSample[],
  window = THROUGHPUT_SERIES_WINDOW,
): number[] {
  const sampleWindow = Math.max(1, Math.floor(window));
  const series: number[] = [];
  for (let i = 1; i < samples.length; i += 1) {
    const start = Math.max(0, i - sampleWindow);
    const dt = (samples[i].timestampMs - samples[start].timestampMs) / 1000;
    const drained =
      (samples[start].snapshot.pendingBytes ?? 0) -
      (samples[i].snapshot.pendingBytes ?? 0);
    series.push(dt > 0 && drained > 0 ? drained / dt : 0);
  }
  return series;
}


/** 전체 속도는 최근 120개 폴링 구간으로 계산한다. */
export const PROGRESS_RATE_WINDOW_SAMPLES = 120;

/** N개 구간의 양 끝을 보관하려면 표본이 N + 1개 필요하다. */
export const PROGRESS_HISTORY_CAPACITY = PROGRESS_RATE_WINDOW_SAMPLES + 1;


export function drainBytesPerSec(
  samples: readonly ProgressSample[],
  window = PROGRESS_RATE_WINDOW_SAMPLES,
): number | null {
  if (samples.length < 2) return null;
  const sampleWindow = Math.max(1, Math.floor(window));
  const lastIndex = samples.length - 1;
  const firstIndex = Math.max(0, lastIndex - sampleWindow);
  const last = samples[lastIndex];
  const first = samples[firstIndex];
  const dtSec = (last.timestampMs - first.timestampMs) / 1000;
  const drained =
    (first.snapshot.pendingBytes ?? 0) - (last.snapshot.pendingBytes ?? 0);
  if (dtSec <= 0 || drained <= 0) return null;
  return drained / dtSec;
}


/** 초당 속도 단위의 ETA EWMA는 실제 경과 시간 기준으로 유지한다. */
export const ETA_RATE_TAU_SEC = 120;


/** 표시 ETA 보정은 progress 표본마다 적용되므로 선택한 폴링 주기를 따른다. */
export const ETA_DISPLAY_ALPHA = 0.15;


/** ETA를 잠시 유지하는 길이도 표본 수 기준이라 선택한 폴링 주기를 따른다. */
export const ETA_NULL_HOLD_POLLS = 8;


export class EtaEstimator {

  private ewmaRate: number | null = null;

  private prevTimestampMs: number | null = null;

  private prevPendingBytes: number | null = null;

  private latestPendingBytes = 0;

  private displayValue: number | null = null;

  private nullHolds = 0;


  push(sample: ProgressSample, opts?: { paused?: boolean }): void {
    const t = sample.timestampMs;
    const pending = sample.snapshot.pendingBytes ?? 0;
    const rem = remaining(sample.snapshot);
    const dt =
      this.prevTimestampMs === null
        ? 0
        : Math.max(0, (t - this.prevTimestampMs) / 1000);

    if (opts?.paused) {
      this.prevTimestampMs = t;
      this.prevPendingBytes = pending;
      this.latestPendingBytes = pending;
      return;
    }

    if (this.prevTimestampMs !== null && dt > 0 && this.prevPendingBytes !== null) {
      const drained = Math.max(0, this.prevPendingBytes - pending);
      const instRate = drained / dt;
      if (this.ewmaRate === null) {
        if (drained > 0) this.ewmaRate = instRate;
      } else {
        const alpha = 1 - Math.exp(-dt / ETA_RATE_TAU_SEC);
        this.ewmaRate += alpha * (instRate - this.ewmaRate);
      }
    }

    this.prevTimestampMs = t;
    this.prevPendingBytes = pending;
    this.latestPendingBytes = pending;

    const raw = this.rawEta();
    if (rem <= 0) {
      this.displayValue = null;
      this.nullHolds = 0;
      return;
    }
    if (raw === null) {
      if (this.displayValue !== null && this.nullHolds < ETA_NULL_HOLD_POLLS) {
        this.nullHolds += 1;
        this.displayValue = Math.max(0, this.displayValue - dt);
      } else {
        this.displayValue = null;
        this.nullHolds = 0;
      }
      return;
    }
    this.nullHolds = 0;
    if (this.displayValue === null) {
      this.displayValue = raw; 
    } else {
      const expected = this.displayValue - dt; 
      this.displayValue = Math.max(0, expected + ETA_DISPLAY_ALPHA * (raw - expected));
    }
  }


  rate(): number | null {
    return this.ewmaRate;
  }


  rawEta(): number | null {
    if (this.latestPendingBytes <= 0) return null;
    if (this.ewmaRate === null || this.ewmaRate <= 0) return null;
    return this.latestPendingBytes / this.ewmaRate;
  }


  displayEta(): number | null {
    return this.displayValue === null ? null : Math.round(this.displayValue);
  }


  reset(): void {
    this.ewmaRate = null;
    this.prevTimestampMs = null;
    this.prevPendingBytes = null;
    this.latestPendingBytes = 0;
    this.displayValue = null;
    this.nullHolds = 0;
  }
}


export function isDrainStalled(
  samples: readonly ProgressSample[],
  lookback = 6,
): boolean {
  if (samples.length < lookback + 1) return false;
  const window = samples.slice(samples.length - (lookback + 1));
  const last = window[window.length - 1].snapshot;
  if (last.running <= 0) return false; 
  const newest = last.pendingBytes ?? 0;
  return window.every((s) => (s.snapshot.pendingBytes ?? 0) === newest);
}

function round2(n: number): number {
  return Math.round(n * 100) / 100;
}


export function sparklinePath(
  values: readonly number[],
  width: number,
  height: number,
): string {
  if (values.length === 0) return "";

  const mid = round2(height / 2);
  if (values.length === 1) {
    return `M 0,${mid} L ${round2(width)},${mid}`;
  }

  let min = values[0];
  let max = values[0];
  for (const v of values) {
    if (v < min) min = v;
    if (v > max) max = v;
  }
  const span = max - min;
  const lastIndex = values.length - 1;

  const points = values.map((v, i) => {
    const x = round2((i / lastIndex) * width);
    const y = span === 0 ? mid : round2(height - ((v - min) / span) * height);
    return `${x},${y}`;
  });

  return `M ${points[0]} ${points
    .slice(1)
    .map((p) => `L ${p}`)
    .join(" ")}`;
}


export class ProgressHistory {
  private readonly capacity: number;
  private buffer: ProgressSample[] = [];

  constructor(capacity = PROGRESS_HISTORY_CAPACITY) {
    this.capacity = Math.max(1, Math.floor(capacity));
  }


  push(sample: ProgressSample): void {
    this.buffer.push(sample);
    if (this.buffer.length > this.capacity) {
      this.buffer.splice(0, this.buffer.length - this.capacity);
    }
  }


  samples(): ProgressSample[] {
    return [...this.buffer];
  }


  bytesThroughput(): number[] {
    return drainRateSeries(this.buffer);
  }
}


export const ACTIVE_POLL_MS = 800;

export const IDLE_POLL_MS = 5000;


export function pollIntervalMs(scanning: boolean): number {
  return scanning ? ACTIVE_POLL_MS : IDLE_POLL_MS;
}


export const ERROR_BACKOFF_MAX_MS = 30_000;

export const ERROR_BACKOFF_BASE_MS = 2_000;


export function errorBackoffMs(consecutiveErrors: number): number {
  if (consecutiveErrors <= 0) return ERROR_BACKOFF_BASE_MS;
  return Math.min(
    ERROR_BACKOFF_BASE_MS * 2 ** (consecutiveErrors - 1),
    ERROR_BACKOFF_MAX_MS,
  );
}


export function refreshLimit(pageSize: number, currentLength: number): number {
  return Math.max(pageSize, currentLength);
}

/**
 * The first `count` items, fetched in requests of at most `maxLimit` (the server rejects larger
 * pages). Stops early when a page comes back empty.
 */
export async function fetchPrefix<T>(
  count: number,
  maxLimit: number,
  fetchPage: (offset: number, limit: number) => Promise<T[]>,
): Promise<T[]> {
  let out: T[] = [];
  for (let offset = 0; offset < count; offset += maxLimit) {
    const page = await fetchPage(offset, Math.min(maxLimit, count - offset));
    if (page.length === 0) break;
    out = offset === 0 ? page : out.concat(page);
  }
  return out;
}


export function canSkipGroupRefresh(
  currentRevision: number | null,
  lastRevision: number | null,
): boolean {
  return (
    currentRevision !== null &&
    lastRevision !== null &&
    currentRevision === lastRevision
  );
}


export function shouldRefreshGroups(
  prevTotal: number,
  newTotal: number,
  scanning: boolean,
  hasSelection: boolean,
  revisionChanged = false,
): boolean {
  if (hasSelection) return false;
  return revisionChanged || newTotal !== prevTotal || scanning;
}


export function nextActivityMs(
  prevDone: number | null,
  curDone: number,
  prevActivityMs: number | null,
  nowMs: number,
): number | null {
  if (prevDone === null) return prevActivityMs; 
  return curDone > prevDone ? nowMs : prevActivityMs;
}


export function formatRelativeActivity(
  lastActivityMs: number | null,
  nowMs: number,
): string | null {
  if (lastActivityMs === null) return null;
  const deltaSec = Math.max(0, Math.floor((nowMs - lastActivityMs) / 1000));
  if (deltaSec < 5) return t("progress_model.activity_just_now");
  if (deltaSec < 60) return t("progress_model.activity_seconds_ago", { count: deltaSec });
  if (deltaSec < 3600) return t("progress_model.activity_minutes_ago", { count: Math.floor(deltaSec / 60) });
  if (deltaSec < 86400) return t("progress_model.activity_hours_ago", { count: Math.floor(deltaSec / 3600) });
  return t("progress_model.activity_days_ago", { count: Math.floor(deltaSec / 86400) });
}
