// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { REVIEW_BANNER_STORAGE_KEY, reviewBannerStore } from "#lib/stores/reviewBannerStore.ts";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invokeSafe, logout, pingDaemon } from "#lib/ipc/rpc.ts";
import { EXPECTED_PING } from "../../daemon";
import Harness from "./bootstrap-harness.fixture.svelte";

const state = (phase: string, extra = {}) => ({
  phase,
  plan_id: "synthetic-plan",
  operation_id: "synthetic-op",
  allowed_choices: phase === "awaiting_update_decision" ? ["migrate", "rebuild"] : [],
  retry_available: false,
  message: null,
  ...extra,
});
let fetchMock: ReturnType<typeof vi.fn>;
beforeEach(() => {
  localStorage.clear();
  fetchMock = vi.fn();
  vi.stubGlobal("fetch", fetchMock);
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it("결정 전에 앱을 마운트하지 않고 수락 후 상태를 다시 확인한다", async () => {
  let phase = "awaiting_update_decision";
  fetchMock.mockImplementation(async (url: string) => {
    if (url.endsWith("/decide")) {
      phase = "running";
      return new Response("{}", { status: 202 });
    }
    return Response.json(state(phase));
  });
  render(Harness);
  await screen.findByRole("button", { name: "기존 분석 유지" });
  expect(screen.queryByText("정상 앱")).toBeNull();
  await fireEvent.click(screen.getByRole("button", { name: "기존 분석 유지" }));
  await screen.findByText("정상 앱");
  const call = fetchMock.mock.calls.find(([url]) => url.endsWith("/decide"))!;
  expect(JSON.parse(call[1].body)).toEqual({ plan_id: "synthetic-plan", choice: "migrate" });
});

it("웹 로그인 엔드포인트(/api/login)로 세션을 획득하고 브라우저 저장소에 토큰을 저장하지 않는다", async () => {
  let loggedIn = false;
  fetchMock.mockImplementation(async (url: string, init?: RequestInit) => {
    if (url === "/api/login") {
      const body = JSON.parse(String(init?.body));
      if (body.token === "synthetic-token") {
        loggedIn = true;
        return Response.json({ status: "ok" });
      }
      return new Response("", { status: 401 });
    }
    if (url === "/api/bootstrap/state") {
      return loggedIn ? Response.json(state("running")) : new Response("", { status: 401 });
    }
    return new Response("", { status: 404 });
  });

  render(Harness);
  await screen.findByLabelText("API 토큰");
  await fireEvent.input(screen.getByLabelText("API 토큰"), { target: { value: "synthetic-token" } });
  await fireEvent.click(screen.getByRole("button", { name: "연결" }));
  await screen.findByText("정상 앱");

  // 토큰이 localStorage에 저장되지 않음을 검증 (쿠키 세션 사용)
  expect(localStorage.getItem("dupesift_api_token")).toBeNull();

  // /api/login 호출 시 CSRF 방어 헤더가 포함되었는지 확인
  const loginCall = fetchMock.mock.calls.find(([url]) => url === "/api/login")!;
  const headers = new Headers(loginCall[1].headers);
  expect(headers.get("X-dupesift-Request")).toBe("1");
});

it("로그인 실패 시 오류 메시지를 표시하고 재시도를 허용한다", async () => {
  fetchMock.mockImplementation(async (url: string) => {
    if (url === "/api/login") {
      return new Response("", { status: 401 });
    }
    return new Response("", { status: 401 });
  });

  render(Harness);
  await screen.findByLabelText("API 토큰");
  await fireEvent.input(screen.getByLabelText("API 토큰"), { target: { value: "wrong-token" } });
  await fireEvent.click(screen.getByRole("button", { name: "연결" }));

  await screen.findByText("입력한 인증 토큰이 올바르지 않습니다.");
  expect(screen.queryByText("정상 앱")).toBeNull();
});

it("로그인 속도 제한(429) 시 제한 안내 메시지를 표시한다", async () => {
  fetchMock.mockImplementation(async (url: string) => {
    if (url === "/api/login") {
      return new Response("", { status: 429 });
    }
    return new Response("", { status: 401 });
  });

  render(Harness);
  await screen.findByLabelText("API 토큰");
  await fireEvent.input(screen.getByLabelText("API 토큰"), { target: { value: "wrong-token" } });
  await fireEvent.click(screen.getByRole("button", { name: "연결" }));

  await screen.findByText("로그인 시도가 너무 많습니다. 잠시 후 다시 시도해 주세요.");
});

it("세션 만료(401) 시 앱을 언마운트하지 않고 재인증 모달을 띄워 안전 읽기 RPC를 1회 자동 재시도한다", async () => {
  let authed = true;
  let statsCalls = 0;
  fetchMock.mockImplementation(async (url: string, init?: RequestInit) => {
    if (url === "/api/bootstrap/state") {
      return Response.json(state("running"));
    }
    if (url === "/api/rpc/ping_daemon") {
      return Response.json(EXPECTED_PING);
    }
    if (url === "/api/rpc/cluster_stats") {
      statsCalls += 1;
      if (!authed) return new Response("", { status: 401 });
      return Response.json({ total_clusters: 7 });
    }
    if (url === "/api/login") {
      const body = JSON.parse(String(init?.body));
      if (body.token === "fresh-token") {
        authed = true;
        return Response.json({ status: "ok" });
      }
      return new Response("", { status: 401 });
    }
    return new Response("", { status: 404 });
  });

  render(Harness);
  await screen.findByText("정상 앱");
  await pingDaemon();

  // Simulate session expiry during a safe read RPC
  authed = false;
  const pendingRead = invokeSafe("cluster_stats");

  // Re-auth modal appears while keeping the running app mounted
  const tokenInput = await screen.findByLabelText("API 토큰");
  expect(screen.getByText("정상 앱")).toBeInTheDocument();

  await fireEvent.input(tokenInput, { target: { value: "fresh-token" } });
  await fireEvent.click(screen.getByRole("button", { name: "연결" }));

  await expect(pendingRead).resolves.toEqual({ total_clusters: 7 });
  expect(statsCalls).toBe(2);
  await waitFor(() => expect(screen.queryByLabelText("API 토큰")).toBeNull());
  expect(screen.getByText("정상 앱")).toBeInTheDocument();
});

it("다른 탭에서 로그인하면 재인증 모달을 닫고 대기 중인 안전 읽기를 재시도한다", async () => {
  let authed = true;
  let statsCalls = 0;
  fetchMock.mockImplementation(async (url: string) => {
    if (url === "/api/bootstrap/state") return Response.json(state("running"));
    if (url === "/api/rpc/ping_daemon") return Response.json(EXPECTED_PING);
    if (url === "/api/rpc/cluster_stats") {
      statsCalls += 1;
      return authed ? Response.json({ total_clusters: 4 }) : new Response("", { status: 401 });
    }
    return new Response("", { status: 404 });
  });

  render(Harness);
  await screen.findByText("정상 앱");
  await pingDaemon();

  authed = false;
  const pendingRead = invokeSafe("cluster_stats");
  await screen.findByLabelText("API 토큰");

  // 다른 탭이 로그인해 같은 출처 쿠키를 받은 상황
  authed = true;
  const otherTab = new BroadcastChannel("dupesift-auth");
  try {
    otherTab.postMessage("restored");
    await expect(pendingRead).resolves.toEqual({ total_clusters: 4 });
  } finally {
    otherTab.close();
  }
  expect(statsCalls).toBe(2);
  await waitFor(() => expect(screen.queryByLabelText("API 토큰")).toBeNull());
  expect(screen.getByText("정상 앱")).toBeInTheDocument();
});

it("이 탭의 로그인이 실패해도 그사이 다른 탭이 로그인했으면 재인증 모달을 닫는다", async () => {
  let authed = true;
  const otherTab = new BroadcastChannel("dupesift-auth");
  fetchMock.mockImplementation(async (url: string) => {
    if (url === "/api/bootstrap/state") return Response.json(state("running"));
    if (url === "/api/rpc/ping_daemon") return Response.json(EXPECTED_PING);
    if (url === "/api/rpc/cluster_stats") {
      return authed ? Response.json({ total_clusters: 2 }) : new Response("", { status: 401 });
    }
    if (url === "/api/login") {
      // 틀린 토큰 요청이 처리되는 사이 다른 탭이 로그인한다.
      const restored = new Promise((resolve) =>
        window.addEventListener("dupesift-auth-restored", resolve, { once: true }),
      );
      authed = true;
      otherTab.postMessage("restored");
      await restored;
      return new Response("", { status: 401 });
    }
    return new Response("", { status: 404 });
  });

  try {
    render(Harness);
    await screen.findByText("정상 앱");
    await pingDaemon();
    authed = false;
    const pendingRead = invokeSafe("cluster_stats");
    const tokenInput = await screen.findByLabelText("API 토큰");
    await fireEvent.input(tokenInput, { target: { value: "wrong-token" } });
    await fireEvent.click(screen.getByRole("button", { name: "연결" }));

    await expect(pendingRead).resolves.toEqual({ total_clusters: 2 });
    await waitFor(() => expect(screen.queryByLabelText("API 토큰")).toBeNull());
    expect(screen.queryByText("입력한 인증 토큰이 올바르지 않습니다.")).toBeNull();
  } finally {
    otherTab.close();
  }
});

it("logout 호출 시 대기 중인 재인증 요청을 취소한다", async () => {
  let authed = true;
  fetchMock.mockImplementation(async (url: string) => {
    if (url === "/api/bootstrap/state") return Response.json(state("running"));
    if (url === "/api/rpc/ping_daemon") return Response.json(EXPECTED_PING);
    if (url === "/api/rpc/cluster_stats") {
      return authed ? Response.json({}) : new Response("", { status: 401 });
    }
    if (url === "/api/logout") return new Response(null, { status: 204 });
    return new Response("", { status: 404 });
  });

  render(Harness);
  await screen.findByText("정상 앱");
  await pingDaemon();

  authed = false;
  const pendingRead = invokeSafe("cluster_stats");
  await screen.findByLabelText("API 토큰");

  await logout();
  await expect(pendingRead).rejects.toThrow(/aborted/i);
});

it("변경 후 복구는 재시도 버튼을 숨기고 종료를 제공한다", async () => {
  fetchMock.mockResolvedValue(Response.json(state("update_decision_recovery_required")));
  render(Harness);
  await screen.findByText("복구 확인이 필요합니다");
  expect(screen.queryByRole("button", { name: "기존 작업 재시도" })).toBeNull();
  await fireEvent.click(screen.getByRole("button", { name: "서버 종료" }));
  await screen.findByText("서버 종료를 요청했습니다");
  expect(fetchMock.mock.calls.some(([url]) => url === "/api/bootstrap/shutdown")).toBe(true);
});

it("다시 묻는 결정 화면은 이전 실패 원인을 보여준다", async () => {
  fetchMock.mockResolvedValue(Response.json(state("awaiting_update_decision", { message: "원인: Invalid argument (os error 22)" })));
  render(Harness);
  await screen.findByText("원인: Invalid argument (os error 22)");
  expect(screen.getByRole("button", { name: "새로 분석" })).toBeInTheDocument();
});

it("복구 화면은 서버가 알린 실패 원인을 보여준다", async () => {
  fetchMock.mockResolvedValue(Response.json(state("update_decision_recovery_required", { message: "원인: database or disk is full" })));
  render(Harness);
  await screen.findByText("원인: database or disk is full");
});

it("재시도는 기록된 operation만 보내고 통신 실패를 자동 재전송하지 않는다", async () => {
  fetchMock.mockImplementation(async (url: string) => {
    if (url.endsWith("/retry")) throw new Error("synthetic disconnect");
    return Response.json(state("update_decision_recovery_required", { retry_available: true }));
  });
  render(Harness);
  await screen.findByRole("button", { name: "기존 작업 재시도" });
  await fireEvent.click(screen.getByRole("button", { name: "기존 작업 재시도" }));
  await waitFor(() => expect(screen.getByRole("alert")).toBeInTheDocument());
  const calls = fetchMock.mock.calls.filter(([url]) => url.endsWith("/retry"));
  expect(calls).toHaveLength(1);
  expect(JSON.parse(calls[0][1].body)).toEqual({ plan_id: "synthetic-plan", operation_id: "synthetic-op" });
  expect(screen.queryByText("정상 앱")).toBeNull();
});

it("손상된 시작 응답으로 앱에 진입하지 않는다", async () => {
  fetchMock.mockResolvedValue(Response.json({ phase: "running" }));
  render(Harness);
  await screen.findByRole("alert");
  expect(screen.queryByText("정상 앱")).toBeNull();
});

it("상태 조회 중 마운트가 해제되면 연결을 취소한다", async () => {
  let signal: AbortSignal | undefined;
  fetchMock.mockImplementation((_url: string, init: RequestInit) => {
    signal = init.signal as AbortSignal;
    return new Promise<Response>((_resolve, reject) => signal!.addEventListener("abort", () => reject(new DOMException("Aborted", "AbortError"))));
  });
  const view = render(Harness);
  await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1));
  view.unmount();
  expect(signal?.aborted).toBe(true);
});

