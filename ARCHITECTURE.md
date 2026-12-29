# ARCHITECTURE

이 문서는 구현 세부의 복제본이 아니라, 현재 코드를 찾아가기 위한 구조 지도다. 의존성·버전·상수는 각 매니페스트와 소스에서 확인한다.

## 시스템 경계

### 1. 단일 바이너리 웹 서버 (`dupesift-server` — 기본 배포 모드)

```text
┌────────────────────────────────────────────────────────────────────────┐
│ dupesift-server (단일 서버 프로세스)                                   │
│                                                                        │
│  ┌──────────────────────┐  HTTP/RPC   ┌─────────────────────────────┐  │
│  │ 내장 Web UI(Svelte 5)│ ◄─────────► │ Axum 웹 서버 (src/rpc.rs)   │  │
│  │ (assets.rs RustEmbed)│             └──────────────┬──────────────┘  │
│  └──────────────────────┘                            │ direct call     │
│  ┌──────────────────────┐             ┌──────────────▼──────────────┐  │
│  │ Windows 시스템 트레이│             │ DaemonRequestHandler        │  │
│  │ (tray.rs Win32 API)  │             │ ├─ 파일 탐색·파싱·디코드     │  │
│  └──────────────────────┘             │ ├─ 지문·중복 매칭           │  │
│                                       │ ├─ 썸네일·삭제·설정·작업 제어│  │
│                                       │ ├─ 정밀 검사(ONNX Runtime)  │  │
│                                       │ ├─ SQLite DB (WAL, mmap)    │  │
│                                       │ └─ FFmpeg CLI 자동 감지     │  │
│                                       └─────────────────────────────┘  │
└────────────────────────────────────────────────────────────────────────┘
```

- **`dupesift-server`**는 Svelte 5 웹 UI 정적 애셋을 자체 바이너리에 내장(`RustEmbed`)하고, Axum 웹 서버와 백그라운드 인덱싱 데몬을 단일 프로세스에서 조립합니다.
- **보안 모델**:
  - **인증 토큰**: 루프백(`127.0.0.1`, `localhost`, `[::1]`) 외 모든 비루프백 바인딩(`0.0.0.0`, LAN IP) 시 `DUPESIFT_API_TOKEN`이 필수이며, 누락 시 기동을 거부합니다.
  - **CORS 보안**: `OPTIONS` 프리플라이트 및 일반 HTTP 요청 모두에서 비인가 `Origin` 헤더 감지 시 핸들러 진입 전 즉시 `403 Forbidden`으로 차단합니다.
  - **클라이언트 401 보호**: 안전한 조회성 명령(`SAFE_READ_COMMANDS`) 화이트리스트만 토큰 갱신 후 1회 재시도하며, 삭제·재스캔·종료 등 상태 변경 RPC는 자동 재시도되지 않습니다.
- **통합 Graceful Shutdown**:
  - 정상 서비스 시간은 무한 유지되며, 종료 시그널 관측 시점부터 독립적인 **드레인 타임아웃**이 동작합니다(시간은 [docs/invariants.md](docs/invariants.md)).
  - 신규 요청 차단(세마포어 닫힘) → HTTP 연결 드레인 → 데몬 및 파일 워처 작업 완료 대기 및 런타임 패닉 실시간 감시.
- `dupesift-daemon`이 무거운 작업과 영속 상태를 소유하며, `dupesift-server`가 이 crate를 링크해 같은 프로세스에서 구동합니다.
- FFmpeg CLI는 외부 프로세스입니다. ONNX Runtime은 실행 시 동적으로 읽는 라이브러리입니다(`ort` load-dynamic).

## 주요 실행 흐름

- 재다운로드의 유지는 파일을 건드리지 않고 현재 삭제 배치까지 알림을 숨긴다. 서버는 저널 작업을 직렬화하면서 최근 유지 한 건의 이전 숨김 값과 일회용 토큰을 기억한다. `undo_keep_redownloads`는 토큰과 파일별 배치가 일치해야 전체를 복원한다. 후속 유지·삭제·삭제 취소 요청이나 서버 재시작으로 토큰은 만료된다.

