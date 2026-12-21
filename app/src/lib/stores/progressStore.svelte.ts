import { dataSource } from "#lib/app-data.ts";
import { warnCode } from "#lib/errors/logCode.ts";
import { startAdaptivePoller } from "#lib/model/adaptive-poller.ts";
import { errorBackoffMs, isFolderScanning, isScanning, pollIntervalMs } from "#lib/model/progress.ts";
import type { ProgressSnapshot } from "#lib/model/types.ts";
import type { EngineStatus } from "#lib/model/engine-status.ts";

const progressState = $state({
  snapshot: null as ProgressSnapshot | null,
  consecutiveErrors: 0,
  engine: null as EngineStatus | null,
  engineErrors: 0,
  lastSuccessAt: null as number | null,
});

let poller: ReturnType<typeof startAdaptivePoller> | null = null;
let started = false;
let inFlight: Promise<void> | null = null;
let intervalOverrideMs: number | null = null;
let suspended = false;
let lastEnginePollMs = 0;
let snapshotGeneration = 0;

const ENGINE_STATUS_HEALTHY_INTERVAL_MS = 5_000;

function shouldPollEngine(forceEngine: boolean): boolean {
  if (forceEngine) return true;
  if (lastEnginePollMs === 0) return true;
  if (progressState.engineErrors > 0) return true;
  if (!progressState.engine || progressState.engine.state !== "running" || progressState.engine.matching) {
    return true;
  }
  return Date.now() - lastEnginePollMs >= ENGINE_STATUS_HEALTHY_INTERVAL_MS;
}

async function refresh(forceEngine = true): Promise<void> {
  if (suspended) return;
  if (inFlight) return inFlight;
  const gen = snapshotGeneration;
  const request = (async () => {
    const engineRequest = (async () => {
      if (!shouldPollEngine(forceEngine)) return;
      try {
        const nextEngine = await dataSource.engineStatus();
        if (gen !== snapshotGeneration) return;
        progressState.engine = nextEngine;
        progressState.engineErrors = 0;
        lastEnginePollMs = Date.now();
      } catch {
        if (gen !== snapshotGeneration) return;
        progressState.engineErrors += 1;
      }
    })();
    try {
      const nextSnapshot = await dataSource.progress();
      if (gen !== snapshotGeneration) {
        await engineRequest;
        return;
      }
      progressState.snapshot = nextSnapshot;
      progressState.lastSuccessAt = Date.now();
      if (progressState.consecutiveErrors > 0) {
        console.info("progress poll recovered");
      }
      progressState.consecutiveErrors = 0;
    } catch (err) {
      if (gen !== snapshotGeneration) {
        await engineRequest;
        return;
      }
      if (progressState.consecutiveErrors === 0) {
        warnCode("progress poll failed", err);
      }
      progressState.consecutiveErrors += 1;
    }
    await engineRequest;
  })();
  inFlight = request;
  try {
    await request;
  } finally {
    if (inFlight === request) inFlight = null;
  }
}

// 제어·변경 명령 전에 시작한 조회를 명령 이후의 상태 확인으로 재사용하지 않는다.
async function refreshAfterControl(forceEngine = true): Promise<void> {
  if (inFlight) await inFlight;
  await refresh(forceEngine);
}

function isHidden(): boolean {
  return typeof document !== "undefined" && document.visibilityState === "hidden";
}

function startPoller(): void {
  if (poller || !started || isHidden()) return;
  poller = startAdaptivePoller({
    delayMs: () => {
      if (progressState.consecutiveErrors > 0) {
        return errorBackoffMs(progressState.consecutiveErrors);
      }
      if (intervalOverrideMs !== null) return intervalOverrideMs;
      const snapshot = progressState.snapshot;
      return pollIntervalMs(
        snapshot ? isScanning(snapshot) || isFolderScanning(snapshot) || !!progressState.engine?.matching : true,
      );
    },
    poll: () => refresh(false),
  });
}

function onVisibilityChange(): void {
  if (isHidden()) {
    poller?.stop();
    poller = null;
    return;
  }
  if (started) {
    startPoller();
  }
}

function start(): void {
  if (started) return;
  started = true;
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", onVisibilityChange);
  }
  startPoller();
}

function stop(): void {
  started = false;
  if (typeof document !== "undefined") {
    document.removeEventListener("visibilitychange", onVisibilityChange);
  }
  poller?.stop();
  poller = null;
}

function setIntervalOverride(milliseconds: number | null): void {
  intervalOverrideMs = milliseconds;
  poller?.restart();
}

function clearSnapshot(): void {
  snapshotGeneration += 1;
  inFlight = null;
  progressState.snapshot = null;
  progressState.engine = null;
  progressState.lastSuccessAt = null;
  progressState.consecutiveErrors = 0;
  progressState.engineErrors = 0;
  lastEnginePollMs = 0;
}

async function pause(): Promise<void> {
  suspended = true;
  if (inFlight) await inFlight;
}

async function resume(): Promise<void> {
  suspended = false;
  await refresh(true);
}

export const progressStore = {
  get snapshot(): ProgressSnapshot | null {
    return progressState.snapshot;
  },
  get consecutiveErrors(): number {
    return progressState.consecutiveErrors;
  },
  get engine(): EngineStatus | null {
    return progressState.engine;
  },
  get engineErrors(): number {
    return progressState.engineErrors;
  },
  get lastSuccessAt(): number | null {
    return progressState.lastSuccessAt;
  },
  start,
  stop,
  refresh,
  refreshAfterControl,
  setIntervalOverride,
  clearSnapshot,
  pause,
  resume,
};
