import { describe, it, expect, beforeEach, vi } from "vitest";
import { defaultSettings } from "#lib/data/settings.ts";
import * as settingsModule from "#lib/data/settings.ts";
import { settingsStore } from "./settingsStore.svelte";

describe("settingsStore", () => {
  beforeEach(() => {
    settingsStore.reset();
    vi.restoreAllMocks();
  });

  it("provides default settings initially", () => {
    expect(settingsStore.current).toEqual(defaultSettings());
    expect(settingsStore.loaded).toBe(false);
  });

  it("loads settings and updates current", async () => {
    const custom = {
      ...defaultSettings(),
      bestCopyMode: "space_saving" as const,
      hwaccelDecode: true,
      gpuInference: false,
    };
    vi.spyOn(settingsModule, "loadSettings").mockResolvedValue(custom);

    const loaded = await settingsStore.load();
    expect(loaded).toEqual(custom);
    expect(settingsStore.current.bestCopyMode).toBe("space_saving");
    expect(settingsStore.current.hwaccelDecode).toBe(true);
    expect(settingsStore.loaded).toBe(true);
  });

  it("deduplicates in-flight load requests", async () => {
    const custom = { ...defaultSettings(), bestCopyMode: "max_quality" as const };
    let resolveFn!: (val: typeof custom) => void;
    const delayedPromise = new Promise<typeof custom>((res) => {
      resolveFn = res;
    });
    const spy = vi.spyOn(settingsModule, "loadSettings").mockReturnValue(delayedPromise);

    const p1 = settingsStore.load();
    const p2 = settingsStore.load();
    expect(spy).toHaveBeenCalledTimes(1);

    resolveFn(custom);
    const [res1, res2] = await Promise.all([p1, p2]);
    expect(res1).toEqual(custom);
    expect(res2).toEqual(custom);
    expect(settingsStore.current.bestCopyMode).toBe("max_quality");
  });

  it("updates current directly via update()", () => {
    const custom = { ...defaultSettings(), bestCopyMode: "min_size" as const };
    settingsStore.update(custom);
    expect(settingsStore.current.bestCopyMode).toBe("min_size");
    expect(settingsStore.loaded).toBe(true);
  });

  it("reload starts a fresh fetch instead of returning a pre-reload in-flight load and discards stale responses", async () => {
    const stale = { ...defaultSettings(), bestCopyMode: "min_size" as const };
    const fresh = { ...defaultSettings(), bestCopyMode: "max_quality" as const };

    let resolveStale!: (val: typeof stale) => void;
    let resolveFresh!: (val: typeof fresh) => void;
    const stalePromise = new Promise<typeof stale>((res) => {
      resolveStale = res;
    });
    const freshPromise = new Promise<typeof fresh>((res) => {
      resolveFresh = res;
    });

    const spy = vi
      .spyOn(settingsModule, "loadSettings")
      .mockReturnValueOnce(stalePromise)
      .mockReturnValueOnce(freshPromise);

    const pLoad = settingsStore.load();
    const pReload = settingsStore.reload();
    expect(spy).toHaveBeenCalledTimes(2);

    // Fresh reload finishes first; late stale load must not overwrite it.
    resolveFresh(fresh);
    await expect(pReload).resolves.toEqual(fresh);
    expect(settingsStore.current.bestCopyMode).toBe("max_quality");

    resolveStale(stale);
    await pLoad;
    expect(settingsStore.current.bestCopyMode).toBe("max_quality");
  });
});
