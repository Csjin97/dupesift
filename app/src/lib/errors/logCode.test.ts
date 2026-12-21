import { describe, expect, it } from "vitest";
import { errorCode } from "./logCode";
import { IpcValidationError } from "../ipc/validate";
import { BootstrapError } from "../ipc/bootstrap";

describe("errorCode", () => {
  it("keeps only the command and field of an IPC validation error", () => {
    expect(errorCode(new IpcValidationError("list_clusters", "members", null))).toBe("ipc:list_clusters.members");
  });

  it("keeps the HTTP status and server code", () => {
    expect(errorCode(new BootstrapError(401, "x", "AUTH_REQUIRED"))).toBe("http:401:AUTH_REQUIRED");
    expect(errorCode(new BootstrapError(503))).toBe("http:503");
  });

  it("never includes the message, so paths in it do not reach the log", () => {
    const err = new Error("cannot open D:\\Videos\\private\\clip.mp4");
    expect(errorCode(err)).toBe("Error");
    expect(errorCode(Object.assign(new Error("x"), { code: "ENOENT" }))).toBe("ENOENT");
  });

  it("names non-Error values by type", () => {
    expect(errorCode("boom")).toBe("string");
    expect(errorCode(undefined)).toBe("undefined");
  });
});
