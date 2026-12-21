# Precise Scan 속도: 측정(S1–S6)과 개선 계획 (2026-11)

이 문서는 정밀 검사 추출 속도의 단일 문서다. 앞부분(A)은 2026-11-17 S1–S6 속도 연구의 측정값, 뒷부분(0~9절)은 그 뒤 VCDB 완주 결과를 바탕으로 한 개선 계획(보류)이다. 현재 값(세션 수·batch·임계값)은 `crates/dupesift-daemon/src/precise/`와 `crates/dupesift-matcher/src/learned*.rs`에서 확인한다.

## A. S1–S6 속도 연구 결과 (2026-11-17, Antigravity `agy/speed-study`, 기반 `main` `819e4f3`)

채택 기준: Level-1 후보 재현율과 union 최종 결과(Recall·FP)가 그대로일 때만 채택. 5분 영상(1 fps, 300 프레임), AMD Ryzen 12-core, Windows 11, `BELOW_NORMAL_PRIORITY_CLASS`, ONNX Runtime 1.32.0 CPU EP. Python 연구 구현 측정이며 제품 바이너리 측정이 아니다.

| 단계 | 구성 | 5분 영상 | fps | Level-1 후보 재현율 | Union Recall/FP | 30k 투영(EXACT 20% 생략) | 판정 |
| --- | --- | ---: | ---: | --- | --- | --- | --- |
| S0 기준 | ResNet-50 320×320, 1 세션 8T, batch 16 | 13.73 s | 21.9 | 100% | VCSL 94.0%, FP 0 | 114.4 h (91.5 h) | - |
| S1 ORT 런타임 | ORT_ENABLE_ALL + 4 세션×2T | 10.79 s | 27.8 | 변화 0 | 변화 0 | 89.9 h (71.9 h) | 채택 |
| S3 정적 프레임 재사용 | 직전 pHash와 같으면 임베딩 복사(평균 15%) | 11.28 s | 26.6 | 변화 0 | 변화 0 | 94.0 h (75.2 h) | 채택 |
| S1+S3 | 4 세션 + 15% 재사용 | 8.86 s | 33.9 | 변화 0 | 변화 0 | 73.8 h (59.0 h) | 채택 구성 |
| S4 2단계 표본 | 0.5 fps Level-1 → 후보만 1 fps | 7.15 s | ~42 | VCSL 94.0 → 78.1% | VCSL 24쌍 상실 | 59.6 h | 기각 |
| S2 입력 축소 | 256×256 (FLOPs 64%) | 8.60 s | 34.9 | 96.5% (θ 0.65에서 드리프트) | 소폭 하락 | 71.7 h | 보류(재보정 필요) |
| S5 GPU EP / INT8 | DirectML(GT 640), 정적 INT8(VNNI 없음) | 측정 불가 | - | - | - | - | 이 PC에서 기각 |
| S6 경량 모델 | RDCD(EfficientNet-B0)·증류 학생 | ~4.0 s(투영) | ~75 | 미검증 | 미검증 | ~33 h | 연구 과제 |

세부 측정:

- **S1 batch**: batch 1 10.80 s, 8 12.99 s, 16·32 13.44 s(대형 batch는 메모리 대역폭에서 정체, Zen 3 L3 추정). **세션 분할**: 1×8T 14.26 s, 2×4T 11.79 s, 4×2T 10.79 s(1.32배). **그래프 최적화**: BASIC 17.45 s, EXTENDED 17.07 s, ALL 14.69 s(1.19배).
- **S3 정적 비율**: 합성 127편에서 인접 프레임 코사인 ≥ 0.98 비율 평균 14.2%, 대담 30~45%, 암전 패딩 최대 82.1%. 재사용 0/15/25/35%에서 13.50/11.28/9.95/8.63 s. pHash 거리 0일 때 복사하면 8초 풀링 창 코사인 오차 < 0.002.
- **S4 표본 주기별 Level-1 후보 재현율**: 1 fps synthetic 853/855·VCSL 142/151·FIVR ND 7/7, 0.5 fps 852/855·118/151·7/7, 0.25 fps 852/855·105/151·7/7. 10~20초 클립은 0.5 fps에서 표본 5~10개라 8초 창 위상이 어긋난다.
- **S2 해상도**: 320 14.08 s, 256 8.60 s, 224 6.46 s. 320 벡터와 평균 코사인 256 0.7161, 224 0.6763. 기본 320 유지.
- **S5**: 이 PC CPU는 AVX2만 있고 AVX-512/VNNI가 없어 동적 INT8이 47.34 → 895.74 ms/frame(약 20배 느림)이었다. 정적 INT8은 VNNI가 있는 CPU에서만 런타임 조건부로 검토한다. GT 640(Kepler, 2 GB)은 DirectML 초기화가 실패하거나 VRAM이 모자라다. 장치 한 대의 판정이다.
- **S6**: RDCD는 5.3M 파라미터·약 0.39 GFLOPs(SSCD ResNet-50 25.5M·약 4.1 GFLOPs의 약 1/10)지만 공식 ONNX가 없다. SSCD 512차원에 회귀하는 증류 학생 모델은 5분당 약 3.5초(추정).
- 같은 연구에서 Python 재구현의 기준선(same_background 14, VCSL 125/151, 양성 850쌍)이 제품 기준선 v2(23, 129/151, 869쌍)와 다른 이유를 맞췄다: 재구현은 Partial FP만 세고(9건 Near FP 누락), Exact clique 전이를 확장하지 않았으며(VCSL PiP 4쌍), 음성 구간 겹침 19쌍을 따로 셌다. black_screen은 지향 81쌍과 비순서 36쌍의 표기 차이다.
- 채택 구성의 Level-1 8초 창 색인 메모리 약 271 MB(30k, 추정), 추출 프로세스 피크 RSS 약 1,098 MB.

## 0. 결론부터

현재 병목 후보를 수치로 아직 구분할 수 없다. 다만 VCDB 정밀 스캔 완주 실행의 전체 `13,947.5 s` 중 약 `12,693 s`(91.0%)가 시각 임베딩 추출 구간에 집중되며, Chromaprint 오디오는 약 0.8%, Level-1은 3.4%다. 따라서 첫 스캔에서는 **오디오, Level-1 임계값·색인 파라미터, 작은 DB 쓰기 최적화부터 만지면 안 된다**. 먼저 시각 추출 내부의 FFmpeg 디코드/필터, 프레임 전처리, ONNX 추론을 계측하고, 그 다음 디코드와 추론의 동기식 직렬 실행을 겹치게 하거나 세션 수를 늘리는 순서가 적절하다.

