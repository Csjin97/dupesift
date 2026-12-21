import { describe, expect, it, vi } from "vitest";
import {
  ACTIVE_POLL_MS,
  ERROR_BACKOFF_BASE_MS,
  ERROR_BACKOFF_MAX_MS,
  ETA_DISPLAY_ALPHA,
  ETA_NULL_HOLD_POLLS,
  ETA_RATE_TAU_SEC,
  EtaEstimator,
  IDLE_POLL_MS,
  PROGRESS_HISTORY_CAPACITY,
  ProgressHistory,
  canSkipGroupRefresh,
  drainBytesPerSec,
  formatEta,
  isDrainStalled,
  drainRateSeries,
  completedFraction,
  dashboardPercent,
  isPassOpen,
  lastPassLabel,
  errorBackoffMs,
  isScanning,
  nextActivityMs,
  formatRelativeActivity,
  partialFailedTotal,
  partialOutstanding,
  partialSkippedBreakdown,
  partialSkippedTotal,
  pollIntervalMs,
  refreshLimit,
  fetchPrefix,
  shouldRefreshGroups,
  sparklinePath,
  totalTasks,
  type ProgressSample,
} from "./progress";
import type { ProgressSnapshot } from "./types";

describe("pollIntervalMs (idle-aware, §I3)", () => {
  it("polls fast while scanning and slows to a heartbeat when idle", () => {
    expect(pollIntervalMs(true)).toBe(ACTIVE_POLL_MS);
    expect(pollIntervalMs(false)).toBe(IDLE_POLL_MS);
    expect(IDLE_POLL_MS).toBeGreaterThan(ACTIVE_POLL_MS);
    expect(IDLE_POLL_MS).toBeGreaterThan(0);
  });
});

describe("errorBackoffMs (exponential backoff when daemon unreachable)", () => {
  it("returns the base delay for the first failure", () => {
    expect(errorBackoffMs(1)).toBe(ERROR_BACKOFF_BASE_MS);
  });

  it("doubles on each consecutive failure", () => {
    expect(errorBackoffMs(1)).toBe(2_000);
    expect(errorBackoffMs(2)).toBe(4_000);
    expect(errorBackoffMs(3)).toBe(8_000);
    expect(errorBackoffMs(4)).toBe(16_000);
  });

  it("caps at ERROR_BACKOFF_MAX_MS", () => {
    expect(errorBackoffMs(5)).toBe(ERROR_BACKOFF_MAX_MS);
    expect(errorBackoffMs(100)).toBe(ERROR_BACKOFF_MAX_MS);
  });

  it("returns the base for zero or negative input (no error)", () => {
    expect(errorBackoffMs(0)).toBe(ERROR_BACKOFF_BASE_MS);
    expect(errorBackoffMs(-1)).toBe(ERROR_BACKOFF_BASE_MS);
  });
});

function snap(
  pending: number,
  running: number,
  done: number,
  failed = 0,
): ProgressSnapshot {
  return { pending, running, done, failed };
}

describe("scan pass (dashboardPercent / lastPassLabel)", () => {
  it("measures the open pass, not the library total", () => {
    const s = { ...snap(30, 0, 9_000), passStartedAt: 100, passDone: 10, passTotal: 40 };
    expect(isPassOpen(s)).toBe(true);
    expect(dashboardPercent(s, true)).toBe(25);
  });

  it("holds 99 until the pass closes and shows 0 while only walking", () => {
    expect(dashboardPercent({ ...snap(0, 1, 0), passStartedAt: 1, passDone: 999, passTotal: 1000 }, true)).toBe(99);
    expect(dashboardPercent({ ...snap(0, 0, 500), passStartedAt: 1 }, true)).toBe(0);
  });

  it("falls back to the library fraction without pass fields", () => {
    expect(dashboardPercent(snap(0, 0, 10), false)).toBe(100);
    expect(dashboardPercent(snap(1, 0, 1000), true)).toBe(99);
  });

  it("summarises the last pass, including a no-change rescan", () => {
    expect(lastPassLabel(snap(0, 0, 1))).toBeNull();
    const at = new Date(2026, 9, 8, 9, 5).getTime() / 1000;
    expect(lastPassLabel({ ...snap(0, 0, 1), lastPassFinishedAt: at })).toBe("마지막 확인 09:05 · 변경 없음");
    expect(lastPassLabel({ ...snap(0, 0, 1), lastPassFinishedAt: at, lastPassProcessed: 3 })).toBe("마지막 확인 09:05 · 처리 3개");
  });

  it("does not call a failed or cancelled pass 'no change'", () => {
    const at = new Date(2026, 9, 8, 9, 5).getTime() / 1000;
    expect(lastPassLabel({ ...snap(0, 0, 1), lastPassFinishedAt: at, lastPassOutcome: "failed", lastPassFailed: 1 })).toBe("마지막 검사 09:05 · 폴더 확인 실패 · 실패 1개");
    expect(lastPassLabel({ ...snap(0, 0, 1), lastPassFinishedAt: at, lastPassOutcome: "cancelled", lastPassProcessed: 2 })).toBe("마지막 검사 09:05 · 중단됨 · 처리 2개");
    expect(lastPassLabel({ ...snap(0, 0, 1), lastPassFinishedAt: at, lastPassOutcome: "completed", lastPassProcessed: 4, lastPassFailed: 1 })).toBe("마지막 확인 09:05 · 처리 4개 · 실패 1개");
  });
});

