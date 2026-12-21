import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { startAdaptivePoller } from "./adaptive-poller";

describe("startAdaptivePoller", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("starts immediately, restarts at the current delay, and stops cleanly", async () => {
    let delayMs = 100;
    const poll = vi.fn().mockResolvedValue(undefined);
    const loop = startAdaptivePoller({ delayMs: () => delayMs, poll });
    expect(poll).toHaveBeenCalledTimes(1);

    await vi.advanceTimersByTimeAsync(0);
    delayMs = 20;
    loop.restart();
    await vi.advanceTimersByTimeAsync(19);
    expect(poll).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(poll).toHaveBeenCalledTimes(2);

    loop.stop();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(poll).toHaveBeenCalledTimes(2);
  });
});
