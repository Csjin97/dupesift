// 실행: node --test harness/hooks/guard-destructive-git.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  destructiveGitReason,
  modifiedPaths,
  restoredPaths,
  restoreLossReason,
  restoreLostPaths,
} from "./guard-destructive-git.mjs";

test("destructive git commands are flagged", () => {
  for (const cmd of [
    "git push -fu origin main",
    "git.exe push -uf origin main",
    "git push --force origin main",
    "git push -f",
    "git push --force-with-lease",
    "git push origin +main",
    "git push --delete origin main",
    "git push origin :main",
    "git reset --hard HEAD~1",
    "git clean -fd",
    "git clean --force -d",
    "git checkout -- .",
    "git restore .",
    "git checkout -f main",
    "git switch -f main",
    "git switch --discard-changes main",
    "git branch -D old",
    "git branch --delete --force old",
    "git stash clear",
    "cd repo; git reset --hard",
    "git -C ../wt reset --hard",
    "git -c core.x=y push --force",
    "git worktree remove ../wt",
    "git -C D:/repo worktree remove --force x",
    "orca worktree rm --worktree path:C:/w",
  ]) {
    assert.notEqual(destructiveGitReason(cmd), null, cmd);
  }
});

test("normal git usage passes", () => {
  for (const cmd of [
    "git push origin main",
    "git status --short",
    "git checkout -b feature",
    "git checkout -- src/a.rs",
    "git restore --staged src/a.rs",
    "git reset HEAD src/a.rs",
    "git log --format=%f",
    "git branch -d merged",
    "git switch -c codex/x origin/main",
    "git checkout-index -f -a",
    "git checkout-index --all --force",
    "git worktree list",
    "git -C ../wt status --short",
    'git commit -m "docs: git push --force 금지"',
    "git commit -m 'git reset --hard 설명'",
    "git commit -q -F - <<'EOF'\nfix: git branch -D 를 막는다\nEOF\ngit log -1",
  ]) {
    assert.equal(destructiveGitReason(cmd), null, cmd);
  }
});

test("restoredPaths lists working-tree paths a restore would overwrite", () => {
  assert.deepEqual(restoredPaths("git restore src/a.rs"), ["src/a.rs"]);
  assert.deepEqual(restoredPaths("git checkout -- src/a.rs src/b.rs"), ["src/a.rs", "src/b.rs"]);
  assert.deepEqual(restoredPaths("git -C ../wt restore -s HEAD~1 f.rs"), ["f.rs"]);
  assert.deepEqual(restoredPaths("git restore --staged --worktree a"), ["a"]);
  assert.deepEqual(restoredPaths("git restore --staged src/a.rs"), []);
  assert.deepEqual(restoredPaths("git checkout src/a.rs"), ["src/a.rs"]);
  assert.deepEqual(restoredPaths("git checkout HEAD src/a.rs"), ["src/a.rs"]);
  assert.deepEqual(restoredPaths("git checkout src/a.rs src/b.rs"), ["src/a.rs", "src/b.rs"]);
  assert.deepEqual(restoredPaths("git checkout -b main"), []);
  assert.deepEqual(restoredPaths("git checkout-index -f -a"), []);
  assert.deepEqual(restoredPaths("git restore docs/test-runs"), []);
  assert.deepEqual(restoredPaths('git commit -m "git restore a"'), []);
});

test("modifiedPaths reports only files with unstaged edits", () => {
  const dir = mkdtempSync(join(tmpdir(), "guard-restore-"));
  try {
    const run = (...args) => execFileSync("git", args, { cwd: dir });
    run("init", "-q");
    run("config", "user.email", "t@example.invalid");
    run("config", "user.name", "t");
    writeFileSync(join(dir, "a.txt"), "1");
    writeFileSync(join(dir, "b.txt"), "1");
    run("add", ".");
    run("commit", "-qm", "init");
    writeFileSync(join(dir, "a.txt"), "2");
    assert.deepEqual(modifiedPaths(dir, ["a.txt", "b.txt"]), ["a.txt"]);
    assert.deepEqual(modifiedPaths(dir, ["b.txt"]), []);
    run("add", "a.txt");
    assert.deepEqual(modifiedPaths(dir, ["a.txt"]), []);
    assert.deepEqual(modifiedPaths(dir, ["a.txt"], true), ["a.txt"]);
    for (const command of ["git restore --staged --worktree a.txt", "git checkout HEAD a.txt"]) {
      const result = spawnSync(process.execPath, [fileURLToPath(new URL("./guard-destructive-git.mjs", import.meta.url))], {
        input: JSON.stringify({ tool_name: "Bash", cwd: dir, tool_input: { command } }),
        encoding: "utf8",
      });
      assert.equal(JSON.parse(result.stdout).hookSpecificOutput.permissionDecision, "deny", command);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

// Antigravity (agy-hook.mjs) calls restoreLossReason with the session cwd; `git -C <dir>` must be
// inspected in <dir>, not in that cwd, or an edited file elsewhere is restored without a warning.
test("restoreLossReason inspects the git -C directory, not the caller cwd", () => {
  const dir = mkdtempSync(join(tmpdir(), "guard-restore-c-"));
  const elsewhere = mkdtempSync(join(tmpdir(), "guard-restore-cwd-"));
  try {
    const run = (...args) => execFileSync("git", args, { cwd: dir });
    run("init", "-q");
    run("config", "user.email", "t@example.invalid");
    run("config", "user.name", "t");
    writeFileSync(join(dir, "a.txt"), "1");
    run("add", ".");
    run("commit", "-qm", "init");
    writeFileSync(join(dir, "a.txt"), "2");
    const command = `git -C "${dir.replace(/\\/g, "/")}" restore a.txt`;
    assert.deepEqual(restoreLostPaths(command, elsewhere), ["a.txt"]);
    assert.match(restoreLossReason(command, elsewhere) ?? "", /a\.txt/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
    rmSync(elsewhere, { recursive: true, force: true });
  }
});

test("failed Git inspection denies restore instead of assuming clean paths", () => {
  const dir = mkdtempSync(join(tmpdir(), "guard-no-repo-"));
  try {
    const result = spawnSync(process.execPath, [fileURLToPath(new URL("./guard-destructive-git.mjs", import.meta.url))], {
      input: JSON.stringify({ tool_name: "Bash", cwd: dir, tool_input: { command: "git restore a.txt" } }),
      // TMP가 저장소 하위 경로여도 상위 .git으로 올라가지 않게 ceiling을 건다.
      env: { ...process.env, GIT_CEILING_DIRECTORIES: tmpdir() },
      encoding: "utf8",
    });
    assert.equal(result.status, 0);
    const output = JSON.parse(result.stdout).hookSpecificOutput;
    assert.equal(output.permissionDecision, "deny");
    assert.match(output.permissionDecisionReason, /git diff/i);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