describe("totalTasks / completedFraction / isScanning", () => {
  it("sums every state for the total", () => {
    expect(totalTasks(snap(10, 2, 88, 0))).toBe(100);
  });

  it("counts done AND failed as resolved work", () => {
    expect(completedFraction(snap(0, 0, 80, 20))).toBe(1);
    expect(completedFraction(snap(50, 0, 30, 20))).toBe(0.5);
  });

  it("is 0 (not NaN) for an empty queue", () => {
    expect(completedFraction(snap(0, 0, 0, 0))).toBe(0);
  });

  it("is scanning while anything is pending or running", () => {
    expect(isScanning(snap(1, 0, 5, 0))).toBe(true);
    expect(isScanning(snap(0, 3, 5, 0))).toBe(true);
    expect(isScanning(snap(0, 0, 5, 1))).toBe(false);
  });
});


describe("sparklinePath", () => {
  it("draws an ascending series with higher values nearer the top (smaller y)", () => {
    const path = sparklinePath([0, 10], 100, 40);
    expect(path).toBe("M 0,40 L 100,0");
  });

  it("flattens a constant series to the vertical middle", () => {
    expect(sparklinePath([5, 5, 5], 100, 40)).toBe("M 0,20 L 50,20 L 100,20");
  });

  it("returns an empty path for no data", () => {
    expect(sparklinePath([], 100, 40)).toBe("");
  });

  it("draws a single sample as a flat mid-line point", () => {
    expect(sparklinePath([7], 100, 40)).toBe("M 0,20 L 100,20");
  });
});

describe("ProgressHistory (bounded sample buffer)", () => {
  it("retains only the most recent `capacity` samples regardless of input scale", () => {
    const history = new ProgressHistory(PROGRESS_HISTORY_CAPACITY);
    for (let i = 0; i < 10_000; i += 1) {
      history.push({ timestampMs: i * 100, snapshot: snap(10_000 - i, 0, i) });
    }
    expect(history.samples()).toHaveLength(PROGRESS_HISTORY_CAPACITY);
    const kept = history.samples();
    expect(kept[0].timestampMs).toBe(
      (10_000 - PROGRESS_HISTORY_CAPACITY) * 100,
    );
    expect(kept[kept.length - 1].timestampMs).toBe(9_999 * 100);
  });

  it("exposes bounded bytesThroughput for the graph", () => {
    const history = new ProgressHistory(8);
    for (let i = 0; i < 50; i += 1) {
      history.push({ timestampMs: i * 1000, snapshot: snap(200 - i * 4, 0, i * 4) });
    }
    expect(history.bytesThroughput().length).toBe(7);
  });

  it("starts empty", () => {
    const history = new ProgressHistory(4);
    expect(history.samples()).toEqual([]);
    expect(history.bytesThroughput()).toEqual([]);
  });
});


describe("canSkipGroupRefresh", () => {
  it("revision이 모두 존재하고 같을 때만 조회를 생략한다", () => {
    expect(canSkipGroupRefresh(7, 7)).toBe(true);
    expect(canSkipGroupRefresh(8, 7)).toBe(false);
    expect(canSkipGroupRefresh(null, 7)).toBe(false);
    expect(canSkipGroupRefresh(7, null)).toBe(false);
    expect(canSkipGroupRefresh(null, null)).toBe(false);
  });
});


