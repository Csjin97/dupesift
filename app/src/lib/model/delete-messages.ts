import { t, type TranslationKey } from "../i18n";

export type DeleteRejectCode =
  | "NONE_SELECTED"
  | "UNKNOWN_MEMBER"
  | "DELETE_ALL"
  | "BEST_UNCONFIRMED"
  | "CROSS_VOLUME"
  | "SYMLINK_PRIVILEGE"
  | "FS_UNSUPPORTED"
  | "NOT_REDOWNLOADED"
  | "LINK_REPLACE_FAILED";

export type DeleteWarnCode = "DELETE_BEST" | "PERMANENT";

const REJECT_KEY_MAP: Record<DeleteRejectCode, TranslationKey> = {
  NONE_SELECTED: "delete_messages.none_selected",
  UNKNOWN_MEMBER: "delete_messages.unknown_member",
  DELETE_ALL: "delete_messages.delete_all",
  BEST_UNCONFIRMED: "delete_messages.best_unconfirmed",
  CROSS_VOLUME: "delete_messages.cross_volume",
  SYMLINK_PRIVILEGE: "delete_messages.symlink_privilege",
  FS_UNSUPPORTED: "delete_messages.fs_unsupported",
  NOT_REDOWNLOADED: "delete_messages.not_redownloaded",
  LINK_REPLACE_FAILED: "delete_messages.link_replace_failed",
};

const WARN_KEY_MAP: Record<DeleteWarnCode, TranslationKey> = {
  DELETE_BEST: "delete_messages.delete_best",
  PERMANENT: "delete_messages.permanent",
};

export function deleteRejectedFallback(): string {
  return t("delete_messages.delete_rejected_fallback");
}

export function rejectMessage(code: DeleteRejectCode): string {
  return t(REJECT_KEY_MAP[code]);
}

export function warnMessage(code: DeleteWarnCode): string {
  return t(WARN_KEY_MAP[code]);
}

function isRejectCode(code: string): code is DeleteRejectCode {
  return code in REJECT_KEY_MAP;
}

export function wireRejectMessage(code: string): string | null {
  return isRejectCode(code) ? rejectMessage(code) : null;
}

export function daemonVersionMismatchLabel(daemonVersion: number): string {
  return t("delete_messages.version_mismatch_label", { version: daemonVersion });
}

export function daemonGateBlockMessage(
  cmd: string,
  daemonVersion: number,
  appVersion: number,
): string {
  return t("delete_messages.gate_block", {
    cmd,
    daemonVersion,
    appVersion,
  });
}
