// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/svelte";
import { lockStore } from "#lib/stores/lockStore.svelte.ts";
import AppShell from "./AppShell.svelte";
import { errorStore } from "#lib/stores/errorStore.svelte.ts";
import { progressStore } from "#lib/stores/progressStore.svelte.ts";
import { shutdownStore } from "#lib/stores/shutdownStore.svelte.ts";
import * as rpcModule from "#lib/ipc/rpc.ts";
import * as lazyShellModule from "#lib/components/lazy-shell.ts";

const { mockProgress } = vi.hoisted(() => ({
  mockProgress: vi.fn(),
}));
vi.mock("$app/state", () => ({
  page: {
    url: new URL("http://localhost/dashboard"),
  },
}));
vi.mock("#lib/app-data.ts", () => ({
  dataSource: {
    progress: mockProgress,
    engineStatus: vi.fn().mockResolvedValue(null),
  },
}));

describe("AppShell ping and progress integration (BND-03, Item 13)", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    progressStore.stop();
    progressStore.clearSnapshot();
    shutdownStore.close();
    mockProgress.mockResolvedValue({
      pending: 0,
      running: 0,
      done: 1,
      failed: 0,
      runState: "idle",
    });
  });

  afterEach(() => {
    cleanup();
    progressStore.stop();
    progressStore.clearSnapshot();
    shutdownStore.close();
  });

  it("calls pingDaemon on mount exactly once and avoids effect read/write cycle (Item 13)", async () => {
    const spy = vi.spyOn(rpcModule, "pingDaemon").mockResolvedValue({
      ok: true,
      protocolVersion: 43,
      compatible: true,
    });
    const { container } = render(AppShell);
    await waitFor(() => expect(container.querySelector(".status-dot.status--ok")).not.toBeNull());
    // Must call pingDaemon once on mount (not twice from an effect read/write loop)
    expect(spy).toHaveBeenCalledTimes(1);

    // When connection is lost:
    mockProgress.mockRejectedValueOnce(new Error("disconnected"));
    await progressStore.refresh(false);
    await waitFor(() => expect(container.querySelector(".status-dot.status--bad")).not.toBeNull());
    // Still only 1 pingDaemon call (no spurious pings while disconnected)
    expect(spy).toHaveBeenCalledTimes(1);

    // When connection recovers:
    mockProgress.mockResolvedValueOnce({
      pending: 0,
      running: 0,
      done: 1,
      failed: 0,
      runState: "idle",
    });
    await progressStore.refresh(false);
    // pingDaemon should now be called to refresh protocol info after recovery
    await waitFor(() => expect(spy).toHaveBeenCalledTimes(2));
  });

  it("retries ping when initial mount ping failed but progress polling succeeded (Item 13)", async () => {
    progressStore.clearSnapshot();

    let resolveProgress!: (v: unknown) => void;
    mockProgress.mockReturnValueOnce(new Promise((r) => { resolveProgress = r; }));

    const spy = vi
      .spyOn(rpcModule, "pingDaemon")
      .mockResolvedValueOnce({ ok: false, error: "initial connect failed" })
      .mockResolvedValueOnce({ ok: true, protocolVersion: 43, compatible: true });

    const { container } = render(AppShell);
    // Initial mount ping failed, and progress poll is still in flight (lastSuccessAt is null)
    await waitFor(() => expect(container.querySelector(".status-dot.status--bad")).not.toBeNull());
    expect(spy).toHaveBeenCalledTimes(1);

    // Progress polling succeeds (consecutiveErrors stays 0, lastSuccessAt is set)
    resolveProgress({ pending: 0, running: 0, done: 1, failed: 0, runState: "idle" });

    // daemonPing was false and lastSuccessAt is present: retries ping
    await waitFor(() => expect(container.querySelector(".status-dot.status--ok")).not.toBeNull());
    expect(spy).toHaveBeenCalledTimes(2);
  });

  it("AG-2: does not spin in a tight pingDaemon loop when ping keeps failing while progress succeeds", async () => {
    const spy = vi
      .spyOn(rpcModule, "pingDaemon")
      .mockResolvedValue({ ok: false, error: "ping failed" });

    render(AppShell);
    await waitFor(() => expect(progressStore.lastSuccessAt).not.toBeNull());
    // Flush several microtask/macrotask cycles to ensure no continuous retry loop
    await new Promise((resolve) => setTimeout(resolve, 30));

    expect(spy.mock.calls.length).toBeLessThanOrEqual(2);
  });

  it("renders skip link, labeled primary nav, aria-current on active link, and focusable main", () => {
    vi.spyOn(rpcModule, "pingDaemon").mockResolvedValue({
      ok: true,
      protocolVersion: 43,
      compatible: true,
    });
    const { container } = render(AppShell);

    const skip = container.querySelector<HTMLAnchorElement>("a.skip-link");
    expect(skip).not.toBeNull();
    expect(skip?.getAttribute("href")).toBe("#main-content");

    const main = container.querySelector<HTMLElement>("main#main-content");
    expect(main).not.toBeNull();
    expect(main?.getAttribute("tabindex")).toBe("-1");

    const nav = container.querySelector<HTMLElement>("nav.sidebar__nav");
    expect(nav?.getAttribute("aria-label")).toBeTruthy();

    const navLinks = container.querySelectorAll<HTMLAnchorElement>("nav.sidebar__nav a.sidebar__link");
    expect(navLinks.length).toBe(3);
    for (const link of navLinks) {
      expect(link.getAttribute("href")).toBeTruthy();
      expect(link.getAttribute("aria-label")).toBeTruthy();
      expect(link.querySelector(".sidebar__label-compact")?.textContent?.trim()).toBeTruthy();
    }

    const activeLinks = container.querySelectorAll('a.sidebar__link[aria-current="page"]');
    expect(activeLinks.length).toBe(1);
    expect(activeLinks[0]?.getAttribute("href")).toBe("/dashboard");
  });

  it("opens shutdown confirmation via native <dialog> showModal with autofocus on cancel", async () => {
    vi.spyOn(rpcModule, "pingDaemon").mockResolvedValue({
      ok: true,
      protocolVersion: 43,
      compatible: true,
    });
    const showModalSpy = vi.spyOn(HTMLDialogElement.prototype, "showModal");
    const { container } = render(AppShell);

    const dialog = container.querySelector<HTMLDialogElement>("dialog.shutdown-modal");
    expect(dialog).not.toBeNull();
    expect(dialog?.open).toBe(false);

    shutdownStore.request();
    await waitFor(() => expect(showModalSpy).toHaveBeenCalledTimes(1));
    expect(dialog?.hasAttribute("open")).toBe(true);

    const cancelBtn = dialog?.querySelector<HTMLButtonElement>("button.btn--outline");
    expect(cancelBtn?.hasAttribute("autofocus")).toBe(true);
  });

  it("shows shutdown failure inline inside the modal dialog instead of hiding it behind top layer", async () => {
    vi.spyOn(rpcModule, "pingDaemon").mockResolvedValue({
      ok: true,
      protocolVersion: 43,
      compatible: true,
    });
    vi.spyOn(rpcModule, "shutdownServer").mockRejectedValueOnce(new Error("server busy"));
    const { container } = render(AppShell);
    // Clear any boundary error recorded from rendering AppShell without children in isolation.
    errorStore.dismissAll();

    shutdownStore.request();
    const dialog = container.querySelector<HTMLDialogElement>("dialog.shutdown-modal")!;
    await waitFor(() => expect(dialog.hasAttribute("open")).toBe(true));

    const confirmBtn = dialog.querySelector<HTMLButtonElement>("button.btn--danger")!;
    await fireEvent.click(confirmBtn);

    await waitFor(() => {
      const errEl = dialog.querySelector('[data-testid="shutdown-error"]');
      expect(errEl).not.toBeNull();
      expect(errEl?.getAttribute("role")).toBe("alert");
      expect(errEl?.textContent).toContain("server busy");
    });
    expect(errorStore.errors).toHaveLength(0);
  });

  it("renders shutdown done restart guide code elements safely without @html", () => {
    vi.spyOn(rpcModule, "pingDaemon").mockResolvedValue({
      ok: true,
      protocolVersion: 43,
      compatible: true,
    });
    const { container } = render(AppShell);
    const codes = Array.from(container.querySelectorAll(".shutdown-done-card__guide code")).map(
      (el) => el.textContent,
    );
    expect(codes).toEqual(["dupesift-server.exe", "start-web.bat"]);
  });

  it("U-M-08: sidebar status tooltip avoids duplicate (vN) and is keyboard and tap accessible", async () => {
    vi.spyOn(rpcModule, "pingDaemon").mockResolvedValue({
      ok: true,
      protocolVersion: 63,
      compatible: true,
    });
    const { container } = render(AppShell);
    const status = container.querySelector<HTMLButtonElement>("button.sidebar__status");
    expect(status).not.toBeNull();
    expect(status?.getAttribute("aria-expanded")).toBe("false");
    await waitFor(() => {
      const tip = status?.getAttribute("data-tooltip") ?? "";
      expect(tip).toContain("(v63)");
      expect(tip.match(/\(v63\)/g)).toHaveLength(1);
    });
    await fireEvent.click(status!);
    expect(status?.getAttribute("aria-expanded")).toBe("true");
    const tipEl = container.querySelector<HTMLElement>("#sidebar-status-tip");
    expect(tipEl?.classList.contains("sidebar__status-tip--open")).toBe(true);
    expect(tipEl?.textContent).toContain("(v63)");
    await fireEvent.keyDown(window, { key: "Escape" });
    expect(status?.getAttribute("aria-expanded")).toBe("false");
  });

  it("renders ProtocolGate eagerly on a mismatching ping without any dynamic import", async () => {
    let resolvePing!: (result: { ok: true; protocolVersion: number; compatible: false }) => void;
    vi.spyOn(rpcModule, "pingDaemon").mockReturnValueOnce(
      new Promise((resolve) => {
        resolvePing = resolve;
      }),
    );
    const lazyFolderSpy = vi.spyOn(lazyShellModule, "loadFolderPickerModal");
    expect("loadProtocolGate" in lazyShellModule).toBe(false);
    expect("loadScreenLock" in lazyShellModule).toBe(false);

    const { container } = render(AppShell);
    errorStore.dismissAll();
    expect(container.querySelector("dialog.gate")).toBeNull();

    resolvePing({ ok: true, protocolVersion: 999, compatible: false });
    // Flush only the ping promise resolution and Svelte reactivity — no dynamic import chunk fetch.
    await Promise.resolve();
    await waitFor(() => {
      const gate = container.querySelector<HTMLDialogElement>("dialog.gate[role='alertdialog']");
      expect(gate).not.toBeNull();
      expect(gate?.textContent).toContain("v999");
    });
    expect(lazyFolderSpy).not.toHaveBeenCalled();
    expect(errorStore.errors).toHaveLength(0);
  });

  it("C5-5: renders neutral pending dot before initial ping completes instead of warning red", async () => {
    let resolvePing!: (result: { ok: false; error: string }) => void;
    vi.spyOn(rpcModule, "pingDaemon").mockReturnValueOnce(
      new Promise((resolve) => {
        resolvePing = resolve;
      }),
    );

    const { container } = render(AppShell);
    // Before initial ping finishes, dot must use neutral status--pending, not status--bad
    expect(container.querySelector(".status-dot.status--pending")).not.toBeNull();
    expect(container.querySelector(".status-dot.status--bad")).toBeNull();

    // Once initial ping actually fails, dot transitions to status--bad
    resolvePing({ ok: false, error: "offline" });
    await waitFor(() => {
      expect(container.querySelector(".status-dot.status--bad")).not.toBeNull();
      expect(container.querySelector(".status-dot.status--pending")).toBeNull();
    });
  });

  it("C5-12 (A-19): restores focus to the trigger button after closing the shutdown confirmation dialog", async () => {
    vi.spyOn(rpcModule, "pingDaemon").mockResolvedValue({
      ok: true,
      protocolVersion: 66,
      compatible: true,
    });

    const trigger = document.createElement("button");
    trigger.textContent = "Shutdown";
    document.body.appendChild(trigger);
    trigger.focus();
    expect(document.activeElement).toBe(trigger);

    try {
      const { container } = render(AppShell);
      shutdownStore.request();
      const dialog = container.querySelector<HTMLDialogElement>("dialog.shutdown-modal")!;
      await waitFor(() => expect(dialog.hasAttribute("open")).toBe(true));

      const cancelBtn = dialog.querySelector<HTMLButtonElement>("button.btn--outline")!;
      cancelBtn.focus();
      expect(document.activeElement).toBe(cancelBtn);

      await fireEvent.click(cancelBtn);
      await waitFor(() => expect(dialog.hasAttribute("open")).toBe(false));
      expect(document.activeElement).toBe(trigger);
    } finally {
      trigger.remove();
    }
  });
});

