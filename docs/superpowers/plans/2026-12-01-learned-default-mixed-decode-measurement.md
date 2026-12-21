# 측정 계획: 학습 분석 기본값 ON(10순위) · CPU+GPU 혼합 디코드와 VNNI INT8(11순위) · GPU 추론 런타임 옵션 · 흑백 전용 디코드(12순위)

2026-11-30 개선 검토의 보류 항목 10·11을 착수 여부로 가르는 측정 계획. 2026-12-08 성능 조사(Antigravity·Claude, 논문·GitHub)에서 나온 장비·빌드 대기 후보도 여기에 모았다. 모두 이 개발 PC(비-VNNI Zen 3, GT 640, 학습 장비 없음, VCDB 없음)에서 결론을 낼 수 없어 장비·데이터가 준비되면 실행한다. 채택 순서는 AGENTS.md대로 오탐 → recall → 속도 → 자원, 속도는 Amdahl 5% 미만이면 안 한다. 결론이 나면 결과를 커밋 메시지·[rejected-attempts](../../rejected-attempts.md)·[precise-scan](../../design/precise-scan.md)에 남기고 이 파일을 지운다.

## 공통 조건

- 실행: `scripts/dev-env.ps1 eval`(실제 코퍼스는 `eval-real-index.ps1` 경로), `WorkerLimit=1`, `ThrottleMode=full`, `RUST_LOG=info,dupesift_profile=info`. 활성 시간 = `elapsed_to_observed_idle_seconds - 14`.
- 코퍼스: 속도 결론은 실제 인코딩(VCSL·FIVR·VCDB·원본 재인코딩)만 쓴다. 테스트 패턴 영상 금지.
- 무거운 작업은 PC 전체에서 하나씩, BelowNormal. 임시·결과 파일은 작업 드라이브(C: 금지), 실행 뒤 run 디렉터리 정리.
- 같은 조건 반복 3회 중앙값, 차이가 반복 편차 안이면 같음으로 본다.

## 10순위: 학습 분석 기본값 ON

현재 근거: FP 0, recall 상승(VCSL 131→144/151, VCDB pHash 대비 +729 TP). 비용: 처음 검사 2.8–3.8×, 피크 메모리 4.9–6.6×(소형 409–422 MiB, VCDB 840 MiB). 미검증: 1만+ 파일, IVF 백엔드, 저메모리 장비.

### 측정 항목

| # | 측정 | 조건 | 통과 기준 |
|---|---|---|---|
| 10-1 | IVF 백엔드 정확도 | `sp-noref` + 학생 모델, `PreciseBackend=exact` vs `ivf`, VCDB 전체(창 수 > `EXACT_MAX_WINDOWS=74_000`) | 새 FP 0, recall 차이가 반복 편차 안 |
| 10-2 | 대규모 처음 검사 | 실제 라이브러리 1만+ 파일(합성 확장 아님), 학습 ON/OFF | 총 시간·피크 RSS·DB 크기 기록, 장비별 1만 파일 소요 추정이 실측과 ±20% 안 |
| 10-3 | 저메모리 | Docker `--memory=2g`/`4g`, 세션 1개 | OOM·스왑 폭주 없음, 세션 계획이 `SESSION_ESTIMATED_BYTES`(64 MiB/세션)대로 줄어듦 |
| 10-4 | 증분·백필 | 기존 라이브러리에서 ON 전환, 진행 중 일시정지·재개·OFF | 백필이 저수위 공급으로 진행, UI 응답 < 1 s, 취소·재시작 후 누락 0 |
| 10-5 | GPU 효과 반영 | 6순위 GPU 추론 측정 결과(최신 GPU) | GPU 장비에서 학습 ON 처음 검사 배율 기록 |

### 결정 규칙

