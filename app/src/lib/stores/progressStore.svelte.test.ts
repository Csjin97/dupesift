import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { ProgressSnapshot } from "#lib/model/types.ts";

const { progress, engineStatus } = vi.hoisted(() => ({
  progress: vi.fn(),
  engineStatus: vi.fn(),
}));
vi.mock("#lib/app-data.ts", () => ({ dataSource: { progress, engineStatus } }));

async function resetStore(): Promise<void> {
  const { progressStore } = await import("./progressStore.svelte");
  progressStore.stop();
  progressStore.clearSnapshot();
}
beforeEach(async () => {
  progress.mockReset();
  engineStatus.mockReset();
  await resetStore();
});
afterEach(async () => {
  await resetStore();
  vi.restoreAllMocks();
});

it("제어 후에는 진행 중이던 이전 조회를 기다린 뒤 새 상태를 조회한다", async () => {
  const { progressStore } = await import("./progressStore.svelte");
  let resolveOld!: (value: ProgressSnapshot) => void;
  const old = { pending: 2, running: 1, done: 0, failed: 0, runState: "running" } as ProgressSnapshot;
  const next = { ...old, running: 0, runState: "paused" } as ProgressSnapshot;
  progress.mockReturnValueOnce(new Promise<ProgressSnapshot>((resolve) => { resolveOld = resolve; }));
  progress.mockResolvedValueOnce(next);
  const polling = progressStore.refresh();
  const controlled = progressStore.refreshAfterControl();
  expect(progress).toHaveBeenCalledTimes(1);
  resolveOld(old);
  await polling;
  await controlled;
  expect(progress).toHaveBeenCalledTimes(2);
  expect(progressStore.snapshot?.runState).toBe("paused");
});

it("logs warning once on first failure in a streak, and logs recovery on recovery (Item 10)", async () => {
  const { progressStore } = await import("./progressStore.svelte");
  const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
  const infoSpy = vi.spyOn(console, "info").mockImplementation(() => {});

  try {
    progress.mockRejectedValueOnce(new Error("network error 1"));
    progress.mockRejectedValueOnce(new Error("network error 2"));
    progress.mockRejectedValueOnce(new Error("network error 3"));

    await progressStore.refresh();
    expect(progressStore.consecutiveErrors).toBe(1);
    expect(warnSpy).toHaveBeenCalledTimes(1);

    await progressStore.refresh();
    expect(progressStore.consecutiveErrors).toBe(2);

    expect(warnSpy).toHaveBeenCalledTimes(1);

    await progressStore.refresh();
    expect(progressStore.consecutiveErrors).toBe(3);

    expect(warnSpy).toHaveBeenCalledTimes(1);

    const recovered = { pending: 0, running: 0, done: 5, failed: 0, runState: "idle" } as ProgressSnapshot;
    progress.mockResolvedValueOnce(recovered);

    await progressStore.refresh();
    expect(progressStore.consecutiveErrors).toBe(0);
    expect(infoSpy).toHaveBeenCalledWith("progress poll recovered");

    progress.mockResolvedValueOnce(recovered);
    await progressStore.refresh();
    expect(infoSpy).toHaveBeenCalledTimes(1);

    progress.mockRejectedValueOnce(new Error("after recovery"));
    engineStatus.mockRejectedValueOnce(new Error("engine unreachable"));
    await progressStore.refresh(true);
    expect(progressStore.consecutiveErrors).toBeGreaterThan(0);
    expect(progressStore.engineErrors).toBeGreaterThan(0);

    progressStore.clearSnapshot();
    expect(progressStore.snapshot).toBeNull();
    expect(progressStore.lastSuccessAt).toBeNull();
    expect(progressStore.consecutiveErrors).toBe(0);
    expect(progressStore.engineErrors).toBe(0);
  } finally {
    warnSpy.mockRestore();
    infoSpy.mockRestore();
  }
});

