// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import BoundaryHarness from "./boundary-test-harness.fixture.svelte";
import { errorStore } from "#lib/stores/errorStore.svelte.ts";
import { progressStore } from "#lib/stores/progressStore.svelte.ts";
import * as rpcModule from "#lib/ipc/rpc.ts";

vi.mock("$app/state", () => ({
  page: { url: new URL("http://localhost/dashboard") },
}));
vi.mock("#lib/app-data.ts", () => ({
  dataSource: {
    progress: vi.fn().mockResolvedValue({
      pending: 0,
      running: 0,
      done: 0,
      failed: 0,
      runState: "idle",
    }),
    engineStatus: vi.fn().mockResolvedValue(null),
  },
}));

beforeEach(() => {
  vi.spyOn(rpcModule, "pingDaemon").mockResolvedValue({
    ok: true,
    protocolVersion: 0,
    compatible: true,
  });
  vi.spyOn(errorStore, "reportError").mockImplementation(() => {});
});

afterEach(() => {
  cleanup();
  progressStore.stop();
  vi.restoreAllMocks();
});

const fallback = () => document.querySelector("#main-content .boundary-fallback");

describe("AppShell svelte:boundary — onerror / errorStore integration", () => {
  it("renders child content normally when no error is thrown", () => {
    render(BoundaryHarness, { props: { shouldThrow: false } });
    expect(screen.getByTestId("boundary-content")).toBeInTheDocument();
    expect(fallback()).toBeNull();
    expect(errorStore.reportError).not.toHaveBeenCalled();
  });

  it("shows the failed fallback inside the shell and hides the child when it throws", () => {
    render(BoundaryHarness, { props: { shouldThrow: true } });
    expect(fallback()).not.toBeNull();
    expect(screen.queryByTestId("boundary-content")).not.toBeInTheDocument();
  });

  it("reports the caught render error exactly once", () => {
    render(BoundaryHarness, { props: { shouldThrow: true } });
    expect(errorStore.reportError).toHaveBeenCalledTimes(1);
    expect(errorStore.reportError).toHaveBeenCalledWith(expect.any(Error));
  });

  it("offers a retry button that re-renders the child (which throws again)", async () => {
    render(BoundaryHarness, { props: { shouldThrow: true } });
    const resetBtn = screen.getByRole("button", { name: "다시 시도" });
    await fireEvent.click(resetBtn);
    expect(fallback()).not.toBeNull();
    expect(errorStore.reportError).toHaveBeenCalledTimes(2);
  });
});