it("재분석만 허용되는 지문 형식 업데이트는 유지 선택과 그 안내를 보이지 않는다", async () => {
  fetchMock.mockImplementation(async () =>
    Response.json(state("awaiting_update_decision", {
      plan_id: "plan-fp-rebuild-v5-schema1",
      allowed_choices: ["rebuild"],
      code: "bootstrap.fp_rebuild_required",
      params: {},
      message: "server fallback",
    })));
  render(Harness);
  await screen.findByRole("button", { name: "새로 분석" });
  expect(screen.queryByRole("button", { name: "기존 분석 유지" })).toBeNull();
  expect(screen.getByText("이번 업데이트는 새로 분석해야 합니다. 설정, 복원 가능한 검토 판단과 삭제 이력은 보존합니다.")).toBeTruthy();
  expect(screen.getByText("분석 방식이 바뀌어 모든 영상을 다시 분석해야 합니다. 시작 전에 백업합니다.")).toBeTruthy();
});

const foreignState = (source: string) =>
  state("update_decision_recovery_required", {
    code: "storage.foreign_database",
    message: "server fallback",
    db_location: { path: "/synthetic/data/dupesift.db", source },
  });

it("다른 앱 DB면 새 위치를 검사·저장하고 재시작을 안내한다", async () => {
  const posted: Array<[string, unknown]> = [];
  fetchMock.mockImplementation(async (url: string, init?: RequestInit) => {
    if (url === "/api/bootstrap/state") return Response.json(foreignState("default"));
    if (url.startsWith("/api/bootstrap/db-location/")) {
      const action = url.split("/").pop()!;
      posted.push([action, JSON.parse(String(init?.body))]);
      return Response.json({
        path: "/synthetic/library/dupesift.db",
        code: "db_location.new",
        params: {},
        selectable: true,
        ...(action === "select" ? { restart_required: true } : {}),
      });
    }
    return new Response("", { status: 404 });
  });
  render(Harness);
  await screen.findByText("현재 위치: /synthetic/data/dupesift.db");
  const use = screen.getByRole("button", { name: "이 위치 사용" });
  expect(use).toBeDisabled();
  await fireEvent.input(screen.getByLabelText(/새 라이브러리 위치/), {
    target: { value: "/synthetic/library" },
  });
  await fireEvent.click(screen.getByRole("button", { name: "확인" }));
  await screen.findByText(/다음 시작 때 새 라이브러리를 만듭니다/);
  await waitFor(() => expect(use).toBeEnabled());
  await fireEvent.click(use);
  await screen.findByText(/dupesift를 다시 시작하면 이 위치를 엽니다/);
  expect(posted).toEqual([
    ["inspect", { path: "/synthetic/library" }],
    ["select", { path: "/synthetic/library" }],
  ]);
});