describe("shouldRefreshGroups (live group-list refresh, )", () => {
  it("완료 후 개수가 같아도 새 revision을 반영하고 선택 중에는 보류한다", () => {
    expect(shouldRefreshGroups(5, 5, false, false, true)).toBe(true);
    expect(shouldRefreshGroups(5, 5, false, true, true)).toBe(false);
  });
  it("refreshes when the group count changed and nothing is selected", () => {
    expect(shouldRefreshGroups(3, 5, false, false)).toBe(true);
  });

  it("refreshes while scanning even when the count is unchanged", () => {
    expect(shouldRefreshGroups(5, 5, true, false)).toBe(true);
  });

  it("does not refresh when idle and the count is unchanged", () => {
    expect(shouldRefreshGroups(5, 5, false, false)).toBe(false);
  });

  it("never replaces the list while a cluster is selected (detail open)", () => {
    expect(shouldRefreshGroups(3, 5, true, true)).toBe(false);
    expect(shouldRefreshGroups(5, 5, true, true)).toBe(false);
    expect(shouldRefreshGroups(3, 10, false, true)).toBe(false);
  });
});

describe("fetchPrefix", () => {
  it("서버 상한보다 많이 불러온 목록은 상한 크기 요청으로 나눠 다시 받는다", async () => {
    const calls: [number, number][] = [];
    const items = await fetchPrefix(25_001, 10_000, async (offset, limit) => {
      calls.push([offset, limit]);
      return Array.from({ length: limit }, (_, i) => offset + i);
    });
    expect(calls).toEqual([[0, 10_000], [10_000, 10_000], [20_000, 5_001]]);
    expect(items).toHaveLength(25_001);
    expect(items[24_999]).toBe(24_999);
  });

  it("빈 페이지가 오면 멈춘다", async () => {
    const fetchPage = vi.fn(async (offset: number) => (offset === 0 ? [1, 2] : []));
    expect(await fetchPrefix(30_000, 10_000, fetchPage)).toEqual([1, 2]);
    expect(fetchPage).toHaveBeenCalledTimes(2);
  });
});

describe("refreshLimit (비파괴 재로드 limit 결정, )", () => {
  it("현재 로드된 항목이 pageSize보다 많으면 그 수만큼 요청해 스크롤 위치를 보존한다", () => {
    expect(refreshLimit(30, 90)).toBe(90);
  });

  it("로드된 항목이 pageSize 이하면 pageSize를 반환해 최소 한 페이지를 보장한다", () => {
    expect(refreshLimit(30, 30)).toBe(30);
    expect(refreshLimit(30, 0)).toBe(30);
    expect(refreshLimit(30, 15)).toBe(30);
  });

  it("선택된 클러스터가 있을 때도 limit 계산은 동일하다 (hasSelection 판정은 shouldRefreshGroups 책임)", () => {
    expect(refreshLimit(30, 60)).toBe(60);
  });
});


function drainSample(
  timestampMs: number,
  pendingBytes: number,
  running = 1,
): ProgressSample {
  return {
    timestampMs,
    snapshot: { pending: running, running, done: 0, failed: 0, pendingBytes },
  };
}

const MiB = 1024 * 1024;
const GiB = 1024 * 1024 * 1024;

describe("drainRateSeries (MB/s sparkline data, )", () => {
  it("derives a continuous trailing-window queue-drain rate", () => {
    const samples = [
      drainSample(0, 300 * MiB),
      drainSample(1000, 300 * MiB),
      drainSample(2000, 200 * MiB),
      drainSample(3000, 200 * MiB),
    ];
    const series = drainRateSeries(samples);
    expect(series).toHaveLength(3); 
    expect(series[0]).toBe(0); 
    expect(series[1]).toBeCloseTo(50 * MiB, 0); 
    expect(series[2]).toBeCloseTo((100 * MiB) / 3, 0); 
  });

  it("uses only the trailing sample window, ageing out older drains", () => {
    const samples = [
      drainSample(0, 300 * MiB),
      drainSample(1000, 200 * MiB), 
      drainSample(2000, 200 * MiB), 
    ];
    const series = drainRateSeries(samples, 1);
    expect(series[0]).toBeCloseTo(100 * MiB, 0); 
    expect(series[1]).toBe(0); 
  });

  it("clamps a growing queue (fresh enqueue) to 0, not a negative spike", () => {
    const samples = [drainSample(0, 100 * MiB), drainSample(1000, 500 * MiB)];
    expect(drainRateSeries(samples)).toEqual([0]);
  });

  it("is empty for fewer than two samples", () => {
    expect(drainRateSeries([])).toEqual([]);
    expect(drainRateSeries([drainSample(0, MiB)])).toEqual([]);
  });
});

