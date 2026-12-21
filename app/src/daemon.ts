
import {
  daemonGateBlockMessage,
  daemonVersionMismatchLabel,
} from "./lib/model/delete-messages";


import { t } from "./lib/i18n";
import { PRODUCT_ID } from "./lib/ipc/validate";

export const EXPECTED_PROTOCOL_VERSION = 72;

/** The `ping_daemon` body a compatible server sends (also used by test mocks). */
export const EXPECTED_PING = { product: PRODUCT_ID, protocol_version: EXPECTED_PROTOCOL_VERSION };

export type PingResult =
  | { ok: true; protocolVersion: number; compatible: boolean; foreignProduct?: string }
  | { ok: false; error: string };


/**
 * `product` is `null` for a pre-handshake dupesift (bare-number ping): never compatible. Another
 * product is reported as `foreignProduct` and blocked.
 */
export function interpretPong(
  protocolVersion: number,
  product: string | null = PRODUCT_ID,
): PingResult {
  const result: PingResult = {
    ok: true,
    protocolVersion,
    compatible: product === PRODUCT_ID && protocolVersion === EXPECTED_PROTOCOL_VERSION,
  };
  if (product !== null && product !== PRODUCT_ID) result.foreignProduct = product;
  return result;
}


export function statusLabel(result: PingResult): string {
  if (!result.ok) {
    return t("daemon.offline");
  }
  if (result.foreignProduct !== undefined) {
    return t("daemon.foreign_product", { product: result.foreignProduct });
  }
  return result.compatible
    ? t("daemon.online", { version: result.protocolVersion })
    : daemonVersionMismatchLabel(result.protocolVersion);
}


export function statusClass(
  result: PingResult,
  attempted = true,
): "status--ok" | "status--pending" | "status--bad" {
  if (!attempted && !result.ok) return "status--pending";
  return result.ok && result.compatible ? "status--ok" : "status--bad";
}


const GATE_EXEMPT_COMMANDS = new Set([
  "ping_daemon",
  "reveal_in_folder",
  "open_folder",
]);


/** 프로토콜 확인 없이 보내도 되는 명령(ping 자신과 로컬 OS 명령). */
export function isGateExempt(cmd: string): boolean {
  return GATE_EXEMPT_COMMANDS.has(cmd);
}

export function gateCommand(cmd: string, last: PingResult): string | null {
  if (!last.ok || last.compatible || isGateExempt(cmd)) {
    return null;
  }
  if (last.foreignProduct !== undefined) {
    return t("daemon.foreign_gate_block", { cmd, product: last.foreignProduct });
  }
  return daemonGateBlockMessage(cmd, last.protocolVersion, EXPECTED_PROTOCOL_VERSION);
}