VCDB의 평균 26초/파일은 eval이 강제로 고정한 `worker_limit=1`, `precise_sessions=1`, `intra_threads=1` 조건이다. 이 값이 유지되는 것은 `30,000 × 26 / 3,600 = 216.7시간`, 즉 **약 9.0일**이지만, 제품 기본 속도가 아니라 **1세션·1스레드 직렬 실행을 나타내는 30k 속도 하한 기준(reference lower bound)**이다. 제품은 `session = worker budget / 2`, `intra_threads=2`, core/2 및 학생 모델 실측 증가량에 여유를 둔 세션당 64 MiB/memory 절반 상한으로 세션 수를 정한다.

기존 연구에는 같은 5분 배치에서 S1+S3 `4 session × 2 thread`가 유효 `8.9 s/파일`인 결과가 있고, 298초 VCSL 파일은 동일 파일의 cache-warm 반복에서 `25.8 s / 4 = 6.45 s/파일`이었다. 30k 편이 모두 평균 5분이고 제품 planner가 4×2 구성을 만들며 해당 처리량이 유지된다는 **추정**을 적용하면 각각 약 `30,000 × 8.9 / 3,600 = 74.2 h (3.1일)`과 `30,000 × 6.45 / 3,600 = 53.8 h (2.2일)`이다. 전자는 라이브러리 평균 정적 재사용 15% 가정이고, 후자는 같은 VCSL 파일을 4번 병렬 디코드한 cache-warm 표본이며 해당 파일의 재사용률 45%이므로 후자가 일반 라이브러리에 보수적이지 않다. 제품 기본값의 실제 세션 수는 worker/performance mode·사용자 activity·core 수·available memory에 따라 다르고, 12코어 환경에서 4개보다 많아질 수도 있으므로 그 이득을 선형 확대하지 않는다. **0단계 제품 기본 구성의 VCSL/FIVR 추출 처리량을 먼저 측정한 값이 이후 모든 투사의 기준선**이다.

추천 순서는 다음과 같다.

0. **제품 기본 세션 planner 그대로 VCSL/FIVR 추출 처리량**을 측정해 sessions/intra/budget/memory가 기록된 기준선을 만든다. `sessions=1`이나 `intra_threads=1`을 강제로 주면 0단계가 아니다.
1. **단계별 계측을 먼저 추가**한다. FFmpeg 자식 프로세스 CPU를 포함한 계측 없이 decode/inference를 나누지 않는다.
2. **320 px·1 fps·현재 모델과 FP32를 유지한 채 bounded producer/consumer 구조**를 시도하고, 세션 수·queue 크기만 독립 A/B한다.
3. **Level-1의 중복 DB 로드 제거를 먼저 적용하고, 30k 규모에서 `auto` IVF를 검증**한다. IVF·후보 한계의 파라미터 튜닝은 정확도 게이트 뒤에 둔다.

---

## 1. 기존 증거와 현재 파이프라인

### 1.1 채택된 정확도 기준

`precise-adoption-eval-2026-11.md` 9절과 9.7절의 채택 기준선은 다음과 같다.

- Synthetic/VCSL/FIVR: Baseline 대비 신규 FP 0건.
- VCDB: FP 0건, 전체 Recall `39.26% → 49.45%`(572쌍 증가).
- VCDB: 528편, 8.37 GB, 전체 `13,947.5 s`; eval override `worker_limit=1`, `precise_sessions=1`, `intra_threads=1`.
- VCDB Level-1: `474,865 ms`, 후보 52,425개, 총 검증 52,447쌍, exact backend, thread 1.
- 1세션 peak committed memory: `1,345,327,104 B`(약 1.25 GiB).

### 1.2 실제 코드 경로

현재 파일 한 편은 아래 순서로 처리된다.

1. `precise::decode::stream_rgb_frames`
   - 별도 FFmpeg 자식 프로세스.
   - `-vf fps=1,scale=320:320`.
   - stdout의 raw RGB24를 읽는다.
   - seek/타임스탬프 기반 skip은 사용하지 않으며, 입력을 정상 디코드한다.
2. `precise::preprocess`
   - 같은 320×320 프레임에서 luma pHash와 CHW fp32 텐서를 만든다.
3. `precise::embedding::SequenceAssembler`
   - 현재 기본 batch 16.
   - 바로 이전 pHash가 같으면 이전 임베딩을 복사한다.
   - 바뀐 프레임만 ONNX Runtime CPU 세션으로 보내 fp32 512-d 결과를 받고 L2 정규화 후 int8로 저장한다.
4. `precise::process_file`
   - 파일 하나 전체가 완료된 뒤 `learned_embeddings`에 한 번 저장한다.
   - content hash가 있는 exact twin은 이전 임베딩 행을 복사할 수 있다.
5. `precise::audio::build`
   - 모든 visual embedding이 끝난 다음, 파일별 별도 FFmpeg 프로세스로 오디오를 다시 읽어 `AUD2` Chromaprint를 만든다.
6. `precise::level1::run_pass`
   - 모든 visual/audio pending이 끝난 뒤 cold Level-1 후보 검색.
   - 후보·pHash pair를 pair 단위로 합치고 밀집 alignment 검증.
   - `learned_relations`, reconcile, shared-opening 검사.

현재의 가장 중요한 구조적 특징은 **FFmpeg stdout을 읽는 스레드가 pHash, CHW 변환, batch가 찰 때의 ONNX `infer`를 직접 동기 호출**한다는 점이다. 즉 decode와 ONNX의 wall-time이 원칙적으로 겹치지 않으며, 파일 내부 파이프라인에는 backpressure queue가 없다.

세션 계획은 worker budget / session intra-thread 수로 계산되고, 파일별 세션이 동시에 실행된다. 기본 intra-thread는 2지만, VCDB 평가는 `worker_limit=1`, `precise_sessions=1`로 실행되어 로그에도 `intra_threads=1`이 기록됐다. 구형 SSCD의 세션당 추정치 512 MiB는 학생 모델 VCSL의 한계 증가량 32.4 MiB 실측을 반영해 64 MiB(약 98% 여유)로 낮아졌고, available memory의 절반을 사용한다.

---

## 2. 시간 분해: 무엇이 26초인지

### 2.1 기존 로그·DB에서 복원 가능한 범위

평가 폴더는 읽기 전용으로 확인했다. INFO 로그에 남는 것과 read-only DB의 `learned_embeddings.created_at`에서 다음 경계를 복원할 수 있다.

