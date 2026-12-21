import { readFileSync, realpathSync } from "node:fs";
import { fileURLToPath } from "node:url";

// 편집한 경로에 따라 잊기 쉬운 후속 확인을 알린다(AGENTS.md "안전·호환성"·"채택은 측정으로").
// 막지 않고 additionalContext로만 전한다.
const RULES = [
  {
    match: (p) => /crates\/dupesift-fingerprint\/(src|tests)\//.test(p),
    note:
      "지문 계산 경로(dupesift-fingerprint)가 바뀌었다. golden bit 테스트(`/golden-check`)가 그대로 통과해야 하고, " +
      "계산이나 배치가 바뀌면 FORMAT_VERSION을 올리고 서버 rebuild 승인 게이트로 재분석한다(유휴 시 자동 갱신 없음, invariants.md).",
  },
  {
    match: (p) => /crates\/dupesift-db\/src\/(schema\/|migrations\.rs)/.test(p),
    note:
      "DB 스키마·마이그레이션이 바뀌었다. 배포된 schema/vNNN.sql(최신 v* 태그 트리에 있는 파일, " +
      "`git ls-tree --name-only <최신 v* 태그> crates/dupesift-db/src/schema/`)은 고치지 않고 다음 버전을 더한다. 배포된 버전 DB 승격 테스트를 두고, 참조되는 표를 다시 만들면 외래 키를 트랜잭션 밖에서 끈다(`/db-migration` 참고).",
  },
  {
    match: (p) => /crates\/dupesift-ipc\/src\/protocol\.rs/.test(p),
    note:
      "IPC 프로토콜이 바뀌었다. 프로토콜 버전을 Rust와 UI(app/src/daemon.ts의 EXPECTED_PROTOCOL_VERSION, " +
      "app/src/lib/ipc/validate.ts)에서 함께 올린다.",
  },
  {
    match: (p) =>
      /crates\/dupesift-matcher\/src\//.test(p) ||
      /crates\/dupesift-parser\/src\/(fallback|decode)/.test(p),
    note:
      "매칭·표본 경로가 바뀌었다. 판정·표본·매칭 시간이 바뀔 수 있으면 채택 전에 합성 코퍼스 평가(`/eval-corpus`)로 " +
      "정밀도·recall·오탐·매칭 시간을 바꾸기 전과 비교하고 수치를 커밋 메시지에 남긴다. 기존 판정 경로를 건드리지 않는 " +
      "읽기 전용 추가는 기존 결과가 그대로임을 테스트로 보이고 그 근거를 커밋 메시지에 남긴다.",
  },
  {
    match: (p) => /app\/src\/(lib\/ipc\/|daemon\.ts$)/.test(p),
    note:
      "UI IPC 검증·연결 경로가 바뀌었다. Rust protocol.rs와 프로토콜 버전(EXPECTED_PROTOCOL_VERSION)·런타임 검증기가 " +
      "일치하는지 확인한다(`/ipc-change` 참고).",
  },
  {
    match: (p) => /app\/src\/.*\.(svelte|css)$/.test(p),
    note:
      "UI 컴포넌트·스타일이 바뀌었다. DESIGN.md 규칙(색 토큰 사용, 평상시 빨강 금지, 수치 --font-mono, 카드·패널 모서리 --radius-lg 이상(버튼 --radius-md, 입력 --radius-sm))과 " +
      "`npm run check`·`npm test`·반응형 화면 흐름을 확인한다(`/ui-check` 참고).",
  },
  {
    // a4201a9d added a crate dependency without regenerating the notices; CI security failed later.
    match: (p) => /(?:^|\/)(?:Cargo\.toml|app\/package\.json)$/.test(p),
    note:
      "의존성 매니페스트가 바뀌었다. Cargo.lock·package-lock.json이 바뀌면 제3자 고지문을 다시 만든다" +
      "(`scripts/gen-third-party-notices.py` 머리말 순서) — `t0-notices` 단계와 CI security가 낡은 고지문을 거부한다.",
  },
  {
    match: (p) => /(?:^|\/)(?:harness\/skills|\.(?:claude|agents)\/skills)\//.test(p),
    note:
      "스킬 파일이 바뀌었다. 원본은 `harness/skills/`에서 고치고 `node harness/sync.mjs`로 `.claude/skills`와 `.agents/skills`를 동기화한다.",
  },
];

// Claude Code의 Edit·Write는 tool_input.file_path, Antigravity는 toolCall.args.Path(또는 구 TargetFile),
// Codex의 apply_patch는 tool_input.command의 패치 머리줄에 경로가 있다.
export function editedPaths(input) {
  const filePath = input?.tool_input?.file_path ?? input?.toolCall?.args?.Path ?? input?.toolCall?.args?.TargetFile;
  if (filePath) {
    return [filePath];
  }
  const patch = input?.tool_input?.command ?? "";
  return [...patch.matchAll(/^\*\*\* (?:Add|Update) File: (.+?)\s*$/gm)].map((m) => m[1]);
}

export function remindersFor(filePath) {
  const normalized = filePath.replace(/\\/g, "/");
  return RULES.filter((r) => r.match(normalized)).map((r) => r.note);
}

function main() {
  let input;
  try {
    input = JSON.parse(readFileSync(0, "utf8"));
  } catch {
    process.exit(0);
  }
  const notes = [...new Set(editedPaths(input).flatMap(remindersFor))];
  if (notes.length === 0) {
    process.exit(0);
  }
  process.stdout.write(
    JSON.stringify({
      hookSpecificOutput: { hookEventName: "PostToolUse", additionalContext: notes.join("\n") },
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