describe("drainBytesPerSec (windowed)", () => {
  it("measures the windowed drain rate (counts files leaving the queue)", () => {
    const samples = [drainSample(0, 100 * MiB), drainSample(10_000, 0, 0)];
    expect(drainBytesPerSec(samples)).toBeCloseTo(10 * MiB, 0);
  });

  it("stays positive through a stall (earlier completions still in window)", () => {
    const samples = [
      drainSample(0, 200 * MiB),
      drainSample(2000, 100 * MiB),
      drainSample(4000, 100 * MiB),
      drainSample(6000, 100 * MiB),
    ];
    expect(drainBytesPerSec(samples)).toBeCloseTo((100 * MiB) / 6, 0);
  });

  it("normalizes sample windows by elapsed time across poll intervals", () => {
    const sampleAt = (timestampMs: number): ProgressSample => ({
      timestampMs,
      snapshot: {
        pending: 1,
        running: 1,
        done: 0,
        failed: 0,
        pendingBytes: (13_000 - (100 * timestampMs) / 1000) * MiB,
      },
    });
    const fastPoll = Array.from({ length: 121 }, (_, i) => sampleAt(i * 1000));
    const slowPoll = Array.from({ length: 5 }, (_, i) => sampleAt(i * 30_000));

    expect(drainBytesPerSec(fastPoll)).toBeCloseTo(100 * MiB, 0);
    expect(drainBytesPerSec(slowPoll)).toBeCloseTo(100 * MiB, 0);
    expect(drainRateSeries(fastPoll).at(-1)).toBeCloseTo(100 * MiB, 0);
    expect(drainRateSeries(slowPoll).at(-1)).toBeCloseTo(100 * MiB, 0);
  });

  it("is null when the queue is not net-draining or only growing", () => {
    expect(drainBytesPerSec([drainSample(0, 100 * MiB)])).toBeNull();
    const growing = [drainSample(0, 100 * MiB), drainSample(1000, 200 * MiB)];
    expect(drainBytesPerSec(growing)).toBeNull();
  });
});

describe("isDrainStalled (slow/large-file detection, )", () => {
  it("is true when work is running but pending bytes have not moved", () => {
    const flat = Array.from({ length: 8 }, (_, i) => drainSample(i * 800, 90 * GiB, 1));
    expect(isDrainStalled(flat)).toBe(true);
  });

  it("is false while the queue is actively draining", () => {
    const draining = Array.from({ length: 8 }, (_, i) =>
      drainSample(i * 800, (90 - i) * GiB, 1),
    );
    expect(isDrainStalled(draining)).toBe(false);
  });

  it("is false when nothing is running (idle, not stalled)", () => {
    const idle = Array.from({ length: 8 }, (_, i) => drainSample(i * 800, 0, 0));
    expect(isDrainStalled(idle)).toBe(false);
  });

  it("needs enough samples before judging", () => {
    expect(isDrainStalled([drainSample(0, GiB, 1)])).toBe(false);
  });
});

describe("partialOutstanding", () => {
  it("sums pending and running partial tasks", () => {
    expect(
      partialOutstanding({ pending: 0, running: 0, done: 10, failed: 0, partialPending: 5, partialRunning: 2 }),
    ).toBe(7);
  });

  it("counts pending alone", () => {
    expect(
      partialOutstanding({ pending: 0, running: 0, done: 10, failed: 0, partialPending: 3, partialRunning: 0 }),
    ).toBe(3);
  });

  it("counts running alone", () => {
    expect(
      partialOutstanding({ pending: 0, running: 0, done: 10, failed: 0, partialPending: 0, partialRunning: 4 }),
    ).toBe(4);
  });

  it("is 0 when both partial counts are zero", () => {
    expect(
      partialOutstanding({ pending: 0, running: 0, done: 10, failed: 0, partialPending: 0, partialRunning: 0 }),
    ).toBe(0);
  });

  it("is 0 when partial fields are omitted (pre-v19 daemon / mock default)", () => {
    expect(partialOutstanding({ pending: 0, running: 0, done: 10, failed: 0 })).toBe(0);
  });
});