```text
scan/watch
  → 작업 큐
  → probe·decode
  → content/Tier 지문
  → SQLite repository
  → exact·near·whole·partial 매칭과 ranking
  → (심층 분석 learned_analysis_enabled일 때) 같은 디코드에서 학습 임베딩·Chromaprint → pHash 매칭 직후 Level-1 후보 → 정렬 검증
  → IPC / RPC 응답
  → UI 모델과 화면
```

인덱싱의 파일 기반 제품 경로는 `dupesift-daemon/src/pipeline.rs`의 지속 실행 풀을 사용한다.
`prepare_index`가 읽기·해시·파싱 결과를 제한된 준비 큐로 넘기고, `analyze_index`가
시각·오디오 분석 결과를 반환한다. 기본 분석 결과는 전용 저장 스레드가 배치로 반영한다.
파일별 savepoint로 실패를 격리하며 썸네일 파일 쓰기는 DB 커밋 뒤에 수행한다.
매칭은 `matching_exec.rs`의 전용 스레드와 DB 연결에서 실행한다. 매칭 중에도 읽기·해시,
디코딩과 결과 저장을 계속한다. 매칭은 입력 세대를 기록하고 쓰기 트랜잭션마다 검증한다.
계산 중 입력이 바뀌면 오래된 결과 반영을 거부하고 최신 데이터로 재시도한다.
큐의 전체 미완료 파일 수는 실행 예산에 비례해 제한하며, 동일 해시의 후속 분석은 준비 큐에
남겨 스레드가 `SingleFlight`를 기다리지 않게 한다. 워커와 DB 연결은 다음 작업에서 재사용한다.

영상 디코드는 FFmpeg 균일 시간 표본 경로를 사용한다. 심층 분석이 켜지면 `indexing/split_decode.rs`가 FFmpeg
한 번(NUT `split-noref`)으로 pHash 회색 표본, 학습 RGB(1 fps, 256×256), 병합 Chromaprint를 함께 만든다. 컨테이너 probe는
Rust에서 MP4/MKV 헤더를 우선 처리하고 실패·미지원 시 ffprobe로 넘기며, 자체 H.264·HEVC 영상 디코더는 없다. 부분 분석은 별도 지문 경로를 사용한다.
인덱싱 결과 반영은 저장 스레드와 `single_flight.commit` 뮤텍스로 직렬화한다. 보통의 매칭은
이 잠금을 쓰지 않지만, 세대 충돌이 반복되면 매칭 패스 동안 같은 잠금을 잡아 인덱싱 반영을 막는다
(`matching_exec.rs`, `indexing/mod.rs::after_match_request`). `regroup_queue`는
변경 세대를 기록하며 매칭은 읽었던 세대만 확인·제거한다. 준비 큐는 메모리에만 있고 파일
작업은 저장 완료까지 영속 큐의 `RUNNING`으로 남는다. 종료 시 준비 작업을 재등록하고,
비정상 종료 뒤에는 기존 `RUNNING` 복구로 다시 계산한다. 설정 변경은 미완료 작업을 배출한
경계에서 적용하므로 한 파일의 읽기·분석·저장은 같은 설정을 사용한다.

