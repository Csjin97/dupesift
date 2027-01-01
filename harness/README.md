# harness — AI 도구 공통 하네스

작업 규칙의 정본은 [AGENTS.md](../AGENTS.md)이며, 이 디렉터리는 여러 AI 도구(Claude Code·GitHub Copilot CLI·Codex·Antigravity)가 공유하는 **훅 판정 로직과 스킬 원본**을 관리한다.

## 구조

| 경로 | 역할 | 소비 위치 |
| --- | --- | --- |
| `hooks/` | 파괴적 git·중복 빌드 차단, rustfmt·편집 알림, 세션 시작 요약 판정 함수와 테스트 | Claude·Copilot CLI `.claude/settings.json`, Codex `.codex/hooks.json`, Antigravity `.agents/hooks.json`(`hooks/agy-hook.mjs` 연결) |
| `skills/project/` | dupesift 전용 스킬 원본 | `sync.mjs`를 통해 모든 도구 |
| `skills/vendor/<출처>/` | 외부 저장소 스킬 원본(커밋 고정, `vendor.lock.json`) | `sync.mjs`를 통해 모든 도구 |
| `sync.mjs` | 스킬 원본을 `.claude/skills`와 `.agents/skills`로 동기화 | 수동 실행·`t0-harness`·CI |
| [orchestration.md](orchestration.md) | Orca 멀티에이전트 역할 분담, worktree, 측정 창, MCP·볼트, 지시문 규약 | 멀티에이전트·장시간 워커 운용 시 |

## 훅 실행 환경과 경로 규칙

- **저장소 루트 탐색**: Copilot CLI는 `.claude/settings.json` 훅을 `CLAUDE_PROJECT_DIR` 없이 Windows PowerShell로 실행하고, Codex 역시 하위 디렉터리에서 훅을 호출할 수 있다. 따라서 `.claude/settings.json`과 `.codex/hooks.json`의 모든 훅 명령은 `$(git rev-parse --show-toplevel)`로 루트를 찾는다(`harness/hooks/settings-paths.test.mjs`가 검증).
- **Antigravity 경로**: Antigravity는 훅 명령을 `.agents/`에서 실행한다. 그래서 `.agents/hooks.json`은 `node harness/hooks/agy-hook.mjs <start|pre|post>`처럼 상대 경로를 쓰고, 그 경로에 있는 연결부 `.agents/harness/hooks/agy-hook.mjs`가 `harness/hooks/agy-hook.mjs`로 넘긴다. 연결부를 지우거나 옮기면 Antigravity 훅이 모두 끊긴다(`settings-paths.test.mjs`가 검증).
- **Antigravity 제약**: Antigravity의 `PostToolUse`는 문맥 주입을 지원하지 않으므로 `hooks/agy-hook.mjs`는 `post` 단계에서 `rustfmt`만 실행한다(`post-edit-reminders.mjs` 미연결). 대신 변경 영역별 필수 절차는 [AGENTS.md](../AGENTS.md) 표를 기준으로 따른다.

## 스킬 관리와 검증

`.claude/skills`와 `.agents/skills`는 **생성물**이다. 직접 수정하지 않고 `harness/skills/`를 고친 뒤 동기화한다(`.harness-generated.json`에 없는 수동 스킬은 건드리지 않는다).

- **프로젝트 스킬**: `harness/skills/project/<이름>/SKILL.md` 작성 후 `node harness/sync.mjs`.
- **외부 스킬**: `harness/skills/vendor/<출처>/<이름>/`에 추가하고 `harness/vendor.lock.json`에 출처·커밋·경로·라이선스를 기록한다(PC 전역 플러그인 설치 금지, 이름 충돌 시 출처 접두어).

```powershell
node harness/sync.mjs                                       # 생성·동기화
node harness/sync.mjs --check                               # 동기화 검증
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/tests/harness.Tests.ps1 # t0-harness 전체 검사(동기화 + 훅 테스트)
```

테스트는 임시 git 저장소를 `os.tmpdir()`에 만든다. `harness.Tests.ps1`과 `test-run.ps1`은 그 위치를 `test-results/` 아래(D)로 돌리지만 `node --test`를 직접 실행하면 C: 시스템 임시 폴더를 쓰므로, 위 스크립트로 돌린다.

## PC 전환과 검증

Windows x64에서 도구를 설치·점검·업데이트하는 명령과 역할별 확인 순서는 [PC 인계 안내](../docs/ai-tools-handoff.md)를 따른다.

세션 시작 훅은 CPU·논리 스레드·RAM과 Windows GPU 이름을 표시한다. 장치 조회에 실패하면 미확인으로 둔다. 명령 감지는 정적 판정이며 동시 시작을 직렬화하지 않는다. Windows 외에서는 실행 중인 작업을 직접 확인한다.

| 작업 | 스킬 |
| --- | --- |
| 장비 준비와 PC 간 결과 전달 | `machine-check`, `handoff` |
| 제품 가속과 CUDA 학습 환경 | `gpu-check`, `distill-check` |
| 훅·스킬 및 GitHub Actions 점검 | `harness-review`, `ci-review` |
| 의존성과 배포 파일 검증 | `dependency-review`, `release-check` |

선택 도구는 PC별로 준비한다. Svelte MCP와 Playwright CLI는 `ui-check`, actionlint는 `ci-review`, Gitleaks와 cargo-deny는 `dependency-review`에서 사용한다. 도구가 없으면 생략한 검사와 이유를 기록한다. 제품 의존성이나 빌드 캐시에 섞지 않는다.

## 관련 문서

- 로컬 빌드·테스트·평가 공통 진입점(`scripts/dev-env.ps1`)과 산출물 인계 규약: [docs/commands.md](../docs/commands.md)
- Orca 멀티에이전트 역할 분담, worktree 재사용, MCP·Obsidian 볼트, 지시문 형식: [harness/orchestration.md](orchestration.md)
