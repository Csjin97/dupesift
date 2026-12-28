// @vitest-environment jsdom
import { render, screen } from "@testing-library/svelte";
import { describe, expect, it } from "vitest";
import ProtocolGate from "./ProtocolGate.svelte";
import { EXPECTED_PROTOCOL_VERSION, interpretPong } from "../../daemon";

describe("ProtocolGate", () => {
  it("renders nothing for a compatible daemon", () => {
    const { container } = render(ProtocolGate, {
      props: { ping: interpretPong(EXPECTED_PROTOCOL_VERSION) },
    });
    expect(container.querySelector(".gate")).toBeNull();
  });

  it("renders nothing while the daemon is offline or not yet pinged", () => {
    const { container } = render(ProtocolGate, {
      props: { ping: { ok: false, error: "connection refused" } },
    });
    expect(container.querySelector(".gate")).toBeNull();
  });

  it("blocks the window with versions and guidance on a mismatch", () => {
    render(ProtocolGate, {
      props: { ping: interpretPong(EXPECTED_PROTOCOL_VERSION + 1) },
    });
    const dialog = screen.getByRole("alertdialog");
    expect(dialog.tagName).toBe("DIALOG");
    expect(dialog).toHaveAttribute("aria-modal", "true");
    const cancelEv = new Event("cancel", { cancelable: true });
    dialog.dispatchEvent(cancelEv);
    expect(cancelEv.defaultPrevented).toBe(true);
    expect(screen.getByText("프로토콜 버전 불일치")).toBeInTheDocument();
    expect(
      screen.getByText(`v${EXPECTED_PROTOCOL_VERSION + 1}`),
    ).toBeInTheDocument();
    expect(
      screen.getByText(`v${EXPECTED_PROTOCOL_VERSION}`),
    ).toBeInTheDocument();
    expect(
      screen.getByText(/같은 버전으로 업데이트/),
    ).toBeInTheDocument();
  });

  it("lifts the gate when a later ping reports matching versions", async () => {
    const { container, rerender } = render(ProtocolGate, {
      props: { ping: interpretPong(EXPECTED_PROTOCOL_VERSION + 1) },
    });
    expect(container.querySelector(".gate")).not.toBeNull();
    await rerender({ ping: interpretPong(EXPECTED_PROTOCOL_VERSION) });
    expect(container.querySelector(".gate")).toBeNull();
  });

  it("moves focus into the mismatch alertdialog and traps Tab inside it", async () => {
    render(ProtocolGate, {
      props: { ping: interpretPong(EXPECTED_PROTOCOL_VERSION + 1) },
    });
    const dialog = screen.getByRole("alertdialog");
    expect(document.activeElement).toBe(dialog);
    const ev = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    dialog.dispatchEvent(ev);
    expect(ev.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(dialog);
  });

  it("AG-7: renders foreign-product guidance instead of version mismatch when another app answers on the port", () => {
    render(ProtocolGate, {
      props: { ping: interpretPong(EXPECTED_PROTOCOL_VERSION, "other-service") },
    });
    const dialog = screen.getByRole("alertdialog");
    expect(dialog).toBeInTheDocument();
    expect(screen.getByText("다른 프로그램이 응답하고 있습니다")).toBeInTheDocument();
    expect(screen.getByText(/other-service/)).toBeInTheDocument();
    expect(screen.queryByText("프로토콜 버전 불일치")).toBeNull();
  });
});