it("검사 결과가 쓸 수 없는 위치면 저장 버튼을 막는다", async () => {
  fetchMock.mockImplementation(async (url: string) => {
    if (url === "/api/bootstrap/state") return Response.json(foreignState("saved"));
    return Response.json({
      path: "/synthetic/other.db",
      code: "db_location.foreign",
      params: {},
      selectable: false,
    });
  });
  render(Harness);
  await fireEvent.input(await screen.findByLabelText(/새 라이브러리 위치/), {
    target: { value: "/synthetic/other.db" },
  });
  await fireEvent.click(screen.getByRole("button", { name: "확인" }));
  await screen.findByText(/dupesift 라이브러리가 아닙니다. 다른 위치를/);
  expect(screen.getByRole("button", { name: "이 위치 사용" })).toBeDisabled();
});

it("DUPESIFT_DB로 정한 위치면 선택 화면 대신 환경변수 안내를 보인다", async () => {
  fetchMock.mockImplementation(async () => Response.json(foreignState("env")));
  render(Harness);
  await screen.findByText(/DUPESIFT_DB가 이 위치를 정합니다/);
  expect(screen.queryByLabelText(/새 라이브러리 위치/)).toBeNull();
});

it("translates stored BootstrapGate error keys reactively when locale switches to English", async () => {
  const { localeStore } = await import("#lib/i18n/index.ts");
  await localeStore.set("ko");
  try {
    fetchMock.mockRejectedValue(new Error("offline"));
    render(Harness);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("서버 상태를 확인하지 못했습니다");

    await localeStore.set("en");
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("Failed to check server status"));
  } finally {
    await localeStore.reset("ko");
  }
});

