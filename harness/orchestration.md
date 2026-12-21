# Orca 오케스트레이션·도구 운용 규칙

멀티에이전트(Orca)·고정 worktree·외부 도구(MCP·Obsidian 볼트) 운용 규약이다. 프로젝트 공통 규칙은 [AGENTS.md](../AGENTS.md), 로컬 실행기·산출물 인계 계약은 [docs/commands.md](../docs/commands.md), Orca CLI 상세 사용법은 `orca skills get orchestration`이 정본이다.

## 멀티에이전트 기본 역할 분담

아래 표는 여러 에이전트를 병렬 운용할 때의 기본 분담이다. 단독 세션이나 사용자의 직접 지시가 있으면 그 지시가 우선한다.

| 에이전트 | 기본 강점·담당 | 병렬 운용 시 비권장 | 주 스킬 | 브랜치 접두어 |
| --- | --- | --- | --- | --- |
| Claude(커맨더) | 계획·스펙, DB·IPC 설계, 측정 창 조율, 최종 리뷰, 짧은 조사·수정, Codex 부재 시 병합 대행 | 장시간 측정 실행 | `cross-review`, `ipc-change`, `db-migration`, `doc-check`(사용자 호출), `codebase-design` | `claude/` |
| GPT(Codex) | 대규모 이슈, Rust 구현(동시성·취소·잠금·migration), 교차 리뷰, 로컬 `main` 병합, 측정 2순위 | 승인 없는 설계 결정 | `tdd`, `db-migration`, `diagnosing-bugs`, `test-stages`, `golden-check`, `ui-check` | `codex/` |
| Antigravity | UI·프론트엔드, 빠른 반복 테스트·브라우저 흐름, 측정 1순위, 조사, 1차 리뷰, 문서 점검 | 리뷰 중 코드 재작성 | `ui-check`, `test-stages`, `match-bench`, `eval-corpus`, `research`, `cross-review`, `doc-check`(사용자 호출) | `agy/` |

## 병합·리뷰 흐름

- **병합**: 리뷰·검증을 거친 브랜치만 병합한다(기본 담당 Codex, 부재 시 Claude 대행). main 체크아웃(`<저장소>`)이 깨끗할 때 로컬 `main`에 `git -C <저장소> merge --ff-only <브랜치>`로 병합하며, ff가 안 되면 로컬 `main` 위로 rebase한다. 채택이 확정된 항목은 바로 로컬 `main`에 병합하고, origin push는 사용자 명시 요청 시에만 한 번에 한다(강제 push 금지).
- **병합 전 검증**: Rust 변경 브랜치는 병합 커밋에서 `t0-fmt`, `t1-clippy`(`-D warnings`), 변경 crate 및 의존 crate 테스트 통과 기록이 있어야 한다. push 전에는 `scripts/test-run.ps1 -Audit`도 통과시킨다.
- **리뷰**: Codex 구현은 자체 리뷰 후 병합, Antigravity 브랜치는 Codex가 `cross-review`와 Rust 검증 후 병합한다. Claude가 쓴 코드는 테스트로 검증하되 동시성·잠금·취소 코드와 동시성 프론트엔드 폴러·스토어는 Codex 교차 리뷰를 붙인다. 리뷰 결과는 수정 권한이 아니다.
- **경량 작업 비용 절감**: 측정·반복 실행·단순 조사는 `orca orchestration worker-start ... --model <모델 id> --effort low`로 추론 비용을 낮춘다(`--effort`는 `--model`과 함께만 사용). 긴 실행은 단계로 나누고 중간 결과를 파일로 남긴다.

## 동시 실행·측정 창 관리

