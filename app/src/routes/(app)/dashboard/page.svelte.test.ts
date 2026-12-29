// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { ProgressSnapshot } from "#lib/model/types.ts";

const mocks = vi.hoisted(() => ({
  progress: vi.fn(),
  countRedownloads: vi.fn(),
  listRedownloads: vi.fn(),
  folderStats: vi.fn(),
  clusterReclaimableBytes: vi.fn(),
  listMissingHolds: vi.fn(),
  resolveMissingHold: vi.fn(),
  failedTasks: vi.fn(),
  suggestRelocation: vi.fn(),
  relocateFolder: vi.fn(),
}));
vi.mock("#lib/app-data.ts", () => ({ dataSource: mocks }));
vi.mock("#lib/data/settings.ts", async () => {
  const actual = await vi.importActual<typeof import("#lib/data/settings.ts")>("#lib/data/settings.ts");
  return {
    ...actual,
    loadSettings: vi.fn(async () => ({ ...actual.defaultSettings(), scanFolders: [] })),
    addScanFolder: vi.fn(),
  };
});

import Dashboard from "./+page.svelte";
import { t } from "#lib/i18n/index.ts";
import { errorStore } from "#lib/stores/errorStore.svelte.ts";
import { progressStore } from "#lib/stores/progressStore.svelte.ts";
import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
import { addScanFolder, defaultSettings, loadSettings } from "#lib/data/settings.ts";
import * as rpc from "#lib/ipc/rpc.ts";

async function publish(revision: number): Promise<void> {
  mocks.progress.mockResolvedValueOnce({
    pending: 0, running: 0, done: 0, failed: 0,
    groupsRevision: revision, runState: "idle",
  } satisfies ProgressSnapshot);
  await progressStore.refresh();
}