초기 탐색은 `scan_runs`·`scan_directories`에 디렉터리별 완료 상태를 저장하고 미완료
디렉터리부터 재개한다. 읽기 오류는 완료로 처리하지 않는다. 파일 비교는 배치 경량 조회를
사용한다. 진행률의 대기·실행·완료 및 바이트 합계는 DB 트리거가 증분 유지한다.
지문 바이트는 `fingerprint_blobs`에 공유 저장하고 `fingerprint_refs`가 파일별 분석 상태를
보유한다. 기존 `fingerprints` 읽기 인터페이스는 뷰로 유지하며 마지막 참조 삭제 시 바이트를 회수한다.
dupesift baseline v001은 whole 후보 색인을 DB에 두지 않는다. 매칭 때마다 활성 지문에서 표본 키
posting을 메모리로 만든다(`whole.rs`). 처음 검사와 바뀐 파일이 많은 증분은 모든 파일의 posting을 정렬해
질의하고(`sampled_candidate_pairs`), 바뀐 파일이 적은 증분은 바뀐 파일의 키 표에 라이브러리 posting을 흘려
맞춘다(`streamed_candidate_pairs`). 흔한 키도 생략하지 않는다. 파일마다 정보 있는 장면을 최대
`MAX_INDEXED_SCENES`(200)개까지 일정 간격으로 골라 posting을 만들고, 그래도 파일당 예산(`WHOLE_INDEX_VIDEO_BUDGET`)을
넘을 때만 가운데 영역 view 키를 빼고 간격을 넓힌다(`whole_postings_within_budget`). 판정은 전체 지문으로 검증한다. DB에는 매칭이 반영한 파일 목록
(`whole_index_files`)만 남고, 활성 지문과의 차이가 바뀐 파일 목록 밖에 있으면 전체 재매칭한다.
파일의 물리 삭제는 `FilesRepo::delete`를 통한다.
부분 클립도 baseline v001에서 DB posting을 두지 않는다. 파일 단위 MIH 조회가 우연한 키 일치로 거의 모든
파일을 후보로 돌려줬기 때문이다. 증분·처음 전체 매칭은 두 단계로 찾는다(`partial/lsh.rs`,
`durable.rs`의 `discover_delta_db`). 1단계는 매칭 때마다 메모리에서 비트 표본 LSH 키를 만들어 같은 시간
오프셋에 충분히 맞는 파일 쌍만 후보로 고른다. 2단계는 바뀐 파일마다 그 파일과 후보만으로 작은 색인을
만들어 실제 거리·투표·정렬로 판정한다(MIH 없이 상대 장면을 직접 비교). 증분에서는 바뀌지 않은 상대 쪽에서도
같은 쌍을 찾고, 같은 쌍의 결과는 처음 검사처럼 번호가 큰 파일 쪽 것을 남겨 추가 순서와 무관하게 같다. 1단계는 후보를 고르기만 하므로 오탐을 늘리지 않는다. DB에는 파일별
장면 수(`partial_index_files`)와 결과 그룹만 남는다.
재구축 실패 시 기존 그룹을 유지하고 오류를 반환한다. baseline v001은 near 파생 색인과 파일별
색인 완료 상태를 저장하고 whole·부분 클립 posting은 메모리에서 재구축한다. 마이그레이션 자체는 VACUUM을 실행하지 않는다.
시작 시 빈 페이지 비중이 기준을 넘으면 `startup::compact_if_fragmented`가 파일을 축소한다.
새 DB를 이전 실행 파일로 직접 여는 다운그레이드는 지원하지 않는다. 이전 버전으로 되돌릴 때는
업그레이드 전 DB를 함께 복원해야 한다.

정밀 검사(심층 분석 `learned_analysis_enabled`, 기본 꺼짐)는 별도 작업자 없이 기본 인덱싱·매칭 경로 안에서 돈다.
파일별 학습 임베딩(`student_medium256_ep30_v1`)은 위의 단일 디코드가 넘긴 RGB 프레임을 `precise/infer_pool.rs`가
ONNX Runtime(`ort` load-dynamic, `vendor/onnxruntime`·`vendor/models` 매니페스트로 고정)에서 계산해
`learned_embeddings`(v002)에 두고, Chromaprint AUD3는 `fingerprint_signals`에 둔다. NULL은 미처리이고
AUD3U는 분석 불가, AUD3S는 확인된 전체 무음, AUD3A는 분석한 단어와 유효성 정보다.
무트랙과 분석 실패는 무음 판정에 쓰지 않는다. 이미 기본 분석을 마친 파일은
학습 전용 backfill 작업(`LEARNED_BACKFILL_PRIORITY`)으로, 오디오가 빠진 파일은 사후 단계가 채운다.
검증은 `indexing/mod.rs::run_learned_post_stage`가 pHash 매칭 직후 `precise/post_stage.rs`로 실행한다.
패스마다 메모리에서 Level-1 창 색인(`dupesift-matcher/src/learned_index.rs`, 창 수로 exact/IVF 선택)을 만들고
학습·오디오·pHash 후보를 합쳐 정렬 검증한 결과를 `learned_relations`(v003)에 남긴다. pHash 그룹은 바꾸지 않고
학습 경로만 찾은 관계는 `duplicate_groups.origin = 'learned'` 그룹이 된다. 설계와 채택 근거는
[docs/design/precise-scan.md](docs/design/precise-scan.md).