it("AG-8: DbLocationPicker 요청이 401을 받으면 토큰 입력 화면으로 전환한다", async () => {
  fetchMock.mockImplementation(async (url: string) => {
    if (url === "/api/bootstrap/state") return Response.json(foreignState("default"));
    if (url === "/api/bootstrap/db-location/inspect") {
      return new Response("", { status: 401 });
    }
    return new Response("", { status: 404 });
  });

  render(Harness);
  await fireEvent.input(await screen.findByLabelText(/새 라이브러리 위치/), {
    target: { value: "/synthetic/library" },
  });
  await fireEvent.click(screen.getByRole("button", { name: "확인" }));

  await screen.findByLabelText("API 토큰");
  expect(screen.getByRole("alert")).toHaveTextContent("연결하려면 유효한 API 토큰이 필요합니다.");
});

it("CX-N2: 같은 경로를 다시 검사하면 이전 inspected 상태를 지우고 확인 버튼에만 aria-busy를 표시하며 실패 시 사용 버튼을 막는다", async () => {
  let inspectCalls = 0;
  let rejectSecondInspect!: (err: Error) => void;
  fetchMock.mockImplementation(async (url: string) => {
    if (url === "/api/bootstrap/state") return Response.json(foreignState("default"));
    if (url === "/api/bootstrap/db-location/inspect") {
      inspectCalls += 1;
      if (inspectCalls === 1) {
        return Response.json({
          path: "/synthetic/library/dupesift.db",
          code: "db_location.new",
          params: {},
          selectable: true,
        });
      }
      return new Promise<Response>((_resolve, reject) => {
        rejectSecondInspect = reject;
      });
    }
    return new Response("", { status: 404 });
  });

  render(Harness);
  await fireEvent.input(await screen.findByLabelText(/새 라이브러리 위치/), {
    target: { value: "/synthetic/library" },
  });
  const checkBtn = screen.getByRole("button", { name: "확인" });
  const useBtn = screen.getByRole("button", { name: "이 위치 사용" });

  await fireEvent.click(checkBtn);
  await waitFor(() => expect(useBtn).toBeEnabled());

  // Re-inspect same path: Check button becomes busy, Use button is not busy and disabled
  await fireEvent.click(checkBtn);
  expect(checkBtn).toHaveAttribute("aria-busy", "true");
  expect(useBtn).toHaveAttribute("aria-busy", "false");
  expect(useBtn).toBeDisabled();

  // If second inspect fails, stale selectable=true must not re-enable Use button
  rejectSecondInspect(new Error("network down"));
  await screen.findByRole("alert");
  expect(useBtn).toBeDisabled();
});

