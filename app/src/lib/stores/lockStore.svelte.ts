
import { safeStorageGet, safeStorageSet } from "../data/safe-storage";

const LS_KEY = "dupesift.screenLock";
const PBKDF2_ITERATIONS = 100_000;

type HashVersion = "pbkdf2-sha256" | "sha256";

interface PersistedConfig {
  enabled: boolean;
  saltB64: string;
  hashB64: string;
  hashVersion?: HashVersion;
  idleMinutes: number;
  lockOnBlur: boolean;
}


function bytesToBase64(bytes: Uint8Array): string {
  return btoa(String.fromCharCode(...bytes));
}

function base64ToBytes(b64: string): Uint8Array | null {
  try {
    return Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
  } catch {
    return null;
  }
}

function hasCrypto(): boolean {
  return typeof crypto !== "undefined" && !!crypto?.subtle;
}


let isLocked = $state(false);

let enabled = $state(false);
let saltB64 = $state("");
let hashB64 = $state("");
let hashVersion = $state<HashVersion>("sha256");
let idleMinutes = $state(0);
let lockOnBlur = $state(false);

async function derivePbkdf2(salt: Uint8Array, pw: string): Promise<Uint8Array> {
  const pwBytes = new TextEncoder().encode(pw);
  const key = await crypto.subtle.importKey("raw", pwBytes, "PBKDF2", false, ["deriveBits"]);
  const saltCopy = new Uint8Array(salt);
  const bits = await crypto.subtle.deriveBits(
    { name: "PBKDF2", hash: "SHA-256", salt: saltCopy, iterations: PBKDF2_ITERATIONS },
    key,
    256,
  );
  return new Uint8Array(bits);
}

async function digestLegacySha256(salt: Uint8Array, pw: string): Promise<Uint8Array> {
  const pwBytes = new TextEncoder().encode(pw);
  const combined = new Uint8Array(salt.length + pwBytes.length);
  combined.set(salt);
  combined.set(pwBytes, salt.length);
  const hashBuf = await crypto.subtle.digest("SHA-256", combined);
  return new Uint8Array(hashBuf);
}

function persistConfig(): void {
  const cfg: PersistedConfig = {
    enabled,
    saltB64,
    hashB64,
    hashVersion,
    idleMinutes,
    lockOnBlur,
  };
  safeStorageSet(LS_KEY, JSON.stringify(cfg));
}


export const lockStore = {

  get isLocked(): boolean {
    return isLocked;
  },


  get enabled(): boolean {
    return enabled;
  },

  get idleMinutes(): number {
    return idleMinutes;
  },

  get lockOnBlur(): boolean {
    return lockOnBlur;
  },


  get hasPassword(): boolean {
    return hashB64.length > 0;
  },



  loadConfig(): void {
    const raw = safeStorageGet(LS_KEY);
    if (!raw) return;
    try {
      const cfg = JSON.parse(raw) as Partial<PersistedConfig>;
      const nextSalt = typeof cfg.saltB64 === "string" ? cfg.saltB64 : "";
      const nextHash = typeof cfg.hashB64 === "string" ? cfg.hashB64 : "";
      const hasValidCredentials =
        nextSalt.length > 0 &&
        nextHash.length > 0 &&
        base64ToBytes(nextSalt) !== null &&
        base64ToBytes(nextHash) !== null;
      saltB64 = nextSalt;
      hashB64 = nextHash;
      enabled = Boolean(cfg.enabled) && hasValidCredentials;
      hashVersion = cfg.hashVersion === "pbkdf2-sha256" ? "pbkdf2-sha256" : "sha256";
      idleMinutes = cfg.idleMinutes ?? 0;
      lockOnBlur = cfg.lockOnBlur ?? false;
    } catch {
    }
  },



  async setPassword(pw: string): Promise<boolean> {
    if (!hasCrypto()) return false;
    const salt = crypto.getRandomValues(new Uint8Array(16));
    const derived = await derivePbkdf2(salt, pw);
    saltB64 = bytesToBase64(salt);
    hashB64 = bytesToBase64(derived);
    hashVersion = "pbkdf2-sha256";
    enabled = true;
    persistConfig();
    return true;
  },


  async verify(pw: string): Promise<boolean> {
    if (!hasCrypto() || !saltB64 || !hashB64) return false;
    const salt = base64ToBytes(saltB64);
    const stored = base64ToBytes(hashB64);
    if (!salt || !stored) return false;
    const isLegacy = hashVersion !== "pbkdf2-sha256";
    const computed = isLegacy
      ? await digestLegacySha256(salt, pw)
      : await derivePbkdf2(salt, pw);
    if (computed.length !== stored.length) return false;
    let diff = 0;
    for (let i = 0; i < computed.length; i++) {
      diff |= computed[i] ^ stored[i];
    }
    if (diff !== 0) return false;
    if (isLegacy) {
      const nextSalt = crypto.getRandomValues(new Uint8Array(16));
      const nextDerived = await derivePbkdf2(nextSalt, pw);
      saltB64 = bytesToBase64(nextSalt);
      hashB64 = bytesToBase64(nextDerived);
      hashVersion = "pbkdf2-sha256";
      persistConfig();
    }
    return true;
  },


  setEnabled(next: boolean): void {
    if (next && hashB64.length === 0) return;
    enabled = next;
    if (!next) isLocked = false;
    persistConfig();
  },


  disable(): void {
    hashB64 = "";
    saltB64 = "";
    hashVersion = "sha256";
    enabled = false;
    isLocked = false;
    persistConfig();
  },



  lock(): void {
    if (enabled) isLocked = true;
  },


  unlock(): void {
    isLocked = false;
  },


  setIdleMinutes(n: number): void {
    idleMinutes = n;
    persistConfig();
  },

  setLockOnBlur(b: boolean): void {
    lockOnBlur = b;
    persistConfig();
  },
};