| 단계 | 근거 | 시간 | 13,947.5 s 대비 | 파일당 평균 | Amdahl 1차 판정 |
| --- | --- | ---: | ---: | ---: | --- |
| 기존 pHash/indexing + orchestration | Run A `660.4 s`를 Run B의 공통 구간 근사값으로 사용 | 약 660 s | 4.7% | 1.25 s | **5% 미만; precise 병목 우선순위에서 제외** |
| 시각 임베딩 완료 구간 | 첫 `created_at` 11:38:20, 마지막 15:09:53 UTC | 12,693 s | **91.0%** | **24.04 s** | **최우선** |
| 오디오 완료 구간 | 마지막 visual 완료와 pass override 시작 사이 | 약 114 s | 약 0.8% | 약 0.22 s | **5% 미만; 제외** |
| Level-1 cold pass | `precise scan pass done elapsed_ms` | 474.865 s | 3.4% | 0.90 s | 첫 스캔에서는 **5% 미만; 별도 규모 검증 대상** |
| 나머지 | idle polling, RPC/DB/metrics 경계, 시계 반올림 | 약 5 s | <0.1% | 미미 | 측정 오차 |

위 시각 구간은 decode, scale, RGB→CHW, pHash, ONNX inference, result serialization, 단일 DB write를 모두 포함한다. 기존 자료는 이 구간의 내부 시간을 주지 않는다. 오디오는 별도 완료 타임스탬프가 없어 경계 근사이며, INFO 로그에는 audio `debug` 레벨 행도 없었다.

위 합은 측정 전체와 수 초 차이로 닫힌다. 즉 **13,947초 전체에서 26초/파일의 91%가 visual composite**임은 강하게 알 수 있으나, visual composite 내부에서 decode가 20%인지 80%인지는 결론 낼 수 없다.

### 2.2 계측해야 할 단계와 필드

한 파일마다 `file_id`, `session_id`, `duration_ms`, 샘플 수, 재사용 수, codec/profile, width/height만 로그/metrics에 남기고 path는 redact한다. wall과 CPU를 혼용하지 않는다.

| 계측 span | 시작/종료 | 별도 보존값 |
| --- | --- | --- |
| ffmpeg_spawn | child spawn 직전~첫 프레임 | spawn 실패, stderr tail |
| video_demux_decode_filter | FFmpeg child 시작~exit | child wall, exit, frames, bytes, FFmpeg PID cycle time |
| frame_read_wait | stdout `read_exact` 대기 합 | backpressure/pipe 대기 |
| frame_phash | `frame_phash` 호출 | 호출 수, 누적 wall |
| rgb_to_chw | `rgb_to_chw` 호출 | 호출 수, 누적 wall |
| infer_queue | batch enqueue~session call 시작 | queue depth, p50/p95 wait |
| onnx_infer | 각 `session.run` | batch n, provider, CPU wall |
| embedding_write | row build~`store_done` 완료 | BLOB bytes, stale 여부, DB lock wait/hold |
| audio_process | audio command~AUD2 write | child wall/CPU, words, valid words |
| exact_copy | exact twin lookup/copy | candidate lookup/write wall |

Level-1은 다음을 분리해야 한다.

- marker/dirty/pending pHash 조회
- embedding load + PCA/window build
- IVF training/build 또는 exact index insert
- learned candidate search
- audio candidate route
- 후보 union/dedup/cap
- sequence/audio load
- `offset_votes`/cosine
- `verify_alignment` + accept/veto
- relation upsert transaction
- reconcile/shared-opening

각 span은 파일별 begin/end보다 누적·p50·p95·합계가 중요하다. 반복해서 발생하는 작업은 `count`와 `bytes`를 같이 남겨야 N+1 DB/BLOB 로드의 원인을 볼 수 있다.

### 2.3 Windows CPU accounting

Windows의 `Process.TotalProcessorTime`, `GetProcessTimes`, Job accounting, FFmpeg `-benchmark`, `% Processor Time`만으로 FFmpeg 자식 CPU를 판단하면 안 된다. 이 저장소의 기존 조사에서는 FFmpeg child CPU가 2~7배 적게 집계됐다.

- 부모 server CPU와 각 FFmpeg child CPU를 분리한다.
- child는 `QueryProcessCycleTime`을 process handle이 유효한 동안 읽고, 측정 스크립트의 clock 변환 방식과 함께 기록한다.
- 전체 PC 사용률은 PDH `% Processor Utility`; 필요 시 `% Processor Performance`를 함께 기록한다.
- child가 종료한 뒤에는 handle 값이 유효하지 않으므로 wait 직후 sampling한다.
- `server` wall, child wall, server CPU, child CPU, system utility를 모두 저장한다.
- CPU가 wall보다 훨씬 낮으면 I/O, pipe backpressure, lock, scheduling 중 어느 것인지 stage span으로 확인한다.
- Linux는 자식별 `utime+stime` 또는 cgroup aggregate를 기록한다. Windows 전용 PDH API를 Linux 코드 경로에 넣지 않는다.

정확한 구현은 `scripts/measure-decode-throughput.ps1`와 `scripts/measure_g1_grid.ps1`의 cycle counter 방식을 재사용한다.

### 2.4 Amdahl 규칙

총 실행 `T`, stage `p`의 비중이 `T_p/T < 5%`이면 해당 stage 단독 최적화는 어떤 노력이어도 총 `T`를 5% 이상 줄일 수 없다. 현재 결정:

- **계속 검토**: 시각 composite 91.0%; 계측 후 decode, preprocess, ONNX 중 5% 이상 항목만 구현 대상으로 한다.
- **이번 cold-scan에서 제외**: 오디오 0.8%, Level-1 3.4%, 공통 indexing 4.7%, DB write가 5% 미만으로 측정될 경우.
- **Level-1 예외 없는 예외 처리**: 현재 cold total에서는 3.4%라서 1차 작업은 아니지만, 30k에서는 candidates 길이·캡·라이브러리 크기가 커지므로 별도 scalability gate가 필요하다. 추출만 끝난 기존 DB의 재매칭에서는 Level-1 비중이 100%가 될 수 있다.

---

## 3. Level-1 474.9초: 증가 원인

### 3.1 VCDB 측정값

- 528편, 96,955 samples, 8초 창/4초 hop 기준 pooled windows `23,516`.
- `528 × 527 / 2 = 139,128`개의 unordered file pair.
- learned candidates 52,425개는 가능한 pair의 약 37.7%.
- pHash evidence pair 2,295개가 union되어 검증 52,447개.
- thread 1, exact backend.

초기 exact candidate search는 대략 다음에 비례한다.

```text
Σ file_i의 window 수 × Σ later_file_j의 window 수
≈ O(W² / 2)     (W = 전체 pooled window 수)
```