describe("partialSkippedTotal", () => {
  it("sums the reason→count map across reasons", () => {
    expect(
      partialSkippedTotal({
        pending: 0, running: 0, done: 10, failed: 0,
        partialSkipped: { "unsupported-codec": 2, "duration-cap": 1 },
      }),
    ).toBe(3);
  });

  it("is 0 when partialSkipped is omitted (pre-v24 daemon / mock default)", () => {
    expect(partialSkippedTotal({ pending: 0, running: 0, done: 10, failed: 0 })).toBe(0);
  });

  it("is 0 for an empty map", () => {
    expect(
      partialSkippedTotal({ pending: 0, running: 0, done: 10, failed: 0, partialSkipped: {} }),
    ).toBe(0);
  });
});

describe("partialFailedTotal", () => {
  it("returns the permanent-reindex-failure count when present", () => {
    expect(
      partialFailedTotal({
        pending: 0, running: 0, done: 10, failed: 1,
        partialFailed: 3,
      }),
    ).toBe(3);
  });

  it("is 0 when partialFailed is omitted (pre-v24 daemon / mock default)", () => {
    expect(partialFailedTotal({ pending: 0, running: 0, done: 10, failed: 0 })).toBe(0);
  });
});

describe("partialSkippedBreakdown", () => {
  it("maps reasons to Korean labels, ordered by descending count", () => {
    expect(
      partialSkippedBreakdown({
        pending: 0, running: 0, done: 10, failed: 0,
        partialSkipped: { "duration-cap": 1, "unsupported-codec": 3 },
      }),
    ).toBe("코덱 미지원 3, 길이 초과 1");
  });

  it("falls back to the raw key for an unknown reason (forward-compat)", () => {
    expect(
      partialSkippedBreakdown({
        pending: 0, running: 0, done: 10, failed: 0,
        partialSkipped: { "some-future-reason": 2 },
      }),
    ).toBe("some-future-reason 2");
  });

  it("maps the /marker reasons to Korean labels", () => {
    expect(
      partialSkippedBreakdown({
        pending: 0, running: 0, done: 10, failed: 0,
        partialSkipped: { "exact-full-dup": 2, "retry-exhausted": 1 },
      }),
    ).toBe("완전 중복 2, 재시도 한도 초과 1");
  });

  it("hides reasons with count 0 (사유별 내역 0 숨김)", () => {
    expect(
      partialSkippedBreakdown({
        pending: 0, running: 0, done: 10, failed: 0,
        partialSkipped: {
          "unsupported-codec": 2,
          "decode-failed": 0,
          "duration-cap": 1,
          "no-scenes": 0,
        },
      }),
    ).toBe("코덱 미지원 2, 길이 초과 1");
  });

  it("is empty when nothing was skipped", () => {
    expect(
      partialSkippedBreakdown({ pending: 0, running: 0, done: 10, failed: 0, partialSkipped: {} }),
    ).toBe("");
    expect(
      partialSkippedBreakdown({ pending: 0, running: 0, done: 10, failed: 0 }),
    ).toBe("");
  });
});


describe("nextActivityMs", () => {
  it("curDone > prevDone이면 nowMs를 반환한다", () => {
    expect(nextActivityMs(5, 6, null, 1000)).toBe(1000);
  });

  it("curDone === prevDone이면 prevActivityMs를 이월한다", () => {
    expect(nextActivityMs(5, 5, 999, 2000)).toBe(999);
  });

  it("curDone < prevDone(soft-delete로 done 하락)이면 prevActivityMs를 이월한다", () => {
    expect(nextActivityMs(10, 8, 777, 3000)).toBe(777);
  });

  it("prevActivityMs=null + done 증가이면 nowMs를 반환한다", () => {
    expect(nextActivityMs(0, 1, null, 5000)).toBe(5000);
  });

  it("prevDone=null(세션 첫 관찰)이면 done이 양수여도 발화하지 않고 prevActivityMs를 이월한다", () => {
    expect(nextActivityMs(null, 50, null, 6000)).toBeNull();
    expect(nextActivityMs(null, 50, 4242, 6000)).toBe(4242);
  });
});