- 10-1에서 FP 증가 또는 recall 손실 → 기본값 OFF 유지, IVF 조정 먼저.
- 10-3에서 OOM → 기본값 OFF 유지, 메모리 가드(세션·배치 자동 축소) 작업으로 전환.
- 모두 통과 시 선택지: (a) 기본값 ON, (b) 기본 OFF + 처음 실행 때 1-클릭 제안. 처음 검사 배율이 CPU 전용 장비에서 3×를 넘으면 (b)를 권장(추정 기준, 실측 후 사용자 결정).
- 기본값 변경은 DSET 기본값·`protocol.rs` 테스트·`settings.test.ts`의 이전 기본값 전제 테스트를 함께 정리한다.

## 11순위-A: CPU+GPU 혼합 디코드

현재 근거: 학습 ON에서 추론 78–86%, 디코드는 뒤에 가려져 있음(2026-12-01 분해). GT 640은 GPU 디코드가 CPU보다 느렸고 HEVC·MPEG-4 미지원. HDD/Unraid는 디코드 슬롯 1이라 이득 0.

### 측정 항목

| # | 측정 | 조건 | 통과 기준 |
|---|---|---|---|
| 11A-1 | 디코드 처리량 손익분기 | 최신 NVIDIA·Intel VAAPI, `scripts/measure-decode-throughput.ps1`, 코덱별(H.264·HEVC·VP9·AV1) | GPU 처리량 > 같은 장비 CPU 동시 실행 처리량 |
| 11A-2 | Amdahl 상한 | 학습 OFF, SSD 다중 슬롯, `dupesift_profile` 분해 | 디코드가 활성 시간의 ≥ 5%이고 GPU 분담 시 예상 단축 ≥ 5% |
| 11A-3 | 지문 동일성 | `t9-parser-hwaccel`·`t2-fingerprint`(golden), 회전·VFR·B-프레임 픽스처 포함 | pHash 비트 동일(또는 FORMAT_VERSION 상향 승인) |
| 11A-4 | 썸네일 | `thumb_hwaccel_bench` | 결과 동일, 속도 회귀 없음 |

### 결정 규칙

- 11A-1 또는 11A-2 미달 → 착수 안 함, 측정값을 rejected-attempts에 기록.
- 통과 시 설계: 코덱별 HW 라우팅, GPU 슬롯 스케줄러, 드라이버 실패 시 CPU 대체(6순위 GPU 추론 자식 프로세스 검사와 같은 방식). 지문 형식 변경이 필요하면 사전 승인.

### 2026-12-08 조사에서 더한 항목 (11A 통과 장비에서만)

현재 코드 확인: Linux `hwaccel_args_for`(`dupesift-parser/src/fallback/decode.rs`)는 `/dev/dri` VAAPI만 시도해 NVIDIA Linux·Docker는 하드웨어 디코드를 쓰지 못한다. 학습 ON `split_decode.rs`는 HW 디코드일 때 흑백·RGB 두 분기가 각각 `hwdownload`한 뒤 CPU에서 256 px로 줄인다(고른 표본만 내려받으므로 초당 약 2장, 영향은 미측정).

| # | 측정 | 조건 | 통과 기준 |
|---|---|---|---|
| 11A-5 | Linux NVDEC(`-hwaccel cuda`)·Vulkan Video(`-hwaccel vulkan`) | NVIDIA Linux/Docker, 번들 FFmpeg가 해당 hwaccel을 포함하는지 먼저 `ffmpeg -hwaccels`로 확인 | 11A-1~3과 같은 기준(처리량 손익분기·pHash 비트 동일) |
| 11A-6 | HW 쪽 축소 후 다운로드(`scale_cuda`·`scale_vaapi`, 또는 `hwdownload`를 `split` 앞 한 번) | 학습 ON + HW 디코드, 1080p·4K 원본 재인코딩 | RGB 임베딩 CPU 대비 프레임별 cosine ≥ 0.99, 학습 ON 활성 시간 단축 ≥ 5% |
| 11A-7 | HW 디코더의 `-skip_frame noref` 실제 적용 | 백엔드별(d3d11va·vaapi·cuda) 디코드 프레임 수·시간 | 무시되면 그 백엔드의 처리량 계산에 반영 |

