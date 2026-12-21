import { readFileSync, realpathSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { destructiveGitReason, restoreLossReason } from "./guard-destructive-git.mjs";
import { isHeavyBuildCommand, runningHeavyProcesses } from "./guard-heavy-build.mjs";
import { sessionContext } from "./session-start.mjs";
import { formatRustFiles } from "./post-edit-rustfmt.mjs";

// Antigravity 훅 입출력을 harness/hooks의 판정 함수에 잇는다. 판정 규칙은 그쪽 한 곳에만 둔다.
// 입력: { toolCall: { name, args } }, 출력: PreToolUse는 { decision, reason }, SessionStart는 { injectSteps }.
// Antigravity의 PostToolUse는 문맥을 덧붙일 수 없어 post-edit-reminders는 잇지 않는다.
// Antigravity는 PreToolUse 응답에 decision이 없으면 허용으로 보지 않으므로 기본값은 명시적 allow다.
export function handle(event, input, deps = { runningHeavyProcesses, sessionContext, rustfmt: formatRustFiles }) {
  if (event === "pre") {
    const command = input?.toolCall?.args?.CommandLine ?? "";
    const why = destructiveGitReason(command);
    if (why) {
      return {
        decision: "deny",
        reason: `파괴적 git 작업(${why})은 이 저장소에서 hook으로 차단된다. 정말 필요하면 사용자에게 직접 실행을 요청한다.`,
      };
    }
    try {
      const loss = restoreLossReason(command, input?.cwd ?? process.cwd());
      if (loss) return { decision: "deny", reason: loss };
    } catch (error) {
      return { decision: "deny", reason: error.message };
    }
    if (isHeavyBuildCommand(command)) {
      const found = deps.runningHeavyProcesses();
      if (found.length > 0) {
        return {
          decision: "deny",
          reason:
            `이미 실행 중인 빌드/링크 프로세스가 있다(${found.join(", ")}). ` +
            "AGENTS.md 규칙상 무거운 빌드·테스트는 한 번에 하나만 실행한다. 끝나기를 기다리거나 빌드가 필요 없는 일을 먼저 한다.",
        };
      }
    }
    return { decision: "allow" };
  }
  if (event === "post") {
    const file = input?.toolCall?.args?.Path ?? input?.toolCall?.args?.TargetFile ?? "";
    deps.rustfmt([file]);
    return {};
  }
  if (event === "start") {
    const context = deps.sessionContext();
    return context ? { injectSteps: [{ systemMessage: { systemMessage: context } }] } : {};
  }
  return {};
}

const invokedDirectly = (() => {
  try {
    return realpathSync(process.argv[1] ?? "") === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
})();
// 저장소 루트에서 실행되면 이 파일이, .agents에서 실행되면 .agents/harness/hooks의 연결부가 부른다.
export function runCli() {
  const event = process.argv[2];
  let input = {};
  try {
    input = JSON.parse(readFileSync(0, "utf8"));
  } catch {}
  try {
    process.stdout.write(JSON.stringify(handle(event, input)));
  } catch (error) {
    // PreToolUse에서 예기치 않은 오류가 나면 차단(fail-closed), 나머지 훅은 빈 객체로 통과한다.
    const fallback =
      event === "pre"
        ? { decision: "deny", reason: `agy-hook 실행 오류: ${error?.message ?? error}` }
        : {};
    process.stdout.write(JSON.stringify(fallback));
  }
  process.exit(0);
}

if (invokedDirectly) {
  runCli();
}