- **단독 빌드**: 무거운 빌드·테스트·평가 단독 실행은 [AGENTS.md](../AGENTS.md)와 `hooks/guard-heavy-build.mjs`를 따른다.
- **독점 측정 창**: 시간 측정 전 작업자는 question으로 창을 요청하고, 코디네이터는 다른 무거운 작업과 편집기 자동 `cargo`(rust-analyzer)가 멈췄음을 확인한 뒤 허가한다. 창이 열려 있는 동안 다른 작업자는 `.rs`·Cargo 설정을 편집하지 않고 빌드 없는 작업만 한다.
- **작업 인계**: 커밋·브랜치와 보고(변경 파일, 테스트 결과, 실행 명령, 미검증 사항)로 넘기며, 다른 에이전트의 worktree·미커밋 파일은 건드리지 않는다.
- **승인 범위**: 지시문 범위 안의 테스트 경계·구현 방식은 작업자가 결정하고 보고한다. DB·IPC·지문 형식 변경, 지시 밖 범위, 파괴적 작업만 묻는다.
- **GPU 디코드**: 단일 파일 짧은 실행 → 코퍼스 순서로 늘리고 다른 무거운 작업과 겹치지 않게 하며 결과를 파일로 남긴다.

## Orca 오케스트레이션·브라우저·세션 검색

상세 CLI 규약은 `orca skills get orchestration`과 `orca skills get orca-cli`가 정본이다.

- **위임 기준**: 다른 도구가 꼭 필요하거나(교차 리뷰, 전문 영역) 길게 걸리는 일만 맡긴다. 짧은 조사·수정은 맡은 에이전트가 직접 한다.
- **코디네이터**: 워커를 띄운 뒤 턴을 끝내고, Orca 알림으로 깨울 때만 `check`한다(폴링·`check --wait` 반복·감시 스크립트 금지). 질문에는 `reply`로 답한다.
- **워커**: preamble의 ID를 그대로 쓰고 막히면 `orchestration ask` 후 턴을 끝낸다(중간 `check` 금지). 끝나면 `worker_done` 한 번(`--outcome`, 바뀐 파일, 미검증 사항). 작업이 끝나면 워커는 닫는다(계속 유지할 이유가 있을 때만 `--keep-open`).
- **긴 실행 대기**: 수 분 이상 걸리는 빌드·평가는 포그라운드로 기다린다. Orca 워커는 `scripts/run-notify.ps1 -Run <run_id> -Label <이름> -Script <스크립트> [인자]`로 돌려 끝날 때 코디네이터에 status를 보낸다(세 인자 필수, 단독 세션은 알릴 대상이 없어 쓰지 않는다). 짧은 간격(1~5초) 반복 확인 금지(확인 필요 시 30~60초 이상 간격).
- **Antigravity 기본 인자**: Orca 설정의 `agentDefaultArgs.antigravity`에 `--dangerously-skip-permissions`를 둔다. 미적용 시 `orca terminal create --worktree name:agy --command "agy --dangerously-skip-permissions"` 후 `task-create`·`dispatch --inject`로 투입한다.
- **worktree 상태·브라우저·검색**:
  - 창 점유 공유: `orca worktree set --worktree name:<에이전트> --comment "..."` (완료 후 `--comment ""`), 전체 현황 `orca worktree ps`.
  - UI 흐름 확인: Orca 내장 브라우저(`orca tab create`, `orca goto`, `orca snapshot`, `orca click`) 우선 사용.
  - 이전 세션 검색: `orca search --index-status --json` 후 `orca search "<구문/심볼>" --json`.

## 외부 도구(MCP)와 지식 노트

MCP 서버와 Obsidian 볼트는 PC 전역 설정이므로 사용 전 연결 여부를 확인하고, 없으면 `rg`(`git grep`·`Select-String`)·번들 `ffprobe`·Python `sqlite3`(`mode=ro`)·내장 LSP로 대체한다.

