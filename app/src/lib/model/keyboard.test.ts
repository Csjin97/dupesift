import { describe, expect, it } from "vitest";
import { isImeComposing, isPlainEnter } from "./keyboard.ts";

function fakeKeyEvent(init: { key: string; isComposing?: boolean; keyCode?: number }): KeyboardEvent {
  return {
    key: init.key,
    isComposing: init.isComposing ?? false,
    keyCode: init.keyCode ?? 0,
  } as KeyboardEvent;
}

describe("keyboard IME guards", () => {
  it("accepts plain Enter outside IME composition", () => {
    const e = fakeKeyEvent({ key: "Enter", isComposing: false, keyCode: 13 });
    expect(isImeComposing(e)).toBe(false);
    expect(isPlainEnter(e)).toBe(true);
  });

  it("ignores Enter while isComposing is true", () => {
    const e = fakeKeyEvent({ key: "Enter", isComposing: true, keyCode: 13 });
    expect(isImeComposing(e)).toBe(true);
    expect(isPlainEnter(e)).toBe(false);
  });

  it("ignores Safari out-of-order confirming Enter with keyCode 229", () => {
    const e = fakeKeyEvent({ key: "Enter", isComposing: false, keyCode: 229 });
    expect(isImeComposing(e)).toBe(true);
    expect(isPlainEnter(e)).toBe(false);
  });

  it("returns false for non-Enter keys", () => {
    expect(isPlainEnter(fakeKeyEvent({ key: "Escape" }))).toBe(false);
  });
});
