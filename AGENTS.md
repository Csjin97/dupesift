# AGENTS.md

AI 도구 공통 진입점. 정본은 소스·테스트·매니페스트·워크플로다. 문서와 다르면 코드를 확인하고 문서를 고친다. 필요한 문서만 그때 읽는다.

dupesift: 로컬 영상 라이브러리의 동일·유사·부분 중복을 찾아 정리하는 Windows·Linux 도구. 로컬 분석, 원본 제자리 읽기, MIT, 번들 FFmpeg LGPL 고지 준수.

## 절대 규칙·승인 필수

- **사전 승인 필수**: 여러 영역 구조 변경, DB 마이그레이션, IPC 프로토콜·지문 형식 변경은 단계 계획을 먼저 승인받는다.
- **Git·작업 트리 보호**: **push는 사용자가 요청할 때만**(강제 push 금지). 남의 변경·다른 도구의 worktree·브랜치·미커밋 파일은 건드리지 않는다.
- **단독 무거운 빌드**: `cargo build/test/clippy/bench`, Vite·Playwright, 릴리스·Docker 빌드는 PC 전체에서 한 번에 하나만, 낮은 우선순위로 실행한다.
- **보안·프라이버시**: 비밀·실제 사용자 경로는 코드·문서·테스트에 남기지 않는다(테스트는 합성 경로).
- **편집·생성물**: 소스는 편집 도구로만 고친다(셸 리다이렉션·스크립트 치환 금지). `.claude/skills`·`.agents/skills`·캐시는 직접 고치지 말고 `harness/skills/` 수정 후 `node harness/sync.mjs`.
- **임시 파일 격리**: 테스트·빌드 임시 파일은 작업 드라이브 아래(예: `test-results/_tmp`)로 몰아 실행 뒤 정리하고, `C:` 임시 폴더에 잔여물을 남기지 않는다.

## 지도

- 구조 [ARCHITECTURE.md](ARCHITECTURE.md) · 불변식 [docs/invariants.md](docs/invariants.md) · 관례 [docs/conventions.md](docs/conventions.md) · UI [DESIGN.md](DESIGN.md)
- 명령·테스트·평가 [docs/commands.md](docs/commands.md) · 성능·측정 규칙 [docs/performance-maintenance.md](docs/performance-maintenance.md) · 미채택 [docs/rejected-attempts.md](docs/rejected-attempts.md)
- 큰 계획 [docs/plan.md](docs/plan.md) · 미해결 [docs/tech-debt.md](docs/tech-debt.md) · 릴리스 `scripts/release/make-release.ps1`
- 하네스(훅·스킬) [harness/README.md](harness/README.md) · 멀티에이전트·Orca·worktree·MCP [harness/orchestration.md](harness/orchestration.md)
- 현재 값 정본(문서 추정 금지): `Cargo.toml`, `app/package.json`, `.github/workflows/`, `vendor/ffmpeg/MANIFEST.toml`, DB `crates/dupesift-db/src/{migrations.rs,schema/}`, IPC `crates/dupesift-ipc/src/protocol.rs`, 지문 `crates/dupesift-fingerprint/src/format.rs`.

## 변경 영역별 필수 절차

| 변경 영역 | 필수 규칙·검증 | 스킬·문서 |
| --- | --- | --- |
| DB 스키마·마이그레이션 | 배포된(v0.3.0부터 `release` 브랜치의 `v*` 태그) `schema/vNNN.sql` 수정 금지, 새 버전 추가·배포 버전 DB 승격 테스트·참조 표 재생성 시 트랜잭션 밖 FK 해제 + `foreign_key_check`(실행기에 이 경로가 없으므로 먼저 추가) | `db-migration` |
| IPC 프로토콜·설정 | 형태가 바뀌면 `PROTOCOL_VERSION`을 Rust `protocol.rs`와 UI `EXPECTED_PROTOCOL_VERSION`에서 함께 올리고 `validate.ts` 동시 갱신 | `ipc-change` |
| 지문·해시·배치 | `golden-check` 통과, 계산·배치 변경 시 `FORMAT_VERSION` 상향(rebuild 게이트) | `golden-check` |
| 매칭·표본·파생 색인 | 합성 코퍼스 전후 비교, 파생 색인 저장 변경 시 색인 버전 상향 | `eval-corpus` · `match-bench` |
| UI(`app/src`) | `DESIGN.md` 규칙, `npm run check`·`npm test`·`t8-ui-e2e`, 1280×800·390×844 확인 | `ui-check` |
| 하네스·스킬 | `harness/skills/` 수정 → `node harness/sync.mjs` → `t0-harness` 통과 | [harness/README.md](harness/README.md) |

## 작업

