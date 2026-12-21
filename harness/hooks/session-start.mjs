import { execSync } from "node:child_process";
import { existsSync, readFileSync, realpathSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { runningHeavyProcesses } from "./guard-heavy-build.mjs";

// 세션 시작 때 작업 트리 상태와 실행 중인 빌드를 사실로 알린다(AGENTS.md: 시작할 때 git status를 확인하고
// 사용자의 변경을 보존한다, 무거운 빌드는 한 번에 하나만). 실패해도 세션을 막지 않는다.
function run(cmd) {
  try {
    return execSync(cmd, { encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "ignore"] }).trim();
  } catch {
    return null;
  }
}

export function sessionContext() {
  const lines = [];
  const status = run("git status --short --branch");
  if (status !== null) {
    const entries = status.split(/\r?\n/);
    const shown = entries.slice(0, 15);
    lines.push(`git 작업 트리(${entries.length - 1}개 변경):`, ...shown);
    if (entries.length > shown.length) {
      lines.push(`... 외 ${entries.length - shown.length}줄`);
    }
  }
  const busy = runningHeavyProcesses(["dupesift-server.exe", "ffmpeg.exe"]);
  if (busy.length > 0) {
    lines.push(`실행 중인 빌드·평가 프로세스: ${busy.join(", ")}`);
  }
  lines.push(...vaultSummary(findVault()));
  return lines.join("\n");
}

const DASHBOARD = "dupesift/dupesift.md";
const PITFALLS = "dupesift/04-Troubleshooting/Known-Pitfalls-And-Fixes.md";

// Vault root: DUPESIFT_VAULT_DIR, else the Obsidian vault list entry that holds the dashboard.
// The repo never stores the personal path.
export function findVault(env = process.env) {
  if (env.DUPESIFT_VAULT_DIR) return env.DUPESIFT_VAULT_DIR;
  const configDir =
    process.platform === "win32"
      ? join(env.APPDATA ?? "", "obsidian")
      : process.platform === "darwin"
        ? join(homedir(), "Library/Application Support/obsidian")
        : join(env.XDG_CONFIG_HOME ?? join(homedir(), ".config"), "obsidian");
  try {
    const { vaults } = JSON.parse(readFileSync(join(configDir, "obsidian.json"), "utf8"));
    return Object.values(vaults ?? {}).map((v) => v.path).find((p) => p && existsSync(join(p, DASHBOARD))) ?? null;
  } catch {
    return null;
  }
}

// Pitfall headings only: one short line each, all of them, since the old ones are the most general.
// The dashboard is read on demand (AGENTS.md), not injected every session.
export function vaultSummary(vaultDir) {
  if (!vaultDir) return [];
  let text = "";
  try {
    text = readFileSync(join(vaultDir, PITFALLS), "utf8");
  } catch {
    return [];
  }
  const pitfalls = [...text.matchAll(/^## (.+)$/gm)].map((m) => `- ${m[1].trim()}`);
  return pitfalls.length ? [`알려진 함정(볼트 ${PITFALLS}):`, ...pitfalls] : [];
}

const invokedDirectly = (() => {
  try {
    return realpathSync(process.argv[1] ?? "") === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
})();
if (invokedDirectly) {
  const context = sessionContext();
  if (context) {
    process.stdout.write(
      JSON.stringify({ hookSpecificOutput: { hookEventName: "SessionStart", additionalContext: context } }),
    );
  }
  process.exit(0);
}
