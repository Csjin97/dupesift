import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

// GitHub Copilot CLI runs the hooks of .claude/settings.json too, through PowerShell on Windows and
// without CLAUDE_PROJECT_DIR. A path built from that variable resolved to C:\harness\... there, the
// hook failed, and Copilot treats a failing preToolUse hook as a deny, so every shell call was
// blocked. Codex hooks (.codex/hooks.json) can also run from a subdirectory, so both configs must
// resolve the repository root via git rev-parse --show-toplevel.
for (const relPath of ["../../.claude/settings.json", "../../.codex/hooks.json"]) {
  test(`${relPath.replace("../../", "")} hooks resolve the repo root without env vars or cwd assumptions`, () => {
    const settings = JSON.parse(readFileSync(fileURLToPath(new URL(relPath, import.meta.url)), "utf8"));
    const commands = Object.values(settings.hooks)
      .flat()
      .flatMap((group) => group.hooks)
      .map((hook) => hook.command);
    assert.ok(commands.length > 0);
    for (const command of commands) {
      assert.doesNotMatch(command, /CLAUDE_PROJECT_DIR/, command);
      assert.match(command, /^node "\$\(git rev-parse --show-toplevel\)\/harness\/hooks\/[\w-]+\.mjs"$/, command);
    }
  });
}

// Antigravity runs hook commands from .agents/, so .agents/hooks.json uses a relative path that lands
// on the .agents/harness/hooks/agy-hook.mjs shim, which forwards to harness/hooks/agy-hook.mjs.
test(".agents/hooks.json hooks reach agy-hook.mjs through the .agents shim", () => {
  const config = JSON.parse(readFileSync(fileURLToPath(new URL("../../.agents/hooks.json", import.meta.url)), "utf8"));
  const commands = Object.values(config)
    .flatMap((events) => Object.values(events).flat())
    .flatMap((entry) => entry.hooks ?? [entry])
    .map((hook) => hook.command);
  assert.ok(commands.length > 0);
  for (const command of commands) {
    assert.match(command, /^node harness\/hooks\/agy-hook\.mjs (?:start|pre|post)$/, command);
  }
  const shimUrl = new URL("../../.agents/harness/hooks/agy-hook.mjs", import.meta.url);
  const shim = readFileSync(fileURLToPath(shimUrl), "utf8");
  const target = /from "([^"]+)"/.exec(shim)?.[1];
  assert.ok(target, "shim must import the real hook");
  assert.equal(
    fileURLToPath(new URL(target, shimUrl)),
    fileURLToPath(new URL("./agy-hook.mjs", import.meta.url)),
  );
});
