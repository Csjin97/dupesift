# 성능 유지보수

이 문서는 튜닝 값의 스냅샷이 아니라 성능 변경을 안전하게 판단하는 절차다. 현재 worker·batch·timeout·gate 값은 아래 소스에서 읽는다.

| 영역 | 확인할 소스 |
| --- | --- |
| worker·성능 모드·저장장치 제어 | `crates/dupesift-daemon/src/throttle.rs`, `storage.rs`, `indexing/concurrency.rs`, `pipeline.rs` |
| 썸네일·prewarm 동시성 | `crates/dupesift-daemon/src/thumbnails.rs` |
| FFmpeg 동시성·timeout·fallback | `crates/dupesift-parser/src/fallback/`, `src/decode.rs` |
| 증분 매칭과 영속 인덱스 | `crates/dupesift-matcher/src/`, `crates/dupesift-db/src/repo/` |
| UI 목록·새로고침·설정 | `app/src/lib/`, `app/src/routes/` |
| 측정 도구 | `crates/dupesift-membench/src/bin/`, 각 crate의 `benches/` |

운영 중에는 컨테이너 로그(`docker logs -f <컨테이너 이름>`)로 느린 호출을 확인한다. 컨테이너
이름은 `docker-compose.yml`의 `container_name` 또는 Unraid 템플릿의 `Name`을 따른다. IPC
핸들러와 DB 접근은 `bridge.rs`의 `SLOW_CALL_THRESHOLD_MS`를 넘으면 `INFO`로 기록한다.
`db lock wait/hold`의 `wait_ms`는 선택된 read-pool 연결의 뮤텍스 대기, `hold_ms`는 해당 읽기
트랜잭션의 실행 시간이다. 두 값만으로 SQLite writer 경합을 단정하지 말고 반복 빈도와 실제 UI
지연을 함께 본다. 대시보드 통계와 부분 중복 계산도 요청별 소요 시간이 기준을 넘으면 기록한다
(기준은 `bridge.rs`의 각 요청 처리부).

## 변경 절차

1. UI·IPC 또는 daemon task 진입점에서 병목 후보까지 실제 제품 호출 경로를 추적한다.
2. 최소 두 가설을 세우고 처리량뿐 아니라 latency, peak CPU·memory, DB writer 대기, I/O와 오류율 중 관련 지표를 정한다.
3. 같은 corpus·설정·저장장치에서 변경 전 기준값을 수집한다. bootstrap과 증분 실행은 분리한다.
4. 기존 방식의 파라미터 조정(조각 수·반경·상한·배치 크기 등)은 마지막 후보로 둔다. 비용의 근본 원인을 측정한 뒤 문제를 다른 관점에서 다시 보거나, 같은 문제를 푸는 검증된 기법(논문·널리 쓰는 방식)을 조사해 먼저 검토한다.
5. 근본 원인이 구조에 있으면 구조를 바꿔도 된다(예: 거르지 못하는 색인을 없애기, 계산 단계를 나누기). 정확도와 결과 의미는 지키고, DB·IPC·지문 형식처럼 호환성 영향이 큰 변경은 [AGENTS.md](../AGENTS.md)대로 계획을 먼저 승인받는다.
6. 매칭 성능은 처음 전체 검사(cold)를 주 지표로 삼고, 변경 파일 증분은 그다음으로 본다.
7. 가까운 회귀 테스트와 동일 조건 측정을 실행한다. 이득이 없거나 자원 사용·응답성이 악화되면 채택하지 않는다.

측정값과 완료 과정은 커밋이나 실험 결과에 남긴다. 날짜별 수치와 완료 이력을 이 문서에 누적하지 않는다.

## 자원과 동시성