현재 `WindowIndex::query`는 파일 하나를 전체 대상 파일에 질의하고 각 window pair의 128-d PCA int8 내적을 계산한다. 따라서 후보 수만 보지 않고 **전체 23,516개 window 간 비교**를 수행한다. i8→i16 widening 자체는 기존 연구에서 query의 1~2%였고, rejected HNSW/SimHash의 결론처럼 알고리즘 차수가 주원인이다.

Level-2 검증은 후보별로 더 비싸다.

- `load_sequence`가 쌍마다 두 embedding BLOB을 읽는다.
- `audio_evidence`가 쌍마다 audio BLOB 두 개를 조회한다.
- DB mutex로 조회를 직렬화한다.
- offset voting은 기본적으로 shorter sample × longer sample의 밀집 comparison이다.
- 끝난 DB의 44,288개 persisted relation subset에서 sample product 합은 약 28.8억, pair당 평균 약 64,970 sample-pair였다. 512-d int8 dot까지 고려하면 반복 로드/계산이 크다.

위 수치는 전체 verified 52,447쌍과 persisted relation 수가 같다는 뜻이 아니라, 저장 후 남은 relation subset에서 관찰한 크기다.

### 3.2 30k 파일에서의 상한

현재 5분 평균, 74 windows/file을 가정하면 30k는 약 222만 windows다. `auto`는 `EXACT_MAX_WINDOWS = 200,000` 이상에서 IVF를 선택하므로 exact cold all-pairs를 쓰지 않아야 한다. IVF build/search 자체도 학습·query work가 크지만, exact의 O(W²)보다는 낫다.

현재 캡은 30k에서 다음과 같다.

- per-file top-k: `files × 10‰ = 300`
- learned route cap: `30,000 × 50 = 1,500,000`
- audio route cap: `30,000 × 25 = 750,000`
- union 상한: 최대 약 225만 pair

따라서 candidate search가 IVF로 제한돼도 Level-2는 **수백만 pair × 각 영상 길이의 밀집 비교**가 될 수 있다. 단, 실제 후보 수가 상한에 닿는지는 같은 내용이 많은 라이브러리에서만 결정되며 현 VCDB 37.7% 비율을 30k에 선형 외삽하면 안 된다.

### 3.3 Level-1 선택지

1. **Pass-local load-once cache**
   모든 `FileId → LearnedSequence`와 audio fingerprint를 파일 수 만큼만 읽고, 검증 스레드는 reference를 공유한다. 1.25 GiB의 process peak에는 위 DB visual BLOB 총 약 47 MiB, pHash 0.8 MiB, AUD2 3.7 MiB가 추가될 수 있으므로 30k에도 sequence 전체 상주 여부는 메모리 예산이 필요하다. 이미 SQLite page cache가 있으나 BLOB decode, lock, query dispatch를 제거할 수 있다.

2. **IVF above threshold**
   30k에서 exact 대신 IVF `auto`를 실제 산출 관계까지 Exact/IVF 비교한다. candidate recall만 pass 기준으로 쓰지 않는다.

3. **Offset hint band의 조기 적용**
   Level-1 8초 window가 준 `offset_hint` 근방만 먼저 검증한다. 현재 long-pair 조건 `>16M sample cells`에서만 band를 쓰며 VCDB 대부분은 full matrix를 돈다. 반경을 줄이는 것은 **파라미터/정확도 변경**이며 recall 위험이 있어 initial cache 뒤에 둔다. 실패 시 exact full-matrix fallback을 두는 계층형 안을 우선 평가한다.

4. **No redundant route verification**
   learned/audio/pHash union은 이미 pair로 dedupe한다. 같은 pair를 다시 검증할 작업은 남지 않는다. 단, dirty file incremental pass와 cold pass에서 이미 저장된 version/result를 query하는 방식을 유지하면서 batch 당 repeated load를 줄이는 것이 실제 작업이다.

---

## 4. 후보 평가

아래 “이득”은 별도 표기가 없으면 **추정**이다. 기존 측정은 해당 표본의 값이며 VCDB나 사용자의 30k 라이브러리를 보장하지 않는다.

| 순위 | 후보 | 기대 이득 | FP/Recall 위험 | byte/버전 영향 | DB/IPC | Windows + Linux | 측정 비용 |
| ---: | --- | --- | --- | --- | --- | --- | --- |
| 1 | Stage span + child CPU 계측 | 0; Amdahl 대상을 정함 | 없음 | 없음 | metrics/log schema만; 외부 API 불필요 | Windows cycle/PDH, Linux rusage/cgroup | 중 |
| 2 | bounded decode/preprocess → ONNX queue | 시각 stage가 겹치면 유효; 0~40% 이내가 현실적 **추정** | batch/drop 없이 lossless면 없음; 버퍼 overflow/취소 위험 | 기존 batch output과 byte 같으면 없음 | 없음 | 동일 스레드로 two-platform | 중 |
| 3 | 1→2→4 independent file sessions | 기존 5분 연구에서 1×8보다 4×2가 1.32×; VCDB는 **추정** | 없음; 스케줄만 바뀜. CPU 포화·NAS seek 경쟁은 응답성 위험 | 없음 | IPC 없음; progress만 sessions | 같은 CPU에서 가능; memory cap 준수 | 저 |
| 4 | exact twin의 audio reuse | duplicate 비율만큼, VCDB exact-copy 기회 0이라 이번 세트 0 | 같은 source/version에서만 copy하면 낮음 | AUD2 bytes 불변이어야 함; source mismatch는 pending 유지 | fingerprint signal insert/update만 | 동일 | 저 |
| 5 | pass-local sequence/audio cache | Level-1 최대 3.4% cold gain 상한; 30k/재매칭에서는 더 클 수 있음 **추정** | 없음 | 없음 | load path만; no migration | 동일 | 중 |
| 6 | `auto` IVF for ≥200k windows | small set에서는 오히려 느릴 수 있음; 30k exact 회피 | candidate miss → Recall risk | index는 ephemeral; IVF config relation version이 결과 후보를 바꾸면 index version/reverify | persistent index가 아니라면 없음 | 동일; CPU/MEM | 중~고 |
| 7 | video/audio single FFmpeg process | 현재 audio 0.8%보다 클 수 없음; NAS에서 I/O 방어는 별도 **추정** | two-output backpressure, codec failure, no-audio handling | 결과가 byte-identical이면 없음 | process plumbing만 | Windows named pipe/file handle과 Linux 차이 커짐 | 고 |
| 8 | hardware video decode | decode stage fraction이 5% 미만이면 제외. 성공 시 CPU offload | unsupported codec/profile, frame output drift, one decoder saturate | decoded frames가 달라지면 embedding bytes, `MODEL_ID`/format/index bump + rebuild | IPC 설정/unsupported diagnostics 가능 | Windows D3D11VA, Linux VAAPI; Docker device mapping | 고 |
| 9 | DirectML/CUDA/OpenVINO EP | 현재 pinned bundle CPU-only; gain은 장치별 미지수 | EP graph/precision/driver fallback, numeric drift | embedding bytes가 바뀌면 `MODEL_ID` + index/relation version + rebuild | runtime/package provenance, settings/IPC | DirectML Windows, CUDA Linux, OpenVINO Intel-only; broad fallback 필요 | 고 |
| 10 | FP16/INT8 model | FP16 GPU memory/throughput 가능성; CPU는 불명. 기존 dynamic INT8는 20배 느리고 평균 cosine 0.416이라 기각 | 큼 | **모델/embedding bytes 변경**, rebuild mandatory | model manifest/assets; migration/rebuild state | EP/CPU ISA별; Docker packaging 확대 | 고 |
| 11 | lighter SSCD/RDCD/distilled model | 기존 연구 투영 2× 이상; end-to-end **추정** | 매우 큼; recall/FP 재학습 | **모델/embedding bytes 변경**, new `MODEL_ID`, full rebuild | schema migration 또는 model-row separation; UI progress semantics | CPU/GPU portability 재평가 | 매우 고 |
| 12 | 256 px or keyframe/lower-rate sampling | prior inference 1.6×(256), 0.5 fps half inference | 256에서 3.5% candidate drift; 0.5 fps에서 VCSL -24 pairs; keyframe에서 false/negative 구조가 무너짐 | input/layout changes embedding/index version | full rebuild | both | 저~중 |
| 13 | batch 1/4/8/16/32 or intra-thread tuning | 기존 5분 표본에서 batch 1이 batch 16보다 빨랐으나 다른 세션 조건과 충돌 | 수치 변화가 있어야 byte regression 확인 | batch-dependent output가 없으면 none | 없음 | CPU ISA별 | 저, 그러나 마지막 |
| 14 | threshold/top-k/route-cap tuning | candidate verification 감소 가능 | 후보 누락/FP 직접 위험 | relation/index version + reverify | rebuild | 동일 | 저, 그러나 **마지막** |

