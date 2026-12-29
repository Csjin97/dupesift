import { gateCommand, interpretPong, isGateExempt, type PingResult } from "../../daemon";
import { safeStorageGet, safeStorageRemove, safeStorageSet } from "../data/safe-storage";
import { t } from "#lib/i18n/index.ts";
import type { BrowseDirectoryResult, DirectoryEntry } from "../model/types";
import { parseServerErrorResponse } from "./error-response";
import {
  IpcValidationError,
  validateActionResultArray,
  validateBrowseDirectory,
  validateNullResponse,
  validatePingVersion,
  validatePrecisePaused,
  validateShutdownResponse,
  validateStringResponse,
  type WireActionResult,
  type WireShutdownResponse,
} from "./validate";

let lastPing: PingResult = { ok: false, error: t("app_shell.ping_before") };

let pingAttempted = false;
let initialPing: Promise<PingResult> | null = null;

const AUTH_TOKEN_KEY = "dupesift_api_token";
const AUTH_REQUIRED_EVENT = "dupesift-auth-required";
const AUTH_RESTORED_EVENT = "dupesift-auth-restored";
const AUTH_CHANNEL_NAME = "dupesift-auth";
const AUTH_RESTORED_MESSAGE = "restored";

let authChannel: BroadcastChannel | null | undefined;

let authRestoredGeneration = 0;

function sharedAuthChannel(): BroadcastChannel | null {
  if (authChannel !== undefined) return authChannel;
  authChannel = typeof BroadcastChannel === "undefined" ? null : new BroadcastChannel(AUTH_CHANNEL_NAME);

  (authChannel as { unref?: () => void } | null)?.unref?.();
  authChannel?.addEventListener("message", (event: MessageEvent) => {
    if (event.data === AUTH_RESTORED_MESSAGE) dispatchAuthRestored();
  });
  return authChannel;
}

function dispatchAuthRestored(): void {
  authRestoredGeneration++;
  if (typeof window !== "undefined") {
    window.dispatchEvent(new CustomEvent(AUTH_RESTORED_EVENT));
  }
}

export function onAuthRestored(listener: () => void): () => void {
  if (typeof window === "undefined") return () => {};
  sharedAuthChannel();
  window.addEventListener(AUTH_RESTORED_EVENT, listener);
  return () => window.removeEventListener(AUTH_RESTORED_EVENT, listener);
}

export function onAuthRequired(listener: () => void): () => void {
  if (typeof window === "undefined") return () => {};
  window.addEventListener(AUTH_REQUIRED_EVENT, listener);
  return () => window.removeEventListener(AUTH_REQUIRED_EVENT, listener);
}

export function getAuthToken(): string | null {
  return safeStorageGet(AUTH_TOKEN_KEY);
}

export function setAuthToken(token: string): void {
  const trimmed = token.trim();
  if (trimmed) {
    safeStorageSet(AUTH_TOKEN_KEY, trimmed);
  } else {
    safeStorageRemove(AUTH_TOKEN_KEY);
  }
}

export const SAFE_READ_COMMANDS = new Set([
  "ping_daemon",
  "get_settings",
  "daemon_progress",
  "engine_status",
  "list_clusters",
  "cluster_changes",
  "cluster_locate",
  "cluster_stats",
  "cluster_tab_counts",
  "folder_stats",
  "failed_tasks",
  "partial_overlaps",
  "cross_group_conflicts",
  "operation_artifact_list",
  "list_redownloads",
  "count_redownloads",
  "list_missing_holds",
  "list_directories",
  "list_hwaccel_devices",
  "comparison_evidence",
  "review_pair_decisions",
]);

export async function login(token: string): Promise<boolean> {
  const candidate = token.trim();
  if (!candidate) return false;
  let res: Response;
  try {
    res = await fetch("/api/login", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-dupesift-Request": "1",
      },
      body: JSON.stringify({ token: candidate }),
    });
  } catch {
    return false;
  }
  if (res.ok) {

    setAuthToken("");
    dispatchAuthRestored();
    sharedAuthChannel()?.postMessage(AUTH_RESTORED_MESSAGE);
    return true;
  }
  if (res.status === 429) {
    throw new Error(t("rpc.login_rate_limited"));
  }
  return false;
}