- 기본 사용자 경험은 다른 작업과 공존할 수 있어야 한다. 성능 모드별 현재 상한은 daemon 소스와 UI 설정을 함께 확인한다.
- 사용자 지정 worker 값은 상한이지 모든 하위 작업이 각각 그만큼 스레드를 만들 수 있다는 뜻이 아니다.
- worker, FFmpeg 내부 thread, 썸네일, prewarm, DB writer와 저장장치 gate를 합친 총 동시성을 검토한다.
- HDD·NAS는 worker 증가가 seek 경합과 timeout을 키울 수 있다. volume 단위 I/O와 gate 대기를 함께 측정한다.
- 단일 HDD는 전체 해시 읽기만 장치당 한 줄로 묶고, 디코드는 CPU 예산 안에서 가용 스레드 수에 따라 기본 최대 4~6개가 디스크를 직접 읽는다(`storage::hdd_decode_slots`). 소프트웨어 디코드가 11~40 MiB/s만 읽어 HDD(95~159 MiB/s)보다 느리기 때문이다. 2026-12-03 D: HDD(ST1000DM014), 18 GB 축출 파일로 콜드, 실제 영상 11개(535.8 MiB), 제품 경로 슬롯 1개와 3개 비교 ABAB 3쌍: 55.8 → 30.4 s(중앙값, -46%), 지문·그룹 동일, 최대 commit 101 → 209 MB. 순차 선읽기(384 MiB) 3개는 직접 읽기 3개와 오차 안에서 같아 쓰지 않았다(디코드만 20.45 vs 21.04 s). 같은 측정에서 전경 완료 판정이 실행 중 파일을 세지 않아 꼬리 구간 디코드가 1개로 줄던 문제를 고쳤다(3d0c23ea). 슬롯이 CPU 예산을 다 쓰지 못하면 남는 예산을 FFmpeg 입력 디코더 스레드로 준다(`storage::hdd_decode_threads`, I/O cap 적용 전 CPU 예산 ÷ 슬롯, `FFMPEG_VIDEO_DECODE_THREADS`~`MAX_VIDEO_DECODE_THREADS`로 제한; 학습 split 디코드는 기본값 고정). 평가 전용 `DUPESIFT_HDD_DECODE_SLOTS=<2~16>`으로 상한을 바꿀 수 있다(CPU 예산 ÷ 2가 여전히 상한, 값은 `HDD scan root detected` 로그의 `decode_slot_cap`에 남는다).

  2026-12-30 VCSL 46, D: HDD(ST1000DM014), `hdd-3d7f89f4`, `-Precise -PreciseSessions 3 -WorkerLimit 12 -ThrottleMode full`, BelowNormal. 매회 18 GB를 읽어 캐시를 축출하고 슬롯을 3→6→4→6→3→4 순으로 지정했다.

  | 슬롯 | 첫 idle 초 | 평균 초 | FP/315 | TP/151 | 읽기 대기 합계 초 | ONNX 합계 초 | 최대 commit MiB |
  |---|---|---|---|---|---|---|---|
  | 3 | 60.31 / 57.27 | 58.79 | 0 | 151 | 55.1 / 60.8 | 141 / 151 | 402 |
  | 4 | 55.09 / 55.12 | 55.11 (-6.3%) | 0 | 151 | 36.3 / 36.7 | 153 / 154 | 478 |
  | 6 | 55.31 / 56.54 | 55.92 (-4.9%) | 0 | 151 | 31.0 / 31.0 | 155 / 159 | 576 |

  Ryzen 5 5600G(12스레드)에서는 위 표처럼 4개가 가장 빨랐다. Ryzen 7 7800X3D(16스레드, DEV46)도 매회 캐시를 축출하고 같은 Precise 3세션·WorkerLimit 12·full 조건으로 비교했다. CPU에서 3/4/6개는 37.44/30.39/27.94초(4→6개 -8.0%), 최대 commit 431/494/621 MiB였다. DirectML에서 4/6개는 29.69/22.56초였다. 학습 PC 10회 모두 FP 0/1012, TP 23/23이었다(`origin/experiments/hdd-785eaf50`의 `docs/research/hdd-slots-785eaf50.md`, `17b92ea0`). 코퍼스가 달라 각 PC 안에서만 비교했다.

  기본 상한은 `clamp(가용 스레드 수 / 2 - 2, 4, 6)`이다(정수 나눗셈). 14스레드의 5개는 두 측정값 사이를 보간한 값이며 6개 초과는 측정하지 않았다.

- 설정 적용 시점과 pause/stop 의미는 [invariants.md](invariants.md)의 task-boundary 계약을 지킨다.
- 개발 중 무거운 명령도 병렬 실행하지 않으며 [commands.md](commands.md)의 자원 제한을 따른다.

## 빌드 대상 CPU

- 기본 빌드는 `target-cpu`를 지정하지 않는다(AVX2 없는 NAS CPU에서도 실행). 2026-10-07 Ryzen 5 5600G에서 `cargo bench -p dupesift-fingerprint`로 비교한 결과, `x86-64-v3`는 pHash·Tier1 생성이 약 1.55~1.8배 느렸고(build_tier1 0.96→1.61ms, 스트리밍 축소 1.09→1.69ms, pHash 8프레임 0.95→1.71ms) 해밍 거리·장면 유사도만 약 2배 빨랐다(popcnt). 인덱싱 비용은 프레임 처리가 차지하므로 기본 빌드가 유리하다.
- 지문 결과는 두 빌드에서 바이트 단위로 같다(`tests/format.rs`의 golden). `target-cpu`를 바꾸려면 이 비교를 다시 하고 근거를 남긴다.

