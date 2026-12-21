---
name: db-migration
description: dupesift SQLite DB에 새 마이그레이션을 추가할 때 지켜야 할 절차(버전 등록, Rust 백필, 참조되는 표 재생성, 파생 색인 재구성, 이전 버전 DB 승격 테스트, 실제 DB 사본 검증)를 안내한다. crates/dupesift-db/src/schema나 migrations.rs를 고치거나, 표·색인·트리거를 바꾸는 작업을 시작할 때 쓴다.
allowed-tools: Read Grep Glob Bash(git tag *) Bash(git ls-tree *)
---

현재 값과 구조는 `crates/dupesift-db/src/migrations.rs`, `crates/dupesift-db/src/schema/`, `crates/dupesift-db/src/connection.rs`에서 다시 확인한다. DB 변경은 단계별 계획을 먼저 승인받는다(AGENTS.md).

## 체크리스트

1. **배포된 `schema/vNNN.sql`은 고치지 않는다.** v001은 v0.3.0부터 배포됐다. 변경은 새 버전 파일로 더하고 `MIGRATIONS` 목록에 다음 번호로 등록한다(번호는 1부터 빈틈없이 이어져야 한다). 아직 어느 `v*` 태그에도 들어가지 않은 버전만 직접 고칠 수 있다. `v*` 태그는 orphan `release` 브랜치의 별도 트리 커밋이라 `main`과 조상을 공유하지 않으므로 `git tag --contains`는 항상 비어 있다. 최신 태그 트리로 확인한다: `git ls-tree --name-only $(git tag --list "v*" --sort=-v:refname | head -1) crates/dupesift-db/src/schema/`(PowerShell은 `git tag --list "v*" --sort=-v:refname | Select-Object -First 1`로 태그를 먼저 구한다).
2. **SQL로 안 되는 값 채우기**(Unicode 처리, blob 해시 등): 현재 `apply_one`은 트랜잭션 안에서 SQL만 실행하고 버전별 Rust 훅이 없다. 필요하면 `apply_one`에 버전별 훅을 추가하는 것부터 계획·승인한다. 같은 계산을 SQL 트리거에서도 써야 하면 `connection::register_functions`에 SQL 함수로 등록한다(마이그레이션 실행기와 모든 연결에 등록된다).
3. **다른 표가 외래 키로 참조하는 표를 다시 만들 때**는 트랜잭션 안에서 외래 키를 끌 수 없어 옛 표를 지우는 순간 위반이 남는다. 현재 실행기에는 이를 위한 FK-off 경로(예전 `rebuilds_referenced_table`)가 없으므로, 트랜잭션 밖 `PRAGMA foreign_keys=OFF` → 재생성 → `foreign_key_check` 경로를 `migrations.rs`에 먼저 추가한다(계획 승인 대상). 표를 참조하는 뷰·트리거는 먼저 지우고 새 표 이름을 붙인 뒤 다시 만든다.
4. **파생 색인**(near·whole posting)의 저장 방식을 바꾸면 기존 행을 변환하지 말고, 해당 색인의 매개변수·알고리즘 버전(`near_params_fingerprint`, `WHOLE_INDEX_ALGORITHM_VERSION`)을 올려 다음 매칭에서 지문으로부터 다시 만들게 한다.
5. **진행 집계 식별자나 트리거**를 바꾸면 baseline `schema/v001.sql`의 계약과 `schema/analysis_progress_rebuild.sql`의 재집계 경로를 함께 확인한다.
6. **표를 없애면** `repo/reset.rs`의 초기화 목록과 `tests/it/migrations.rs`의 필수 표·색인 목록도 고친다.
7. **승격 테스트**: `run_pending_migrations(&mut conn, &MIGRATIONS[..이전 버전])`로 옛 DB를 만들고 옛 형식의 행을 넣은 뒤 최신까지 올려, 값 보존·새 열·외래 키 무결성(`pragma_foreign_key_check`)·쓰기 경로(저장소와 호환 뷰)를 확인한다. raw SQL로 `files`에 넣을 때는 `path_key`도 채운다.
8. **실제 DB 사본 검증**: 평가 DB(`data/eval/<RunId>/dupesift.db`) 사본을 최신 버전으로 올린 뒤(`eval_precision`이 열면서 마이그레이션한다) 채점 결과가 같은지, `foreign_key_check`가 비었는지, 크기 변화를 확인한다. 원본 DB에는 직접 쓰지 않는다.
9. 크기를 줄이는 변경이면 표별 기여를 `eval-corpus` 스킬의 `eval_summary.py --tables`로 재고, 업그레이드 직후에는 파일이 줄지 않는다. 다음 시작 때 빈 페이지가 8MB·20% 이상이면 `startup::compact_if_fragmented`가 VACUUM으로 줄이므로, 크기 비교는 VACUUM 뒤 값으로 한다.
