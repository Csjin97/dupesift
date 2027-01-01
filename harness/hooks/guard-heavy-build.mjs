import { readFileSync, realpathSync } from "node:fs";
import { execSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { stripHeredocs } from "./shell-literals.mjs";

// AGENTS.md 규칙: cargo build/test/check/clippy/run/bench 같은 무거운 컴파일은 한 번에 하나만 실행한다.
// 여러 개를 겹쳐 띄우면 rustc·링커가 CPU·메모리를 과점유해 이 저장소의 개발 PC가 멈춘 적이 있다.
//
// 실제 cargo 호출 위치만 본다. 명령 문자열 어디에든 `test`·`check`가 있으면 막던 이전 방식은
// heredoc·스크립트 본문의 단어까지 잡아 `cargo fmt`만 하는 명령도 막았다. 명령 위치는 줄 시작이나
// `;`, `&&`, `||`, `|`, `(`, `{`, `&`(PowerShell 호출 연산자), `nice`·`time`·`env` 같은 앞붙이 뒤다.
// 그 뒤에 `CARGO_BUILD_JOBS=2` 같은 환경 변수 대입과 앞붙이의 옵션(`nice -n 19`, `timeout 600`)이 와도 된다.
const COMMAND_START = String.raw`(?:^|[;&|({]|\b(?:nice|time|timeout|env|exec|start|pwsh|powershell)(?:\.exe)?\b(?:\s+-{1,2}\w+(?:\s+\d+)?|\s+\d+)*)(?:\s*[A-Za-z_]\w*=\S+)*`;
const CARGO_EXE = String.raw`\s*["']?(?:[^\s"';&|]*[\\/])?cargo(?:\.exe|\.cmd)?["']?`;
// 하위 명령 앞에 오는 전역 옵션: +toolchain, -q, --locked, 값을 띄어 받는 --manifest-path·-C·--config·-Z 등.
const GLOBAL_OPTS = String.raw`(?:\s+(?:\+\S+|(?:--manifest-path|--config|-C|-Z)\s+\S+|-{1,2}[A-Za-z][\w-]*(?:=\S+)?))*`;
const HEAVY = String.raw`(?:build|b|test|t|check|c|clippy|run|r|bench|doc|nextest|install|rustc)`;
const CARGO_CALL_RE = new RegExp(`${COMMAND_START}${CARGO_EXE}${GLOBAL_OPTS}\\s+${HEAVY}\\b`, "im");
// PowerShell `Start-Process -FilePath cargo -ArgumentList 'clippy', ...` 형태.
const START_PROCESS_RE = new RegExp(
  String.raw`-FilePath\s+["']?(?:[^\s"']*[\\/])?cargo(?:\.exe)?["']?[^\n;]*-ArgumentList\s+[^\n;]*?["']?${HEAVY}["'\s,]`,
  "i",
);

// 측정용 실행 파일과 평가 실행기를 직접 띄우는 명령. 두 측정이 겹치면 둘 다 시간이 틀어진다.
// 실행 파일 이름을 바꿔 복사하면 프로세스 감시를 피하므로 복사본도 원래 이름을 유지한다(match-bench 스킬).
// 명령 위치에서 실행하는 경우만 본다(`md5sum .../scaled_match_bench.exe`처럼 인자로 쓰면 실행이 아니다).
// dupesift-membench의 실행 파일(src/bin/*.rs)은 전부 측정·평가 도구다. 새 bin을 더하면 여기에도 더한다
// (guard-heavy-build.test.mjs가 bin 목록과 대조한다).
export const BENCH_BINARIES = [
  "scaled_match_bench",
  "eval_precision",
  "eval_corpus",
  "eval_real",
  "partial_replay_check",
  "rematch_copy_check",
  "stage1_rematch",
  "near_verify_probe",
  "precise_incr_bench",
  "precise_regrade",
];
const BENCH_NAMES = `(?:${BENCH_BINARIES.join("|")})`;
// 평가·측정·릴리스 스크립트는 명령 위치에서 직접 부르거나 `powershell -File`로 넘길 때만 실행이다. 예전에는 이름이 어디에
// 있든 막아 `Get-Content scripts/eval-index.ps1`처럼 읽기만 하는 명령과 그 이름을 담은 메시지까지 거부했다.
const HEAVY_SCRIPTS = String.raw`["']?(?:[^\s"';&|]*[\\/])?(?:eval-index|eval-real-index|eval-priority|measure_g1_grid|measure-decode-throughput|run_training_pc|make-release)\.ps1["']?(?=[\s;&|)]|$)`;
// dev-env.ps1은 doctor/prepare 같은 가벼운 조회·준비는 허용하고 실제 build·test·eval만 막는다.
const DEV_ENV_SCRIPT = String.raw`["']?(?:[^\s"';&|]*[\\/])?dev-env\.ps1["']?(?:\s+-\w+(?:\s+[^\s\-;&|]\S*)?)*\s+(?:build|test|eval)\b`;
// test-run.ps1은 -Audit이나 -LoadFunctionsOnly만 주는 가벼운 조회/함수 로드는 허용하고 실제 테스트 단계 실행만 막는다.
const TEST_RUN_SCRIPT = String.raw`["']?(?:[^\s"';&|]*[\\/])?test-run\.ps1["']?(?=(?:[\s;&|)]|$))(?![^\n;|&]*\s-(?:Audit|LoadFunctionsOnly)\b)`;
// Keep spaces inside quoted paths only. Later arguments must not become part of the executable.
const program = (name) => String.raw`(?:["'](?:[^"'\n]*[\\/])?${name}["']|(?:[^\s"';&|]*[\\/])?${name})`;
const DOCKER_BUILD_RE = new RegExp(
  String.raw`${COMMAND_START}\s*${program(/docker(?:\.exe)?/.source)}\s+(?:buildx\s+)?build\b`, "im",
);
const TRAIN_RE = new RegExp(
  String.raw`${COMMAND_START}\s*${program(/python3?(?:\.exe)?/.source)}\s+${program(/train\.py/.source)}(?=[\s;&|)]|$)`, "im",
);
// Vite·Vitest·Playwright 실행도 AGENTS.md 규칙상 다른 무거운 빌드와 겹치지 않게 막는다.
const NPM_OPTS = String.raw`(?:\s+(?:(?:--prefix|-C|-w|--workspace)\s+\S+|-{1,2}[A-Za-z][\w-]*(?:=\S+)?))*`;
const WEB_BUILD_RE = new RegExp(
  String.raw`${COMMAND_START}\s*["']?(?:[^\s"';&|]*[\\/])?npm(?:\.cmd|\.exe)?["']?${NPM_OPTS}\s+(?:run\s+(?:build|dev|e2e)\b|test\b)` +
    String.raw`|${COMMAND_START}\s*(?:["']?(?:[^\s"';&|]*[\\/])?npx(?:\.cmd|\.exe)?["']?(?:\s+-[A-Za-z][\w-]*)*\s+)?["']?(?:[^\s"';&|]*[\\/])?(?:vite(?:\.cmd)?\s+(?:build|dev)|vitest(?:\.cmd)?\s+run|playwright(?:\.cmd)?\s+test)\b`,
  "im",
);
const BENCH_CALL_RE = new RegExp(
  String.raw`${COMMAND_START}\s*&?\s*["']?(?:[^\s"';&|]*[\\/])?${BENCH_NAMES}(?:\.exe)?["']?(?=[\s;&|)]|$)` +
    String.raw`|${COMMAND_START}\s*&?\s*${HEAVY_SCRIPTS}|-File\s+${HEAVY_SCRIPTS}` +
    String.raw`|${COMMAND_START}\s*&?\s*${DEV_ENV_SCRIPT}|-File\s+${DEV_ENV_SCRIPT}` +
    String.raw`|${COMMAND_START}\s*&?\s*${TEST_RUN_SCRIPT}|-File\s+${TEST_RUN_SCRIPT}`,
  "im",
);

// Quoted literals: a shell (`-Command`, `-c`, `/c`) runs them, so unwrap them as their own command;
// at command position or after `-File`/`-FilePath` they name the program, so keep them; any other
// literal is just an argument (e.g. `rg "cargo build|cargo test"`), so its `|`/`;` must not look
// like a command separator.
const QUOTED_RE = /(^|[;&|({]\s*|(?:-File|-FilePath)\s+)?(?:(-Command|-c|\/c)\s+)?('[^'\n]*'|"(?:[^"\\\n]|\\.)*")/gim;
function executableText(code) {
  // Start-Process passes the quoted argument after '-Command' to PowerShell.
  const normalized = code.replace(/(\bStart-Process\b[^;]*?-ArgumentList\s+(?:'[^']*',\s*)*)'-Command',\s*('[^']*')/gi,
    "$1 -Command $2");
  return normalized.replace(QUOTED_RE, (match, pre, shellFlag, literal) => {
    if (shellFlag) return `${pre ?? ""}${shellFlag} ; ${literal.slice(1, -1)} ;`;
    if (pre !== undefined) return match;
    if (/(?:^["']|[\\/])train\.py["']$/i.test(literal)) return "'train.py'";
    return "''";
  });
}

export function isHeavyBuildCommand(command) {
  // heredoc 본문(스크립트·문서 조각)은 실행되지 않는다.
  const code = stripHeredocs(command);
  const exec = executableText(code);
  return (
    CARGO_CALL_RE.test(exec) ||
    START_PROCESS_RE.test(code) ||
    BENCH_CALL_RE.test(exec) ||
    TRAIN_RE.test(exec) ||
    DOCKER_BUILD_RE.test(exec) ||
    WEB_BUILD_RE.test(exec)
  );
}

// 측정 중인 벤치·평가 실행 파일도 본다. 측정 중에 컴파일하면 CPU·디스크를 나눠 써 시간이 틀어진다.
const BENCH_PROCESSES = BENCH_BINARIES.map((name) => `${name}.exe`);
// Vite·Vitest는 node 안에서 돌아 이름으로 못 가리므로 그들이 띄우는 esbuild를, Playwright는 headless 브라우저를 본다.
// 그래야 웹 빌드·테스트 중에 cargo를 띄우는 반대 방향도 막힌다(`npm run dev`의 esbuild도 걸린다).
const WEB_PROCESSES = ["esbuild.exe", "chrome-headless-shell.exe", "headless_shell.exe"];
const WATCHED_PROCESSES = [
  "cargo.exe",
  "rustc.exe",
  "link.exe",
  "lld-link.exe",
  "MSBuild.exe",
  ...WEB_PROCESSES,
  ...BENCH_PROCESSES,
];

// 측정 스크립트(예: measure-decode-throughput.ps1)는 FFmpeg만 띄워 실행 파일 이름으로는 못 가린다. FFmpeg 자체를
// 감시하면 제품 서버의 평소 디코드에도 빌드가 막히므로, 실행 중인 PowerShell의 명령줄에서 스크립트 호출을 찾는다.
const SCRIPT_CALL_RE = new RegExp(
  String.raw`${COMMAND_START}\s*&?\s*${HEAVY_SCRIPTS}|-File\s+${HEAVY_SCRIPTS}` +
    String.raw`|${COMMAND_START}\s*&?\s*${DEV_ENV_SCRIPT}|-File\s+${DEV_ENV_SCRIPT}` +
    String.raw`|${COMMAND_START}\s*&?\s*${TEST_RUN_SCRIPT}|-File\s+${TEST_RUN_SCRIPT}`,
  "im",
);

/** Heavy-script names found in running shell command lines (pure; tested directly). */
export function heavyScriptsIn(commandLines) {
  const found = new Set();
  for (const line of commandLines) {
    const exec = executableText(line);
    if (DOCKER_BUILD_RE.test(exec)) found.add("docker");
    if (TRAIN_RE.test(exec)) found.add("train.py");
    const m = SCRIPT_CALL_RE.exec(exec);
    if (m) found.add(/[\w-]+\.ps1/i.exec(m[0])?.[0] ?? "script");
  }
  return [...found];
}

function shellCommandLines() {
  try {
    const out = execSync(
      'powershell -NoProfile -NonInteractive -Command "Get-CimInstance Win32_Process -Filter \\"Name=\'powershell.exe\' or Name=\'pwsh.exe\' or Name=\'docker.exe\' or Name=\'python.exe\'\\" | ForEach-Object { $_.CommandLine }"',
      { encoding: "utf8", timeout: 8000, windowsHide: true },
    );
    return out.split(/\r?\n/).filter(Boolean);
  } catch {
    return [];
  }
}

// tasklist는 Windows 전용이다. Linux에서는 빈 목록이 되어 이 가드가 꺼진다.
export function runningHeavyProcesses(extra = []) {
  let out;
  try {
    out = execSync("tasklist", { encoding: "utf8", timeout: 5000 });
  } catch {
    return [];
  }
  const lower = out.toLowerCase();
  const found = [...WATCHED_PROCESSES, ...extra].filter((name) => lower.includes(name.toLowerCase()));
  if (/(?:powershell|pwsh|docker|python)\.exe/.test(lower)) found.push(...heavyScriptsIn(shellCommandLines()));
  return found;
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
  const command = input?.tool_input?.command;
  if (!command || !isHeavyBuildCommand(command)) {
    process.exit(0);
  }
  const found = runningHeavyProcesses();
  if (found.length === 0) {
    process.exit(0);
  }
  process.stdout.write(
    JSON.stringify({
      hookSpecificOutput: {
        hookEventName: "PreToolUse",
        permissionDecision: "deny",
        permissionDecisionReason:
          `이미 실행 중인 빌드/링크 프로세스가 있다(${found.join(", ")}). ` +
          "AGENTS.md 규칙상 무거운 빌드·테스트는 한 번에 하나만 실행한다. " +
          "백그라운드 작업이 끝나기를 기다리거나(완료 알림), 빌드가 필요 없는 부분(파일 편집 등)을 먼저 처리하라.",
      },
    }),
  );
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
