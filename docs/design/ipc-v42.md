# IPC v42: 세 분류 토글·재분석 예상 수·썸네일 revision

> **과거 기록(2026-10-22, vidcull 시절)**: `ipc-change` 스킬이 "과거 번호를 현재 버전으로 보지 말라"는 예로 가리키는 문서라 남긴다. 지금 코드와 다른 점: 세 bool 토글은 검사 수준 `scan_level`(IPC 53~59)을 거쳐 IPC 60부터 항상 켜짐 + `learned_analysis_enabled` 하나로 바뀌었고, `AnalysisBackfillEstimate`는 삭제됐으며(`7650023`), 설정은 V41… 해석 사다리 대신 `DSET` envelope로 읽고, 썸네일 revision 입력에 `library_uuid`는 없다. 현재 동작은 [ARCHITECTURE.md](../../ARCHITECTURE.md) "데이터 위치·식별·분석 요구", 현재 IPC 버전은 `crates/dupesift-ipc/src/protocol.rs`를 본다.

2026-10-22 사용자 승인 범위: 세 분류 토글(0-3), 켜기 전 재분석 예상 수, 썸네일 revision(0-6-7). 빈 디렉터리 확인 UI(0-6-1)는 DB 설계가 필요해 다음 버전(v43)으로 나눈다. 체크리스트는 `ipc-change` 스킬, 백엔드 계약은 당시 `exact-only.md`(삭제, git 이력)가 정본이었다. 구현은 Claude, 1차 리뷰와 브라우저 실제 흐름 확인은 Antigravity가 한다.

## 1. 설정

`dupesift-ipc/src/protocol.rs::DaemonSettings` 끝에 두 필드를 더한다. 기존 `partial_clips_enabled`가 세 번째 토글이다.

| 필드 | 기본값 | 의미 |
| --- | --- | --- |
| `exact_duplicates_enabled: bool` | `true` | 완전 동일 결과 |
| `reencoded_duplicates_enabled: bool` | `true` | 유사(재인코딩): near + whole |
| `partial_clips_enabled: bool`(기존) | `false` | 유사(추정) |

- 최소 하나 ON: 데몬 저장 경로(`SetSettings` 처리)와 UI 양쪽에서 거부한다. 모두 OFF 요청은 `IpcError`로 돌려주고 저장하지 않는다.
- 데몬은 세 bool을 B2의 내부 분석 요구로 바꿔 기존 적용 경계(`apply_pending_analysis_requirements`)에 넘긴다. 새 경계를 만들지 않는다.

**저장 형식 함정**: 설정은 postcard(필드 순서) blob이고 `settings.rs::decode_settings`가 최신 → V41 → V38 → V37 → V34 → V31 순으로 시도한다(구현됨). postcard는 남는 바이트를 오류로 보지 않아, v41 blob을 V38 구조가 먼저 읽으면 파일 예산을 잃는다(테스트 `loads_v41_settings_blob_with_both_classes_on_and_partial_kept`). 필드를 끝에 붙이면 v41 blob은 최신 구조로 읽히지 않고 V38로 잘못 읽힐 수 있다. 그래서 현재 구조를 `DaemonSettingsV41`로 고정해 최신 바로 다음에 시도하고 `exact=true, reencoded=true, partial=기존값`으로 변환한다. serde `default` 속성은 postcard에서 효과가 없으므로 근거로 쓰지 않는다. 테스트: v41 blob 왕복, V38 이하 blob이 V41로 오인되지 않음.

## 2. 재분석 예상 수

`Request::PartialBackfillEstimate`를 일반화한 `Request::AnalysisBackfillEstimate { exact, reencoded, partial }`와 `Response::AnalysisBackfillEstimate(u64)`로 바꿨다(옛 요청은 제거, HTTP 명령은 `analysis_backfill_estimate`). 값은 B3의 공통 후보 계산(파일별 합집합, 실제 디코드는 내용당 1회)을 그대로 부른다. 작업을 넣지 않는다. 기존 `PartialBackfillEstimate`는 B3 결과에 따라 같은 계산의 partial 전용 호출로 남기거나 제거한다(프로토콜 버전이 함께 오르므로 순서 호환은 필요 없다).