### 4.1 검증된 기술 관점

- **Independent inference streams, sequential EP calls.** ONNX Runtime DirectML 문서는 같은 session의 동시 `Run`을 지원하지 않고, 여러 session으로 병렬화할 수 있다고 명시한다. 현재 구조도 session당 파일 하나이므로 이 제약에 이미 맞는다. DirectML의 sustained-engineering 상태와 CPU fallback, pinned DML-capable runtime 미탑재를 함께 고려해야 한다. [ORT DirectML EP](https://onnxruntime.ai/docs/execution-providers/DirectML-ExecutionProvider.html)
- **Quantization is lossy and hardware-dependent.** ORT는 quantization을 lossless transform으로 보지 않으며 weight/activation matching과 calibration을 권한다. CPU에서는 QOperator S8S8가 x86-64에서 느릴 수 있고, AVX2에서 U8S8 saturation 완화가 필요할 수 있다. 저장소 실측도 현재 CPU에서 dynamic INT8가 크게 느리고 fidelity가 낮았다. [ORT Quantization](https://onnxruntime.ai/docs/performance/model-optimizations/quantization.html)
- **OpenVINO is Intel-targeted.** CPU/GPU/NPU 선택과 fallback을 제공하지만 built-in EP는 deprecation notice가 있고 standalone plugin으로 이동 중이다. AMD Ryzen + Docker/Linux의 기본 경로로 삼지 않는다. [ORT OpenVINO EP](https://onnxruntime.ai/docs/execution-providers/OpenVINO-ExecutionProvider.html)
- **FFmpeg supports one input and multiple outputs.** 한 input에서 video/audio를 하나의 demuxer로 내보낼 수는 있으나, visual/audio 별 output의 backpressure를 동시에 처리해야 하고 기본 1fps rawvideo와 AUD2 진행 속도가 다를 수 있다. 현재 0.8% audio wall 비중이므로 5% 게이트를 넘지 않는다. [FFmpeg documentation](https://ffmpeg.org/ffmpeg.html)
- **Hardware decode frees CPU but is codec/device dependent.** FFmpeg는 GPU decoder profile 제한과 hardware surface→system memory copy 가능성을 명시한다. 기존 GT 640 benchmark는 당시 `measure-decode-throughput.ps1`이 cpu·hw에 기본 `-skip_loop_filter all`을 더했던 **옛 인자**에서 CPU보다 5~7배 느렸다. 현재 제품 인자로 재평가하기 전에는 채택 근거로 쓰지 않으며, 새 GPU에서는 정확성·frame bytes가 같다는 확인과 함께 잰다. [FFmpeg HWAccel](https://trac.ffmpeg.org/wiki/HWAccelIntro)

### 4.2 하지 말아야 할 유사한 최적화

- audio를 “0.8%니까 삭제”하지 않는다. Level-1 candidate union과 audio boost를 제거하면 accuracy/FP가 달라질 수 있다. 현재 proposal은 audio **계산 자체**가 5% 미만이므로 먼저 최적화하지 않는다는 의미다.
- 1 fps를 줄이거나 input 320을 낮추지 않는다. prior accuracy gate 위반.
- `content_hash` 없는 파일은 unchanged가 아니라고 재해시하지 않는다. source `size/mtime`과 row invalidation으로 이미 skip되며, whole-file hash를 speed 때문에 추가하면 오히려 I/O를 늘린다.
- N+1 lookup 제거가 cold gain 상한을 넘지는 못하므로, Level-1 cache를 추출 병목 해결로 포장하지 않는다.
- IVF가 30k에 “느려 보이지 않는다”는 이유만으로 exact를 제거하지 않는다. final relations parity가 필요하다.

---

## 5. 이미 시도했거나 기각된 안

`docs/rejected-attempts.md` 확인 결과 아래 항목은 재시도 조건 없이 다시 실행하지 않는다.

- **HNSW, SimHash:** 1k real-distribution에서 HNSW candidate recall 26/56, SimHash shortlist가 거의 전체이며 exact보다 5배 느림. IVF로 대체.
- **Keyframe 2-stage decode:** 실코퍼스에서 keyframe pair 발견이 unrelated pair와 구별되지 않았고, 4K HEVC에서는 더 느림. 1fps fixed-grid 전제를 깸.
- **GT 640 hardware decode:** 1080p H.264 CPU 동시 실행 처리량이 hardware보다 5~6.7배 높고, HEVC fallback/MPEG-4 실패가 있었음. 이 수치는 위 **옛 도구 인자**에서 측정했다.
- **Full-file audio first matching / stsz-stss skip:** audio는 영상 한 편당 추가 0.15초이고, 후보를 줄여도 시각 지문이 반드시 필요해 skip decode 상한 0.
- **Aligned audio veto:** VCSL TP까지 잃을 수 있고 baseline 27 FP도 제거하지 못함. 현재 precise audio route/boost와 구분.
- **i8→i16 widening 최적화:** exact query의 1~2%만 차지; 5% Amdahl 문턱 아래.
- **Window/LSH key precompute:** 추정 1.7%, payload 약 450 MiB; 5% 아래.

위 A절 속도 연구에서 시도했으나 기본값으로 채택하지 않은 항목:

- **0.5 fps**: VCSL 24쌍 상실.
- **256/224 px input**: embedding drift, 후보 recall 3.5%p 손실 위험.
- **dynamic INT8 ONNX model**: 현재 CPU에서 `47.34 ms/frame → 895.74 ms/frame`, cosine fidelity 붕괴.
- **DirectML on this GT 640 system**: driver/VRAM/TDR 위험. 이는 모든 DirectML GPU에 대한 판정이 아니라 해당 장치 실측이다.

**이미 시도해 채택된 것**도 구분한다.

- multi-session CPU plan(현재 기본 planner)
- pHash-equal adjacent-frame embedding reuse
- PCA-128 int8 Level-1
- IVF backend and auto threshold

VCDB는 평가 일관성을 위해 1 session override를 썼으므로, multi-session 채택 결과가 VCDB에 반영되지 않았다.

---

## 6. 구현 후보별 호환성 계약

### 6.1 변경해도 output bytes가 유지되는 후보

- stage instrumentation
- bounded queue/scheduling
- session count, CPU affinity/priority, thread pool construction
- pass-local cache
- candidate dedup/load batching
- identical twin row copy

이들은 golden embedding bit가 같고 final `learned_relations`·`duplicate_groups`가 pair 단위로 동일해야 한다. 정확도 재평가를 건너뛰지는 않는다. session scheduling으로 floating reduction order가 바뀔 수 있으므로 per-sample blob sha/byte diff를 A/B에서 명시적으로 본다.

### 6.2 byte를 바꿀 수 있는 후보

- decode backend/hwaccel or filter chain
- 320→256 resolution
- fps/grid/window layout
- model, quantization, FP16
- preprocessing/math
- pooling/PCA output

이 중 하나라도 확정되면 다음이 필요하다.

1. learned model/descriptor version 또는 `MODEL_ID`를 올리고 old rows를 invalidate.
2. `WINDOW_LAYOUT`/`index_version`과 `relation_version`을 올려 candidate와 verified relation을 재생성.
3. 기존 `fingerprint` bytes 자체를 바꿨다면 `FORMAT_VERSION`도 승격.
4. DB migration/backfill/rebuild 경계를 구현하고 old-version promotion test 작성.
5. golden bit, sample-level cosine/byte statistics, end-to-end FP/Recall을 모두 실행.
6. rebuild cost와 rollback을 UI/IPC progress에 알림.

별도의 persistent IVF index를 도입하면 DB migration/index version/rebuild가 필요하다. 현재 ephemeral index만 바꾸는 경우에는 DB migration이 아니라 `index_version`/relation version reverify가 기본이다.

IPC 영향은 현재 surface에 setting field를 추가할 때만 필요하다. 자동 planner/queue 내부 구조는 IPC 변경이 필요 없다. 새로운 GPU/hwaccel 토글을 사용자 설정으로 노출한다면 Rust/UI protocol version을 함께 올려야 한다.

---

## 7. 채택·측정 계획

### 7.1 Gate 순서

모든 A/B는 **FP → Recall → speed → resources** 순서다.

1. Baseline과 candidate의 FP pair 목록이 동일해야 한다. 신규 FP 1건도 보이면 아래 gate로 진행하지 않는다.
2. Recall은 세트별 TP가 감소하지 않아야 한다. Precise Scan baseline을 미리 고정한다.
3. speed는 같은 files, worker, sessions, threads, provider, cache policy, storage, timeout에서만 비교한다.
4. committed/RSS, index memory, DB+WAL, CPU parent/children, failure/retry, 응답성을 비교한다.

5% 미만 stage는 cold-scan 구현 대상에서 삭제한다. 전체 wall 개선도 5% 미만이면 파라미터/복잡도 증가가 필요 없다.

### 7.2 데이터와 순서

1. **Synthetic v2:** FP taxonomy와 golden/byte determinism. 속도 결론에는 쓰지 않는다.
2. **VCSL:** 실제 H.264 360~480p encoding. FP/Recall과 cold extraction speed.
3. **FIVR:** 다른 실제 영상·duplicate scene 분포. Recall/FP와 speed.
4. **Representative 5-minute H.264, HEVC, 1080p/4K sample subset:** stage microbench 3회 warmup 후 고정 반복으로 상한 확인. testsrc/smptebars는 금지.
5. **VCDB:** 마지막 1회. 앞 단계에서 채택된 후보의 최종 cold exact/auto gate. 중간 실험을 VCDB에서 반복하지 않는다.

VCSL/FIVR 로그에는 GOP length, keyframe interval, resolution, codec/profile distribution을 남긴다. cold run은 fresh RunDir이고, cache warm 정책은 A/B 동일하게 한다. 여러 worker 회차와 worker 1 회차를 섞지 않는다.

### 7.3 명령

먼저 artifact을 만든다. heavy job은 PC 전체에 하나만, runner가 적용하는 `BelowNormal`/Job limit을 유지한다.

`scripts/dev-env.ps1`과 `dev-env-common.ps1`를 기준으로 확인한 CLI 계약은 다음과 같다.

- `-Corpus`는 `ValidateSet`이 아니라 local map의 property 이름이다. `Get-DevCorpus`는 해당 key를 읽고 `kind=synthetic|real`, `path`, `manifest`, real의 `dataset=vcsl|fivr|vcdb`만 검증한다.
- `-Precise`, `-PreciseBackend exact|ivf|auto`, `-PreciseSessions 1..16`, `-WorkerLimit 0..128`, `-ThrottleMode eco|balanced|full`는 모두 존재한다.
- **제품 기본 세션은 현재 `dev-env eval`에서 실행할 수 없다.** 세 파라미터 계층 모두 기본 `PreciseSessions=1`이고, `Enter-EvalPrecise`에 세션 override `sessions=1`을 항상 넣는다. lower helper의 `0` 지원은 outer `dev-env.ps1`/`eval-index.ps1`/`eval-real-index.ps1`의 `ValidateRange(1,16)`로 막힌다.
- `-PreciseIntraThreads`는 없다. 제품 기본 `intra_threads=2`를 쓰려면 `intra_threads=` override 자체를 생략해야 하며, 이를 허용하는 runner interface는 **확인 필요/후속 계획 대상**이다.
- 이 작업 확인 시점의 local map은 삭제된 `normal/hard`와 `vcsl` key를 가진 구형 값이어서, 아래 `corpus_v2`/`fivr` 명령을 그대로 실행하기 전에 actual synthetic v2, FIVR 입력을 그 이름으로 등록해야 한다. map key는 실행별 임의 문자열이 아니므로 오타 시 runner가 거부한다. 본 계획은 `normal/hard`를 다시 살리지 않는다.

```powershell
./scripts/dev-env.ps1 doctor -ArtifactId <existing-baseline-artifact>
./scripts/dev-env.ps1 build -ArtifactId precise-speed-A -Targets all
./scripts/dev-env.ps1 build -ArtifactId precise-speed-B -Targets all
```

#### 0단계: 제품 기본 세션 구성의 기준선

`corpus_v2`(synthetic), `vcsl`, `fivr` 각각에서 제품 default planner가 선택한 sessions/intra/budget을 그대로 측정한다. 이 값이 이후 30k 투사와 모든 속도 A/B의 단일 기준선이다. Synthetic은 byte/동작 확인만 하고, 속도 gate는 VCSL과 FIVR에서 받는다.

현재 지원되는 명령으로는 이 단계를 실행하면 안 된다. 아래는 **확인 필요**인 목표 interface이며, 지금 실행하면 `-PreciseSessions 0`에서 validation에 걸린다.

```powershell
# TODO: runner가 0/omit를 받아 sessions/intra_threads override를 전혀 넣도록 지원한 뒤 실행.
./scripts/dev-env.ps1 eval `
  -ArtifactId precise-speed-A -Corpus vcsl -RunId speed-product-default-vcsl `
  -Precise -PreciseBackend auto -PreciseSessions 0 `
  -WorkerLimit 0 -ThrottleMode full

# 동일하게 FIVR, 그 다음 synthetic corpus_v2.
./scripts/dev-env.ps1 eval `
  -ArtifactId precise-speed-A -Corpus fivr -RunId speed-product-default-fivr `
  -Precise -PreciseBackend auto -PreciseSessions 0 `
  -WorkerLimit 0 -ThrottleMode full
```

0단계가 지원되기 전까지는 `-PreciseSessions 1`을 대체 baseline으로 두지 않는다. runner를 고칠 때 다음도 함께 기록해야 한다: 제품이 실제로 만든 session 수, session당 2 thread, worker budget, available-memory budget, 실제 provider, cache cold/warm, files·seconds·MB/s, effective files/hour, peak committed.

#### A/B 후보 실행

0단계 기준선이 나온 뒤에는 A/B가 같은 baseline sessions/intra/budget을 사용해야 한다. planner override가 측정 환경을 흔들면 안 되므로, 비교 회차에서는 0단계에서 관찰한 세션 수를 `-PreciseSessions <observed>`로 명시하거나, planner의 실제 결정값이 동일한지 runner 로그로 확인한다. 후자는 `intra_threads=2` 강제 플래그가 없어 **확인 필요**다.

준비와 정확도 gate는 local map key `corpus_v2`를 사용한다.

```powershell
./scripts/dev-env.ps1 prepare -For eval -ArtifactId precise-speed-A -Corpus corpus_v2
./scripts/dev-env.ps1 prepare -For eval -ArtifactId precise-speed-B -Corpus corpus_v2

./scripts/dev-env.ps1 eval `
  -ArtifactId precise-speed-A -Corpus corpus_v2 -RunId speed-a-corpus-v2 `
  -Precise -PreciseBackend auto -PreciseSessions <observed-default-sessions> `
  -WorkerLimit 0 -ThrottleMode full

./scripts/dev-env.ps1 eval `
  -ArtifactId precise-speed-B -Corpus corpus_v2 -RunId speed-b-corpus-v2 `
  -Precise -PreciseBackend auto -PreciseSessions <observed-default-sessions> `
  -WorkerLimit 0 -ThrottleMode full
```

같은 A/B를 `corpus_v2`에서 통과한 뒤 `vcsl`, `fivr`에서 반복한다. 세션 수 2/4 비교는 0단계와 별도 실험이며, 기존 override와 같은 precision/worker/storage 조건에서만 한다. `sessions=` override는 memory cap보다 우선이므로 64 MiB/session을 한계 증가량 상한으로 두고 Job peak를 즉시 확인한다.

per-file stage microbench:

```powershell
cargo run --release -p dupesift-daemon --example precise_bench -- <vcsl-or-fivr-video> 1 2
cargo run --release -p dupesift-daemon --example precise_bench -- <vcsl-or-fivr-video> 4 2
```

Level-1 scalability:

```powershell
cargo run --release -p dupesift-matcher --example learned_window_bench -- `
  1000,10000,30000 exact,ivf 300 600 3072
```

Windows child FFmpeg wall/CPU 계측은 다음 스크립트의 `QueryProcessCycleTime` 방식을 precise FFmpeg pipeline에도 재사용한다.

```powershell
powershell -NoProfile -File scripts/measure-decode-throughput.ps1 `
  -Dir <real-codec-corpus> -Parallel 3 -Out target/precise-decode-a.csv
```

이 스크립트는 일반 fingerprint decode argument를 쓰므로 precise `fps=1,scale=320:320` 명령과 반드시 대조하거나, 계측 기능을 제품 precise path에 넣고 제품 실행에서 직접 span을 수집한다. 두 명령을 섞어 argument mismatch로 결론 내리면 안 된다.

가장 작은 regression stage만 실행하고, 단계 지정은 `scripts/dev-env.ps1 test -Stage ...`를 따른다. source/DB/IPC 변경이 없는 현재 문서 작업에서는 heavy test/eval을 실행하지 않는다.

### 7.4 성공/실패 기준

구조 후보의 A/B pass 조건:

- final pair set, FP pair set, TP recall이 baseline과 동일
- bytes를 유지하겠다고 선언한 path의 per-file output digest가 동일
- normalized files/hour 또는 effective wall이 동일 worker로 5% 이상 개선
- peak committed memory가 설정 상한과 `session × 64 MiB` 한계 증가량 계획을 넘지 않음
- no decode failure, cancellation/resume, stale-write, retry regression
- NAS/HDD와 local SSD에서 wall 개선이 반전되지 않음

byte-changing 후보:

- 추가 FP 0
- recall 감소 0
- VCSL/FIVR/VCDB gate 전부 통과
- `FORMAT_VERSION`/model/index version and full rebuild evidence 포함

---

## 8. 추천 0단계 + Top 3: 단계·검증

### 0) 제품 기본 세션 구성의 VCSL/FIVR 추출 처리량 기준선

**이유:** VCDB 1×1 값은 8.9 또는 6.45초 연구치와 비교 가능한 제품 기본 기준선이 아니다. 이후 구조 개선의 분모를 제품이 실제 선택한 session plan으로 먼저 고정해야 한다.

**단계**

1. local map에 `corpus_v2`, `vcsl`, `fivr`를 등록하고, 각 입력·GT 존재와 hash/provenance를 확인한다.
2. runner가 `sessions=`와 `intra_threads=` override를 생략할 수 있도록 목표 interface를 확정한다. 현재 `dev-env`는 `-PreciseSessions 1`을 기본 삽입하므로 이 선행 조건 전에는 0단계를 실행하지 않는다.
3. `worker_limit=0`, `ThrottleMode=full`에서 VCSL과 FIVR을 각각 fresh run으로 측정한다. 실제 `budget`, sessions, intra threads, provider, peak memory, cache policy를 저장한다.
4. `files/hour`, `video_seconds/hour`, effective `seconds/file`, parent/child CPU, reused samples share, failure count를 추출한다.
5. 이 VCSL/FIVR 처리량을 제품 기본 A/B 기준선으로 고정한다. Synthetic v2는 FP·recall·byte gate로만 쓰며 속도 결론의 분모로 쓰지 않는다.

**검증**

- 로그에 `DUPESIFT_PRECISE_EVAL`가 backend만 포함하고 `sessions`/`intra_threads` key가 없음
- `precise scan sessions ready`의 sessions/intra가 제품 planner 계산과 같음
- VCSL/FIVR 각각 정확한 corpus GT와 동일 결과
- 0단계 산출물을 7.3의 이후 A/B baseline으로 참조
- 현재 runner가 지원하지 않으면 1×1이나 arbitrary session 결과로 대체하지 않고 측정을 차단

### 1) Precise extraction stage accounting + child-process CPU

**이유:** 현재 visual composite가 91%이지만 decode/inference가 어디인지 모른다. Amdahl 대상 없이는 다음 최적화가 blind trial이다.

**단계**

1. `stream_rgb_frames`, preprocess, infer, DB, audio, Level-1에 monotonic spans를 추가한다.
2. 파일과 phase 단위 count/bytes/p50/p95/sum을 metrics log에 남긴다.
3. FFmpeg child process wall과 cycle CPU를 독립 기록한다.
4. Windows child CPU와 parent CPU, system `% Processor Utility`를 함께 비교한다.
5. Synthetic에서는 schema consistency만, speed acceptance는 VCSL/FIVR real encodings에서 한다.

**검증**

- stage sums와 end-to-end wall 차이가 1~2% 이내
- emitted embedding/AUD2 bytes identical
- FP/Recall/DB row counts identical
- Linux/Windows accounting field가 같은 의미로 채워짐

### 2) Bounded visual decode/preprocess/inference overlap, then session-count A/B

**이유:** 현재 decoder thread가 ONNX `Run` 동안 멈춘다. visual 91%인 구간에서 구조적으로 CPU 자원을 숨 쉴 틈 없이 쓰는 것이 첫 후보이며, model/frame/embedding을 바꾸지 않는다.

**단계**

1. 0단계의 제품 기본 session 구성에서 baseline stage share를 확정한다.
2. bounded queue에 최대 1~2 batch만 유지하여 memory growth를 제한한다.
3. decode/preprocess producer와 ONNX consumer를 분리하고 cancellation/EOF/error를 명시 전파한다.
4. queue full/empty wait를 계측한다. 스케줄 충돌이면 rollback한다.
5. 동일 session 구성 artifact이 통과한 후 세션 수 2/4 비교를 독립 A/B로 추가한다.
6. `BATCH_SIZE`·`intra_threads` 튜닝은 queue/session 실험 뒤에 둔다.

**검증**

- 모든 stage output BLOB SHA-256 identical
- queue wait가 wall의 큰 비중을 차지하지 않음
- VCSL/FIVR speed ≥5% 개선
- 기준 session 구성 대비 memory 증가가 queue one/two batch 예상치 안
- 4 session peak committed memory와 NAS seek/timeout 증가가 speed gain보다 나쁘면 채택하지 않음

### 3) Level-1 load-once cache and scalable IVF gate

**이유:** 현재 Level-1은 cold total의 3.4%라 첫 스캔 1순위는 아니지만, 30k의 learned/audio route cap이 최대 약 225만 pair이고 Level-2가 sequence length에 따라 커진다. repeated DB/BLOB load는 정확도 변환 없이 줄일 수 있는 중복이다.

**단계**

1. cold pass에서 sequence/audio를 file ID별 한 번만 load하는 immutable snapshot/cached slice를 도입한다.
2. query/DB/verify/reconcile 시간을 현재 구현과 비교해 cache contribution이 측정되는지 확인한다.
3. 30k-scale window에서 `auto` IVF build/query/all-candidate 시간을 exact reference의 sampled subset과 비교한다.
4. candidate pair parity뿐 아니라 verified `learned_relations`와 `duplicate_groups` parity를 확인한다.
5. hint band는 cache+IVF 이후 narrow-first/full-fallback 프로토타입으로만 평가한다.

**검증**

- exact baseline과 Synthetic/VCSL/FIVR final relations 100% 동일
- candidate miss는 diagnostic으로 보되 final pair/FP/Recall로 판정
- index+snapshot memory가 Job cap 아래
- 30k projection에서 Level-1 wall이 extract time보다 지배하지 않음
- cold result가 <5% total gain이어도 30k incremental 재매칭에서 독립 가치가 있으면 별도 채택

---

## 9. 예상 최종 결정 트리

```text
visual composite 내부 계측
├─ decode >= 5%, inference < 5%
│  └─ bounded overlap/device decode A/B; hardware는 device gate
├─ inference >= 5%
│  ├─ session 2/4
│  ├─ bounded overlap
│  └─ 그 뒤 provider/quant/model 실험
└─ preprocess/DB 각각 < 5%
   └─ 구현하지 않음

Level-1
├─ 528/first-scan < 5%
│  └─ recall-safe load-once only; cold 우선순위 제외
└─ 30k/re-match >= 5%
   ├─ load-once
   ├─ IVF auto + parity
   └─ hint band narrow→fallback
```

최종 채택은 “초당 프레임”이 아니라 전체 제품 cold run의 FP→Recall→속도→자원 결과로 내린다. 5% 미만 추정은 성능 효과로 표현하지 않는다.
