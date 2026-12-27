import { readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it, vi, beforeAll, beforeEach, afterEach } from "vitest";
import {
  SAFE_READ_COMMANDS,
  cancelPendingAuthWaits,
  exportDiagnostics,
  forceRescanDirectory,
  forceRescanPaths,
  getAuthToken,
  invokeSafe,
  login,
  logout,
  openFolder,
  pingDaemon,
  rescanDirectory,
  revealInFolder,
  runCommand,
  setAuthToken,
  shutdownServer,
} from "./rpc";
import { BootstrapError, bootstrapRequest } from "./bootstrap";
import { IpcValidationError } from "./validate";
import { EXPECTED_PING, EXPECTED_PROTOCOL_VERSION } from "../../daemon";

const srcRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

// 게이트 대상 명령은 첫 ping을 기다린다(rpc-gate.test.ts). 이 파일의 요청 흐름 검사는 ping이 끝난 상태에서 한다.
beforeAll(async () => {
  vi.stubGlobal("fetch", vi.fn(async () => Response.json(EXPECTED_PING)));
  try {
    await pingDaemon();
  } finally {
    vi.unstubAllGlobals();
  }
});

/** 앱이 실제로 보내는 RPC 명령 이름을 소스에서 수집한다. */
function sentCommands(): Set<string> {
  const found = new Set<string>();
  const walk = (dir: string): void => {
    for (const entry of readdirSync(dir)) {
      const full = join(dir, entry);
      if (statSync(full).isDirectory()) {
        walk(full);
        continue;
      }
      if (!/\.(ts|svelte)$/.test(entry) || entry.endsWith(".test.ts")) continue;
      const source = readFileSync(full, "utf8");
      for (const match of source.matchAll(/invokeSafe(?:<[^>]*>)?\(\s*"([a-z_]+)"/g)) {
        found.add(match[1]);
      }
    }
  };
  walk(srcRoot);
  return found;
}

/**
 * 401 이후 자동 재시도는 상태를 바꾸지 않는 명령에만 허용된다.
 * 목록이 실제 명령 이름과 어긋나면 조용히 기능이 죽으므로(과거에 그랬다)
 * 소스에서 수집한 실제 이름과 대조한다.
 */
describe("SAFE_READ_COMMANDS", () => {
  const sent = sentCommands();

  it("앱이 실제로 보내지 않는 이름을 담지 않는다", () => {
    const ghosts = [...SAFE_READ_COMMANDS].filter((cmd) => !sent.has(cmd));
    expect(ghosts, `실제로 전송되지 않는 명령: ${ghosts.join(", ")}`).toEqual([]);
  });

  it("상태를 바꾸는 명령을 담지 않는다", () => {
    const mutating = [
      "bulk_delete_files",
      "undo_last_delete",
      "undo_delete_batches",
      "set_settings",
      "rescan_directory",
      "force_rescan_directory",
      "run_command",
      "export_diagnostics",
      "shutdown_server",
      "open_folder",
      "reveal_in_folder",
    ];
    const leaked = mutating.filter((cmd) => SAFE_READ_COMMANDS.has(cmd));
    expect(leaked, `재시도되면 안 되는 명령: ${leaked.join(", ")}`).toEqual([]);
  });

  it("주요 조회 경로를 모두 포함한다", () => {
    for (const cmd of ["daemon_progress", "list_clusters", "cluster_stats", "review_pair_decisions"]) {
      expect(SAFE_READ_COMMANDS.has(cmd), `${cmd}가 빠지면 토큰 갱신 후 화면이 복구되지 않는다`).toBe(
        true,
      );
    }
  });
});

describe("invokeSafe authentication recovery", () => {
  let fetchMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("times out a stalled comparison request", async () => {
    const controller = new AbortController();
    const timeout = vi.spyOn(AbortSignal, "timeout").mockReturnValue(controller.signal);
    fetchMock.mockImplementation((_url: string, init: RequestInit) => new Promise((_resolve, reject) => {
      init.signal?.addEventListener("abort", () => reject(new Error("comparison timeout")), { once: true });
    }));
    try {
      const pending = invokeSafe("comparison_evidence", { left_file_id: 1, right_file_id: 2 });
      expect(timeout).toHaveBeenCalledWith(15_000);
      controller.abort();
      await expect(pending).rejects.toThrow("comparison timeout");
    } finally { timeout.mockRestore(); }
  });

  it("replays a safe read exactly once after re-authentication", async () => {
    const storage = createStorage();
    const browser = createBrowser(storage);
    vi.stubGlobal("localStorage", storage);
    vi.stubGlobal("window", browser);
    let rpcCalls = 0;
    fetchMock.mockImplementation(async (url: string) => {
      if (url === "/api/rpc/list_clusters") {
        rpcCalls++;
        return rpcCalls === 1
          ? new Response("", { status: 401 })
          : Response.json([{ id: 7 }]);
      }
      if (url === "/api/login") return Response.json({ status: "ok" });
      throw new Error(`unexpected request: ${url}`);
    });
    browser.addEventListener("dupesift-auth-required", () => void login("fresh-token"));

    await expect(invokeSafe("list_clusters")).resolves.toEqual([{ id: 7 }]);

    expect(rpcCalls).toBe(2);
    expect(fetchMock.mock.calls.filter(([url]) => url === "/api/login")).toHaveLength(1);
  });

  it("never replays a mutating command after re-authentication", async () => {
    const storage = createStorage();
    const browser = createBrowser(storage);
    vi.stubGlobal("localStorage", storage);
    vi.stubGlobal("window", browser);
    let rpcCalls = 0;
    let reauthenticated: Promise<boolean> | undefined;
    fetchMock.mockImplementation(async (url: string) => {
      if (url === "/api/rpc/bulk_delete_files") {
        rpcCalls++;
        return new Response("", { status: 401 });
      }
      if (url === "/api/login") return Response.json({ status: "ok" });
      throw new Error(`unexpected request: ${url}`);
    });
    browser.addEventListener("dupesift-auth-required", () => {
      reauthenticated = login("fresh-token");
    });

    await expect(invokeSafe("bulk_delete_files", { groupRequests: [], mode: "trash" })).rejects.toThrow("인증");
    await reauthenticated;

    expect(rpcCalls).toBe(1);
    expect(fetchMock.mock.calls.filter(([url]) => url === "/api/login")).toHaveLength(1);
  });

  it("cancelPendingAuthWaits aborts pending safe-read waiters so re-login does not replay unmounted requests", async () => {
    const storage = createStorage();
    const browser = createBrowser(storage);
    vi.stubGlobal("localStorage", storage);
    vi.stubGlobal("window", browser);
    let rpcCalls = 0;
    fetchMock.mockImplementation(async (url: string) => {
      if (url === "/api/rpc/list_clusters") {
        rpcCalls++;
        return new Response("", { status: 401 });
      }
      if (url === "/api/login") return Response.json({ status: "ok" });
      throw new Error(`unexpected request: ${url}`);
    });
    browser.addEventListener("dupesift-auth-required", () => {
      cancelPendingAuthWaits();
    });

    await expect(invokeSafe("list_clusters")).rejects.toThrow(/aborted/i);
    await expect(login("fresh-token")).resolves.toBe(true);
    expect(rpcCalls).toBe(1);
  });

  it("does not apply the 15s request timeout to 401 auth wait and uses a fresh timeout signal on retry", async () => {
    const storage = createStorage();
    const browser = createBrowser(storage);
    vi.stubGlobal("localStorage", storage);
    vi.stubGlobal("window", browser);

    const firstTimeout = new AbortController();
    const secondTimeout = new AbortController();
    const timeoutSpy = vi
      .spyOn(AbortSignal, "timeout")
      .mockReturnValueOnce(firstTimeout.signal)
      .mockReturnValueOnce(secondTimeout.signal);

    const seenSignals: Array<AbortSignal | null | undefined> = [];
    let rpcCalls = 0;
    fetchMock.mockImplementation(async (url: string, init?: RequestInit) => {
      if (url === "/api/rpc/daemon_progress") {
        rpcCalls++;
        seenSignals.push(init?.signal);
        if (init?.signal?.aborted) {
          throw new DOMException("The operation was aborted.", "AbortError");
        }
        return rpcCalls === 1
          ? new Response("", { status: 401 })
          : Response.json({ pending: 0, running: 0, done: 1, failed: 0 });
      }
      if (url === "/api/login") return Response.json({ status: "ok" });
      throw new Error(`unexpected request: ${url}`);
    });

    let authRequested = false;
    browser.addEventListener("dupesift-auth-required", () => {
      authRequested = true;
    });

    try {
      const caller = new AbortController();
      const pending = invokeSafe("daemon_progress", undefined, { signal: caller.signal });
      // Wait for the 401 and auth-required dispatch.
      await vi.waitFor(() => expect(authRequested).toBe(true));

      // First attempt's 15s timeout firing during user login must NOT abort auth restoration.
      firstTimeout.abort(new DOMException("Timeout", "TimeoutError"));
      await Promise.resolve();
      await Promise.resolve();

      await expect(login("fresh-token")).resolves.toBe(true);
      await expect(pending).resolves.toEqual({ pending: 0, running: 0, done: 1, failed: 0 });

      expect(timeoutSpy).toHaveBeenCalledTimes(2);
      expect(timeoutSpy).toHaveBeenNthCalledWith(1, 15_000);
      expect(timeoutSpy).toHaveBeenNthCalledWith(2, 15_000);
      expect(seenSignals).toHaveLength(2);
      expect(seenSignals[0]?.aborted).toBe(true);
      expect(seenSignals[1]?.aborted).toBe(false);
    } finally {
      timeoutSpy.mockRestore();
    }
  });

  it("still aborts 401 auth wait when caller signal aborts", async () => {
    const storage = createStorage();
    const browser = createBrowser(storage);
    vi.stubGlobal("localStorage", storage);
    vi.stubGlobal("window", browser);

    fetchMock.mockResolvedValueOnce(new Response("", { status: 401 }));
    const caller = new AbortController();
    browser.addEventListener("dupesift-auth-required", () => {
      caller.abort(new DOMException("caller cancelled", "AbortError"));
    });

    await expect(
      invokeSafe("daemon_progress", undefined, { signal: caller.signal }),
    ).rejects.toThrow(/caller cancelled/i);
  });

  it("resumes a waiting safe read when another tab logs in", async () => {
    const storage = createStorage();
    const browser = createBrowser(storage);
    vi.stubGlobal("localStorage", storage);
    vi.stubGlobal("window", browser);
    let rpcCalls = 0;
    fetchMock.mockImplementation(async (url: string) => {
      if (url === "/api/rpc/list_clusters") {
        rpcCalls++;
        return rpcCalls === 1 ? new Response("", { status: 401 }) : Response.json([{ id: 3 }]);
      }
      throw new Error(`unexpected request: ${url}`);
    });
    const otherTab = new BroadcastChannel("dupesift-auth");
    browser.addEventListener("dupesift-auth-required", () => otherTab.postMessage("restored"));
    try {
      await expect(invokeSafe("list_clusters")).resolves.toEqual([{ id: 3 }]);
      expect(rpcCalls).toBe(2);
    } finally {
      otherTab.close();
    }
  });

  it("retries at once when another tab logged in while the 401 was in flight", async () => {
    const storage = createStorage();
    const browser = createBrowser(storage);
    vi.stubGlobal("localStorage", storage);
    vi.stubGlobal("window", browser);
    const otherTab = new BroadcastChannel("dupesift-auth");
    let rpcCalls = 0;
    fetchMock.mockImplementation(async (url: string) => {
      if (url !== "/api/rpc/list_clusters") throw new Error(`unexpected request: ${url}`);
      rpcCalls++;
      if (rpcCalls > 1) return Response.json([{ id: 5 }]);
      // 만료된 쿠키로 401을 받았지만 그 응답이 처리되기 전에 다른 탭이 로그인한다.
      const restored = new Promise((resolve) =>
        browser.addEventListener("dupesift-auth-restored", resolve, { once: true }),
      );
      otherTab.postMessage("restored");
      await restored;
      return new Response("", { status: 401 });
    });
    let authRequested = false;
    browser.addEventListener("dupesift-auth-required", () => {
      authRequested = true;
    });
    try {
      await expect(invokeSafe("list_clusters")).resolves.toEqual([{ id: 5 }]);
      expect(rpcCalls).toBe(2);
      expect(authRequested).toBe(false);
    } finally {
      otherTab.close();
    }
  });

  it("tells other tabs when this tab logs in", async () => {
    const storage = createStorage();
    vi.stubGlobal("localStorage", storage);
    vi.stubGlobal("window", createBrowser(storage));
    fetchMock.mockResolvedValue(Response.json({ status: "ok" }));
    const otherTab = new BroadcastChannel("dupesift-auth");
    try {
      const received = new Promise((resolve) => {
        otherTab.addEventListener("message", (event) => resolve(event.data), { once: true });
      });
      await expect(login("fresh-token")).resolves.toBe(true);
      await expect(received).resolves.toBe("restored");
    } finally {
      otherTab.close();
    }
  });
});

describe("Web login & session management", () => {
  let fetchMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
    setAuthToken("old-stored-token");
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    setAuthToken("");
  });

  it("ignores the old product token without importing or deleting it", () => {
    const items = new Map<string, string>();
    const storage = {
      getItem: (k: string) => items.get(k) ?? null,
      setItem: (k: string, v: string) => void items.set(k, v),
      removeItem: (k: string) => void items.delete(k),
    };
    vi.stubGlobal("localStorage", storage);
    vi.stubGlobal("window", { localStorage: storage });
    setAuthToken("");
    localStorage.setItem("vidcull_api_token", "old-product-token");
    expect(getAuthToken()).toBeNull();
    setAuthToken("new-product-token");
    expect(getAuthToken()).toBe("new-product-token");
    expect(localStorage.getItem("vidcull_api_token")).toBe("old-product-token");
    localStorage.removeItem("vidcull_api_token");
  });

  it("login succeeds, sends CSRF header, and clears old stored token", async () => {
    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify({ status: "ok" }), { status: 200 }));

    const success = await login("valid-secret-token");
    expect(success).toBe(true);

    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe("/api/login");
    expect(init.method).toBe("POST");
    expect(init.headers["X-dupesift-Request"]).toBe("1");
    expect(JSON.parse(init.body)).toEqual({ token: "valid-secret-token" });

    // 브라우저 저장소의 토큰이 제거되었는지 확인 (쿠키 인증 전환)
    expect(getAuthToken()).toBeNull();
  });

  it("login with 429 status throws rate limit error", async () => {
    fetchMock.mockResolvedValueOnce(new Response("", { status: 429 }));
    await expect(login("wrong-token")).rejects.toThrow("로그인 시도가 너무 많습니다");
  });

  it("login with 401 status returns false without throwing", async () => {
    fetchMock.mockResolvedValueOnce(new Response("", { status: 401 }));
    const success = await login("wrong-token");
    expect(success).toBe(false);
  });

  it("network errors are not classified by a Korean message substring", async () => {
    fetchMock.mockRejectedValueOnce(new Error("로그인 시도 connection reset"));
    await expect(login("valid-secret-token")).resolves.toBe(false);
  });

  it("logout calls /api/logout with CSRF header and clears token", async () => {
    setAuthToken("token-to-clear");
    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify({ status: "logged_out" }), { status: 200 }));

    await logout();

    expect(fetchMock).toHaveBeenCalledTimes(1);
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe("/api/logout");
    expect(init.method).toBe("POST");
    expect(init.headers["X-dupesift-Request"]).toBe("1");
    expect(getAuthToken()).toBeNull();
  });

  it("U-M-06: getAuthToken and setAuthToken do not throw when localStorage throws SecurityError", () => {
    const throwingStorage = {
      getItem: () => { throw new DOMException("blocked", "SecurityError"); },
      setItem: () => { throw new DOMException("blocked", "SecurityError"); },
      removeItem: () => { throw new DOMException("blocked", "SecurityError"); },
    };
    vi.stubGlobal("window", { localStorage: throwingStorage });
    vi.stubGlobal("localStorage", throwingStorage);

    expect(() => getAuthToken()).not.toThrow();
    expect(getAuthToken()).toBeNull();
    expect(() => setAuthToken("abc")).not.toThrow();
    expect(() => setAuthToken("")).not.toThrow();
  });
});

