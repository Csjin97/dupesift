import { afterEach, describe, expect, it, vi } from "vitest";
import { EXPECTED_PING, EXPECTED_PROTOCOL_VERSION } from "../../daemon";

// rpc.ts는 첫 ping 여부를 모듈 상태로 가진다. 테스트마다 새 모듈로 시작한다.
async function freshRpc() {
  vi.resetModules();
  return await import("./rpc");
}

describe("invokeSafe protocol gate before the first ping", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("pings once before the first gated RPC and blocks it on a mismatched daemon", async () => {
    const calls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        calls.push(url);
        if (url === "/api/rpc/ping_daemon") {
          return Response.json({ ...EXPECTED_PING, protocol_version: EXPECTED_PROTOCOL_VERSION + 1 });
        }
        return Response.json([]);
      }),
    );
    const { invokeSafe } = await freshRpc();
    const results = await Promise.allSettled([invokeSafe("list_clusters"), invokeSafe("cluster_stats")]);
    expect(results.map((r) => r.status)).toEqual(["rejected", "rejected"]);
    expect(calls).toEqual(["/api/rpc/ping_daemon"]);
  });

  it("sends the RPC after a compatible first ping", async () => {
    const calls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        calls.push(url);
        if (url === "/api/rpc/ping_daemon") return Response.json(EXPECTED_PING);
        return Response.json([{ id: 1 }]);
      }),
    );
    const { invokeSafe } = await freshRpc();
    await expect(invokeSafe("list_clusters")).resolves.toEqual([{ id: 1 }]);
    await expect(invokeSafe("list_clusters")).resolves.toEqual([{ id: 1 }]);
    expect(calls).toEqual([
      "/api/rpc/ping_daemon",
      "/api/rpc/list_clusters",
      "/api/rpc/list_clusters",
    ]);
  });

  it("does not hold exempt commands behind the first ping", async () => {
    const calls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        calls.push(url);
        return Response.json(null);
      }),
    );
    const { openFolder } = await freshRpc();
    await openFolder("/synthetic/lib");
    expect(calls).toEqual(["/api/rpc/open_folder"]);
  });

  it("blocks gated RPCs on a pre-handshake server that answers a bare version number", async () => {
    const calls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        calls.push(url);
        if (url === "/api/rpc/ping_daemon") return Response.json(EXPECTED_PROTOCOL_VERSION - 1);
        return Response.json([]);
      }),
    );
    const { invokeSafe } = await freshRpc();
    await expect(invokeSafe("list_clusters")).rejects.toThrow(`v${EXPECTED_PROTOCOL_VERSION - 1}`);
    expect(calls).toEqual(["/api/rpc/ping_daemon"]);
  });

  it("blocks gated RPCs when another program answers the ping", async () => {
    const calls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        calls.push(url);
        if (url === "/api/rpc/ping_daemon") {
          return Response.json({ product: "other", protocol_version: EXPECTED_PROTOCOL_VERSION });
        }
        return Response.json([]);
      }),
    );
    const { invokeSafe } = await freshRpc();
    await expect(invokeSafe("list_clusters")).rejects.toThrow();
    expect(calls).toEqual(["/api/rpc/ping_daemon"]);
  });
});

describe("invokeSafe busy retry", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  const busy = () =>
    Response.json({ code: "busy.database_locked", error: "resource busy" }, { status: 500 });

  async function run(cmd: string, replies: Array<() => Response>) {
    vi.useFakeTimers();
    const calls: string[] = [];
    let next = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        calls.push(url);
        if (url === "/api/rpc/ping_daemon") return Response.json(EXPECTED_PING);
        const reply = replies[Math.min(next, replies.length - 1)];
        next += 1;
        return reply();
      }),
    );
    const { invokeSafe, BUSY_RETRY_DELAYS_MS } = await freshRpc();
    const result = invokeSafe(cmd).then(
      (value) => ({ ok: true as const, value }),
      (error: Error & { code?: string }) => ({ ok: false as const, error }),
    );
    for (const delay of BUSY_RETRY_DELAYS_MS) {
      await vi.advanceTimersByTimeAsync(delay);
    }
    return { outcome: await result, calls: calls.filter((c) => c !== "/api/rpc/ping_daemon") };
  }

  it("retries a safe read twice on busy and then succeeds", async () => {
    const { outcome, calls } = await run("list_clusters", [busy, busy, () => Response.json([7])]);
    expect(outcome).toEqual({ ok: true, value: [7] });
    expect(calls).toHaveLength(3);
  });

  it("stops after two retries and surfaces the busy code", async () => {
    const { outcome, calls } = await run("list_clusters", [busy]);
    expect(outcome.ok).toBe(false);
    expect(!outcome.ok && outcome.error.code).toBe("busy.database_locked");
    expect(calls).toHaveLength(3);
  });

  it("never retries a write on busy", async () => {
    const { outcome, calls } = await run("bulk_delete_files", [busy]);
    expect(outcome.ok).toBe(false);
    expect(calls).toHaveLength(1);
  });

  it("does not retry a safe read on a non-busy error", async () => {
    const notFound = () =>
      Response.json({ code: "internal.io", error: "io" }, { status: 500 });
    const { outcome, calls } = await run("list_clusters", [notFound]);
    expect(outcome.ok).toBe(false);
    expect(calls).toHaveLength(1);
  });
});
