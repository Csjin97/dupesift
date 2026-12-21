import "./server2.js";
import { t as onDestroy } from "./index-server.js";
import { C as warnCode } from "./progress.js";
// src/lib/model/copyFeedback.svelte.ts
async function writeClipboardText(text) {
	if (typeof navigator !== "undefined" && navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
		await navigator.clipboard.writeText(text);
		return;
	}
	if (typeof document !== "undefined" && document.body && typeof document.execCommand === "function") {
		const textarea = document.createElement("textarea");
		textarea.value = text;
		textarea.setAttribute("readonly", "");
		textarea.style.position = "fixed";
		textarea.style.top = "-9999px";
		textarea.style.left = "-9999px";
		document.body.appendChild(textarea);
		try {
			textarea.focus();
			textarea.select();
			textarea.setSelectionRange(0, text.length);
			if (!document.execCommand("copy")) throw new Error("execCommand copy returned false");
		} finally {
			textarea.remove();
		}
		return;
	}
	throw new Error("Clipboard API unavailable");
}
function createCopyFeedback(revertMs = 2e3) {
	let copiedId = null;
	let timer = null;
	let disposed = false;
	try {
		onDestroy(() => {
			disposed = true;
			if (timer) {
				clearTimeout(timer);
				timer = null;
			}
		});
	} catch {}
	function copy(id, text) {
		writeClipboardText(text).then(() => {
			if (disposed) return;
			copiedId = id;
			if (timer) clearTimeout(timer);
			timer = setTimeout(() => {
				timer = null;
				if (!disposed && copiedId === id) copiedId = null;
			}, revertMs);
		}).catch((err) => {
			warnCode("clipboard copy failed", err);
		});
	}
	return {
		get copiedId() {
			return copiedId;
		},
		copy
	};
}
export { createCopyFeedback as t };

//# sourceMappingURL=copyFeedback.svelte.js.map