export async function logout(): Promise<void> {
  try {
    await fetch("/api/logout", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-dupesift-Request": "1",
      },
      body: JSON.stringify({}),
    });
  } finally {
    setAuthToken("");
    cancelPendingAuthWaits();
  }
}

export async function invokeSafe(
  cmd: string,
  args?: Record<string, unknown>,
  options?: { signal?: AbortSignal },
): Promise<unknown> {

  if (!pingAttempted && !isGateExempt(cmd)) {
    initialPing ??= pingDaemon();
    await initialPing;
  }
  const blocked = gateCommand(cmd, lastPing);
  if (blocked !== null) {
    throw new Error(blocked);
  }

  const resolveSignal = () => {
    const timeoutSignal =
      cmd === "daemon_progress" || cmd === "engine_status" || cmd === "comparison_evidence"
        ? AbortSignal.timeout(15_000)
        : undefined;
    if (options?.signal && timeoutSignal) {
      return AbortSignal.any([options.signal, timeoutSignal]);
    }
    return options?.signal ?? timeoutSignal;
  };

  const request = async (): Promise<Response> => {
    const headers: Record<string, string> = {
      "Content-Type": "application/json",
      "X-dupesift-Request": "1",
    };
    const token = getAuthToken();
    if (token) {
      headers["Authorization"] = `Bearer ${token}`;
    }
    return fetch(`/api/rpc/${cmd}`, {
      method: "POST",
      headers,
      body: JSON.stringify(args ?? {}),

      signal: resolveSignal(),
    });
  };

  if (typeof window !== "undefined") sharedAuthChannel();
  const generationAtRequest = authRestoredGeneration;
  let res = await request();

  if (res.status === 401 && SAFE_READ_COMMANDS.has(cmd) && typeof window !== "undefined") {
    if (authRestoredGeneration === generationAtRequest) {
      await waitForAuthRestoration(options?.signal);
    }
    res = await request();
  }

  for (let attempt = 0; !res.ok; attempt += 1) {
    if (res.status === 401) {
      dispatchAuthRequired();
      throw new Error(t("rpc.auth_required"));
    }

    const parsed = await parseServerErrorResponse(res, { allowPlainTextFallback: true });

    const delay = BUSY_RETRY_DELAYS_MS[attempt];
    if (delay !== undefined && SAFE_READ_COMMANDS.has(cmd) && parsed.code?.startsWith("busy.")) {
      await sleepUnlessAborted(delay, options?.signal);
      res = await request();
      continue;
    }
    const err = new Error(parsed.message ?? `HTTP ${res.status}`);
    if (parsed.code) {
      (err as Error & { code?: string }).code = parsed.code;
    }
    throw err;
  }

  return await res.json();
}

export const BUSY_RETRY_DELAYS_MS = [250, 1000] as const;

function sleepUnlessAborted(ms: number, signal: AbortSignal | undefined): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(signal.reason ?? new DOMException("The operation was aborted.", "AbortError"));
      return;
    }
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", aborted);
      resolve();
    }, ms);
    const aborted = () => {
      clearTimeout(timer);
      reject(signal?.reason ?? new DOMException("The operation was aborted.", "AbortError"));
    };
    signal?.addEventListener("abort", aborted, { once: true });
  });
}

const pendingAuthWaitCancels = new Set<() => void>();

export function cancelPendingAuthWaits(): void {
  for (const cancel of [...pendingAuthWaitCancels]) {
    cancel();
  }
}

function dispatchAuthRequired(): void {
  if (typeof window !== "undefined") {
    window.dispatchEvent(new CustomEvent(AUTH_REQUIRED_EVENT));
  }
}