추론 장치는 `precise/runtime.rs`가 고른다. GPU 추론 설정(`gpu_inference`, 기본 꺼짐)이 켜지면 GPU 플러그인
실행 공급자(Linux: OpenVINO 플러그인), 내장 GPU 공급자(Windows DirectML, 그 밖 CUDA), CPU 순으로 시도하고,
꺼져 있거나 모두 실패하면 CPU를 쓴다.
GPU와 CPU 임베딩은 섞여도 된다(어느 공급자가 만들었는지 저장하지 않는다). 런타임 버전은 플랫폼별로 고정된다
(Windows는 ORT DirectML 빌드 + DirectML.dll, 그 밖은 ORT CPU 코어 + OpenVINO 플러그인; `ORT_VERSION`,
`vendor/onnxruntime/MANIFEST.toml`). ORT 원격 측정은 끈다(`with_telemetry(false)`).

전체 정지는 실행 루프가 배정된 작업을 회수할 때까지 `Stopping`을 유지한다.
RPC는 실행 중인 작업을 먼저 재큐잉하지 않으며, 회수 완료 후 `Idle`에서 다시 시작한다.
완전 초기화는 `work_barrier.rs`로 새 쓰기 작업의 진입을 막은 뒤 분석·매칭·스캔·썸네일
작업의 소유권 반환을 기다린다. 대기 시간이 초과되면 DB를 지우지 않고 실패를 반환한다.
인덱스 삭제와 등록 폴더 설정 변경은 같은 DB 트랜잭션으로 처리하며, 캐시 정리가 끝나야
완료를 응답한다. 초기화 전 대기하던 설정은 비워진 폴더 목록을 가진 설정으로 교체한다.
초기화 커밋 후 메모리 세대를 올려 다음 매칭에서 이전 부분 중복 캐시를 버린다.
실행 제어 명령은 부수 효과까지 직렬화하며, `Stopping` 중 시작 요청은 거부한다.
폴더 탐색 실행기는 루트별 대기·진행·완료·실패 상태를 메모리에 유지한다. 추가 폴더만
병합하고 재개 시 중단·실패한 루트만 다시 탐색한다. 제외 규칙 변경은 해당 루트를 다시
탐색한다. 프로세스 재시작 시 영속 폴더 설정을 다시 읽고, 규칙이 같은 미완료 탐색은 DB의
디렉터리 체크포인트를 재사용하되, 중단 중 watcher의 감시 범위를 보장할 수 없으므로 모든
재개에서 완료 디렉터리도 다시 순회한다. 기존 크기·mtime·inode 비교로 변경 파일만 큐에 넣고,
디렉터리별 통계는 덮어써 중복 합산하지 않는다. 실패 디렉터리는 재시도하며, 취소된 부분 탐색은
삭제 조정을 실행하지 않는다. 이미 완료한 탐색을 새로 요청하면 처음부터 다시 확인한다.
진행 조회는 시간 제한 후 재시도하며, 제어 명령 뒤에는 명령 전 조회와 별도로 최신 상태를
확인한다. 같은 폴링 주기에 HTTP `engine_status`를 조회하여 엔진 오류·준비 상태와 매칭
단계를 표시한다. 이 JSON 확장은 postcard IPC 형식이나 DB 스키마를 바꾸지 않는다.
결과 목록의 갱신 여부는 개수뿐 아니라 `groups_revision` 변경도 반영한다.

삭제는 리뷰 UI 확인에서 시작해 IPC/RPC, 데몬 삭제 조정, 삭제 저널과 파일 시스템, DB soft-delete 경계를 지난다. 화면 책임은 대시보드(작업 제어·진행·실패·폴더 현황)와 중복 리뷰(비교·정리)로 나뉜다. 진행 스냅샷은 `app/src/lib/stores/progressStore.svelte.ts`가 단일 소유하며 두 화면이 구독한다. 설정은 IPC/RPC로 저장되고 UI 쓰기는 직렬화된다. 실행 중 분석 작업에 적용되는 시점은 [docs/invariants.md](docs/invariants.md)의 계약을 따른다.

