export function isImeComposing(e: KeyboardEvent): boolean {
  return e.isComposing || e.keyCode === 229;
}

export function isPlainEnter(e: KeyboardEvent): boolean {
  return e.key === "Enter" && !isImeComposing(e);
}
