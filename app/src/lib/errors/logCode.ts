import { IpcValidationError } from "../ipc/validate";
import { BootstrapError } from "../ipc/bootstrap";

/**
 * A short, path-free code for an error, for console logs. Logging the error object itself serialized its
 * message and stack (which can hold file paths) and, in the dev server, forwarded all of it on every retry.
 */
export function errorCode(err: unknown): string {
  if (err instanceof IpcValidationError) return `ipc:${err.command}.${err.field}`;
  if (err instanceof BootstrapError) return `http:${err.status}${err.code ? `:${err.code}` : ""}`;
  if (err instanceof Error) {
    const code = (err as { code?: unknown }).code;
    return typeof code === "string" ? code : err.name;
  }
  return typeof err;
}

/** `console.warn("<event>: <code>")` — the event names what failed, the code why. */
export function warnCode(event: string, err: unknown): void {
  console.warn(`${event}: ${errorCode(err)}`);
}