실제 파일 변경은 `bridge/delete.rs`가 batch ID와 원래 경로에서 결정적으로 계산한 같은 볼륨의
작업 전용 staging 경로에서 `FileRemover`가 열린 파일 identity와 크기·mtime을 다시 확인한 뒤
수행한다. 휴지통 모드는 검증 후 원래 경로로 no-overwrite 복귀한 다음 네이티브 휴지통에
전달해 휴지통 항목의 복구 위치를 원래 경로로 유지한다. 저널에는 사용자용 원래 경로만 남기며,
실패·경합 시 pending 저널과 staging 파일을 보존한다. pending 저널은 원본을 옮기기 전에 디스크에
확정(`durable_transaction`)하고, 파일을 실제로 처분한 직후 `disposed_at`을 남긴다. 복구는 원본과
staging 사본이 모두 없어도 처분 기록이 있을 때만 삭제로 확정한다(Unraid shfs에서 디스크 하나가
빠지면 부모 폴더는 읽혀도 두 파일이 함께 안 보인다). 영구 삭제 배치는 마지막 Undo 장벽이며
이전 배치를 건너뛰지 않는다.

`folder_match_mode`는 목록과 회수 가능 용량 집계에서만 같은 등록 루트 안의 그룹을 숨긴다.
매칭 결과는 바꾸지 않으며, 경로 비교는 `NormalizedPath::compare_key`를 사용한다.
진행 스냅샷의 `roots`는 `progress_root_totals`와 이미 분류한 실패 경로를 읽는다.
`progress_paths` 쓰기 트리거가 중첩 루트까지 증분 집계하며, 설정 변경은 같은 트랜잭션에서
루트 카운터를 재구축한다. revision 변경 때도 경로 전체를 다시 집계하지 않는다.

`ReplaceWithLink`는 기존 삭제 계획·파일 변경 검증을 거쳐 파일을 휴지통으로 옮긴 다음
원래 경로에 보관 파일의 하드/심볼릭 링크를 만든다. 생성 실패는 해당 파일만 복원하며,
저널의 `link_kind`로 복구와 실행 취소를 구분한다. 실행 취소는 대상이 여전히 보관 파일을
가리키는 링크일 때만 진행하고, 실제 링크를 임시 보관한 뒤 휴지통 원본을 복원한다.
휴지통 API가 지원되지 않으면 링크를 원래 위치에 돌려놓고 거부한다. 일부만 복원되면
미복원 항목의 저널을 남긴다. Windows 심볼릭 링크 권한과 FUSE/NAS 링크 지원은
플랫폼 제약이며, 오류 코드를 반환하고 원인 로그를 남긴다.
링크 대체는 OS 휴지통의 목록·복원 기능이 필요하므로 `.Recycle.Bin` 대체 이동을 사용하지 않는다.
일반 휴지통 삭제는 기존 대체 이동을 유지한다. 링크 배치의 `best_file_id`는 실제 링크 대상을 고정한다.

## 데이터 위치·식별·분석 요구

