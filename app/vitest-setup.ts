import "@testing-library/jest-dom/vitest";
import { beforeEach } from "vitest";
import { localeStore } from "./src/lib/i18n";

beforeEach(() => {
  localeStore.set("ko");
});

class ObserverStub {
  // IntersectionObserver's read-only fields (TypeScript 6 DOM types require them on the constructor type).
  readonly root = null;
  readonly rootMargin = "0px";
  readonly scrollMargin = "0px";
  readonly thresholds: readonly number[] = [0];
  observe(): void {}
  unobserve(): void {}
  disconnect(): void {}
  takeRecords(): [] {
    return [];
  }
}

if (!("IntersectionObserver" in globalThis)) {
  globalThis.IntersectionObserver = ObserverStub;
}
if (!("ResizeObserver" in globalThis)) {
  globalThis.ResizeObserver = ObserverStub;
}

// jsdom does not implement HTMLDialogElement.showModal / close yet.
if (typeof HTMLDialogElement !== "undefined") {
  if (!HTMLDialogElement.prototype.showModal) {
    HTMLDialogElement.prototype.showModal = function showModal() {
      this.setAttribute("open", "");
    };
  }
  if (!HTMLDialogElement.prototype.close) {
    HTMLDialogElement.prototype.close = function close(returnValue?: string) {
      if (returnValue !== undefined) this.returnValue = returnValue;
      this.removeAttribute("open");
      this.dispatchEvent(new Event("close"));
    };
  }
}
