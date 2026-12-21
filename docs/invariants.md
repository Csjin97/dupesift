# 불변식

이 문서는 구현 방법이 아니라 변경 후에도 유지해야 하는 제품 계약만 기록한다. 현재 함수·상수·버전은 [ARCHITECTURE.md](../ARCHITECTURE.md)가 안내하는 실제 소스와 테스트에서 확인한다.

## 지문 결정성과 호환성

- 같은 입력과 정준 디코드 조건은 Tier 1·Tier 2 지문과 직렬화 결과가 바이트 단위로 같아야 한다.
- golden bit, SIMD/scalar 동일성 실패를 기대값 갱신만으로 숨기지 않는다.
- 지문 형식은 dupesift 형식 1(`DPSF 1`)에서 시작한다. 계산이나 배치를 바꿀 때는 `FORMAT_VERSION`을 올리고, 이전 형식 라이브러리는 서버의 rebuild 승인 게이트(`fingerprint_profile::requires_rebuild`)를 거쳐 전체 재분석한다(유휴 시 자동 갱신 없음).
- 재분석(rebuild) 시 설정·등록 폴더·경로/hash 기반 판단·완료된 삭제 이력은 보존하며, 미완료 삭제가 있으면 rebuild를 막는다. 구 지문·자동 그룹·파생 색인은 이식하지 않는다.
- 회전·반전 display transform이 있는 영상은 핀된 FFmpeg의 표시 방향을 정준으로 유지한다.

## 실패와 취소 격리

- 파일 하나의 parse/decode panic이 데몬을 종료하지 않도록 파일 작업의 `catch_unwind` 경계를 유지한다. 어떤 프로필에도 `panic = "abort"`를 추가하지 않는다.
- FFmpeg 조기 중단 예산은 gate·scheduler 대기가 아니라 해당 파일의 자식 프로세스가 실제 실행된 시간만 센다.
- 취소나 timeout이 확정된 파일은 같은 fallback 사슬에서 batch/per-frame, hardware/software 또는 daemon 재시도를 중복 실행하지 않는다.
- 정상 완료된 지문을 사후 wall-clock 시간만으로 실패·격리하지 않는다.

## 삭제 안전

- 휴지통 이동(`MoveToTrash`)과 영구 삭제(`DeletePermanent`)는 UI, IPC, 데몬에서 명시적으로 구분한다.
- 두 모드 모두 최종 대상 검증, DB soft-delete, 삭제 저널과 부분 실패·크래시 복구 경계를 거친다.
- 휴지통 실패를 영구 삭제로 자동 전환하지 않는다. 휴지통에서 복원된 파일은 DB 상태를 회복할 수 있어야 한다.
- 영구 삭제는 복원 불가 경고와 별도 확인 뒤에만 실행하며 파일 자체의 undo를 약속하지 않는다.
- 삭제 직전 파일 변경, 이미 사라진 파일, 요청 일부만 실패한 경우를 안전하게 처리한다.

## IPC·DB·설정 호환성

