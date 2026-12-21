# 코드 작성 관례

구현 세부를 문서에서 복사하지 말고 [ARCHITECTURE.md](../ARCHITECTURE.md)의 소스 지도를 따라 기존 패턴과 호출자를 먼저 확인한다. 안전 계약은 [invariants.md](invariants.md), 성능 변경은 [performance-maintenance.md](performance-maintenance.md)를 함께 따른다.

## 공통

- 오류·취소·호환성 의미가 같은 기존 타입과 helper를 재사용한다. 이름만 다른 전달용 wrapper를 만들지 않는다.
- 제품 진입점부터 실제 호출 경로를 추적하고 production, test, bench, example의 소비자를 검색한다.
- 정상 경로와 새 경로를 이유 없이 병렬 유지하지 않는다. reference 구현이 필요하면 테스트 범위와 동등성 목적을 명시한다.
- 시간·크기·동시성 단위는 변수명과 타입에서 드러내고 경계값·overflow를 테스트한다.
- 로그에는 판단에 필요한 구조화 필드만 넣고 원본 경로와 사용자 식별 정보는 노출하지 않는다.

## Rust

- 오류는 기존 `thiserror` 기반 타입으로 전파한다. 제품 경로의 `unwrap`·`expect`는 논리적 불가능이 코드로 증명되는 경우 외에는 쓰지 않는다.
- panic 격리, 취소 token, platform FFI는 이미 있는 경계를 확장한다. 새 전역 상태나 중복 registry를 만들지 않는다.
- 병렬 계산은 수집과 결정적 병합을 분리한다. 반환·DB 저장 전에 명시적으로 정렬해 실행 순서가 결과를 바꾸지 않게 한다.
- 쓰이지 않는 함수·필드·import를 `allow(dead_code)`로 숨기지 않는다. OS·feature 전용 코드는 정확한 `cfg`와 해당 대상 검증으로 한정한다.
- `rustfmt.toml`, `clippy.toml`, crate lint 설정을 따른다.

## DB와 성능 경로

- SQL은 `crates/dupesift-db/src/repo/`의 repository 경계를 통하고 반복 statement는 기존 캐시 패턴을 따른다.
- 긴 I/O나 CPU 계산 동안 write transaction을 잡지 않는다. 읽기·계산과 짧은 결과 반영 단계를 분리한다.
- 대량 작업은 SQLite 변수 제한과 peak memory를 고려해 batch 처리한다. batch 크기와 자료구조는 현재 소스와 측정으로 결정한다.
- 전체 코퍼스를 임시 집합으로 올리기 전에 SQL 차이 집합, iterator, 고정 버퍼와 기존 영속 인덱스를 검토한다.

## IPC

- 요청·응답 타입과 version gate는 `dupesift-ipc`가 소유한다.
- 프로토콜 변경은 Rust 타입, transport 테스트, 서버 RPC 디스패치(`crates/dupesift-server/src/rpc.rs`), TypeScript 런타임 validator를 함께 갱신한다. 프로토콜 enum은 postcard 인덱스 기반이라 변형을 맨 뒤에만 추가하고 `PROTOCOL_VERSION`과 `EXPECTED_PROTOCOL_VERSION`을 함께 올린다.
- 사용자 메시지는 안정된 코드와 분리하고, UI가 표시 문구의 단일 출처가 되게 한다.

## TypeScript·Svelte·UI

- 현재 Svelte 5 runes 패턴과 기존 데이터 소스를 따른다. 구식 상태 관리 방식을 새로 섞지 않는다.
- 외부·IPC 데이터는 `unknown`에서 검증한 뒤 사용한다.
- 잠재적으로 큰 목록은 기존 가상화 경로를 사용하고, 비동기 응답에는 stale 결과가 최신 상태를 덮지 못하는 경계를 둔다.
- 색상·간격·radius·타이포그래피 값은 `app/src/tokens.css`, 타입 안전한 이름은 `app/src/tokens.ts`를 사용한다.
- 상태를 색상만으로 전달하지 않고 텍스트나 아이콘을 함께 제공한다. 키보드·포커스·스크린리더 동작을 보존한다.

### 다국어 지원 (i18n)

- UI 문자열은 한국어(`ko`, 기본값)와 영어(`en`) 두 언어만 지원하며 `app/src/lib/i18n/`에서 관리한다.
- 새 사용자 노출 문자열을 추가할 때는:
  1. `app/src/lib/i18n/ko.ts`에 새 키와 한국어 원문을 먼저 추가한다 (단일 출처).
  2. `app/src/lib/i18n/en.ts`에 대응하는 영어 번역을 추가한다 (`Record<TranslationKey, string>` 타입으로 인해 누락 시 타입체크 실패).
  3. UI 및 모델에서는 `t("키", { 매개변수 })` 형태로 호출한다 (`{param}` 보간 및 한국어 fallback 내장).
  4. 숫자·날짜 표기는 활성 로케일 기반의 `Intl` 또는 포맷 유틸리티(`formatBytes` 등)를 통한다.
  5. 로케일 선택은 브라우저 로컬 스토리지에만 보관하며 데몬/IPC 설정(`DaemonSettings`)에 포함하지 않는다.

## 플랫폼과 이력

- 경로, argv, 파일 잠금, 휴지통, 자동 시작은 Windows와 Linux 의미가 다를 수 있으므로 대상별 테스트를 둔다.
- 완료 과정과 변경 이유는 `git log`와 `git blame`이 정본이다. 소스나 문서에 날짜별 changelog를 누적하지 않는다.
