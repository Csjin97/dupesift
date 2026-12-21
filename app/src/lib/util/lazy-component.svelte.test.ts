import { describe, expect, it, vi } from "vitest";
import { createLazyComponent } from "./lazy-component.svelte";

describe("createLazyComponent", () => {
  it("deduplicates concurrent loads and caches the resolved component", async () => {
    const FakeComponent = { name: "Fake" };
    let resolveLoad!: (value: typeof FakeComponent) => void;
    const loader = vi.fn(
      () => new Promise<typeof FakeComponent>((resolve) => { resolveLoad = resolve; }),
    );
    const lazy = createLazyComponent(loader);

    expect(lazy.component).toBeNull();

    const p1 = lazy.ensure();
    const p2 = lazy.ensure();
    expect(loader).toHaveBeenCalledTimes(1);

    resolveLoad(FakeComponent);
    const [r1, r2] = await Promise.all([p1, p2]);
    expect(r1).toBe(FakeComponent);
    expect(r2).toBe(FakeComponent);
    expect(lazy.component).toBe(FakeComponent);

    const r3 = await lazy.ensure();
    expect(r3).toBe(FakeComponent);
    expect(loader).toHaveBeenCalledTimes(1);
  });

  it("resets the in-flight promise after a failure so subsequent calls can retry", async () => {
    const FakeComponent = { name: "Recovered" };
    const loader = vi
      .fn<() => Promise<typeof FakeComponent>>()
      .mockRejectedValueOnce(new Error("chunk 404"))
      .mockResolvedValueOnce(FakeComponent);
    const lazy = createLazyComponent(loader);

    await expect(lazy.ensure()).rejects.toThrow("chunk 404");
    expect(lazy.component).toBeNull();

    const recovered = await lazy.ensure();
    expect(recovered).toBe(FakeComponent);
    expect(lazy.component).toBe(FakeComponent);
    expect(loader).toHaveBeenCalledTimes(2);
  });
});