it("selecting a new DB location clears persisted reviewBannerStore from sessionStorage", async () => {
  reviewBannerStore.save({
    detail: "old library delete",
    visible: true,
    ok: true,
    deleteBatchIds: [99],
    reviewUndo: null,
  });
  expect(window.sessionStorage.getItem(REVIEW_BANNER_STORAGE_KEY)).not.toBeNull();

  fetchMock.mockImplementation(async (url: string) => {
    if (url === "/api/bootstrap/state") return Response.json(foreignState("default"));
    if (url === "/api/bootstrap/db-location/inspect") {
      return Response.json({
        path: "/synthetic/other/dupesift.db",
        code: "db_location.new",
        params: {},
        selectable: true,
      });
    }
    if (url === "/api/bootstrap/db-location/select") {
      return Response.json({
        path: "/synthetic/other/dupesift.db",
        code: "db_location.new",
        params: {},
        selectable: true,
      });
    }
    return new Response("", { status: 404 });
  });

  render(Harness);
  await fireEvent.input(await screen.findByLabelText(/새 라이브러리 위치/), {
    target: { value: "/synthetic/other" },
  });
  await fireEvent.click(screen.getByRole("button", { name: "확인" }));
  const useBtn = screen.getByRole("button", { name: "이 위치 사용" });
  await waitFor(() => expect(useBtn).toBeEnabled());
  await fireEvent.click(useBtn);

  await screen.findByText(/\/synthetic\/other\/dupesift\.db/);
  expect(reviewBannerStore.get().visible).toBe(false);
  expect(reviewBannerStore.get().deleteBatchIds).toEqual([]);
  expect(window.sessionStorage.getItem(REVIEW_BANNER_STORAGE_KEY)).toBeNull();
});