function waitForAuthRestoration(signal: AbortSignal | undefined): Promise<void> {
  return new Promise((resolve, reject) => {
    const cleanup = () => {
      pendingAuthWaitCancels.delete(aborted);
      window.removeEventListener(AUTH_RESTORED_EVENT, restored);
      signal?.removeEventListener("abort", aborted);
    };
    const restored = () => {
      cleanup();
      resolve();
    };
    const aborted = () => {
      cleanup();
      reject(signal?.reason ?? new DOMException("The operation was aborted.", "AbortError"));
    };
    pendingAuthWaitCancels.add(aborted);
    sharedAuthChannel();
    window.addEventListener(AUTH_RESTORED_EVENT, restored, { once: true });
    signal?.addEventListener("abort", aborted, { once: true });
    if (signal?.aborted) {
      aborted();
      return;
    }
    dispatchAuthRequired();
  });
}

export async function pingDaemon(): Promise<PingResult> {
  try {
    const raw = await invokeSafe("ping_daemon");
    const ping = validatePingVersion("ping_daemon", raw);
    lastPing = interpretPong(ping.protocolVersion, ping.product);
  } catch (err) {
    lastPing = { ok: false, error: String(err) };
  }
  pingAttempted = true;
  return lastPing;
}

export async function revealInFolder(path: string): Promise<void> {
  validateNullResponse("reveal_in_folder", await invokeSafe("reveal_in_folder", { path }));
}

export async function openFolder(path: string): Promise<void> {
  validateNullResponse("open_folder", await invokeSafe("open_folder", { path }));
}

export type { DirectoryEntry, BrowseDirectoryResult };

export async function listDirectories(path?: string): Promise<BrowseDirectoryResult> {
  const raw = await invokeSafe("list_directories", { path });
  const wire = validateBrowseDirectory("list_directories", raw);
  return {
    currentPath: wire.current_path,
    parentPath: wire.parent_path,
    basePath: wire.base_path,
    entries: wire.entries.map((entry) => ({
      name: entry.name,
      path: entry.path,
      hasSubdirs: entry.has_subdirs,
    })),
    exists: wire.exists,
    readable: wire.readable,
    error: wire.error,
    code: wire.code,
    params: wire.params,
  };
}

type WebFolderPickerHandler = (initialPath?: string) => Promise<string | null>;
let webFolderPickerHandler: WebFolderPickerHandler | null = null;

export function registerWebFolderPicker(handler: WebFolderPickerHandler): void {
  webFolderPickerHandler = handler;
}

export async function pickFolder(initialPath?: string): Promise<string | null> {
  return webFolderPickerHandler ? webFolderPickerHandler(initialPath) : null;
}

export async function setPrecisePaused(paused: boolean): Promise<boolean> {
  const raw = await invokeSafe("set_precise_paused", { paused });
  return validatePrecisePaused("set_precise_paused", raw);
}

export async function rescanDirectory(path: string): Promise<string> {
  return validateStringResponse("rescan_directory", await invokeSafe("rescan_directory", { path }));
}

export async function forceRescanDirectory(path: string): Promise<string> {
  return validateStringResponse(
    "force_rescan_directory",
    await invokeSafe("force_rescan_directory", { path }),
  );
}

export type { WireActionResult };

export async function forceRescanPaths(paths: readonly string[]): Promise<WireActionResult[]> {
  if (paths.length === 0) return [];
  const results = validateActionResultArray(
    "force_rescan_paths",
    await invokeSafe("force_rescan_paths", { paths: [...paths] }),
  );
  if (results.length !== paths.length) {
    throw new IpcValidationError("force_rescan_paths", "length", results.length);
  }
  return results;
}

export async function exportDiagnostics(dest: string): Promise<string> {
  return validateStringResponse(
    "export_diagnostics",
    await invokeSafe("export_diagnostics", { dest }),
  );
}

export type RunCommand = "start" | "pause" | "stop" | "reset";

export async function runCommand(command: RunCommand): Promise<string> {
  return validateStringResponse("run_command", await invokeSafe("run_command", { command }));
}

export async function shutdownServer(): Promise<WireShutdownResponse> {
  return validateShutdownResponse("shutdown_server", await invokeSafe("shutdown_server"));
}