| 도구 | 쓰는 곳 | 규칙 |
| --- | --- | --- |
| rust-analyzer MCP | 호출자·참조 찾기, 호출 계층 | 자기 worktree만 대상. 저장 시 `cargo check`를 띄우므로 다른 빌드·측정 창 중 시작 금지(편집기와 중복 실행 시 메모리 2배). |
| sqlite MCP | 스키마·표·`EXPLAIN QUERY PLAN` | **읽기 전용**(`list_tables`·`describe_table`·`read_query`)만 허용. 정지된 평가/테스트 DB+WAL 사본만 열기(`write_query`·실행 중 DB 금지). |
| ffmpeg MCP | 스트림 정보·장면 전환 조회 | 조회 전용(처리 속도 결론 금지). 출력은 scratch에만 두고 코퍼스·`data/eval` 금지. |
| Obsidian MCP·볼트 | 장기 기억(`dupesift/dupesift.md`, pitfalls) | 함정 제목 목록(`Known-Pitfalls-And-Fixes.md`의 `##` 제목)은 SessionStart 훅(`hooks/session-start.mjs`)이 매 세션 자동 주입한다. 대시보드와 노트 본문은 **비사소 작업(설계·성능·마이그레이션·원인 불명 버그)** 때만 읽고, 끝나면 출처(커밋·`docs/`)와 함께 갱신한다. 읽기 전용 리뷰·단순 수정은 생략. 정본은 저장소 코드·문서. |

## worktree 재사용과 환경 경계

경로 표기: `<저장소>`(main 작업 트리, 멀티에이전트 운용 시 직접 편집 금지, 다른 에이전트·worker가 없고 남의 미커밋 변경이 없을 때만 직접 편집 허용), `<저장소 부모>`, `<Orca 작업공간>`(작업 드라이브 D 아래 고정 폴더). 멀티에이전트 작업마다 새 worktree를 만들지 않고 에이전트별 고정 worktree(`dupesift-claude`, `codex`, `agy`)를 재사용한다.

- **C 드라이브 금지**: Orca 기본 작업공간(`%USERPROFILE%\orca\workspaces`)은 C다. `worker-start`·`dispatch`는 `--worktree path:<D의 고정 worktree>`로 대상을 지정하고, 새 worktree를 만드는 `new-top-level`은 쓰지 않는다(볼트 함정 16번, 2026-12-11 Codex 리뷰 worktree가 C에 생김).

- **작업 시작·정리**: 깨끗한 상태(`git status --short`)에서 `git switch -c <접두어>/<작업> main`(로컬 `main` 기준). 병합 후 Codex가 `git switch --detach main` 및 `git branch -d`로 정리.
- **target 분리**: `CARGO_TARGET_DIR`로 worktree 간 `target/`을 공유하지 않는다. 전용 빌드 폴더 junction은 `ownedTargets`에 소유를 기록해 비공유·정상 경로만 재사용한다. run log/DB는 자기 checkout의 `data/`·`test-results/` 하위에 둔다.
- **큰 합성 영상**: `<빌드 디렉터리>\synth`에 해상도·길이·코덱을 포함한 이름으로 두고 재사용한다.
- **Linux 검증**: 이 PC의 WSL은 메모리 여유가 작아 Rust check·Docker 빌드를 돌리지 않고, Unraid에서 `docker build --pull --no-cache -t dupesift:local .`로 검증한다.
- **FFmpeg 번들·worktree 삭제**: `DUPESIFT_FFMPEG_DIR=<저장소>\vendor\ffmpeg\windows-x86_64`만 사용하고 worktree 안에 링크를 만들지 않는다(worktree 삭제 시 main 번들 유실 위험). `guard-destructive-git` 훅이 worktree 삭제를 막으므로 링크 유무를 확인한 뒤 사용자에게 요청한다.

## 지시문 형식 (`worker-start --spec`)

```
[대상] 저장소·worktree·브랜치 이름, 기준 커밋, 따를 문서(AGENTS.md, harness/README.md, harness/orchestration.md)
[작업 계획] DB·IPC·지문 변경이나 여러 날에 걸친 작업이면 docs/superpowers/plans/의 계획 파일 경로, 아니면 생략
[작업 규칙] push/강제 push 금지, 테스트 먼저·항목별 커밋, 무거운 빌드 규칙, 승인 경계(DB·IPC·지문 형식)
[변경 N] 현상(파일·심볼) → 수정 요구 → 필요한 테스트 이름과 시나리오
[순서] 항목 순서
[소유 범위] 고쳐도 되는 파일·영역
[완료 증거] worker_done 본문: 항목별 커밋 해시, 변경 파일, 추가 테스트와 실행 수, 실행 명령, 미검증 사항
```