describe("formatRelativeActivity", () => {
  it("lastActivityMs가 null이면 null을 반환한다", () => {
    expect(formatRelativeActivity(null, 9000)).toBeNull();
  });

  it("deltaSec < 5이면 '방금'을 반환한다", () => {
    expect(formatRelativeActivity(1000, 5000)).toBe("방금"); 
  });

  it("30초 전", () => {
    expect(formatRelativeActivity(0, 30_000)).toBe("30초 전");
  });

  it("90초 → '1분 전'", () => {
    expect(formatRelativeActivity(0, 90_000)).toBe("1분 전");
  });

  it("7200초 → '2시간 전'", () => {
    expect(formatRelativeActivity(0, 7_200_000)).toBe("2시간 전");
  });

  it("2일 전", () => {
    expect(formatRelativeActivity(0, 2 * 86_400_000)).toBe("2일 전");
  });
});

describe("EtaEstimator (stable 남은 시간, )", () => {

  function etaSample(
    timestampMs: number,
    pendingBytes: number,
    running = 1,
    pending = 0,
  ): ProgressSample {
    return {
      timestampMs,
      snapshot: { pending, running, done: 0, failed: 0, pendingBytes },
    };
  }

  const DT = ACTIVE_POLL_MS; 
  const DT_SEC = DT / 1000;

  const DECAY = Math.exp(-DT_SEC / ETA_RATE_TAU_SEC);


  function warmUp(
    est: EtaEstimator,
    startMiB: number,
    dropMiB: number,
    count: number,
    t0 = 0,
  ): { t: number; pendingMiB: number } {
    let t = t0;
    let pending = startMiB;
    est.push(etaSample(t, pending * MiB));
    for (let i = 0; i < count; i += 1) {
      t += DT;
      pending -= dropMiB;
      est.push(etaSample(t, pending * MiB));
    }
    return { t, pendingMiB: pending };
  }

  it("(a) big-file stall: holds a smooth, rising, never-null ETA through 70 zero-drain polls", () => {
    const est = new EtaEstimator();
    let { t, pendingMiB } = warmUp(est, 8000, 100, 15); 
    const displayed: number[] = [];
    for (let i = 0; i < 70; i += 1) {
      t += DT;
      est.push(etaSample(t, pendingMiB * MiB, 1));
      const d = est.displayEta();
      expect(d).not.toBeNull(); 
      displayed.push(d as number);
    }
    for (let i = 1; i < displayed.length; i += 1) {
      const prev = displayed[i - 1];
      const cur = displayed[i];
      expect(cur).toBeLessThanOrEqual(prev * 2);
      expect(cur).toBeGreaterThanOrEqual(prev * 0.5);
    }
    expect(displayed[displayed.length - 1]).toBeGreaterThan(displayed[0]);
    expect(displayed[displayed.length - 1]).toBeGreaterThan(0);
  });

  it("(b) burst completion: converges over many polls, never an instant collapse", () => {
    const est = new EtaEstimator();
    const { t: tw, pendingMiB } = warmUp(est, 5120, 100, 12); 
    let t = tw + DT;
    est.push(etaSample(t, pendingMiB * MiB, 1)); 
    const before = est.displayEta() as number;
    t += DT;
    est.push(etaSample(t, 200 * MiB, 1)); 
    const afterBurst = est.displayEta() as number;
    expect(afterBurst).toBeGreaterThan(before * 0.5);
    const series = [afterBurst];
    for (let i = 0; i < 25; i += 1) {
      t += DT;
      est.push(etaSample(t, 200 * MiB, 1));
      series.push(est.displayEta() as number);
    }
    for (let i = 1; i < series.length; i += 1) {
      const prev = series[i - 1];
      const cur = series[i];
      expect(Math.abs(cur - prev)).toBeLessThanOrEqual(Math.max(0.35 * prev, DT_SEC + 1.5));
    }
    expect(series[series.length - 1]).toBeLessThan(before * 0.5);
  });

  it("(c) steady mixed drain: adjacent displayed values change smoothly", () => {
    const est = new EtaEstimator();
    const drops = [50, 300, 20, 500, 80, 200, 40, 350, 60, 150, 30, 420, 90, 70, 260, 45, 310, 25, 190, 55];
    let t = 0;
    let pending = 20_000; 
    est.push(etaSample(t, pending * MiB));
    const displayed: number[] = [];
    for (const drop of drops) {
      t += DT;
      pending -= drop;
      est.push(etaSample(t, pending * MiB));
      const d = est.displayEta();
      if (d !== null) displayed.push(d);
    }
    expect(displayed.length).toBeGreaterThan(5);
    for (let i = 1; i < displayed.length; i += 1) {
      const prev = displayed[i - 1];
      const cur = displayed[i];
      expect(Math.abs(cur - prev)).toBeLessThanOrEqual(Math.max(0.3 * prev, DT_SEC + 2));
    }
  });

  it("(d) completion nulls immediately; a reset restarts fresh with no stale rate", () => {
    const est = new EtaEstimator();
    warmUp(est, 3000, 100, 10); 
    expect(est.rate()).not.toBeNull();
    est.push(etaSample(11 * DT, 0, 0, 0));
    expect(est.displayEta()).toBeNull();
    expect(est.rawEta()).toBeNull();

    est.reset();
    expect(est.rate()).toBeNull();
    expect(est.displayEta()).toBeNull();
    est.push(etaSample(0, 4000 * MiB, 1));
    expect(est.displayEta()).toBeNull();
    est.push(etaSample(DT, 3900 * MiB, 1));
    expect(est.rate()).not.toBeNull();
    expect(est.displayEta()).not.toBeNull();
  });

  it("(e) EWMA: seeds on first drain, decays on zero-drain, survives an enqueue", () => {
    const est = new EtaEstimator();
    est.push(etaSample(0, 1000 * MiB, 1));
    expect(est.rate()).toBeNull();
    est.push(etaSample(DT, 900 * MiB, 1)); 
    const seeded = est.rate() as number;
    expect(seeded).toBeCloseTo((100 * MiB) / DT_SEC, 0);

    let t = DT;
    let rate = seeded;
    for (let i = 0; i < 10; i += 1) {
      t += DT;
      est.push(etaSample(t, 900 * MiB, 1)); 
      rate *= DECAY;
      const r = est.rate() as number;
      expect(r).toBeGreaterThan(0);
      expect(r).toBeCloseTo(rate, 0);
    }

    t += DT;
    est.push(etaSample(t, 3000 * MiB, 1)); 
    rate *= DECAY;
    const afterEnqueue = est.rate() as number;
    expect(afterEnqueue).toBeGreaterThan(0);
    expect(afterEnqueue).toBeCloseTo(rate, 0);
  });

  it("holds a transient raw-null for the bounded window, then goes dark", () => {
    const est = new EtaEstimator();
    warmUp(est, 3000, 100, 10); 
    const before = est.displayEta();
    expect(before).not.toBeNull();
    let t = 11 * DT;
    const held: (number | null)[] = [];
    for (let i = 0; i < ETA_NULL_HOLD_POLLS; i += 1) {
      t += DT;
      est.push(etaSample(t, 0, 1, 1)); 
      held.push(est.displayEta());
    }
    expect(held.every((v) => v !== null)).toBe(true);
    for (let i = 1; i < held.length; i += 1) {
      expect(held[i] as number).toBeLessThanOrEqual(held[i - 1] as number);
    }
    t += DT;
    est.push(etaSample(t, 0, 1, 1));
    expect(est.displayEta()).toBeNull();
  });

  it("uses the configured smoothing constants", () => {
    expect(ETA_RATE_TAU_SEC).toBe(120);
    expect(ETA_DISPLAY_ALPHA).toBeCloseTo(0.15);
    expect(ETA_NULL_HOLD_POLLS).toBe(8);
  });
});