- 데이터 디렉터리는 `DUPESIFT_DATA_DIR` → `LOCALAPPDATA/dupesift` → 임시 폴더 `dupesift` 순으로, DB는 `DUPESIFT_DB` → 시작 화면에서 고른 위치(`<데이터>/db-location.txt`) → `<데이터>/dupesift.db` 순이다. server와 daemon이 같은 DB를 열도록 경로 결정은 `dupesift-daemon/src/settings.rs::data_dir`·`db_path_with_source` 한 곳에서 한다. 이전 이름 vidcull의 `VIDCULL_*` 환경 변수와 데이터 디렉터리는 읽지도 바꾸지도 않는다.
- DB 식별은 `PRAGMA application_id` `DPSF`(`schema/v001.sql`, `connection.rs`)다. 식별이 다르거나 없는 SQLite 파일은 `storage.foreign_database`로 거부하고 이전·교체·체크포인트·삭제하지 않는다. 읽기 전용 검사가 `-wal`/`-shm`을 만들거나 바꾸지 않아야 한다. 이때 시작 화면은 `/api/bootstrap/db-location/{inspect,select}`(엔진 게이트 밖)로 새 위치를 검사·저장하고 재시작을 안내한다. 검사(`dupesift-daemon/src/db_location.rs`)는 파일을 만들거나 옮기지 않고 주변 폴더를 훑지 않으며, `-wal`/`-shm`이 있으면 사용 중으로 보고 거부한다. `DUPESIFT_DB`가 정한 위치는 바꾸지 않는다.
- HTTP 오류 본문은 `{code, error, params?}` 하나다. `code`는 안정 식별자(소문자 점 표기, 예: `busy.database_locked`, `bootstrap.no_active_plan`; 일부 기존 서버 코드는 대문자)이고 UI는 `server_errors.<code>`로 번역하며 번역이 없으면 `error`(서버 영어 문구)를 보인다. 데몬 오류 코드는 `dupesift-core` `Error::code`가 변형 전수 match로 만든다. UI는 `busy.*`일 때 `SAFE_READ_COMMANDS`만 250 ms·1000 ms 두 번 재시도한다. `ping_daemon`은 `{product: "dupesift", protocol_version}`이고 UI는 다른 제품이면 연결하지 않는다.
- 설정 blob은 `DSET` envelope(현재 버전은 `dupesift-ipc/src/protocol.rs`)이며 배포된 이전 버전(v2·v4·v5)만 읽고 개발 빌드 전용 버전과 다른 형태는 추측하지 않고 거부한다.
- 진단 내보내기는 서버 구독자가 메모리에 모은 최근 로그 이벤트(`logbuf.rs`, 같은 레벨 필터)를 사용자가 고른 기존 절대 경로 폴더에 새 파일 하나로 쓴다. 폴더를 만들거나 기존 파일을 덮어쓰지 않는다(`diagnostics.rs`).
- 로그 선택은 설정 blob의 `log_level`에 저장한다. 저장 선택 > 유효한 `RUST_LOG` 기본 directive > Info 순으로 시작 게이트 뒤 적용하며, 운영자의 target/span/field directive는 실행 중 변경과 재시작 모두 보존한다. 공통 settings 쓰기의 async mutex가 load·save·실시간 적용·오류 복구를 직렬화한다(`bridge/run_control.rs`, `logctl.rs`). 저장된 설정을 읽지 못하면(DB 오류·해석 불가 blob) `get_settings`는 오류를 돌려주고 저장은 거부한다. 기본값을 되돌려 써서 등록 폴더를 지우지 않기 위해서다(`settings::try_load`).
- 검사 요구: exact·재인코딩·부분 클립은 항상 켜지고, 심층 분석만 `learned_analysis_enabled`로 켜고 끈다(검사 강도 `ScanLevel`은 IPC 60에서 없어졌고 이전 blob 해석에만 남았다). 적용 중인 요구는 `analysis_requirements` 단일 행이, 파일별 단계 완료는 `file_analysis_state`(revision별)가 소유하고 완료 판정은 `file_analysis_evidence`·`file_analysis_completion` 뷰가 한다. 크기가 유일한 파일은 `content_hash`가 NULL이어도 해시 단계 완료다.
- 썸네일 캐시 v3는 내용 식별(`content_hash`, 없으면 quick hash·크기·mtime·경로의 BLAKE3)과 용도를 쓴다. evidence는 u64 시각까지, representative는 시각 대신 고정 선택 정책 버전(인덱싱 캡처 우선, 없으면 길이 10%·5000ms 중 이른 시각)까지 포함한다. 이 대표 예외는 DB 길이가 NULL인 파일도 기존 정책을 유지하고 cache hit 때 probe를 생략하기 위한 승인된 계약이다. 같은 식별자를 singleflight·revision·ETag에 쓰며 인덱싱 캡처는 representative 슬롯만 채워 스캔 직후 목록을 따뜻하게 유지한다. 근거 cache miss는 정준 sparse 디코드를 재생하고 대표 이미지로 대체하지 않는다. v2는 읽거나 이식하지 않는다(`thumbnails.rs`, `dupesift-thumb`).
- 비교 UI는 best-copy와 선택 멤버의 직접 관계를 조회한다. `comparison_evidence`는 pHash의 검증된 장면 시각 또는 심층 분석의 저장된 정렬 구간과 일치 장면 수를 반환한다. exact·전이 연결·근거가 없거나 파일이 변경된 쌍은 None이다. `list_clusters`는 쌍별 심층 분석 등급을 제공한다.
- 리뷰 목록은 `list_clusters`의 `with_view`로 페이지에 발행 토큰·리비전·총수를 받는다. 같은 발행본의 전체 목록을 가진 자동 갱신만 `cluster_changes`로 직전 세대와의 차이를 받는다. 토큰은 필터·정렬·폴더 조건을 포함하며, 직전 스냅샷 보존 예산 초과·세대 누락·검증 실패 시 전체 목록을 다시 읽는다. 화면에서 사라진 ID는 파일 삭제 지시가 아니다.
- 빈 디렉터리 보류(`reconcile.rs::MissingProbe`)는 사용자가 대시보드에서 해제한다. `ResolveMissingHold`는 쓰기 트랜잭션 안에서 디렉터리가 비었는지와 revision을 다시 확인하고, 바뀌었으면 아무것도 바꾸지 않고 `MISSING_HOLD_STALE`을 돌려준다(`bridge.rs`). 설계 기록은 [docs/design/missing-hold.md](docs/design/missing-hold.md).
- 적용 백업 pin과 Rebuild 원본 보존본은 옵션 화면에서 미리보기(토큰 TTL 120초) 뒤 사용자가 정리한다. 정리 journal(`cleanup-*.json`)은 새 파일로만 발행하고, 작업과 연결되지 않은 구형 자료는 `unverified_legacy_artifact`로 막는다(`operation_artifacts.rs`).