it("U-M-13: throttles engine_status during healthy active polling and pauses all polling while tab is hidden", async () => {
  vi.useFakeTimers();
  const listeners = new Map<string, Set<EventListener>>();
  let visibility: DocumentVisibilityState = "visible";
  const fakeDoc = {
    get visibilityState() {
      return visibility;
    },
    addEventListener: (type: string, fn: EventListener) => {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type)!.add(fn);
    },
    removeEventListener: (type: string, fn: EventListener) => {
      listeners.get(type)?.delete(fn);
    },
  };
  vi.stubGlobal("document", fakeDoc);

  const { progressStore } = await import("./progressStore.svelte");
  progressStore.stop();
  progressStore.clearSnapshot();
  progress.mockReset();
  engineStatus.mockReset();

  progress.mockResolvedValue({
    pending: 10,
    running: 2,
    done: 1,
    failed: 0,
    runState: "running",
  } satisfies ProgressSnapshot);
  engineStatus.mockResolvedValue({
    state: "running",
    matching: false,
    message: null,
    ffmpeg_available: true,
    db_accessible: true,
  });

  try {
    progressStore.start();

    await vi.advanceTimersByTimeAsync(4000);
    expect(progress.mock.calls.length).toBeGreaterThanOrEqual(5);

    expect(engineStatus).toHaveBeenCalledTimes(1);

    await progressStore.refresh();
    expect(engineStatus).toHaveBeenCalledTimes(2);

    const progressBeforeHide = progress.mock.calls.length;
    const engineBeforeHide = engineStatus.mock.calls.length;
    visibility = "hidden";
    for (const fn of listeners.get("visibilitychange") ?? []) fn(new Event("visibilitychange"));

    await vi.advanceTimersByTimeAsync(180_000);
    expect(progress.mock.calls.length).toBe(progressBeforeHide);
    expect(engineStatus.mock.calls.length).toBe(engineBeforeHide);

    visibility = "visible";
    for (const fn of listeners.get("visibilitychange") ?? []) fn(new Event("visibilitychange"));
    await vi.advanceTimersByTimeAsync(10);
    expect(progress.mock.calls.length).toBeGreaterThan(progressBeforeHide);
    expect(engineStatus.mock.calls.length).toBeGreaterThan(engineBeforeHide);
  } finally {
    progressStore.stop();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it("A-8: clearSnapshot clears engine and discards in-flight refresh results", async () => {
  const { progressStore } = await import("./progressStore.svelte");
  progressStore.stop();
  progressStore.clearSnapshot();
  progress.mockReset();
  engineStatus.mockReset();

  progress.mockResolvedValueOnce({ pending: 0, running: 0, done: 1, failed: 0, runState: "idle" });
  engineStatus.mockResolvedValueOnce({
    state: "running",
    matching: false,
    message: null,
    ffmpeg_available: true,
    db_accessible: true,
  });
  await progressStore.refresh(true);
  expect(progressStore.engine?.state).toBe("running");

  progress.mockClear();
  engineStatus.mockClear();

  let resolveProgress!: (value: ProgressSnapshot) => void;
  let resolveEngine!: (value: {
    state: "running";
    matching: false;
    message: null;
    ffmpeg_available: true;
    db_accessible: true;
  }) => void;
  progress.mockReturnValueOnce(new Promise<ProgressSnapshot>((r) => { resolveProgress = r; }));
  engineStatus.mockReturnValueOnce(new Promise((r) => { resolveEngine = r; }));

  const pendingRefresh = progressStore.refresh(true);
  expect(progress).toHaveBeenCalledTimes(1);
  expect(engineStatus).toHaveBeenCalledTimes(1);

  progressStore.clearSnapshot();
  expect(progressStore.snapshot).toBeNull();
  expect(progressStore.engine).toBeNull();

  resolveProgress({ pending: 5, running: 1, done: 2, failed: 0, runState: "running" });
  resolveEngine({
    state: "running",
    matching: false,
    message: null,
    ffmpeg_available: true,
    db_accessible: true,
  });
  await pendingRefresh;

  expect(progressStore.snapshot).toBeNull();
  expect(progressStore.engine).toBeNull();
  expect(progressStore.lastSuccessAt).toBeNull();
});