출처: PRESTO(Hybrid CPU-GPU preprocessing, NetAISys 2021, https://ina.kaist.ac.kr/assets/bibliography/Presto.pdf), FFmpeg HWAccelIntro(https://trac.ffmpeg.org/wiki/HWAccelIntro).

## 6순위: GPU 추론 런타임 옵션 (GPU 추론 실측과 같이)

현재 코드 확인: `precise/runtime.rs`는 OpenVINO EP에 성능 힌트·모델 캐시·정밀도 옵션을 주지 않는다. 학습 ON에서 추론이 활성 시간의 87~91%(2026-12-06)라 GPU 추론 속도가 곧 처음 검사 속도다. 기존 [perf-direction](2026-12-05-perf-direction.md) 2-1(Unraid Intel iGPU 실측)과 한 번에 잰다.

| # | 측정 | 조건 | 통과 기준 |
|---|---|---|---|
| 6-1 | 기본 옵션 GPU ms/프레임 | Intel iGPU(OpenVINO)·NVIDIA, 배치 16 | CPU 대비 처리량 ≥ 1.3× |
| 6-2 | `PERFORMANCE_HINT` LATENCY vs THROUGHPUT, 스트림 수 | 같은 장비, 파일 1개씩 들어오는 제품 경로 | 활성 시간 단축 ≥ 5% |
| 6-3 | `CACHE_DIR`(컴파일 모델 캐시) | 서버 재시작 직후 첫 배치 시간 | 첫 배치 지연 단축(체감 항목, Amdahl 대상 아님), 캐시 위치는 데이터 폴더 |
| 6-4 | GPU FP16(`INFERENCE_PRECISION_HINT`) | 6-1과 같은 입력 | 프레임별 cosine ≥ 0.99(`gpu_probe` 기준과 같음) 후 4개 코퍼스 오탐·recall 게이트 |

결정 규칙: 6-4는 cosine 기준을 못 넘으면 FP32 고정. 옵션은 장치별 기본값으로만 넣고 설정 화면에 노출하지 않는다(필요 시 별도 승인).

## 11순위-B: VNNI CPU 학생 모델 INT8(QAT로 코사인 ≥ 0.99 확보 후)

현재 근거: 학습 ON의 ~80%가 추론이라 VNNI/AVX-512 장비에서 1.5–2.5×(추정). 정적 QDQ PTQ는 2026-12-06 비-VNNI Zen 3에서 19.5 → 11.3 ms/프레임이었지만 코사인 평균 0.971·최저 0.92, VCSL 144 → 143/151로 정확도에서 기각됐다([rejected-attempts](../../rejected-attempts.md)). 오차는 VNNI와 무관하므로 아래 측정은 QAT 모델로 한다.

### 측정 항목

| # | 측정 | 조건 | 통과 기준 |
|---|---|---|---|
| 11B-1 | 추론 속도 | VNNI CPU(Intel Ice Lake+ 또는 Zen 4+), FP32 vs QAT INT8(per-channel QDQ), 배치 1·8·16 | 프레임당 ms ≥ 1.3× 개선, 활성 시간 단축 ≥ 5% |
| 11B-2 | 임베딩 동치 | 같은 입력의 FP32 vs INT8 cosine | 프레임별 최소 cosine ≥ 0.99 |
| 11B-3 | 정확도 게이트 | synthetic_v2·VCSL·FIVR·VCDB 전체 eval | 새 FP 0, recall 차이가 반복 편차 안(손실 시 QAT 검토) |
| 11B-4 | 비-VNNI 회귀 | 개발 PC에서 같은 모델 | 자동 선택이 FP32로 남아 회귀 없음 |

### 결정 규칙

- 11B-2·11B-3 실패 → 채택 안 함(QAT는 별도 승인 작업).
- 통과 시 CPU 기능 감지로 VNNI 장비만 INT8 모델 사용, 모델 매니페스트·버전 문자열 변경으로 임베딩 재구축(지문·임베딩 형식 변경은 사전 승인).

### QAT 방법 (2026-12-08 조사, 학습 장비 필요)

PTQ 기각 기록의 재시도 조건(코사인 ≥ 0.99)을 맞추는 순서다. 비-VNNI 개발 PC에서도 PTQ가 추론 -41%였으므로 VNNI 없는 장비도 이득 대상이다.

1. **QAT + 증류**: `scripts/distill` 학습 경로에 fake-quant(QDQ per-channel, 학습 가능한 step·offset = LSQ/LSQ+)를 넣고 SSCD 교사 임베딩에 맞춰 미세조정한다(QKD 방식). 도구 후보는 OpenVINO NNCF(Apache-2.0) 또는 PyTorch QAT. 출력은 ONNX QDQ.
2. **게이트**: 11B-2(프레임별 최소 cosine ≥ 0.99) → 11B-3(VCDB 포함 4개 코퍼스) → 속도.
3. **1로 부족할 때만**: 재매개변수화 백본(MobileOne·RepViT 등)으로 256 px 2차 증류. `student-small-224` 기각(해상도·모델 축소로 recall 손실)과 달리 256 입력을 유지한다. 비용이 가장 커서 마지막이다.

출처: LSQ(arXiv:1902.08153), LSQ+(arXiv:2004.09576), QKD(arXiv:1911.12491), NNCF(https://github.com/openvinotoolkit/nncf), MobileOne(arXiv:2206.04040).

## 12순위: 흑백 전용 소프트웨어 디코드 (자체 FFmpeg 빌드 필요)

학습 OFF 처음 검사는 FFmpeg 디코드가 벽시각의 90~92%(2026-12-06)다. H.264 디코더는 `AV_CODEC_FLAG_GRAY`(`-flags:v +gray`)에서 색차 복원을 건너뛰지만, 번들(BtbN `n9.0.1-11`)에는 `--enable-gray`가 없어 플래그가 무시된다([decode-alternatives](../../research/decode-alternatives-2026-11-23.md)). 자체 빌드 파이프라인이 필요해 이 PC에서 바로 잴 수 없다.

| # | 측정 | 조건 | 통과 기준 |
|---|---|---|---|
| 12-1 | 상한 | `--enable-gray` 빌드(BtbN 빌드 스크립트에 옵션만 추가, LGPL 유지)로 VCSL·FIVR·x264/x265 1080p를 `-flags:v +gray` 유무 비교 | 학습 OFF 디코드 시간 단축 ≥ 5% |
| 12-2 | 지문 동일성 | golden-check, `t2-fingerprint`, 실제 B-프레임·회전·VFR 픽스처 | 흑백 출력·pHash 비트 동일(다르면 `FORMAT_VERSION` 상향 승인 필요) |
| 12-3 | 배포 비용 | Windows·Linux 빌드 재현성, 고지문(`THIRD-PARTY-FFMPEG-*`), 빌드 시간 | 릴리스 스크립트로 재현 가능 |

결정 규칙: 학습 ON 파일은 RGB가 필요해 이 플래그를 쓸 수 없다(학습 OFF 경로 전용). 12-1 미달이면 자체 빌드를 만들지 않는다. 통과하면 번들 교체 계획(`vendor/ffmpeg/MANIFEST.toml`, 빌드 스크립트)을 따로 승인받는다.

## 필요한 장비·데이터

- 최신 GPU 장비 1대 이상(NVIDIA RTX 계열, Intel 내장 GPU NAS).
- VNNI/AVX-512 CPU 장비 1대.
- 1만+ 파일 실제 라이브러리(경로·파일명은 기록·커밋 금지, 집계 수치만).
- 4 GiB 이하 Docker 호스트 또는 메모리 제한 컨테이너.
- QAT 학습 장비(GPU, `scripts/distill` 환경)와 VCDB.
- `--enable-gray` FFmpeg 빌드 환경(BtbN 빌드 스크립트를 돌릴 Linux/Docker 호스트).