describe("EtaEstimator pause handling", () => {

  function etaSample(
    timestampMs: number,
    pendingBytes: number,
    running = 1,
    pending = 0,
  ): ProgressSample {
    return {
      timestampMs,
      snapshot: { pending, running, done: 0, failed: 0, pendingBytes },
    };
  }

  const DT = ACTIVE_POLL_MS;


  function warmUp(
    est: EtaEstimator,
    startMiB: number,
    dropMiB: number,
    count: number,
  ): { t: number; pendingMiB: number } {
    let t = 0;
    let pending = startMiB;
    est.push(etaSample(t, pending * MiB));
    for (let i = 0; i < count; i += 1) {
      t += DT;
      pending -= dropMiB;
      est.push(etaSample(t, pending * MiB));
    }
    return { t, pendingMiB: pending };
  }

  it("증상 재현(회귀 문서화): paused 플래그 없이 push하면 여전히 표시 ETA가 계속 증가한다", () => {
    const est = new EtaEstimator();
    const { t: t0, pendingMiB } = warmUp(est, 8000, 100, 15); 
    const etaAtPauseStart = est.displayEta() as number;
    expect(etaAtPauseStart).not.toBeNull();

    let t = t0;
    const observed: number[] = [];
    for (let i = 0; i < 60; i += 1) {
      t += DT;
      est.push(etaSample(t, pendingMiB * MiB, 1)); 
      observed.push(est.displayEta() as number);
    }

    const finalEta = observed[observed.length - 1];
    expect(finalEta).toBeGreaterThan(etaAtPauseStart);
  });

  it("AC1: paused=true 동안 표시 ETA는 단조 비증가하며(≥5폴), 값이 고정된다", () => {
    const est = new EtaEstimator();
    const { t: t0, pendingMiB } = warmUp(est, 8000, 100, 15);
    const etaAtPauseStart = est.displayEta() as number;
    expect(etaAtPauseStart).not.toBeNull();

    let t = t0;
    const observed: number[] = [];
    for (let i = 0; i < 8; i += 1) {
      t += DT;
      est.push(etaSample(t, pendingMiB * MiB, 1), { paused: true });
      observed.push(est.displayEta() as number);
    }

    expect(observed.length).toBeGreaterThanOrEqual(5);
    for (let i = 1; i < observed.length; i += 1) {
      expect(observed[i]).toBeLessThanOrEqual(observed[i - 1]);
    }
    for (const v of observed) {
      expect(v).toBe(etaAtPauseStart);
    }
  });

  it("AC2: resume 첫 폴의 ETA는 pause 직전 값 대비 25% 이내로 유지된다", () => {
    const est = new EtaEstimator();
    const { t: t0, pendingMiB } = warmUp(est, 8000, 100, 15);
    const etaPrePause = est.displayEta() as number;
    expect(etaPrePause).not.toBeNull();

    let t = t0;
    for (let i = 0; i < 10; i += 1) {
      t += 20_000; 
      est.push(etaSample(t, pendingMiB * MiB, 1), { paused: true });
    }

    t += DT;
    const resumedPending = pendingMiB - 100;
    est.push(etaSample(t, resumedPending * MiB, 1));
    const etaResume = est.displayEta() as number;

    const relDelta = Math.abs(etaResume - etaPrePause) / Math.max(etaPrePause, 1);
    expect(relDelta).toBeLessThanOrEqual(0.25);
  });

  it("AC3: 비pause stall(paused=false, drained=0)의 기존 감쇠 동작은 회귀 없다", () => {
    const est = new EtaEstimator();
    let { t, pendingMiB } = warmUp(est, 8000, 100, 15);
    const displayed: number[] = [];
    for (let i = 0; i < 70; i += 1) {
      t += DT;
      est.push(etaSample(t, pendingMiB * MiB, 1)); 
      const d = est.displayEta();
      expect(d).not.toBeNull();
      displayed.push(d as number);
    }
    for (let i = 1; i < displayed.length; i += 1) {
      const prev = displayed[i - 1];
      const cur = displayed[i];
      expect(cur).toBeLessThanOrEqual(prev * 2);
      expect(cur).toBeGreaterThanOrEqual(prev * 0.5);
    }
    expect(displayed[displayed.length - 1]).toBeGreaterThan(displayed[0]);
  });
});

describe("formatEta", () => {
  it("formats sub-minute, minute, and hour ranges", () => {
    expect(formatEta(45)).toBe("45초");
    expect(formatEta(120)).toBe("2분");
    expect(formatEta(185)).toBe("3분 5초");
    expect(formatEta(7200)).toBe("2시간");
    expect(formatEta(7500)).toBe("2시간 5분");
  });
});