beforeEach(() => {
  vi.clearAllMocks();
  settingsStore.reset();
  progressStore.clearSnapshot();
  mocks.countRedownloads.mockResolvedValue(0);
  mocks.listRedownloads.mockResolvedValue([]);
  mocks.folderStats.mockResolvedValue([]);
  mocks.clusterReclaimableBytes.mockResolvedValue(0);
  mocks.listMissingHolds.mockResolvedValue([]);
  mocks.failedTasks.mockResolvedValue([]);
  mocks.suggestRelocation.mockResolvedValue({ suggested: false });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("refreshes redownloads via countRedownloads when the shared progress revision changes and respects the minimum interval", async () => {
  let now = 1_000_000;
  vi.spyOn(Date, "now").mockImplementation(() => now);
  const interval = vi.spyOn(window, "setInterval");
  await publish(1);
  render(Dashboard);
  expect(interval).not.toHaveBeenCalled();
  await waitFor(() => expect(mocks.countRedownloads).toHaveBeenCalledTimes(1));
  expect(mocks.listRedownloads).not.toHaveBeenCalled();

  // Same revision does not refetch.
  now += 2_000;
  await publish(1);
  expect(mocks.countRedownloads).toHaveBeenCalledTimes(1);

  // Revision change within the minimum interval is throttled until the interval elapses.
  now += 3_000;
  mocks.countRedownloads.mockResolvedValueOnce(1);
  await publish(2);
  expect(mocks.countRedownloads).toHaveBeenCalledTimes(1);

  now += 5_000;
  await publish(2);
  await waitFor(() => expect(screen.getByTestId("redownload-notice")).toHaveTextContent("1개의"));
  expect(mocks.countRedownloads).toHaveBeenCalledTimes(2);
  expect(mocks.listRedownloads).not.toHaveBeenCalled();

  // Same revision does not refetch even after the minimum interval passes.
  now += 15_000;
  await publish(2);
  expect(mocks.countRedownloads).toHaveBeenCalledTimes(2);
});

it("U-02: does not retry countRedownloads on every poll when the same revision keeps failing", async () => {
  let now = 2_000_000;
  vi.spyOn(Date, "now").mockImplementation(() => now);
  const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
  try {
    mocks.countRedownloads.mockRejectedValue(new Error("redownload lookup unavailable"));
    await publish(1);
    render(Dashboard);
    await waitFor(() => expect(warn).toHaveBeenCalledTimes(1));
    expect(mocks.countRedownloads).toHaveBeenCalledTimes(1);

    // Repeated polls on the same revision (even past the throttle interval) must not retry.
    now += 15_000;
    await publish(1);
    now += 15_000;
    await publish(1);
    expect(mocks.countRedownloads).toHaveBeenCalledTimes(1);

    // Advancing to a new revision after the throttle interval tries once, and stops again on failure.
    now += 15_000;
    await publish(2);
    await waitFor(() => expect(warn).toHaveBeenCalledTimes(2));
    expect(mocks.countRedownloads).toHaveBeenCalledTimes(2);

    now += 15_000;
    await publish(2);
    expect(mocks.countRedownloads).toHaveBeenCalledTimes(2);
  } finally {
    warn.mockRestore();
  }
});

it("logs redownload lookup failures instead of silently discarding them", async () => {
  const error = new Error("redownload lookup unavailable");
  const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
  try {
    mocks.countRedownloads.mockRejectedValueOnce(error);
    render(Dashboard);
    await publish(1);
    await waitFor(() => expect(warn).toHaveBeenCalledWith("redownload count refresh failed: Error"));
  } finally {
    warn.mockRestore();
  }
});

it("displays missing hold notice driven by progress.missingHolds and opens dialog on click", async () => {
  mocks.progress.mockResolvedValueOnce({
    pending: 0,
    running: 0,
    done: 0,
    failed: 0,
    runState: "idle",
    missingHolds: 3,
  } satisfies ProgressSnapshot);
  mocks.listMissingHolds.mockResolvedValueOnce([
    {
      dirKey: "c:/gone",
      dirPath: "C:/gone",
      fileCount: 2,
      revision: 1,
      firstSeenAt: 100,
      lastSeenAt: 200,
      lastOnlineAt: null,
    },
  ]);

  await progressStore.refresh();
  render(Dashboard);

  const notice = await waitFor(() => screen.getByTestId("missing-hold-notice"));
  expect(notice).toHaveTextContent("확인이 필요한 빈 폴더 3개");

  // Clicking the notice opens the dialog
  await fireEvent.click(notice);

  await waitFor(() => {
    expect(screen.getByTestId("missing-holds-dialog")).toBeInTheDocument();
  });
  expect(mocks.listMissingHolds).toHaveBeenCalledTimes(1);
  expect(screen.getByText("C:/gone")).toBeInTheDocument();
});

it("does not display missing hold notice when missingHolds is 0 or undefined", async () => {
  await publish(1);
  render(Dashboard);

  expect(screen.queryByTestId("missing-hold-notice")).not.toBeInTheDocument();
});

it("marks the failed tile with tile--alert only when failed > 0", async () => {
  await publish(1);
  render(Dashboard);

  const failedTile = screen.getByTestId("dashboard-tile-failed");
  expect(failedTile).not.toHaveClass("tile--alert");

  mocks.progress.mockResolvedValueOnce({
    pending: 0,
    running: 0,
    done: 2,
    failed: 3,
    groupsRevision: 2,
    runState: "idle",
  } satisfies ProgressSnapshot);
  await progressStore.refresh();

  await waitFor(() => {
    expect(screen.getByTestId("dashboard-tile-failed")).toHaveClass("tile--alert");
  });
});

it("renders a native <progress> element reflecting completion state", async () => {
  mocks.progress.mockResolvedValueOnce({
    pending: 1,
    running: 1,
    done: 2,
    failed: 0,
    groupsRevision: 1,
    runState: "running",
  } satisfies ProgressSnapshot);
  await progressStore.refresh();
  render(Dashboard);

  const bar = screen.getByRole("progressbar") as HTMLProgressElement;
  expect(bar.tagName).toBe("PROGRESS");
  expect(bar.max).toBe(100);
  expect(bar.value).toBe(50);
  expect(bar).not.toHaveClass("dash__bar--done");

  mocks.progress.mockResolvedValueOnce({
    pending: 0,
    running: 0,
    done: 4,
    failed: 0,
    groupsRevision: 2,
    runState: "idle",
  } satisfies ProgressSnapshot);
  await progressStore.refresh();

  await waitFor(() => {
    expect(bar.value).toBe(100);
    expect(bar).toHaveClass("dash__bar--done");
  });
});

it("keeps partial-skipped breakdown valid inside <dl> without bare non-dt/dd divs", async () => {
  mocks.progress.mockResolvedValueOnce({
    pending: 0,
    running: 0,
    done: 2,
    failed: 0,
    groupsRevision: 1,
    runState: "idle",
    partialSkipped: { "duration-cap": 2, "no-scenes": 1 },
  } satisfies ProgressSnapshot);
  await progressStore.refresh();
  const { container } = render(Dashboard);

  const toggleBtn = screen.getByTestId("partial-skipped-toggle");
  expect(toggleBtn.getAttribute("aria-label")).toContain(toggleBtn.textContent?.trim() ?? "");
  await fireEvent.click(toggleBtn);
  expect(toggleBtn.getAttribute("aria-label")).toContain(toggleBtn.textContent?.trim() ?? "");
  const breakdown = await screen.findByTestId("partial-skipped-breakdown");
  expect(breakdown).toBeInTheDocument();

  // Every direct <div> child of a <dl> must only wrap <dt>/<dd> elements (WCAG / axe definition-list).
  for (const dl of container.querySelectorAll("dl")) {
    for (const child of Array.from(dl.children)) {
      if (child.tagName === "DIV") {
        expect(child.querySelector("dt, dd")).not.toBeNull();
        for (const grandChild of Array.from(child.children)) {
          expect(["DT", "DD"]).toContain(grandChild.tagName);
        }
      } else {
        expect(["DT", "DD"]).toContain(child.tagName);
      }
    }
  }
});

it("exposes a level-1 page heading for screen readers", async () => {
  await publish(1);
  render(Dashboard);
  expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("대시보드");
});

it("does not flash the empty-folders panel before settings finish loading", async () => {
  let resolveSettings!: (v: { scanFolders: string[] }) => void;
  vi.mocked(loadSettings).mockImplementationOnce(
    () => new Promise((resolve) => { resolveSettings = resolve as typeof resolveSettings; }) as ReturnType<typeof loadSettings>,
  );
  await publish(1);
  render(Dashboard);

  expect(screen.queryByTestId("dashboard-folders-empty")).not.toBeInTheDocument();

  resolveSettings({ scanFolders: [] });
  await waitFor(() => {
    expect(screen.getByTestId("dashboard-folders-empty")).toBeInTheDocument();
  });
});

it("disables all folder rescan buttons while any folder rescan is in flight", async () => {
  mocks.folderStats.mockResolvedValueOnce([
    { rootPath: "/media/a", filesSeen: 10, bytesSeen: 1000, lastScanAt: 1700000000 },
    { rootPath: "/media/b", filesSeen: 20, bytesSeen: 2000, lastScanAt: 1700000000 },
  ]);
  let resolveRescan!: (value: string) => void;
  vi.spyOn(rpc, "rescanDirectory").mockImplementationOnce(
    () => new Promise<string>((resolve) => { resolveRescan = resolve; }),
  );
  await publish(1);
  render(Dashboard);

  const buttons = await screen.findAllByRole("button", { name: "재스캔" });
  expect(buttons).toHaveLength(2);

  await fireEvent.click(buttons[0]);
  const allRescanButtons = screen.getAllByRole("button", { name: "재스캔" });
  expect(allRescanButtons).toHaveLength(2);
  expect(allRescanButtons[0]).toBeDisabled();
  expect(allRescanButtons[0]).toHaveAttribute("aria-busy", "true");
  expect(allRescanButtons[1]).toBeDisabled();
  expect(allRescanButtons[1]).toHaveAttribute("aria-busy", "false");

  resolveRescan("ok");
  await waitFor(() => {
    const restored = screen.getAllByRole("button", { name: "재스캔" });
    expect(restored).toHaveLength(2);
    expect(restored[0]).toHaveAttribute("aria-busy", "false");
    expect(restored[0]).toBeEnabled();
  });
});

it("sets role=status on DataFreshness only when consecutiveErrors > 0", async () => {
  await publish(1);
  const { container } = render(Dashboard);
  const freshness = container.querySelector(".freshness");
  expect(freshness).not.toBeNull();
  expect(freshness).not.toHaveAttribute("role", "status");

  mocks.progress.mockRejectedValueOnce(new Error("poll failed"));
  await progressStore.refresh(false);
  await waitFor(() => {
    expect(freshness).toHaveAttribute("role", "status");
  });
  await publish(1);
});

it("shows why GPU inference fell back to the CPU during learned analysis", async () => {
  mocks.progress.mockResolvedValueOnce({
    pending: 0, running: 1, done: 3, failed: 0,
    groupsRevision: 1, runState: "running",
    precisePhase: "extracting", precisePending: 2, preciseDone: 1,
    gpuInferenceFallbackReason: "GPU inference failed during analysis: device removed",
  } satisfies ProgressSnapshot);
  await progressStore.refresh();
  render(Dashboard);

  const reason = await screen.findByTestId("dashboard-gpu-inference-fallback");
  expect(reason).toHaveAttribute("role", "status");
  expect(reason).toHaveTextContent("device removed");
});

it("U-M-02: clamps failedTasksLimit when failed count shrinks below the current page offset", async () => {
  const makeFailed = (n: number) =>
    Array.from({ length: n }, (_, i) => ({
      taskId: i + 1,
      path: `/synthetic/fail_${i + 1}.mp4`,
      reason: "decode_failed",
      attempts: 1,
    }));

  mocks.progress.mockResolvedValueOnce({
    pending: 0, running: 0, done: 10, failed: 150,
    groupsRevision: 1, runState: "idle",
  } satisfies ProgressSnapshot);
  mocks.failedTasks
    .mockResolvedValueOnce(makeFailed(100)) // page 1 (limit 100)
    .mockResolvedValueOnce(makeFailed(150)) // page 2 (limit 200)
    .mockResolvedValueOnce(makeFailed(3));  // after failures shrink to 3

  await progressStore.refresh();
  render(Dashboard);

  // Open failed tasks accordion (page 1)
  await fireEvent.click(screen.getByRole("button", { name: /실패 150건/ }));
  await screen.findByText(/fail_1\.mp4/);

  // Advance to page 2 (limit 200)
  const nextBtn = await screen.findByRole("button", { name: /다음/ });
  await fireEvent.click(nextBtn);
  await screen.findByText(/fail_101\.mp4/);

  // Failures drop from 150 to 3 while user is on page 2
  mocks.progress.mockResolvedValueOnce({
    pending: 0, running: 0, done: 157, failed: 3,
    groupsRevision: 2, runState: "idle",
  } satisfies ProgressSnapshot);
  await progressStore.refresh();

  // Must clamp back to page 1 and show the 3 remaining failures instead of empty state
  await screen.findByText(/fail_1\.mp4/);
  expect(screen.queryByText("실패한 파일이 없습니다.")).toBeNull();
});

it("U-M-02: syncs settingsStore when adding a folder from dashboard", async () => {
  vi.spyOn(rpc, "pickFolder").mockResolvedValueOnce("/synthetic/new-folder");
  vi.mocked(addScanFolder).mockResolvedValueOnce({
    ...defaultSettings(),
    scanFolders: ["/synthetic/new-folder"],
  });
  await publish(1);
  render(Dashboard);

  const addBtn = await screen.findByRole("button", { name: /폴더 추가/ });
  await fireEvent.click(addBtn);

  await waitFor(() => {
    expect(settingsStore.current.scanFolders).toEqual(["/synthetic/new-folder"]);
  });
});

it("U-L-02: displays dash instead of 1970 epoch age when folder lastScanAt <= 0", async () => {
  mocks.folderStats.mockResolvedValueOnce([
    { rootPath: "/media/never-scanned", filesSeen: 0, bytesSeen: 0, lastScanAt: 0 },
  ]);
  await publish(1);
  const { container } = render(Dashboard);

  await screen.findByText("/media/never-scanned");
  const seenCell = container.querySelector(".folders__seen");
  expect(seenCell?.textContent?.trim()).toBe("—");
});

it("U-L-05: shows processing label on Stop button (not Pause) when stop is in flight", async () => {
  mocks.progress.mockResolvedValueOnce({
    pending: 2, running: 1, done: 0, failed: 0,
    groupsRevision: 1, runState: "running",
  } satisfies ProgressSnapshot);
  await progressStore.refresh();

  let resolveStop!: (v: string) => void;
  vi.spyOn(rpc, "runCommand").mockImplementationOnce(
    () => new Promise<string>((resolve) => { resolveStop = resolve; }),
  );
  mocks.progress.mockResolvedValue({
    pending: 2, running: 0, done: 0, failed: 0,
    groupsRevision: 1, runState: "idle",
  } satisfies ProgressSnapshot);

  render(Dashboard);
  const pauseBtn = screen.getByRole("button", { name: "일시정지" });
  const stopBtn = screen.getByRole("button", { name: "전체 정지" });

  await fireEvent.click(stopBtn);

  // Stop button keeps its label and is marked busy; Pause is disabled but not busy (DESIGN.md "상태 화면").
  expect(stopBtn).toHaveTextContent("전체 정지");
  expect(stopBtn).toHaveAttribute("aria-busy", "true");
  expect(stopBtn).toBeDisabled();
  expect(pauseBtn).toHaveTextContent("일시정지");
  expect(pauseBtn).toHaveAttribute("aria-busy", "false");
  expect(pauseBtn).toBeDisabled();

  resolveStop("ok");
  await waitFor(() => expect(stopBtn).toHaveAttribute("aria-busy", "false"));
  expect(stopBtn).toHaveTextContent("전체 정지");
});

it("retries failed tasks in one forceRescanPaths call with unique paths, translating rejected codes and ignoring unmount", async () => {
  mocks.progress.mockResolvedValueOnce({
    pending: 0, running: 0, done: 1, failed: 3,
    groupsRevision: 1, runState: "idle",
  } satisfies ProgressSnapshot);
  mocks.failedTasks.mockResolvedValueOnce([
    { taskId: 1, path: "/synthetic/a.mp4", reason: "decode_failed", attempts: 1 },
    { taskId: 2, path: "/synthetic/a.mp4", reason: "decode_failed", attempts: 2 },
    { taskId: 3, path: "/synthetic/b.mp4", reason: "decode_failed", attempts: 1 },
    { taskId: 4, path: "/synthetic/c.mp4", reason: "decode_failed", attempts: 1 },
  ]);

  const rescanSpy = vi.spyOn(rpc, "forceRescanPaths").mockResolvedValueOnce([
    { accepted: true, detail: "queued", code: null, params: {} },
    { accepted: false, detail: "raw locked detail", code: "busy.database_locked", params: {} },
    { accepted: false, detail: "missing file on disk", code: "UNKNOWN_CUSTOM_CODE", params: {} },
  ]);

  await progressStore.refresh();
  const { unmount } = render(Dashboard);

  await fireEvent.click(screen.getByRole("button", { name: /실패 3건/ }));
  await screen.findAllByText(/a\.mp4/);
  await fireEvent.click(screen.getByRole("button", { name: "현재 페이지 전체 재시도" }));

  await waitFor(() => expect(rescanSpy).toHaveBeenCalledTimes(1));
  expect(rescanSpy).toHaveBeenCalledWith(["/synthetic/a.mp4", "/synthetic/b.mp4", "/synthetic/c.mp4"]);

  // Accepted count = 1; b.mp4 uses translated server_errors.busy.database_locked; c.mp4 falls back to detail.
  const expectedAccepted = t("dashboard.retry_accepted", { accepted: 1 });
  const msgEl = await screen.findByText((content) => content.includes(expectedAccepted));
  expect(msgEl.textContent).toContain(`/synthetic/b.mp4: ${t("server_errors.busy.database_locked")}`);
  expect(msgEl.textContent).toContain("/synthetic/c.mp4: missing file on disk");

  // Unmounting while forceRescanPaths is in flight skips post-retry refresh calls.
  unmount();
  mocks.progress.mockClear();
  mocks.failedTasks.mockClear();
  mocks.progress.mockResolvedValueOnce({
    pending: 0, running: 0, done: 1, failed: 2,
    groupsRevision: 1, runState: "idle",
  } satisfies ProgressSnapshot);
  mocks.failedTasks.mockResolvedValueOnce([
    { taskId: 1, path: "/synthetic/a.mp4", reason: "decode_failed", attempts: 1 },
    { taskId: 2, path: "/synthetic/b.mp4", reason: "decode_failed", attempts: 1 },
  ]);
  let resolveBatch!: (val: rpc.WireActionResult[]) => void;
  rescanSpy.mockImplementationOnce(
    () => new Promise<rpc.WireActionResult[]>((resolve) => { resolveBatch = resolve; }),
  );
  await progressStore.refresh();
  const second = render(Dashboard);
  await fireEvent.click(screen.getByRole("button", { name: /실패 2건/ }));
  await screen.findByText(/a\.mp4/);
  mocks.progress.mockClear();
  mocks.failedTasks.mockClear();
  await fireEvent.click(screen.getByRole("button", { name: "현재 페이지 전체 재시도" }));
  await waitFor(() => expect(resolveBatch).toBeDefined());
  second.unmount();
  resolveBatch([
    { accepted: true, detail: "ok", code: null, params: {} },
    { accepted: true, detail: "ok", code: null, params: {} },
  ]);
  await new Promise((r) => setTimeout(r, 10));
  expect(mocks.progress).not.toHaveBeenCalled();
  expect(mocks.failedTasks).not.toHaveBeenCalled();
});

it("reports a validation error when forceRescanPaths result count does not match requested paths", async () => {
  errorStore.dismissAll();
  mocks.progress.mockResolvedValueOnce({
    pending: 0, running: 0, done: 1, failed: 2,
    groupsRevision: 1, runState: "idle",
  } satisfies ProgressSnapshot);
  mocks.failedTasks.mockResolvedValueOnce([
    { taskId: 1, path: "/synthetic/a.mp4", reason: "decode_failed", attempts: 1 },
    { taskId: 2, path: "/synthetic/b.mp4", reason: "decode_failed", attempts: 1 },
  ]);
  vi.spyOn(rpc, "forceRescanPaths").mockResolvedValueOnce([
    { accepted: true, detail: "queued", code: null, params: {} },
  ]);

  await progressStore.refresh();
  render(Dashboard);

  await fireEvent.click(screen.getByRole("button", { name: /실패 2건/ }));
  await screen.findByText(/a\.mp4/);
  await fireEvent.click(screen.getByRole("button", { name: "현재 페이지 전체 재시도" }));

  await waitFor(() => expect(errorStore.errors.length).toBeGreaterThan(0));
  expect(errorStore.errors[0].message).toContain("length");
  expect(screen.queryByText(/재분석 요청이 접수되었습니다/)).toBeNull();
  errorStore.dismissAll();
});

it("turns the failed tile into an interactive button when failed > 0 that expands FailureAccordion and scrolls to it", async () => {
  await publish(1);
  render(Dashboard);

  // When failed === 0, tile is a non-interactive div.
  const tileZero = screen.getByTestId("dashboard-tile-failed");
  expect(tileZero.tagName).toBe("DIV");

  mocks.progress.mockResolvedValueOnce({
    pending: 0, running: 0, done: 2, failed: 2,
    groupsRevision: 2, runState: "idle",
  } satisfies ProgressSnapshot);
  mocks.failedTasks.mockResolvedValueOnce([
    { taskId: 10, path: "/synthetic/err.mp4", reason: "decode failed", attempts: 1 },
  ]);
  await progressStore.refresh();

  const tileBtn = await waitFor(() => {
    const el = screen.getByTestId("dashboard-tile-failed");
    expect(el.tagName).toBe("BUTTON");
    return el;
  });

  const scrollSpy = vi.fn();
  const failuresWrap = document.getElementById("dashboard-failures")!;
  failuresWrap.scrollIntoView = scrollSpy;

  await fireEvent.click(tileBtn);
  await screen.findByText(/err\.mp4/);
  expect(scrollSpy).toHaveBeenCalledTimes(1);
  expect(tileBtn).toHaveAttribute("aria-expanded", "true");
});

it("refreshes folderStats only on groupsRevision or lastPassFinishedAt changes and ignores done/failed/pending counter churn", async () => {
  let now = 3_000_000;
  vi.spyOn(Date, "now").mockImplementation(() => now);
  const base: ProgressSnapshot = {
    pending: 0,
    running: 0,
    done: 2,
    failed: 0,
    groupsRevision: 1,
    runState: "idle",
    folderScanning: false,
    scanDiscovered: 2,
    lastPassFinishedAt: 1_700_000_000,
  };
  const push = async (overrides: Partial<ProgressSnapshot> = {}) => {
    mocks.progress.mockResolvedValueOnce({ ...base, ...overrides });
    await progressStore.refresh();
  };

  await push();
  render(Dashboard);
  await waitFor(() => expect(mocks.folderStats).toHaveBeenCalledTimes(1));

  // Counter and scan-discovery churn must NOT trigger folderStats even after the 10s throttle window.
  now += 15_000;
  await push({ done: 3, failed: 1, pending: 4, folderScanning: true, scanDiscovered: 10 });
  now += 15_000;
  await push({ done: 9, failed: 2, pending: 0, folderScanning: false, scanDiscovered: 15 });
  expect(mocks.folderStats).toHaveBeenCalledTimes(1);

  // Changing groupsRevision within the 10s throttle window waits until the interval elapses.
  now += 15_000;
  await push({ groupsRevision: 2 });
  await waitFor(() => expect(mocks.folderStats).toHaveBeenCalledTimes(2));

  now += 3_000;
  await push({ groupsRevision: 3 });
  expect(mocks.folderStats).toHaveBeenCalledTimes(2);
  now += 8_000;
  await push({ groupsRevision: 3 });
  await waitFor(() => expect(mocks.folderStats).toHaveBeenCalledTimes(3));

  // Changing lastPassFinishedAt refetches after the 10s interval even when groupsRevision stays the same.
  now += 15_000;
  await push({ groupsRevision: 3, lastPassFinishedAt: 1_700_000_060 });
  await waitFor(() => expect(mocks.folderStats).toHaveBeenCalledTimes(4));

  // Subsequent polls with the same groupsRevision and lastPassFinishedAt do not refetch.
  now += 15_000;
  await push({ groupsRevision: 3, lastPassFinishedAt: 1_700_000_060, done: 50, pending: 5 });
  expect(mocks.folderStats).toHaveBeenCalledTimes(4);
});

it("reopens RelocateSuggestionDialog when RelocateFolderDialog closes without applying from dashboard, allowing plain add or cancel, and stays closed after apply", async () => {
  const oldPath = "/synthetic/offline/videos";
  const newPath = "/synthetic/moved/videos";
  mocks.folderStats.mockResolvedValue([
    { rootPath: oldPath, filesSeen: 10, bytesSeen: 1000, lastScanAt: 1700000000 },
  ]);
  vi.spyOn(rpc, "pickFolder")
    .mockResolvedValueOnce(newPath)
    .mockResolvedValueOnce(newPath)
    .mockResolvedValueOnce("/synthetic/relocated/videos");
  mocks.suggestRelocation
    .mockResolvedValueOnce({ suggested: true, oldPath, matched: 8, sampled: 10 })
    .mockResolvedValueOnce({ suggested: true, oldPath, matched: 8, sampled: 10 })
    .mockResolvedValueOnce({ suggested: true, oldPath, matched: 9, sampled: 10 });
  vi.mocked(addScanFolder).mockResolvedValueOnce({
    ...defaultSettings(),
    scanFolders: [oldPath, newPath],
  });
  mocks.relocateFolder
    .mockResolvedValueOnce({ accepted: true, applied: false, files: 14, staging: 0 })
    .mockResolvedValueOnce({ accepted: true, applied: true, files: 14, staging: 0 });
  vi.mocked(loadSettings).mockResolvedValue({
    ...defaultSettings(),
    scanFolders: ["/synthetic/relocated/videos"],
  });

  await publish(1);
  render(Dashboard);

  const addBtn = await screen.findByRole("button", { name: /폴더 추가/ });
  await fireEvent.click(addBtn);

  const suggestDialog = (await screen.findByTestId("relocate-suggestion-dialog")) as HTMLDialogElement;
  expect(suggestDialog).toHaveAttribute("open");
  expect(screen.getByTestId("relocate-suggest-question")).toHaveTextContent(oldPath);
  expect(screen.getByTestId("relocate-suggest-question")).toHaveTextContent(newPath);
  expect(screen.getByTestId("relocate-suggest-evidence")).toHaveTextContent("8");
  expect(screen.getByTestId("relocate-suggest-evidence")).toHaveTextContent("10");

  // 1. Choose Yes -> cancel RelocateFolderDialog via Cancel button -> suggestion reopens with same details -> Cancel closes without adding
  await fireEvent.click(screen.getByTestId("relocate-suggest-yes"));
  const relocateDialog = (await screen.findByTestId("relocate-folder-dialog")) as HTMLDialogElement;
  expect(relocateDialog).toHaveAttribute("open");
  expect(screen.getByTestId("relocate-old-path")).toHaveTextContent(oldPath);
  expect(screen.getByTestId("relocate-new-path-input")).toHaveValue(newPath);

  const relocateCancelBtn = Array.from(relocateDialog.querySelectorAll("button")).find(
    (b) => b.textContent?.trim() === t("common.cancel"),
  )!;
  await fireEvent.click(relocateCancelBtn);

  await waitFor(() => expect(suggestDialog).toHaveAttribute("open"));
  expect(screen.getByTestId("relocate-suggest-question")).toHaveTextContent(oldPath);
  expect(screen.getByTestId("relocate-suggest-question")).toHaveTextContent(newPath);
  expect(screen.getByTestId("relocate-suggest-evidence")).toHaveTextContent("8");
  expect(screen.getByTestId("relocate-suggest-evidence")).toHaveTextContent("10");

  const suggestCancelBtn = Array.from(suggestDialog.querySelectorAll("button")).find(
    (b) => b.textContent?.trim() === t("common.cancel"),
  )!;
  await fireEvent.click(suggestCancelBtn);
  await waitFor(() => expect(suggestDialog).not.toHaveAttribute("open"));
  expect(addScanFolder).not.toHaveBeenCalled();

  // 2. Choose Yes -> close RelocateFolderDialog via Escape/native close -> suggestion reopens -> pick No (plain add)
  await fireEvent.click(screen.getByRole("button", { name: /폴더 추가/ }));
  await waitFor(() => expect(suggestDialog).toHaveAttribute("open"));
  await fireEvent.click(screen.getByTestId("relocate-suggest-yes"));
  await waitFor(() => expect(relocateDialog).toHaveAttribute("open"));
  relocateDialog.close();
  await waitFor(() => expect(suggestDialog).toHaveAttribute("open"));

  mocks.progress.mockResolvedValue({
    pending: 0, running: 0, done: 0, failed: 0,
    groupsRevision: 2, runState: "idle",
  } satisfies ProgressSnapshot);
  await fireEvent.click(screen.getByTestId("relocate-suggest-no"));

  await waitFor(() => expect(addScanFolder).toHaveBeenCalledWith(newPath));
  await waitFor(() => expect(settingsStore.current.scanFolders).toEqual([oldPath, newPath]));
  expect(suggestDialog).not.toHaveAttribute("open");

  // 3. Applying relocation must NOT reopen RelocateSuggestionDialog
  await fireEvent.click(screen.getByRole("button", { name: /폴더 추가/ }));
  await waitFor(() => expect(suggestDialog).toHaveAttribute("open"));
  await fireEvent.click(screen.getByTestId("relocate-suggest-yes"));
  await waitFor(() => expect(relocateDialog).toHaveAttribute("open"));
  await fireEvent.click(screen.getByTestId("relocate-check-btn"));
  await screen.findByTestId("relocate-preview");
  await fireEvent.click(screen.getByTestId("relocate-apply-btn"));

  await waitFor(() => {
    expect(settingsStore.current.scanFolders).toEqual(["/synthetic/relocated/videos"]);
  });
  expect(relocateDialog).not.toHaveAttribute("open");
  expect(suggestDialog).not.toHaveAttribute("open");
});