describe("RPC & bootstrap runtime response validation", () => {
  let fetchMock: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("pingDaemon validates integer protocol version and rejects non-numeric replies", async () => {
    fetchMock.mockResolvedValueOnce(Response.json("not-a-version"));
    const bad = await pingDaemon();
    expect(bad.ok).toBe(false);
    if (bad.ok) throw new Error("expected invalid pingDaemon response to fail");
    expect(bad.error).toContain("IpcValidationError");

    fetchMock.mockResolvedValueOnce(Response.json(EXPECTED_PING));
    const ok = await pingDaemon();
    expect(ok).toEqual({
      ok: true,
      protocolVersion: EXPECTED_PROTOCOL_VERSION,
      compatible: true,
    });
  });

  it("runCommand, rescan, diagnostics, open/reveal, and shutdownServer validate response shapes", async () => {
    fetchMock.mockResolvedValueOnce(Response.json(EXPECTED_PING));
    expect((await pingDaemon()).ok).toBe(true);

    fetchMock.mockResolvedValueOnce(Response.json({ unexpected: true }));
    await expect(runCommand("start")).rejects.toThrow(IpcValidationError);

    fetchMock.mockResolvedValueOnce(Response.json("started"));
    await expect(runCommand("start")).resolves.toBe("started");

    fetchMock.mockResolvedValueOnce(Response.json(123));
    await expect(rescanDirectory("/lib")).rejects.toThrow(IpcValidationError);

    fetchMock.mockResolvedValueOnce(Response.json(false));
    await expect(forceRescanDirectory("/lib")).rejects.toThrow(IpcValidationError);

    fetchMock.mockResolvedValueOnce(Response.json({ not: "an array" }));
    await expect(forceRescanPaths(["/lib/a.mp4"])).rejects.toThrow(IpcValidationError);

    fetchMock.mockResolvedValueOnce(
      Response.json([{ accepted: true, detail: "ok", code: null, params: {} }]),
    );
    await expect(forceRescanPaths(["/lib/a.mp4", "/lib/b.mp4"])).rejects.toThrow(
      IpcValidationError,
    );

    fetchMock.mockResolvedValueOnce(
      Response.json([{ accepted: true, detail: "ok", code: null, params: {} }]),
    );
    await expect(forceRescanPaths(["/lib/a.mp4"])).resolves.toEqual([
      { accepted: true, detail: "ok", code: null, params: {} },
    ]);
    await expect(forceRescanPaths([])).resolves.toEqual([]);

    fetchMock.mockResolvedValueOnce(Response.json(null));
    await expect(exportDiagnostics("/tmp/diag.zip")).rejects.toThrow(IpcValidationError);

    fetchMock.mockResolvedValueOnce(Response.json("not-null"));
    await expect(revealInFolder("/lib/a.mp4")).rejects.toThrow(IpcValidationError);

    fetchMock.mockResolvedValueOnce(Response.json(null));
    await expect(openFolder("/lib")).resolves.toBeUndefined();

    fetchMock.mockResolvedValueOnce(Response.json({ status: 42 }));
    await expect(shutdownServer()).rejects.toThrow(IpcValidationError);

    fetchMock.mockResolvedValueOnce(Response.json({ status: "shutting_down" }));
    await expect(shutdownServer()).resolves.toEqual({ status: "shutting_down" });
  });

  it("bootstrapRequest sanitizes malformed error body params and validates state fields", async () => {
    const signal = new AbortController().signal;
    fetchMock.mockResolvedValueOnce(
      new Response(
        JSON.stringify({ code: "ERR_TEST", error: "boom", params: ["not-a-record"] }),
        { status: 500, headers: { "Content-Type": "application/json" } },
      ),
    );
    await expect(bootstrapRequest("state", signal)).rejects.toMatchObject({
      status: 500,
      code: "ERR_TEST",
      params: undefined,
    } satisfies Partial<BootstrapError>);

    fetchMock.mockResolvedValueOnce(
      Response.json({
        phase: "running",
        plan_id: null,
        operation_id: null,
        allowed_choices: [],
        retry_available: false,
        code: 999,
      }),
    );
    await expect(bootstrapRequest("state", signal)).rejects.toThrow();
  });
});

function createStorage(): Storage {
  const items = new Map<string, string>();
  return {
    get length() {
      return items.size;
    },
    clear: () => items.clear(),
    getItem: (key) => items.get(key) ?? null,
    key: (index) => [...items.keys()][index] ?? null,
    removeItem: (key) => void items.delete(key),
    setItem: (key, value) => void items.set(key, value),
  };
}

function createBrowser(storage: Storage): Window & typeof globalThis {
  const target = new EventTarget();
  return Object.assign(target, { localStorage: storage }) as Window & typeof globalThis;
}