## DB·매칭

- exact, near, whole-file, partial의 신뢰도와 transitive 의미를 성능을 이유로 합치지 않는다.
- 정상 재스캔은 변경 파일과 그 영향 범위만 다시 계산한다. 전체 rebuild는 bootstrap, 복구, 파라미터 불일치처럼 코드가 정의한 조건에서만 사용한다.
- 후보나 posting을 임의로 잘라 recall을 낮추지 않는다. 예산 초과 시 정확한 fallback을 사용한다. 예외로 확률·표본 후보 단계(예: 부분 클립 1단계 LSH, whole 장면 간격 표본, 정밀 검사 audio route)는 최종 판정을 바꾸지 않는 앞단 거르기일 때만 두고, 평가 corpus와 합성 라이브러리에서 현재 일치를 100% 유지함을 측정한 값으로만 정한다(2026-10-17 사용자 승인). 값을 바꾸면 같은 측정을 다시 한다.
- 후보와 fingerprint를 파일별 N+1 쿼리로 읽지 않는다. 현재 repository의 batch API와 영속 인덱스를 먼저 찾는다.
- CPU 계산과 외부 I/O를 write transaction 밖에서 수행하고 결과 반영만 짧게 묶는다.
- 병렬화 뒤에도 정렬·중복 제거·그룹 ID·best-copy 결과가 결정적이어야 한다.

## 디코드와 FFmpeg

- native, sidecar, FFmpeg CLI의 선택과 재시도 사슬을 모두 추적한 뒤 한 경로만 최적화한다.
- probe 결과를 이미 가진 경로는 같은 파일을 불필요하게 다시 probe하지 않는다.
- timeout, 취소, gate 대기와 실제 자식 실행 시간을 구분한다. 중복 재시도 금지 계약은 [invariants.md](invariants.md)를 따른다.
- FFmpeg 배포와 checksum의 정본은 `vendor/ffmpeg/MANIFEST.toml`이다. 테스트 바이너리를 임의로 저장소에 넣지 않는다.
- FFmpeg fallback 디코드와 썸네일의 hardware acceleration은 기본으로 꺼져 있고 옵션 설정 `hwaccel_decode`로만 켠다. 판정은 `thumbnails.rs`의 `hwaccel_enabled` 한 곳에 둔다. 지원 GPU·driver에서 software 경로와의 지문 동일성과 처리량을 검증하는 남은 조건은 [tech-debt.md](tech-debt.md)에만 기록한다.
- 근거 썸네일의 정준 표본은 `decode_canonical_sample_at_cancel`에서 `STARTPTS`(첫 참조 프레임의 실제 PTS)를 기준점으로 삼아 `-ss` 지점부터 디코드한다(`uniform_stream.rs::decode_uniform_sample_from_seek`). 코덱·컨테이너·회전·길이·타임라인 위치 화이트리스트 없이 동작하며, FFmpeg `av_log`(`showinfo`) 스레드 간 경합을 피하기 위해 단일 스트림 `-f framecrc`(`-enc_time_base filter -avoid_negative_ts disabled`)로 정확한 유리수 `time_base`와 부호 있는 `PTS`를 읽는다. 2초 이내 앞구간은 단일 프로세스 `setpts=PTS-STARTPTS`로, 그 이후 구간은 1프레임 `STARTPTS` 기준 프로브 뒤 `-ss`+`select='gte(pts,...)'`+`-frames:v 1` 탐색을 수행하고 탐색 초과(MPEG-TS 등)·긴 GOP·음수 PTS 시작 시 백오프 재시도한다. 대상 PTS가 정확하지 않거나 decode가 실패하면 기존 시작부터 재생으로 되돌린다.

## 실행 파이프라인

