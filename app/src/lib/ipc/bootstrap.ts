import { t } from "../i18n";
import { parseServerErrorResponse } from "./error-response";
import { getAuthToken } from "./rpc";
import {
  IpcValidationError,
  validateBackupList,
  validateBootstrapState,
  validateCancelRestoreResult,
  validateDbLocationResult,
  validateRestorePreview,
  validateRestoreRequestResult,
  type WireBackupList,
  type WireBootstrapPhase,
  type WireBootstrapState,
  type WireCancelRestoreResult,
  type WireDbLocationResult,
  type WireRestorePreview,
  type WireRestoreRequestResult,
} from "./validate";

export type DbLocationResult = WireDbLocationResult;

export type BootstrapPhase = WireBootstrapPhase;
export type BootstrapState = WireBootstrapState;
export class BootstrapError extends Error {
  constructor(public status: number, message?: string, public code?: string, public params?: Record<string, string>) { super(message ?? t("bootstrap.request_failed")); }
}

// 일반 RPC 준비 여부와 독립적으로 인증한다. 변경 요청은 자동 재전송하지 않는다.
export async function bootstrapRequest(action: "state" | "decide" | "retry" | "shutdown", signal: AbortSignal, body?: object, token = getAuthToken()): Promise<BootstrapState | null> {
  const response = await fetch(`/api/bootstrap/${action}`, {
    method: action === "state" ? "GET" : "POST",
    headers: {
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      ...(body ? { "Content-Type": "application/json" } : {}),
      "X-dupesift-Request": "1",
    },
    body: body ? JSON.stringify(body) : undefined,
    signal,
  });
  if (!response.ok) {
    const parsed = await parseServerErrorResponse(response);
    throw new BootstrapError(response.status, parsed.message, parsed.code, parsed.params);
  }
  if (action !== "state") return null;
  return parseBootstrapJson(response, validateBootstrapState, "bootstrap/state");
}

/**
 * Inspects or saves a database location (`inspect` changes nothing; `select` saves it for the next
 * start). Never resent automatically.
 */
export async function dbLocationRequest(
  action: "inspect" | "select",
  path: string,
  signal: AbortSignal,
  token = getAuthToken(),
): Promise<DbLocationResult> {
  const response = await fetch(`/api/bootstrap/db-location/${action}`, {
    method: "POST",
    headers: {
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      "Content-Type": "application/json",
      "X-dupesift-Request": "1",
    },
    body: JSON.stringify({ path }),
    signal,
  });
  if (!response.ok) {
    const parsed = await parseServerErrorResponse(response);
    throw new BootstrapError(response.status, parsed.message, parsed.code, parsed.params);
  }
  return parseBootstrapJson(response, validateDbLocationResult, `bootstrap/db-location/${action}`);
}

export async function backupsListRequest(
  signal: AbortSignal,
  token = getAuthToken(),
): Promise<WireBackupList> {
  const response = await fetch("/api/bootstrap/backups", {
    method: "GET",
    headers: {
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      "X-dupesift-Request": "1",
    },
    signal,
  });
  if (!response.ok) {
    const parsed = await parseServerErrorResponse(response);
    throw new BootstrapError(response.status, parsed.message, parsed.code, parsed.params);
  }
  return parseBootstrapJson(response, validateBackupList, "bootstrap/backups");
}

export async function backupPreviewRequest(
  name: string,
  signal: AbortSignal,
  token = getAuthToken(),
): Promise<WireRestorePreview> {
  const response = await fetch("/api/bootstrap/backups/preview", {
    method: "POST",
    headers: {
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      "Content-Type": "application/json",
      "X-dupesift-Request": "1",
    },
    body: JSON.stringify({ name }),
    signal,
  });
  if (!response.ok) {
    const parsed = await parseServerErrorResponse(response);
    throw new BootstrapError(response.status, parsed.message, parsed.code, parsed.params);
  }
  return parseBootstrapJson(response, validateRestorePreview, "bootstrap/backups/preview");
}

export async function backupRestoreRequest(
  name: string,
  acceptLostUndo: boolean,
  signal: AbortSignal,
  token = getAuthToken(),
): Promise<WireRestoreRequestResult> {
  const response = await fetch("/api/bootstrap/backups/restore", {
    method: "POST",
    headers: {
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      "Content-Type": "application/json",
      "X-dupesift-Request": "1",
    },
    body: JSON.stringify({ name, accept_lost_undo: acceptLostUndo }),
    signal,
  });
  if (!response.ok) {
    const parsed = await parseServerErrorResponse(response);
    throw new BootstrapError(response.status, parsed.message, parsed.code, parsed.params);
  }
  return parseBootstrapJson(response, validateRestoreRequestResult, "bootstrap/backups/restore");
}

export async function backupCancelRestoreRequest(
  signal: AbortSignal,
  token = getAuthToken(),
): Promise<WireCancelRestoreResult> {
  const response = await fetch("/api/bootstrap/backups/cancel", {
    method: "POST",
    headers: {
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
      "X-dupesift-Request": "1",
    },
    signal,
  });
  if (!response.ok) {
    const parsed = await parseServerErrorResponse(response);
    throw new BootstrapError(response.status, parsed.message, parsed.code, parsed.params);
  }
  return parseBootstrapJson(response, validateCancelRestoreResult, "bootstrap/backups/cancel");
}

async function parseBootstrapJson<T>(
  response: Response,
  validate: (cmd: string, raw: unknown) => T,
  cmd: string,
): Promise<T> {
  const value: unknown = await response.json();
  try {
    return validate(cmd, value);
  } catch (err) {
    if (err instanceof IpcValidationError) {
      throw new Error(t("bootstrap.invalid_response"));
    }
    throw err;
  }
}