- **최소 변경·근본 해결**: 요청에서 바로 따라 나오는 줄만 고치고, 기존 죽은 코드는 지우지 말고 보고한다. 같은 결함은 공통 지점 한 곳에서 고친다. 문제는 그 건만 막지 말고 원인이 된 코드·절차·도구·훅까지 고치며, 원인이 불명확하면 가설 둘 이상을 측정·재현으로 가른다.
- **호출자·부품 정리**: 고치기 전에 호출자를 전부 찾는다(Rust는 rust-analyzer 참조, SQL·IPC 이름·UI는 `rg` 또는 `git grep`·`Select-String`). 호출자가 없으면 죽은 코드인지 끊긴 연결인지 먼저 가린다. 구성요소를 지우면 그것만 쓰던 코드·설정·테스트·문서·의존성도 함께 지운다(`t0-orphans`).
- **설계·테스트**: 버그는 재현 테스트부터, 리팩터링은 전후 테스트로 확인한다. 공유 상태 경합은 잠금보다 공유 제거를 먼저 검토하고, 새 의존성·설정은 기존 구현으로 안 될 때만 이유와 함께 추가한다.
- **탐색·세션 효율**: 세션 시작 정보에 `git status`가 있으면 다시 돌리지 않는다. 독립된 탐색·읽기·편집은 한 호출/턴에 묶고, 파일은 필요한 범위를 넉넉히 한 번에 읽어 반복 읽기를 피한다. 작업 하나가 끝나면 새 세션(`/clear`)으로 시작한다.
- **계획·소통**: `docs/plan.md`는 프로젝트 큰 계획만 두고, DB·IPC·지문 변경이나 여러 날·멀티에이전트 작업만 `docs/superpowers/plans/YYYY-MM-DD-<주제>.md`에 작성해 완료·병합 시 지운다. 해석이 갈리면 묻고, 사소한 선택은 가정을 적고 진행한다. 답변은 한국어(새 주석·문서·커밋은 편한 언어, 번역만을 위한 변경 금지). 리뷰는 결함·보안·자원 누수·회귀·테스트 누락을 심각도 순으로 보고한다.
- **병합·멀티에이전트**: 병합은 로컬 `main`에 `--ff-only`, 브랜치 기준도 로컬 `main`. 로컬 `main` 직접 작업은 다른 에이전트·worker가 같은 저장소에서 작업 중이 아니고 main 작업 트리에 남의 미커밋 변경이 없을 때만 허용하며, 멀티에이전트·worktree·Obsidian 볼트 규약은 [harness/orchestration.md](harness/orchestration.md)를 따른다.

## 안전·호환성

- [docs/invariants.md](docs/invariants.md)를 지킨다. UI↔백엔드는 `dupesift-server` HTTP/RPC로만 통신한다.
- 사용자 판단(리뷰·삭제 이력·설정·등록 폴더)과 원본 파일 안전은 보존한다. 재계산 가능한 파생 데이터(지문·임베딩·색인·그룹)는 이전 형식 호환 코드 대신 버전을 올려 재구축한다.
- 삭제·디코드·지문·매칭·작업 중 설정 적용 경계를 바꾸면 실패·취소·복구 테스트까지 확인한다.
- 경로 비교는 `NormalizedPath::compare_key`. Linux 전용 FS 호출(예: `renameat2`)은 FUSE·NAS(Unraid shfs) 대체 경로와 실패 로그를 둔다.

## 채택은 측정으로

- 매칭·표본·지문·DB 구조 변경은 합성 코퍼스 평가로 전후를 같은 조건에서 비교한다. 순서: **오탐 → 정확도(recall) → 속도 → 자원**. 앞 순위가 결론을 정하고 오차 안의 차이는 같음으로 본다(구현 비용은 기준이 아니다).
- 속도는 시간 분해와 Amdahl 상한(5% 미만이면 안 함)부터 확인한다. 측정 조건·Windows CPU 계측은 [docs/performance-maintenance.md](docs/performance-maintenance.md)를 따른다.
- 수치와 비교 기준은 커밋 메시지에, 미채택은 [docs/rejected-attempts.md](docs/rejected-attempts.md)에 남긴다. 재지 않은 효과는 "추정"으로 적는다.

## 검증

- `scripts/dev-env.ps1 test -Stage <단계>`([docs/commands.md](docs/commands.md))로 가장 좁은 단계부터 돌린다. 같은 입력에 같은 테스트를 되풀이하지 않는다.
- 기본값을 바꾸면 이전 기본값을 전제한 테스트를 찾아 정리한다.
- 돌리지 않은 검증은 성공이라 하지 않고 이유와 명령을 남긴다. 보고 전 요구사항 충족과 불필요한 diff를 다시 확인한다.