- `pipeline.rs`의 미완료 파일 상한에는 실행 중 작업, 해시·파싱 준비 큐, 저장을 기다리는 결과가 모두 포함된다.
- 디코딩 슬롯(`base_decode_gate`)은 디코드가 끝나면 반환하며 DB 저장 동안 점유하지 않는다. 심층 분석이 켜지면 같은 FFmpeg에서 학습 RGB·병합 오디오를 함께 받으므로 그 디코드가 끝날 때까지 슬롯을 유지한다(`indexing/mod.rs::analyze_index`).
- 같은 크기 파일은 빠른 해시가 같거나 아직 없을 때만 분석부터 저장까지 직렬화한다(`indexing/concurrency.rs`의 `flight_conflicts`). 빠른 해시가 다르면 동시에 분석한다. 이 규칙은 EXACT 불변식([invariants.md](invariants.md))을 지키기 위한 것이므로 처리량 때문에 완화하지 않는다.
- 매칭은 전용 스레드에서 실행한다. 조정 루프는 매칭 중에도 읽기·디코딩을 배정하고 저장 스레드가 결과를 반영한다. 입력 세대 충돌 시 매칭을 재시도하므로 지속 유입 환경에서는 재시도 횟수와 매칭 완료 지연도 측정한다.
- 저장 큐도 전체 미완료 상한에 포함한다. 배치는 이미 도착한 결과만 묶고 파일별 savepoint로 오류를 격리한다. 배치를 채우기 위해 인위적으로 기다리지 않는다.
- 기본·고밀도·부분 분석의 프레임 표본과 지문 의미는 유지한다. 서로 다른 분석 간 추가 프레임 공유는 표본·정준 변환의 동등성 확인 없이 도입하지 않는다.

## 최소 검증

- fingerprint·decode 결과 변경: golden bit, native/fallback 및 필요한 실기기 동일성 테스트
- DB·repository 변경: migration과 해당 repository 통합 테스트
- matcher 변경: 관련 신뢰도·증분·recall 테스트
- daemon 제어 변경: 취소·pause/stop·worker 회귀 테스트
- UI 성능 변경: 단위 테스트와 실제 목록·설정 흐름

정확한 명령은 [commands.md](commands.md), CI 전체 기준은 `.github/workflows/ci.yml`에서 확인한다.

## 측정 방법

- `scaled_match_bench <평가 DB 사본> <작업 폴더> <벌 수>`로 cold·steady·하나 추가·삭제·큰 증분(`BENCH_ADD_COPIES`, 여러 패스는 `BENCH_ADD_BATCHES`)과 WAL 포함 DB 크기를 같은 조건에서 비교한다. 처음 검사와 증분은 같은 최종 파일 수끼리 비교한다. 도구가 DB를 열 때 migration할 수 있으므로 사본을 쓴다. 평가의 partial_ms는 같은 코드로도 크게 흔들리므로 작은 차이는 `scaled_match_bench`로 판단한다.
- 인덱싱 단계는 daemon `metrics.rs`로 해시·probe·decode·지문·저장·매칭을 나눠 잰다. 지표: 파일/분, MB/s, 매칭 재시도 횟수, DB 쓰기 대기, peak memory.
- 환경 3종: Windows + 로컬 SSD, Linux Docker + HDD bind mount, Unraid `/mnt/user`.
- 메모리 측정 도구는 DB 조회 비용을 반영하지 못한다. 채택은 제품 경로(`scaled_match_bench`, 평가)로 정한다.
- **측정은 설계 때 조건을 한 번에 정한다.** 데이터·저장장치·설정·워커 수·반복 수를 지시에 고정하고, 결론이 나면 확인용 재측정을 하지 않는다(2026-11-06 조건이 어긋나 같은 주제를 2~3번씩 다시 쟀다).
- **측정 데이터는 목적에 맞춘다.**
  - 정확도(오탐·recall): 합성 코퍼스(변형 유형마다 정답이 있음)와 실제 VCSL·FIVR(`data/eval/real`)을 함께 쓴다.
  - 디코드·처음 검사 속도: FFmpeg 테스트 패턴(`testsrc`·`smptebars` 등, 고정 GOP)으로 속도 결론을 내지 않는다. 실제 인코딩 구조는 VCSL·FIVR(모두 H.264 360~480p), 고해상도·HEVC는 원본 영화(`data/eval/sources`)를 인코더 기본 설정(x264·x265 기본, keyint 250)으로 다시 인코딩한 파일을 쓴다. 결과 옆에 표본의 GOP 길이·키프레임 간격·해상도·코덱 분포를 적는다.
  - 테스트 패턴은 바이트 동일·동작 확인 같은 기능 검증에만 쓴다(2026-11-06 GOP 건너뛰기 시제품이 GOP 2초 테스트 패턴에서 -38%로 부풀었다).
  - 회차마다 실제 워커 수(서버 로그의 capacity)를 적고 같은 워커 수끼리만 비교한다. 제품은 사용자 활동을 감지하면 워커를 줄여(2026-11-06 측정에서 6→2) 같은 입력의 wall이 약 2배가 된다.
  - 워커 수를 고정하려면 `ThrottleMode full`과 `WorkerLimit N`을 함께 준다. balanced는 유휴 때 상한의 절반, 사용자 활동 중 2로 바뀌어(`cpu_throttle_worker_budget`) 2026-11-09 처리량 측정이 워커 6 지시에도 2·3으로 돌았다. 실제 워커 수는 로그(capacity)로 확인해 결과에 적는다.
  - 처리량 판단은 파일당 처리 시간 합계(스트림 합산)로 하고, wall은 파일 수가 워커 수보다 충분히 많을 때만 쓴다. 표본이 적으면 wall은 가장 긴 파일이 정한다(2026-11-06 17개 표본에서 지문 계산 효과 13.7%가 wall에 안 드러났다).