## 저장소 지도

| 위치 | 역할 | 먼저 볼 파일 |
| --- | --- | --- |
| `crates/dupesift-server/` | 단일 바이너리 웹 서버 및 내장 UI 서빙 | `src/main.rs`, `src/config.rs`, `src/engine.rs`, `src/rpc.rs`, `src/assets.rs`, `src/tray.rs` |
| `app/src/routes/` | Svelte/Web 화면과 사용자 흐름 | 각 `+page.svelte`, `+layout.svelte` |
| `app/src/lib/` | UI 컴포넌트·모델·데이터 소스·공유 상태·IPC 검증 | `data/`, `ipc/`, `model/`, `stores/`, `components/` |
| `crates/dupesift-core/` | 공통 타입·오류·직렬화 | `src/lib.rs`, `src/types/` |
| `crates/dupesift-ipc/` | 요청·응답·설정 타입과 프로토콜 버전(postcard 직렬화는 같은 프로세스 안에서만, HTTP는 JSON) | `src/protocol.rs` |
| `crates/dupesift-db/` | SQLite 연결·마이그레이션·repository | `src/migrations.rs`, `src/schema/`, `src/repo/` |
| `crates/dupesift-scanner/` | 디렉터리 단위 열거(`read_directory`, 재귀·체크포인트는 daemon 소유)와 탐색 옵션(확장자·제외 폴더) | `src/lib.rs`, `src/walk.rs`, `src/options.rs` |
| `crates/dupesift-parser/` | 컨테이너 probe(MP4/MKV·ffprobe), FFmpeg 균일 표본 디코드·취소 | `src/lib.rs`, `src/decode.rs`, `src/fallback/` |
| `crates/dupesift-fingerprint/` | content hash와 결정적 Tier 지문 | `src/content_hash.rs`, `src/tier1.rs`, `src/tier2.rs` |
| `crates/dupesift-matcher/` | 중복 판정·그룹 구성·보존본 ranking, 정밀 검사 Level-1 창 색인 | `src/exact.rs`, `src/near.rs`, `src/whole.rs`, `src/partial.rs`, `src/candidate.rs`, `src/learned_index.rs`, `src/learned_verify.rs`, `src/audio.rs` |
| `crates/dupesift-thumb/` | 썸네일 인코딩과 캐시 | `src/lib.rs` |
| `crates/dupesift-daemon/` | 제품 백엔드 조립과 작업 생명주기, 정밀 검사 작업자 | `src/lib.rs`, `src/bridge.rs`, `src/indexing/`, `src/precise/` |
| `crates/dupesift-cli/` | HTTP RPC 명령행 클라이언트(`dupesift-ipc` 타입 사용) | `src/main.rs` |
| `crates/dupesift-synth/` | 결정적 테스트 코퍼스 생성 | `src/` |
| `crates/dupesift-membench/` | 메모리·처리시간 측정 도구 | `src/bin/` |
| `scripts/`, `app/scripts/` | 개발·검증·패키징 자동화 | 호출 스크립트 자체 |
| `.github/workflows/` | CI·플랫폼 번들·릴리스 | workflow YAML |
| `vendor/ffmpeg/` | 핀된 FFmpeg 배포 정보 | `MANIFEST.toml` |
| `vendor/onnxruntime/`, `vendor/models/` | 정밀 검사의 ONNX Runtime·증류 학생 모델·PCA 고정 정보 | `MANIFEST.toml`, `model.json` |

