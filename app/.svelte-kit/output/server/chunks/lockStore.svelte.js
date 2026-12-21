import "./server2.js";
import { d as safeStorageSet, l as safeStorageGet } from "./i18n.js";
// src/lib/stores/lockStore.svelte.ts
var LS_KEY = "dupesift.screenLock";
var PBKDF2_ITERATIONS = 1e5;
function bytesToBase64(bytes) {
	return btoa(String.fromCharCode(...bytes));
}
function base64ToBytes(b64) {
	try {
		return Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
	} catch {
		return null;
	}
}
function hasCrypto() {
	return typeof crypto !== "undefined" && !!crypto?.subtle;
}
var isLocked = false;
var enabled = false;
var saltB64 = "";
var hashB64 = "";
var hashVersion = "sha256";
var idleMinutes = 0;
var lockOnBlur = false;
async function derivePbkdf2(salt, pw) {
	const pwBytes = new TextEncoder().encode(pw);
	const key = await crypto.subtle.importKey("raw", pwBytes, "PBKDF2", false, ["deriveBits"]);
	const saltCopy = new Uint8Array(salt);
	const bits = await crypto.subtle.deriveBits({
		name: "PBKDF2",
		hash: "SHA-256",
		salt: saltCopy,
		iterations: PBKDF2_ITERATIONS
	}, key, 256);
	return new Uint8Array(bits);
}
async function digestLegacySha256(salt, pw) {
	const pwBytes = new TextEncoder().encode(pw);
	const combined = new Uint8Array(salt.length + pwBytes.length);
	combined.set(salt);
	combined.set(pwBytes, salt.length);
	const hashBuf = await crypto.subtle.digest("SHA-256", combined);
	return new Uint8Array(hashBuf);
}
function persistConfig() {
	safeStorageSet(LS_KEY, JSON.stringify({
		enabled,
		saltB64,
		hashB64,
		hashVersion,
		idleMinutes,
		lockOnBlur
	}));
}
var lockStore = {
	get isLocked() {
		return isLocked;
	},
	get enabled() {
		return enabled;
	},
	get idleMinutes() {
		return idleMinutes;
	},
	get lockOnBlur() {
		return lockOnBlur;
	},
	get hasPassword() {
		return hashB64.length > 0;
	},
	loadConfig() {
		const raw = safeStorageGet(LS_KEY);
		if (!raw) return;
		try {
			const cfg = JSON.parse(raw);
			const nextSalt = typeof cfg.saltB64 === "string" ? cfg.saltB64 : "";
			const nextHash = typeof cfg.hashB64 === "string" ? cfg.hashB64 : "";
			const hasValidCredentials = nextSalt.length > 0 && nextHash.length > 0 && base64ToBytes(nextSalt) !== null && base64ToBytes(nextHash) !== null;
			saltB64 = nextSalt;
			hashB64 = nextHash;
			enabled = Boolean(cfg.enabled) && hasValidCredentials;
			hashVersion = cfg.hashVersion === "pbkdf2-sha256" ? "pbkdf2-sha256" : "sha256";
			idleMinutes = cfg.idleMinutes ?? 0;
			lockOnBlur = cfg.lockOnBlur ?? false;
		} catch {}
	},
	async setPassword(pw) {
		if (!hasCrypto()) return false;
		const salt = crypto.getRandomValues(/* @__PURE__ */ new Uint8Array(16));
		const derived = await derivePbkdf2(salt, pw);
		saltB64 = bytesToBase64(salt);
		hashB64 = bytesToBase64(derived);
		hashVersion = "pbkdf2-sha256";
		enabled = true;
		persistConfig();
		return true;
	},
	async verify(pw) {
		if (!hasCrypto() || !saltB64 || !hashB64) return false;
		const salt = base64ToBytes(saltB64);
		const stored = base64ToBytes(hashB64);
		if (!salt || !stored) return false;
		const isLegacy = hashVersion !== "pbkdf2-sha256";
		const computed = isLegacy ? await digestLegacySha256(salt, pw) : await derivePbkdf2(salt, pw);
		if (computed.length !== stored.length) return false;
		let diff = 0;
		for (let i = 0; i < computed.length; i++) diff |= computed[i] ^ stored[i];
		if (diff !== 0) return false;
		if (isLegacy) {
			const nextSalt = crypto.getRandomValues(/* @__PURE__ */ new Uint8Array(16));
			const nextDerived = await derivePbkdf2(nextSalt, pw);
			saltB64 = bytesToBase64(nextSalt);
			hashB64 = bytesToBase64(nextDerived);
			hashVersion = "pbkdf2-sha256";
			persistConfig();
		}
		return true;
	},
	setEnabled(next) {
		if (next && hashB64.length === 0) return;
		enabled = next;
		if (!next) isLocked = false;
		persistConfig();
	},
	disable() {
		hashB64 = "";
		saltB64 = "";
		hashVersion = "sha256";
		enabled = false;
		isLocked = false;
		persistConfig();
	},
	lock() {
		if (enabled) isLocked = true;
	},
	unlock() {
		isLocked = false;
	},
	setIdleMinutes(n) {
		idleMinutes = n;
		persistConfig();
	},
	setLockOnBlur(b) {
		lockOnBlur = b;
		persistConfig();
	}
};
export { lockStore as t };

//# sourceMappingURL=lockStore.svelte.js.map