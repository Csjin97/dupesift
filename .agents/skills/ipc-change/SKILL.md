---
name: ipc-change
description: dupesift IPC(데몬 프로토콜·HTTP RPC의 Request/Response·설정 형태)를 바꿀 때의 버전·검증·호환성 체크리스트. crates/dupesift-ipc/src/protocol.rs, app/src/daemon.ts, app/src/lib/ipc를 고치거나, 설정 필드·응답 필드를 추가할 때 쓴다.
---

현재 값은 `crates/dupesift-ipc/src/protocol.rs`의 `PROTOCOL_VERSION`과 `app/src/daemon.ts`의 `EXPECTED_PROTOCOL_VERSION`에서 다시 확인한다. IPC 변경은 단계별 계획을 먼저 승인받는다(AGENTS.md). 여러 기능이 같은 미배포 릴리스에서 IPC를 바꾸면 그 작업에서 승인된 묶음 설계대로 한 번만 올린다. 과거 설계 문서(예: `docs/design/ipc-v42.md`)의 번호를 현재 버전으로 보지 않는다.

## 체크리스트

1. **버전은 양쪽을 함께 올린다.** Rust `PROTOCOL_VERSION`과 UI `EXPECTED_PROTOCOL_VERSION`을 같은 커밋에서 바꾼다. 배포된 버전 번호를 다른 의미로 재사용하지 않는다.
2. **Rust 타입**: `protocol.rs`의 Request/Response·설정 구조체. 데몬 설정은 `DSET` 매직 바이트 버전 헤더로 관리되므로 구조 변경 시 버전을 확인한다. wire 태그는 고정 핀되지 않으며, 저장된 설정 blob은 이전 형식과의 호환성 또는 reset 계획을 맞춘다.
3. **UI 검증**: `app/src/lib/ipc/validate.ts`가 새 필드를 검사하고, 모르는 값을 조용히 통과시키지 않는다. `lib/model/types.ts`, `lib/data/rpc-datasource.ts`, 화면 소비자까지 `rg`로 찾는다.
4. **서버 경로**: `dupesift-server/src/rpc.rs`의 dispatch와 HTTP bootstrap(`bootstrap.ts`, 서버 `bootstrap.rs`)이 같은 의미를 쓰는지 본다. 결정 대기 UI의 상태 조회는 일반 엔진 준비 gate에 막히지 않아야 한다.
5. **테스트**: `crates/dupesift-ipc/tests/protocol.rs`, `app/src/daemon.test.ts`, `app/src/lib/ipc/*.test.ts`. 버전 불일치 거부, 새 필드 왕복, 이전 설정 읽기를 넣는다. 실행된 테스트 수가 0이 아닌지 확인한다.
6. **설정 적용 경계**: 분석에 영향을 주는 설정은 진행 중인 파일의 snapshot을 바꾸지 않는다(`docs/invariants.md`). 켜고 끌 때 재분석 대기열이 필요하면 대상 수를 보여 준다(부분 클립 켤 때의 v40 방식).
7. **검증**: `./scripts/dev-env.ps1 test -Stage t1-ipc,t2-server`, `app`에서 `npm run check`·`npm test`, 그리고 실제 흐름(설정 변경 → 재시작 → 값 유지, 이전 버전 UI의 연결 거부)을 확인한다.
8. **문서**: 현재 버전 숫자는 문서에 복제하지 않는다(정본은 코드). 바뀐 계약·동작 설명만 `ARCHITECTURE.md`·`docs/`에서 갱신한다.