## 의존 방향

- `dupesift-core`가 공통 최하위 계층이다.
- `db`, `parser`, `fingerprint`, `ipc`, `thumb`는 제품 코드에서 주로 `core`에 의존한다.
- `scanner`는 `core`에만 의존하고, `matcher`는 `db`·`fingerprint`·`ipc`를 조합한다.
- `daemon`만 제품 엔진 크레이트들을 한 실행 흐름으로 조립한다.
- `dupesift-server`는 `dupesift-daemon`과 `dupesift-ipc`로 제품 백엔드를 한 프로세스로 조립하고, `core`·`db`·`parser`·`scanner`에도 직접 의존한다.
- `dupesift-cli`는 `dupesift-ipc`에만 의존하고 서버와 HTTP로 통신한다.
- `synth`, `membench`, 각 crate의 dev-dependency는 검증·측정 계층이다. 이를 제품 실행 의존성으로 해석하지 않는다.

## 현재 구조를 확인하는 법

| 질문 | 정본 |
| --- | --- |
| workspace 멤버와 crate 의존성 | 루트 및 각 `Cargo.toml`, `cargo metadata --no-deps` |
| 앱 의존성과 npm 명령 | `app/package.json` |
| IPC 요청·응답과 버전 | `crates/dupesift-ipc/src/protocol.rs`, `app/src/daemon.ts`, `app/src/lib/ipc/validate.ts` |
| 데몬 조립과 요청 처리 | `crates/dupesift-server/src/engine.rs`, `crates/dupesift-daemon/src/lib.rs`, `src/bridge.rs` |
| DB 최신 구조 | `crates/dupesift-db/src/migrations.rs`, `src/schema/`, `src/repo/` |
| 설정과 실행 제어 | `crates/dupesift-daemon/src/settings.rs`, `src/run_controller.rs`, `src/throttle.rs` |
| 디코드와 fallback | `crates/dupesift-parser/src/decode.rs`, `src/fallback/`, daemon `src/indexing/` |
| UI 데이터 흐름 | `app/src/lib/data/`, `app/src/lib/ipc/`, `app/src/routes/` |
| 정밀 검사 런타임·모델·GPU 선택 | `crates/dupesift-daemon/src/precise/runtime.rs`, `vendor/onnxruntime/MANIFEST.toml`, `vendor/models/`, `scripts/fetch-precise-assets.ps1` |
| 번들·플랫폼 차이 | `.github/workflows/release.yml`, `deploy/`(Docker: `deploy/docker/`) |
| CI와 릴리스 조건 | `.github/workflows/`. `main`은 개발, 배포는 orphan `release` 브랜치(`scripts/release/make-release.ps1`)의 `v*` 태그에서만 번들과 Docker 이미지(`docker-publish.yml`)를 만든다 |

심볼을 찾을 때 문서의 과거 파일·줄 번호를 신뢰하지 말고 `rg`로 선언과 호출자를 다시 찾는다. 안전·정확성 계약은 [docs/invariants.md](docs/invariants.md), 실행 명령은 [docs/commands.md](docs/commands.md)를 따른다.

작업 큐의 claim·완료 기록·시작 복구가 SQLite 쓰기 경합을 만나면 `daemon::retry_queue_write`가 큐 연산만 다시 시도한다. 디코드 결과는 재시도 동안 보존한다. 종료 중에도 경합이 계속되면 RUNNING 상태를 다음 시작의 복구 대상으로 남긴다. DB 오류 로그의 `extended_code`와 큐 로그의 `operation`으로 경합 위치를 구분한다. 일반 DB 오류나 파일 잠금 오류는 이 재시도 대상이 아니다.
