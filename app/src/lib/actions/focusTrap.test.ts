// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { focusTrap } from "./focusTrap";

describe("focusTrap action", () => {
  let container: HTMLDivElement;
  let openerBtn: HTMLButtonElement;

  beforeEach(() => {
    openerBtn = document.createElement("button");
    openerBtn.id = "opener";
    openerBtn.textContent = "Open";
    document.body.appendChild(openerBtn);
    openerBtn.focus();

    container = document.createElement("div");
    container.innerHTML = `
      <button id="btn1">First</button>
      <input id="input1" type="text" />
      <button id="btn2">Last</button>
    `;
    document.body.appendChild(container);
  });

  afterEach(() => {
    container?.remove();
    openerBtn?.remove();
  });

  it("focuses the first focusable element on mount", () => {
    const action = focusTrap(container);
    expect(document.activeElement?.id).toBe("btn1");
    action.destroy();
  });

  it("restores focus to opener on destroy", () => {
    const action = focusTrap(container);
    expect(document.activeElement?.id).toBe("btn1");
    action.destroy();
    expect(document.activeElement?.id).toBe("opener");
  });

  it("traps Tab from last element to first element", () => {
    const action = focusTrap(container);
    const btn2 = container.querySelector("#btn2") as HTMLButtonElement;
    btn2.focus();
    expect(document.activeElement?.id).toBe("btn2");

    const tabEvent = new KeyboardEvent("keydown", {
      key: "Tab",
      bubbles: true,
      cancelable: true,
    });
    container.dispatchEvent(tabEvent);

    expect(tabEvent.defaultPrevented).toBe(true);
    expect(document.activeElement?.id).toBe("btn1");
    action.destroy();
  });

  it("traps Shift+Tab from first element to last element", () => {
    const action = focusTrap(container);
    const btn1 = container.querySelector("#btn1") as HTMLButtonElement;
    btn1.focus();
    expect(document.activeElement?.id).toBe("btn1");

    const shiftTabEvent = new KeyboardEvent("keydown", {
      key: "Tab",
      shiftKey: true,
      bubbles: true,
      cancelable: true,
    });
    container.dispatchEvent(shiftTabEvent);

    expect(shiftTabEvent.defaultPrevented).toBe(true);
    expect(document.activeElement?.id).toBe("btn2");
    action.destroy();
  });

  it("calls onEscape callback when Escape is pressed", () => {
    const onEscape = vi.fn();
    const action = focusTrap(container, { onEscape });

    const escEvent = new KeyboardEvent("keydown", {
      key: "Escape",
      bubbles: true,
      cancelable: true,
    });
    container.dispatchEvent(escEvent);

    expect(onEscape).toHaveBeenCalledTimes(1);
    action.destroy();
  });

  it("U-L-01: skips elements inside display:none, visibility:hidden, or [inert] ancestors", () => {
    container.innerHTML = `
      <div style="display: none"><button id="hidden-parent-btn">Hidden</button></div>
      <div style="visibility: hidden"><button id="vis-hidden-btn">Invisible</button></div>
      <div inert><button id="inert-btn">Inert</button></div>
      <button id="visible-btn">Visible</button>
    `;
    const action = focusTrap(container);
    expect(document.activeElement?.id).toBe("visible-btn");
    action.destroy();
  });
});