## 3. 썸네일 revision(0-6-7)

- `FileDetail`에 `thumbnail_revision: String`(opaque)을 더한다. 값은 서버가 만든 해시의 hex다.
- 입력: 라이브러리 식별(DB meta `library_uuid`, 없으면 DB 초기화 세대) + 내용 식별. 내용 식별은 `content_hash`가 있으면 그것, 없으면 `quick_hash`·크기·`mtime_ns`·경로 해시다. 지금 `thumbnails.rs::thumbnail_key`는 해시가 없으면 경로·크기만 써서, 동일만 모드의 크기 유일 파일이 같은 크기로 바뀌면 옛 썸네일을 낸다. 서버 디스크 캐시 키와 single-flight 키도 같은 함수로 맞춘다(호출자 `bridge.rs` 2곳, `indexing.rs` 2곳).
- 경로·해시 원문을 UI에 노출하지 않는다.
- UI(`Thumbnail.svelte`, `rpc-datasource.ts`, `validate.ts`, `types.ts`): 캐시·진행 중 요청 키를 `(fileId, thumbnail_revision)`으로 바꾼다. revision이 바뀌면 이전 이미지를 비우고 다시 요청하고, 늦게 도착한 이전 응답은 새 키를 갱신하지 못한다. 기존 LRU 상한·null 재시도·진행 중 promise 구분을 유지한다.
- 테스트(plan 0-6-7): `same_file_id_new_revision_refetches_thumbnail`, `old_thumbnail_response_cannot_overwrite_new_revision`, `reset_invalidates_thumbnail_namespace`, 서버 쪽 같은 크기 내용 변경 시 키 변경.

확인 필요: DB 초기화(reset) 뒤 `library_uuid`가 바뀌는지. 바뀌지 않으면 초기화 세대를 meta에 두는 방안을 구현 중 정하되 새 표는 만들지 않는다.

## 4. UI

옵션 화면(`routes/(app)/options/+page.svelte`, `lib/data/settings.ts`)에 "검사할 중복 종류" 묶음: 완전 동일 / 유사(재인코딩) / 유사(추정·부분 클립). 첫 노출은 세 체크박스 그대로 둔다(세 토글 결정). 
- 끄는 쪽은 "이 종류의 묶음이 목록에서 사라집니다. 검토 판단은 남습니다."를 보인다.
- 켜는 쪽은 저장 전에 예상 수를 요청해 "기존 파일 N개를 다시 분석합니다"를 보인다(부분 클립 켤 때의 기존 안내를 일반화).
- 마지막 하나를 끄는 조작은 막는다.
- "완전 동일만"이면 "영상 분석을 건너뛰어 처음 검사가 빨라집니다"를 보인다. 수치는 측정 전까지 쓰지 않는다.
DESIGN.md(평면·시스템 폰트·절제된 색)를 따른다.

## 5. 버전·검증

- `PROTOCOL_VERSION` 41 → 42, `app/src/daemon.ts::EXPECTED_PROTOCOL_VERSION` 42를 같은 커밋에서.
- `cargo test -p dupesift-ipc -p dupesift-daemon -p dupesift-server`(crate별), clippy `--all-targets`, `app`에서 `npm run check`·`npm test`.
- 실제 흐름(Antigravity, 브라우저): 동일만 저장 → 재시작 → 값 유지·묶음 목록에 EXACT만 / 재인코딩 켬 → 예상 수 표시 → 재분석 진행 / 모두 끄기 거부 / v41 UI의 연결 거부.
- 처음 검사 시간: 같은 합성 입력을 기본 설정과 동일만으로 각각 새 DB에 인덱싱해 비교한다(당시 exact-only.md §7). 이 수치가 나오기 전에는 절감률을 문서·UI에 쓰지 않는다.