describe("AppShell idle lock activity", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    mockProgress.mockResolvedValue({ pending: 0, running: 0, done: 1, failed: 0, runState: "idle" });
    vi.spyOn(rpcModule, "pingDaemon").mockResolvedValue({
      ok: true,
      protocolVersion: 63,
      compatible: true,
    });
  });

  afterEach(() => {
    vi.useRealTimers();
    cleanup();
  });

  for (const [name, fire] of [
    ["touchstart", () => fireEvent.touchStart(window)],
    ["scroll", () => fireEvent.scroll(document)],
  ] as const) {
    it(`${name} postpones the idle lock`, async () => {
      vi.useFakeTimers();
      vi.spyOn(lockStore, "enabled", "get").mockReturnValue(true);
      vi.spyOn(lockStore, "idleMinutes", "get").mockReturnValue(1);
      const lockSpy = vi.spyOn(lockStore, "lock").mockImplementation(() => {});
      render(AppShell);
      lockSpy.mockClear(); // the mount-time lock of an enabled lock

      await vi.advanceTimersByTimeAsync(50_000);
      await fire();
      await vi.advanceTimersByTimeAsync(50_000);
      expect(lockSpy, "activity at 50 s must push the lock past 60 s").not.toHaveBeenCalled();

      await vi.advanceTimersByTimeAsync(11_000);
      expect(lockSpy).toHaveBeenCalledTimes(1);
    });
  }
});
