import { onDestroy } from "svelte";
import { warnCode } from "#lib/errors/logCode.ts";

async function writeClipboardText(text: string): Promise<void> {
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
      if (!document.execCommand("copy")) {
        throw new Error("execCommand copy returned false");
      }
    } finally {
      textarea.remove();
    }
    return;
  }
  throw new Error("Clipboard API unavailable");
}

/**
 * "복사했습니다" 같은 짧은 되돌리기(revert) 피드백이 필요한 복사 버튼 공용 로직.
 * ErrorToast/FailureAccordion이 각자 setTimeout 기반 revert를 따로 구현하던 걸 통합.
 */
export function createCopyFeedback(revertMs = 2000) {
  let copiedId = $state<number | null>(null);
  let timer: ReturnType<typeof setTimeout> | null = null;
  let disposed = false;

  try {
    onDestroy(() => {
      disposed = true;
      if (timer) {
        clearTimeout(timer);
        timer = null;
      }
    });
  } catch {
    // Allow standalone usage outside component initialization (e.g. unit tests).
  }

  function copy(id: number, text: string): void {
    writeClipboardText(text)
      .then(() => {
        if (disposed) return;
        copiedId = id;
        if (timer) clearTimeout(timer);
        timer = setTimeout(() => {
          timer = null;
          if (!disposed && copiedId === id) copiedId = null;
        }, revertMs);
      })
      .catch((err: unknown) => {
        warnCode("clipboard copy failed", err);
      });
  }

  return {
    get copiedId(): number | null {
      return copiedId;
    },
    copy,
  };
}
