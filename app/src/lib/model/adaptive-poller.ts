/** Shared lifecycle for the UI's adaptive daemon polling loops. */
export function startAdaptivePoller(options: {
  delayMs: () => number;
  poll: () => Promise<void>;
}): { restart: () => void; stop: () => void } {
  let timer: ReturnType<typeof setTimeout> | null = null;
  let stopped = false;
  let inFlight: Promise<void> | null = null;

  function schedule(): void {
    if (stopped) return;
    if (timer) clearTimeout(timer);
    timer = setTimeout(async () => {
      timer = null;
      if (inFlight) {
        await inFlight;
      } else {
        inFlight = options.poll();
        try {
          await inFlight;
        } catch {
          // The screen owns reporting and retry state for its poll request.
        } finally {
          inFlight = null;
        }
      }
      schedule();
    }, Math.max(0, options.delayMs()));
  }

  function restart(): void {
    if (stopped) return;
    if (timer) clearTimeout(timer);
    schedule();
  }

  inFlight = options.poll();
  void inFlight.then(() => {
    inFlight = null;
    schedule();
  }, () => {
    inFlight = null;
    schedule();
  });

  return {
    restart,
    stop() {
      stopped = true;
      if (timer) clearTimeout(timer);
      timer = null;
    },
  };
}
