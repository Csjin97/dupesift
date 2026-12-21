// 실행: node --test harness/hooks/agy-hook.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { handle } from "./agy-hook.mjs";

const pre = (CommandLine, busy = []) =>
  handle("pre", { toolCall: { name: "run_command", args: { CommandLine } } }, { runningHeavyProcesses: () => busy });

test("destructive git is denied", () => {
  assert.equal(pre("git reset --hard HEAD~1").decision, "deny");
  assert.deepEqual(pre("git status"), { decision: "allow" });
});

test("restoring an uncommitted source file is denied", () => {
  const root = mkdtempSync(join(tmpdir(), "dupesift-agy-hook-"));
  try {
    execFileSync("git", ["init", "-q"], { cwd: root });
    execFileSync("git", ["config", "user.email", "test@example.invalid"], { cwd: root });
    execFileSync("git", ["config", "user.name", "Test"], { cwd: root });
    mkdirSync(join(root, "src"));
    writeFileSync(join(root, "src", "lib.rs"), "committed\n");
    execFileSync("git", ["add", "src/lib.rs"], { cwd: root });
    execFileSync("git", ["commit", "-qm", "baseline"], { cwd: root });
    writeFileSync(join(root, "src", "lib.rs"), "uncommitted\n");
    const result = handle(
      "pre",
      { cwd: root, toolCall: { name: "run_command", args: { CommandLine: "git restore src/lib.rs" } } },
      { runningHeavyProcesses: () => [] },
    );
    assert.equal(result.decision, "deny");
    assert.match(result.reason, /src\/lib\.rs/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("heavy build is denied only while another build runs", () => {
  assert.deepEqual(pre("cargo test -p dupesift-db"), { decision: "allow" });
  assert.equal(pre("cargo test -p dupesift-db", ["cargo.exe"]).decision, "deny");
  assert.deepEqual(pre("cargo fmt --all", ["cargo.exe"]), { decision: "allow" });
});

test("post edit formats only rust files for both Path and TargetFile args", () => {
  const seen = [];
  const deps = { rustfmt: (files) => seen.push(...files) };
  handle("post", { toolCall: { name: "edit_file", args: { Path: "D:/repo/src/main.rs" } } }, deps);
  handle("post", { toolCall: { name: "write_file", args: { Path: "D:/repo/src/lib.rs" } } }, deps);
  handle("post", { toolCall: { args: { TargetFile: "D:/repo/README.md" } } }, deps);
  assert.deepEqual(seen, ["D:/repo/src/main.rs", "D:/repo/src/lib.rs", "D:/repo/README.md"]);
});

test("session start injects context as system message", () => {
  const out = handle("start", {}, { sessionContext: () => "git 작업 트리(0개 변경):" });
  assert.equal(out.injectSteps[0].systemMessage.systemMessage, "git 작업 트리(0개 변경):");
  assert.deepEqual(handle("start", {}, { sessionContext: () => "" }), {});
});
