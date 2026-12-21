/**
 * Returns true while an IME composition session is active.
 * Pairing `e.isComposing` with `e.keyCode === 229` also catches Safari's
 * out-of-order confirming Enter keydown event.
 */
export function isImeComposing(e: KeyboardEvent): boolean {
  return e.isComposing || e.keyCode === 229;
}

/**
 * Returns true when the event is a plain Enter confirmation outside IME composition.
 */
export function isPlainEnter(e: KeyboardEvent): boolean {
  return e.key === "Enter" && !isImeComposing(e);
}
