import { IpcValidationError } from "../ipc/validate";
import { fileName } from "../model/format";
import { t, type TranslationKey, type TranslationParams } from "../i18n";

export type Severity = "error" | "warning" | "info";

export interface NormalizedError {
  message: string;
  severity: Severity;
  messageKey?: TranslationKey;
  messageParams?: TranslationParams;
}

const PATH_RE =
  /[A-Za-z]:[\\\/][^\s"',;)[\]]*|\\\\[^\s"',;)[\]]+|\/(?:home|Users|mnt|var|tmp|opt|data|srv)\/[^\s"',;)[\]]*/g;

function redactPaths(msg: string): string {
  return msg.replace(PATH_RE, (match) => {
    const name = fileName(match);
    return name.length > 0 ? name : t("error.path_redacted");
  });
}

export function normalizeError(input: unknown): NormalizedError {
  if (
    typeof PromiseRejectionEvent !== "undefined" &&
    input instanceof PromiseRejectionEvent
  ) {
    return normalizeError(input.reason);
  }

  if (input instanceof IpcValidationError) {
    const messageParams = { field: input.field };
    return {
      message: t("error.ipc_validation", messageParams),
      messageKey: "error.ipc_validation",
      messageParams,
      severity: "warning",
    };
  }

  if (input == null) {
    return {
      message: t("common.unknown_error"),
      messageKey: "common.unknown_error",
      severity: "error",
    };
  }

  if (input instanceof Error) {
    return { message: redactPaths(input.message), severity: "error" };
  }

  if (typeof input === "string") {
    const trimmed = input.trim();
    if (trimmed.length === 0) {
      return {
        message: t("common.unknown_error"),
        messageKey: "common.unknown_error",
        severity: "error",
      };
    }
    return {
      message: redactPaths(trimmed),
      severity: "error",
    };
  }

  return { message: redactPaths(String(input)), severity: "error" };
}
