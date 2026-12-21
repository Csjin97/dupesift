import { IpcValidationError } from "../ipc/validate";
import { BootstrapError } from "../ipc/bootstrap";

export function errorCode(err: unknown): string {
  if (err instanceof IpcValidationError) return `ipc:${err.command}.${err.field}`;
  if (err instanceof BootstrapError) return `http:${err.status}${err.code ? `:${err.code}` : ""}`;
  if (err instanceof Error) {
    const code = (err as { code?: unknown }).code;
    return typeof code === "string" ? code : err.name;
  }
  return typeof err;
}

export function warnCode(event: string, err: unknown): void {
  console.warn(`${event}: ${errorCode(err)}`);
}
