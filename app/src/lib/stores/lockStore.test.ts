import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { lockStore } from "./lockStore.svelte";

const LS_KEY = "dupesift.screenLock";

function createStorage(): Storage {
  const items = new Map<string, string>();
  return {
    get length() {
      return items.size;
    },
    clear: () => items.clear(),
    getItem: (key) => items.get(key) ?? null,
    key: (index) => [...items.keys()][index] ?? null,
    removeItem: (key) => void items.delete(key),
    setItem: (key, value) => void items.set(key, value),
  };
}

function bytesToBase64(bytes: Uint8Array): string {
  return btoa(String.fromCharCode(...bytes));
}

async function legacySha256B64(salt: Uint8Array, pw: string): Promise<string> {
  const pwBytes = new TextEncoder().encode(pw);
  const combined = new Uint8Array(salt.length + pwBytes.length);
  combined.set(salt);
  combined.set(pwBytes, salt.length);
  const digest = await crypto.subtle.digest("SHA-256", combined);
  return bytesToBase64(new Uint8Array(digest));
}

describe("lockStore", () => {
  beforeEach(() => {
    vi.stubGlobal("localStorage", createStorage());
    lockStore.disable();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("verify returns false instead of throwing on corrupt Base64 salt or hash", async () => {
    localStorage.setItem(
      LS_KEY,
      JSON.stringify({
        enabled: true,
        saltB64: "!!!corrupt-base64!!!",
        hashB64: "AAAA",
        hashVersion: "pbkdf2-sha256",
        idleMinutes: 5,
        lockOnBlur: false,
      }),
    );
    lockStore.loadConfig();
    await expect(lockStore.verify("secret")).resolves.toBe(false);

    localStorage.setItem(
      LS_KEY,
      JSON.stringify({
        enabled: true,
        saltB64: bytesToBase64(new Uint8Array(16)),
        hashB64: "%%%not-valid-base64%%%",
        hashVersion: "pbkdf2-sha256",
        idleMinutes: 5,
        lockOnBlur: false,
      }),
    );
    lockStore.loadConfig();
    await expect(lockStore.verify("secret")).resolves.toBe(false);
  });

  it("upgrades a matching legacy sha256 hash transparently to pbkdf2-sha256", async () => {
    const legacySalt = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
    const legacyHash = await legacySha256B64(legacySalt, "my-pass");
    localStorage.setItem(
      LS_KEY,
      JSON.stringify({
        enabled: true,
        saltB64: bytesToBase64(legacySalt),
        hashB64: legacyHash,
        hashVersion: "sha256",
        idleMinutes: 10,
        lockOnBlur: true,
      }),
    );
    lockStore.loadConfig();

    // Wrong password must fail and NOT upgrade the stored record.
    await expect(lockStore.verify("wrong-pass")).resolves.toBe(false);
    expect(JSON.parse(localStorage.getItem(LS_KEY)!).hashVersion).toBe("sha256");

    // Matching password succeeds and upgrades stored config to pbkdf2-sha256.
    await expect(lockStore.verify("my-pass")).resolves.toBe(true);
    const upgraded = JSON.parse(localStorage.getItem(LS_KEY)!);
    expect(upgraded.hashVersion).toBe("pbkdf2-sha256");
    expect(upgraded.hashB64).not.toBe(legacyHash);
    expect(upgraded.enabled).toBe(true);
    expect(upgraded.idleMinutes).toBe(10);
    expect(upgraded.lockOnBlur).toBe(true);

    // Reloading from localStorage verifies cleanly under pbkdf2-sha256.
    lockStore.loadConfig();
    await expect(lockStore.verify("my-pass")).resolves.toBe(true);
    await expect(lockStore.verify("wrong-pass")).resolves.toBe(false);
  });

  it("U-M-04: disables lock when persisted config has enabled=true but missing hash or salt", () => {
    localStorage.setItem(
      LS_KEY,
      JSON.stringify({
        enabled: true,
        saltB64: "",
        hashB64: "",
        hashVersion: "pbkdf2-sha256",
        idleMinutes: 5,
        lockOnBlur: true,
      }),
    );
    lockStore.loadConfig();
    expect(lockStore.enabled).toBe(false);
    lockStore.lock();
    expect(lockStore.isLocked).toBe(false);
  });

  it("U-M-06: loadConfig and persistConfig tolerate SecurityError from localStorage", () => {
    const throwingStorage = {
      length: 0,
      clear: () => {},
      key: () => null,
      getItem: () => { throw new DOMException("blocked", "SecurityError"); },
      setItem: () => { throw new DOMException("blocked", "SecurityError"); },
      removeItem: () => { throw new DOMException("blocked", "SecurityError"); },
    };
    vi.stubGlobal("localStorage", throwingStorage);

    expect(() => lockStore.loadConfig()).not.toThrow();
    expect(() => lockStore.setIdleMinutes(5)).not.toThrow();
  });
});