it("복구 화면에서 백업 목록을 열고 미리보기 후 복원을 예약할 수 있다", async () => {
  let pending: { name: string; requested_at: number } | null = null;
  fetchMock.mockImplementation(async (url: string, init?: RequestInit) => {
    if (url === "/api/bootstrap/state") {
      return Response.json(state("update_decision_recovery_required"));
    }
    if (url === "/api/bootstrap/backups") {
      return Response.json({
        backups: [
          {
            name: "index-1700000000.db",
            kind: "before_update",
            created_at: 1700000000,
            size_bytes: 4096,
            schema_version: 5,
            restorable: true,
          },
        ],
        pending_restore: pending,
        last_restore: null,
      });
    }
    if (url === "/api/bootstrap/backups/preview") {
      return Response.json({
        name: "index-1700000000.db",
        backup: { schema_version: 5, files: 10, decisions: 2, folders: ["/synthetic/a"] },
        current: null,
        folders_added: ["/synthetic/a"],
        folders_removed: [],
        needs_update: false,
        undoable_deletes: 0,
        refusal: null,
      });
    }
    if (url === "/api/bootstrap/backups/restore") {
      expect(JSON.parse(String(init?.body))).toEqual({
        name: "index-1700000000.db",
        accept_lost_undo: false,
      });
      pending = { name: "index-1700000000.db", requested_at: 1700000100 };
      return Response.json({
        name: "index-1700000000.db",
        backup: { schema_version: 5, files: 10, decisions: 2, folders: ["/synthetic/a"] },
        current: null,
        folders_added: ["/synthetic/a"],
        folders_removed: [],
        needs_update: false,
        undoable_deletes: 0,
        refusal: null,
        restart_required: true,
      });
    }
    return new Response("", { status: 404 });
  });

  render(Harness);
  const openBtn = await screen.findByTestId("bootstrap-open-backups");
  expect(fetchMock.mock.calls.some(([url]) => url === "/api/bootstrap/backups")).toBe(false);

  await fireEvent.click(openBtn);
  const restoreBtn = await screen.findByTestId("backup-restore-btn");
  await fireEvent.click(restoreBtn);

  await screen.findByTestId("preview-current-unreadable");
  await fireEvent.click(screen.getByTestId("restore-apply-btn"));

  await screen.findByTestId("restore-restart-notice");
  await waitFor(() => expect(screen.getByTestId("pending-restore-banner")).toBeInTheDocument());
});