- `dupesift-ipc` 프로토콜 버전 불일치는 하드 게이트로 거부한다. 예외 우회 경로를 만들지 않는다.
- TypeScript는 IPC 응답을 `app/src/lib/ipc/validate.ts`에서 런타임 검증하며 `as` 단언으로 건너뛰지 않는다.
- 배포된 DB migration은 호환 계획 없이 다시 쓰지 않는다. 새 migration은 순서·원자성·재실행·이전 DB 승격 테스트를 갖춘다.
- `NormalizedPath`는 저장 문자열에서 OS 원본 경로로 손실 없이 왕복해야 한다. Unix에서는 `\`를 이름 문자로 유지하고 UTF-8이 아닌 이름은 버전 태그가 붙은 reversible storage 표현을 쓴다. 저장 키 의미가 바뀌면 `path_identity_format` rebuild 게이트를 거쳐 등록 폴더·판단·삭제 이력을 보존한 채 재구축한다.
- 설정은 검증 후 즉시 영속화하되, 분석에 영향을 주는 값은 진행 중인 파일의 snapshot을 바꾸지 않는다. 최신 generation의 런타임 설정은 pipeline이 빈 경계에서 적용한다. 심층 분석(`learned_analysis_enabled`)·best-copy 설정은 실행 중인 매칭이 끝난 뒤 적용하며, 혼합 변경은 같은 최신 generation을 유지한 채 두 경계로 나눌 수 있다. 실행 중인 매칭의 스레드 예산도 작업 snapshot을 유지하고 다음 패스부터 바뀐다.
- 시작·일시정지·전체정지 상태는 `RunController`가 소유한다. 일반 설정 저장이 실행 상태를 암묵적으로 바꾸지 않는다. 예외로 폴더 추가와 재스캔은 명시적 탐색 요청이므로 정지·일시정지·초기화 뒤에도 탐색과 인덱싱을 시작한다(정지 정리 중에는 끝난 뒤 사용자가 시작한다). 명시적 pause/stop과 폴더 제거 같은 안전 제어는 즉시 적용한다.

## 메타 예산과 recall

- Tier 2 지문과 부분 클립 지문 blob은 각각 메타 예산(`TIER2_BUDGET_BYTES`) 안에 저장한다.
- 영상 한 개의 전체 DB 메타데이터(payload, SQLite row, 보조 index·posting)는 측정해 커밋 메시지에 기준선으로 남긴다. 이를 늘리는 변경은 측정값과 함께 승인받는다.
- Tier 2 축약은 첫·마지막 scene을 포함해 전체 시간축에서 결정적으로 표본화한다. 앞부분만 자르지 않는다.
- 예산 때문에 후보나 posting을 잘라 recall을 낮추지 않는다. 파생 인덱스를 만들 수 없으면 정확한 전체 스캔 fallback을 사용한다. 예외: 최종 판정을 바꾸지 않는 후보 단계의 표본·상한(부분 클립 LSH, whole 장면 간격 표본, 정밀 검사 audio route)은 [performance-maintenance.md](performance-maintenance.md) "DB·매칭"의 측정 조건을 따른다.
- 같은 크기의 active 파일이 둘 이상이면 빠른 해시를 갖고, 빠른 해시가 같은 파일은 모두 전체 content hash를 갖는다. 크기가 유일한 파일은 전체 해시를 계산하지 않을 수 있다. 인덱싱 완료 기준은 현재 적용된 분석 요구를 충족한 파일 revision 증거이며, 재인코딩 판정이 항상 켜져 있으므로 지문 존재를 요구한다.

## 매칭 의미

- `EXACT`는 content hash 동일성만 나타낸다.
- near의 `VERY_LIKELY`는 브리지·단일 연결 직접 재검증 뒤 분할해 파일당 최대 한 그룹에만 속하며(다리 파일은 직접 거리 최소 → 그룹 크기 최대 → 최소 `file_id` 순으로 한쪽에만 배정하고 남은 단독 파일은 그룹으로 표시하지 않되, 직접 일치 간선은 `similarity_edges`에 유지한다), whole-file의 `VERY_LIKELY`는 non-transitive다. 두 그룹의 edge·조회·삭제 의미를 섞지 않는다.
- 증분 재구축은 영향받지 않은 그룹의 ID, 구성과 best-copy를 바꾸지 않는다.
- 전경 완료는 pipeline이 비고 같은 kind의 지금 실행 가능한(`priority >= 0`, `enqueued_at <= now`) PENDING이 없는 상태다. 전경 작업이 실제로 완료된 뒤 이 상태가 되면 전체 매칭을 한 번 요청한다. 시작·재개 시 빈 상태의 첫 관측이나 backfill 완료만으로는 새 전환을 만들지 않는다. 같은 전환의 재매칭·재시도 요청은 한 제출로 합치고 Busy 재시도 대기를 지킨다. backfill 정리·크기 캐시 해제는 미래 작업·음수 우선순위까지 포함한 큐 전체 비움에서만 한다.

## unsafe와 디코더 범위

- 새 `unsafe`는 원칙적으로 금지한다. 불가피한 OS FFI만 최소 범위의 `allow`와 구체적인 `SAFETY` 근거로 격리한다.
- 예외: 측정으로 채택된 x86 SIMD 커널(현재 `dupesift-matcher` `dot_i8`의 AVX2 경로). 런타임 기능 검출(`is_x86_feature_detected!`) 뒤에서만 호출하고, 이식 가능한 폴백을 유지하며, 스칼라 기준과 모든 입력에서 같은 결과임을 property test로 확인한다. 전역 `target-feature`·`target-cpu` 변경은 하지 않는다.
- 영상 디코드는 FFmpeg 경로를 사용한다. 남아 있는 H.264 비트 판독·HEVC SPS 판독은 컨테이너 메타데이터 처리를 위한 것이며 자체 영상 디코더로 간주하지 않는다.
- 선택형 디코드 sidecar를 사용할 때도 정준 FFmpeg 표본과 지문 동일성을 검증한다.

## 서버 보안 및 생명주기 계약

- 비루프백 바인딩(`!is_loopback()`, `0.0.0.0`, LAN IP, 외부 IPv6 등) 시 `DUPESIFT_API_TOKEN` 환경변수가 설정되지 않으면 서버 시작을 즉시 거부(exit code 1)한다. 오직 로컬 루프백(`localhost`, `127.0.0.0/8`, `::1`)에서만 토큰 없이 시작할 수 있다.
- 토큰 없는(루프백) 서버는 `Host`가 `localhost`·IP 리터럴·`DUPESIFT_ALLOWED_ORIGINS`의 호스트가 아니면 모든 경로를 `403 HOST_FORBIDDEN`으로 막는다(DNS rebinding으로 썸네일·상태 조회 차단). `Host`가 없거나 UTF-8이 아니면 같은 `403`이다(HTTP/2는 URI authority를 본다). 토큰 서버는 틀린 `Bearer`를 로그인 실패와 같은 IP별 제한에 세고, 차단된 IP는 모든 `/api/*` 요청에서 `429`를 받는다. `/health`와 정적 UI는 차단 중에도 열려 있다(`auth::guard_requests`).
- CORS 차단: `OPTIONS` 프리플라이트 요청뿐 아니라 모든 HTTP 요청에 대해 비인가 `Origin` 헤더 감지 시 RPC 핸들러 진입 전 즉시 `403 Forbidden`으로 차단한다.
- Graceful Shutdown 수명주기: 정상 HTTP 서비스 시간은 무한 유지되며, 종료 신호(SIGINT/SIGTERM 또는 `shutdown_server` RPC) 수신 시점부터 독립적인 10초 드레인 타임아웃이 측정된다. 타임아웃 만료 시에도 `process::exit` 강제 호출을 배제하고, 진행 중인 blocking I/O 작업(DB 트랜잭션, 파일 삭제 등)이 안전하게 완료되도록 보장한다.
- 401 재시도 화이트리스트: 클라이언트(웹 UI)는 인증 실패(401) 발생 시 토큰 입력 모달을 띄운 뒤, 오직 `SAFE_READ_COMMANDS`에 포함된 안전한 조회/멱등성 명령만 1회 재시도하며 상태 변경 RPC(삭제, 셧다운, 재스캔 등)는 중복 실행 방지를 위해 자동 재시도하지 않는다.
- Multi-Index Hashing (MIH) 최소 거리 계약: 같은 `FileId`가 여러 키로 조회되면 항상 그중 최소 해밍 거리를 결정론적으로 쓴다.

## 업데이트 시작 계약

- 새 버전의 최초 시작에서 호환성을 확인한다. 호환되는 업데이트는 지금처럼 묻지 않고 바로 시작한다.
- 호환되지 않으면 서버는 실행한 채 "업데이트 결정 대기" 상태로 두고, UI를 열면 선택 화면을 보여 준다. 결정 전에는 기존 DB를 수정하는 초기화·마이그레이션도 실행하지 않는다.
- Docker·Unraid에서도 브라우저를 열어 결정할 때까지 대기하며, 이 상태 때문에 종료하거나 재시작을 반복하지 않는다.
- 결정이 완료되면 이를 영속적으로 기록해 같은 업데이트에 다시 묻지 않는다. 결정 전 재시작은 대기 상태로 돌아간다. 사용자 검토 판단·설정의 보존과 삭제·취소·복구는 이 문서의 삭제 안전·IPC·DB·설정 호환성 절과 함께 설계한다.
