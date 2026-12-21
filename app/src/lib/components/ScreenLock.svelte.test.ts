// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ScreenLock from "./ScreenLock.svelte";
import { lockStore } from "#lib/stores/lockStore.svelte.ts";

describe("ScreenLock Enter submit guard", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    localStorage.clear();
    lockStore.disable();
  });

  afterEach(() => {
    lockStore.disable();
    cleanup();
  });

  it("calls lockStore.verify once on Enter inside password input and ignores concurrent Enter while verifying", async () => {
    let resolveVerify!: (ok: boolean) => void;
    const verifySpy = vi.spyOn(lockStore, "verify").mockImplementation(
      () => new Promise<boolean>((resolve) => { resolveVerify = resolve; }),
    );
    vi.spyOn(lockStore, "isLocked", "get").mockReturnValue(true);
    const unlockSpy = vi.spyOn(lockStore, "unlock").mockImplementation(() => {});

    render(ScreenLock);
    const input = screen.getByLabelText("잠금 해제 비밀번호") as HTMLInputElement;
    await fireEvent.input(input, { target: { value: "secret" } });

    await fireEvent.keyDown(input, { key: "Enter" });
    await fireEvent.keyDown(input, { key: "Enter" });

    expect(verifySpy).toHaveBeenCalledTimes(1);

    resolveVerify(true);
    await waitFor(() => expect(unlockSpy).toHaveBeenCalledTimes(1));
  });

  it("renders the shared Icon lock glyph when locked", () => {
    vi.spyOn(lockStore, "isLocked", "get").mockReturnValue(true);
    const { container } = render(ScreenLock);
    expect(container.querySelector("svg.lock-icon")).not.toBeNull();
  });

  it("U-M-04: refocuses the password input after a wrong password attempt", async () => {
    vi.spyOn(lockStore, "isLocked", "get").mockReturnValue(true);
    vi.spyOn(lockStore, "verify").mockResolvedValueOnce(false);
    render(ScreenLock);

    const input = screen.getByLabelText("잠금 해제 비밀번호") as HTMLInputElement;
    const unlockBtn = screen.getByRole("button", { name: "잠금 해제" });
    expect(unlockBtn).toHaveClass("btn--emphasis");
    expect(unlockBtn).toHaveAttribute("aria-busy", "false");
    await fireEvent.click(screen.getByText("비밀번호를 잊었나요?"));
    expect(screen.getByText(/사이트 데이터를 삭제/)).toBeInTheDocument();
    await fireEvent.input(input, { target: { value: "wrong" } });
    unlockBtn.focus();
    expect(document.activeElement).toBe(unlockBtn);

    await fireEvent.click(unlockBtn);
    await waitFor(() => expect(screen.getByRole("alert")).toBeInTheDocument());
    expect(document.activeElement).toBe(input);
  });
});

describe("lockStore password hashing and toggle", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    localStorage.clear();
    lockStore.disable();
  });

  afterEach(() => {
    lockStore.disable();
  });

  it("stores PBKDF2-SHA256 hashes and toggles enabled without clearing the password", async () => {
    const ok = await lockStore.setPassword("s3cret!");
    expect(ok).toBe(true);
    expect(lockStore.enabled).toBe(true);
    expect(lockStore.hasPassword).toBe(true);

    const saved = JSON.parse(localStorage.getItem("dupesift.screenLock") ?? "{}");
    expect(saved.hashVersion).toBe("pbkdf2-sha256");

    expect(await lockStore.verify("s3cret!")).toBe(true);
    expect(await lockStore.verify("wrong")).toBe(false);

    lockStore.setEnabled(false);
    expect(lockStore.enabled).toBe(false);
    expect(lockStore.hasPassword).toBe(true);

    lockStore.setEnabled(true);
    expect(lockStore.enabled).toBe(true);
    expect(await lockStore.verify("s3cret!")).toBe(true);
  });

  it("remains compatible with legacy sha256 persisted entries", async () => {
    const salt = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
    const pwBytes = new TextEncoder().encode("legacy-pass");
    const combined = new Uint8Array(salt.length + pwBytes.length);
    combined.set(salt);
    combined.set(pwBytes, salt.length);
    const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", combined));

    localStorage.setItem(
      "dupesift.screenLock",
      JSON.stringify({
        enabled: true,
        saltB64: btoa(String.fromCharCode(...salt)),
        hashB64: btoa(String.fromCharCode(...digest)),
        idleMinutes: 0,
        lockOnBlur: false,
      }),
    );

    lockStore.loadConfig();
    expect(await lockStore.verify("legacy-pass")).toBe(true);
    expect(await lockStore.verify("wrong")).toBe(false);
  });
});