## 측정 규칙

- 측정값을 믿기 전에 무엇이 그 값을 제한하는지, 의도한 작업을 잰 것인지 확인한다. 도구가 제품 경로와 같은 값을 내는지(같은 설정에서 `eval_precision`과 같은 결과), 크기 측정이 WAL·캐시를 빠뜨리지 않았는지 본다.
- 측정 도구의 매개변수는 추정하지 말고 제품 상수·실제 DB(키 수·band 수·키당 posting)에서 읽어 맞추고, 그 일치를 결과와 함께 적는다(v039 프로토타입이 band 5개를 가정했지만 제품은 15개라 효과가 1/10에서 -27%로 줄었다).
- 거르기·캐시는 걸러지는 비율과 전후 시간을 먼저 잰다. 중간 지표(후보 수·바이트)가 줄어든 것만으로 속도 개선이라 하지 않는다.
- 처음 검사(디코드 지배)와 재매칭·증분(매칭 지배)은 다른 지표다. 개선안마다 노리는 지표와 그 분모를 밝힌다.
- 제품 조건과 맞춘다: 워커 수, `ffmpeg_decode_slots`, 성능 모드, 스레드 수, FFmpeg 인자. 측정 스크립트가 인자를 직접 조립하면 제품 코드와 대조한다. worker 1 결과를 병렬 제품 성능으로 일반화하지 않는다.
- 외부 프로세스는 부모·자식 CPU와 wall을 함께 보고, CPU가 wall보다 훨씬 작으면 무엇을 기다렸는지 확인하기 전에 결론을 내지 않는다.
- Windows의 시간 표본 CPU(`TotalProcessorTime`·`GetProcessTimes`·psutil `cpu_times`·FFmpeg `-benchmark`·Job 계정·`GetSystemTimes`·`% Processor Time`·`LoadPercentage`)는 FFmpeg 부하를 2~7배 적게 센다. 프로세스는 `QueryProcessCycleTime`, 시스템 전체는 PDH `% Processor Utility` ÷ `% Processor Performance`로 잰다(`scripts/measure-decode-throughput.ps1`, `scripts/measure_g1_grid.ps1`).
- 시간 측정 중에는 같은 PC에서 다른 무거운 작업과 짧은 cargo 명령(`cargo fmt`·`check`)도 돌리지 않는다. 열린 편집기의 rust-analyzer가 `.rs`·`Cargo.toml` 저장에 반응하므로 어느 worktree에서도 Rust 파일을 고치지 않는다. 겹친 회차는 무효로 기록하고 다시 잰다. 긴 측정 중 다른 작업은 별도 worktree에서 한다.

## 진행 원칙과 주의

- 단계마다 같은 조건으로 다시 측정하고, 이득이 없거나 응답성이 나빠지면 채택하지 않는다. 측정 전 목표치를 달성 수치로 기록하지 않는다.
- 워커 재사용이 모든 FFmpeg 자식 프로세스의 재사용을 뜻하지 않는다. 실제 native·CLI 호출 경로를 추적한다.
- 경로 정렬은 물리 디스크 블록 순서를 보장하지 않는다. 메모리 매핑 설정은 메모리 사용량이나 시스템 호출 제거를 보장하지 않는다.
- AI 벡터 자료구조나 오디오 알고리즘의 존재를 제품 판정 통합 완료로 표현하지 않는다. 제품 진입점의 호출 여부를 확인한다.
- GPU 디코드는 이 PC에서 조건부로만 실행한다([harness/orchestration.md](../harness/orchestration.md)). 다른 도구의 작업 트리는 수정하지 않고 커밋·브랜치와 평가 데이터 사본으로 인계한다.
- 환경변수와 배포 명령은 [Dockerfile](../deploy/docker/Dockerfile), [Compose](../deploy/docker/docker-compose.yml), 서버 설정 파서를 따른다. 벤치마크 명령과 자원 제한은 [commands.md](commands.md)를 따른다.
