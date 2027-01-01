import { spawnSync } from "node:child_process";
import { readFileSync, realpathSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { stripLiterals } from "./shell-literals.mjs";

// 되돌리기 어려운 git 작업을 막는다(AGENTS.md: 사용자의 변경을 보존한다). Bash와 PowerShell 모두 본다.
// `git -C <경로>`·`-c 키=값`·`--git-dir=...` 같은 전역 옵션을 앞에 붙여도 같은 하위 명령으로 본다.
const GIT = String.raw`\bgit(?:\.exe)?(?:\s+(?:-C|-c)\s+\S+|\s+--[\w-]+(?:=\S+)?)*\s+`;
const ARGS = String.raw`\b[^\n;|&]*`;
const git = (body) => new RegExp(GIT + body);

const DANGEROUS_PATTERNS = [
  {
    re: git(String.raw`push${ARGS}(?:--force(?:-with-lease)?\b|--mirror\b|\s-[a-zA-Z]*f[a-zA-Z]*\b|\s\+\S)`),
    why: "강제 push",
  },
  { re: git(String.raw`push${ARGS}(?:--delete\b|(?:^|\s)-d\b|\s:\S)`), why: "원격 브랜치 삭제" },
  { re: git(String.raw`reset${ARGS}--hard\b`), why: "git reset --hard" },
  { re: git(String.raw`clean${ARGS}(?:\s-[a-zA-Z]*f|--force\b)`), why: "git clean -f" },
  { re: git(String.raw`(?:checkout|restore)(?![-\w])\s+(?:--\s+)?\.(?:\s|$|[;|&])`), why: "작업 트리 변경 전체 폐기" },
  {
    re: git(String.raw`(?:checkout|switch)(?![-\w])${ARGS}(?:\s-f\b|--force\b|--discard-changes\b)`),
    why: "작업 트리 변경 강제 폐기",
  },
  { re: git(String.raw`branch${ARGS}(?:\s-D\b|--delete${ARGS}--force\b|--force${ARGS}--delete\b)`), why: "브랜치 강제 삭제" },
  { re: git(String.raw`stash\s+(?:drop|clear)\b`), why: "stash 삭제" },
  // 2026-10-23: 링크(junction)가 있는 worktree를 지우자 삭제가 링크를 따라가 main의 FFmpeg 번들이 비었다.
  // worktree 삭제는 링크를 확인한 뒤 사용자가 실행한다(harness/orchestration.md).
  { re: git(String.raw`worktree\s+(?:remove|rm)\b`), why: "worktree 삭제(링크를 따라 원본을 지울 수 있음)" },
  { re: /\borca\s+worktree\s+rm\b/, why: "worktree 삭제(링크를 따라 원본을 지울 수 있음)" },
];

export function destructiveGitReason(command) {
  // 커밋 메시지 같은 따옴표 문자열과 heredoc 본문 안의 글자는 명령이 아니다.
  const code = stripLiterals(command);
  return DANGEROUS_PATTERNS.find((p) => p.re.test(code))?.why ?? null;
}

// `git restore <paths>` / `git checkout -- <paths>` discard the working-tree edits of those paths.
// 2026-10-30: an agent restored four modified files to undo PowerShell encoding damage and lost its
// uncommitted implementation. Restoring a path must preserve every edit the command would discard.
// Runner output under docs/test-runs/ is exempt (the test runner rewrites it on every run).
const RESTORE = new RegExp(GIT + String.raw`(restore|checkout)(?![-\w])([^\n;|&]*)`);

function checkoutHasSource(args, cwd) {
  const sep = args.indexOf("--");
  if (sep >= 0) return sep > 0;
  return args.length > 1 && spawnSync("git", ["rev-parse", "--verify", "--quiet", `${args[0]}^{tree}`], { cwd }).status === 0;
}

export function restoredPaths(command, cwd = process.cwd()) {
  const m = RESTORE.exec(stripLiterals(command));
  if (!m) return [];
  const args = m[2].trim().split(/\s+/).filter(Boolean);
  let paths;
  if (m[1] === "checkout") {
    const sep = args.indexOf("--");
    if (sep >= 0) paths = args.slice(sep + 1);
    else {
      if (args.some((a) => a.startsWith("-"))) return [];
      paths = checkoutHasSource(args, cwd) ? args.slice(1) : args;
    }
  } else {
    const staged = args.includes("--staged") || args.includes("-S");
    const worktree = args.includes("--worktree") || args.includes("-W");
    if (staged && !worktree) return [];
    paths = [];
    for (let i = 0; i < args.length; i++) {
      const a = args[i];
      if (a === "-s" || a === "--source") i++;
      else if (a !== "--" && !a.startsWith("-")) paths.push(a);
    }
  }
  return paths.filter((p) => !p.replace(/\\/g, "/").replace(/^\.\//, "").startsWith("docs/test-runs"));
}

/** Paths whose edits would be discarded, comparing HEAD when the index is overwritten too. */
export function modifiedPaths(cwd, paths, includeStaged = false) {
  if (paths.length === 0) return [];
  const r = spawnSync("git", ["diff", ...(includeStaged ? ["HEAD"] : []), "--name-only", "--", ...paths], { cwd, encoding: "utf8" });
  if (r.status !== 0) throw new Error("Cannot verify local edits: git diff failed; restore denied.");
  return r.stdout.split("\n").filter(Boolean);
}

/**
 * Paths with uncommitted edits that a `git restore`/`checkout` in `command` would discard.
 * Shared by the Claude/Codex hook (main) and Antigravity (agy-hook.mjs) so both honour `git -C <dir>`.
 */
export function restoreLostPaths(command, cwd = process.cwd()) {
  const restore = RESTORE.exec(stripLiterals(command));
  if (!restore) return [];
  const args = restore[2].trim().split(/\s+/).filter(Boolean);
  const dir = gitDir(command, cwd);
  const includeStaged = restore[1] === "checkout"
    ? checkoutHasSource(args, dir)
    : args.includes("--staged") || args.includes("-S");
  return modifiedPaths(dir, restoredPaths(command, dir), includeStaged);
}

export function restoreLossReason(command, cwd = process.cwd()) {
  const lost = restoreLostPaths(command, cwd);
  return lost.length > 0
    ? `Uncommitted changes would be discarded: ${lost.join(", ")}. Save a patch or preserve the needed edits before restoring.`
    : null;
}

function gitDir(command, fallback) {
  const m = /\bgit\s+-C\s+("[^"]+"|'[^']+'|\S+)/.exec(command);
  return m ? m[1].replace(/^["']|["']$/g, "") : fallback;
}

function deny(reason) {
  process.stdout.write(
    JSON.stringify({
      hookSpecificOutput: {
        hookEventName: "PreToolUse",
        permissionDecision: "deny",
        permissionDecisionReason: reason,
      },
    }),
  );
  process.exit(0);
}

function main() {
  let input;
  try {
    input = JSON.parse(readFileSync(0, "utf8"));
  } catch {
    process.exit(0);
  }
  if (input?.tool_name !== "Bash" && input?.tool_name !== "PowerShell") {
    process.exit(0);
  }
  const command = input?.tool_input?.command ?? "";
  const why = destructiveGitReason(command);
  if (why) {
    deny(
      `파괴적 git 작업(${why})은 이 저장소에서 hook으로 차단된다. ` +
        "정말 필요하면 사용자에게 직접 실행을 요청한다.",
    );
  }
  let lost;
  try {
    lost = restoreLostPaths(command, input?.cwd ?? process.cwd());
  } catch (error) {
    deny(error.message);
  }
  if (lost.length > 0) {
    deny(
      `커밋하지 않은 수정이 있는 파일을 되돌리려 한다: ${lost.join(", ")}. ` +
        "수정이 사라진다. 먼저 `git diff -- <파일> > <백업.patch>`로 저장하거나 apply_patch로 필요한 부분만 고친다.",
    );
  }
  process.exit(0);
}

const invokedDirectly = (() => {
  try {
    return realpathSync(process.argv[1] ?? "") === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
})();
if (invokedDirectly) {
  main();
}
