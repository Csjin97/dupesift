# RTX 5070 Ti 첫 검사와 FP16 비교 (2026-12-30)

후속 결과는 [실제 서버의 HDD 정책·GPU 비교](workers.md), [VCSL 표본과 점검 완료 시점](vcsl.md), [GPU 공급 및 배치 42개 조건](supply/README.md)에 정리했다.

**GPU 기본값 변경 보류.** DEV46에서 전체 처리량은 CPU 대비 1.053배로 1.3배에 미달했다. 두 차례 GPU 점검이 통과했고 검출 쌍은 네 번 모두 동일했다. FP16은 배치 16에서만 추가 실험 가치가 있다. hard·VCSL 서버 검증 전에는 모델을 교체하지 않는다.

## A. 제품 서버

공개 main b94f6c6232a78405e6c16048e792a7f0fc9d74ca, Windows, Ryzen 7 7800X3D, RTX 5070 Ti 616.56, DirectML. 제품 student_medium256_ep30_v1.onnx SHA-256은 ba2f4cc45d90d4dbbb12a8f0bb164899c76413f15b1214123fdaa899ec4bf4a5.

VCSL·FIVR 채점용 영상이 없어 DEV46으로 대체했다. [목록](inventory.csv)의 서로 다른 그룹 23개에서 원본 WebM과 H.264 파생본을 하나씩 사용했다. 파생본은 폭 640, x264 veryfast CRF 24, yuv420p, 오디오가 있으면 AAC 96k. 전체 15개와 4초부터 12초 길이의 클립 8개다. 출처가 다른 모든 조합 1,012쌍은 음성으로 간주했고 개별 수동 판독은 하지 않았다. 실영상 채점기의 score.json에 표시되는 VCSL은 채점기 이름이다. 개발 PC의 VCSL 46편과 비교할 수 없다.

scripts/dev-env.ps1 build -ArtifactId gpu-b94f6c62 -Targets all 및 doctor 통과. 동일 아티팩트에 eval -Corpus dev46 -Precise -PreciseSessions 3 -WorkerLimit 6 -ThrottleMode full 적용. GPU 행에만 -GpuInference 추가. 새 RunId와 빈 DB로 표 순서대로 한 번씩 낮은 우선순위에서 실행했다. OS 파일 캐시는 비우지 않았다.

| RunId | 첫 idle 초 | FP / 1012 | TP / 23 | GPU 점검 ms | ONNX 합 ms | 추론 장수 | ms/장 | 서버 private 최대 MiB | Job peak MiB | GPU 평균/최대 % (표본 수) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| dev46-cpu-1 | 30.948475 | 0 | 23 | 꺼짐 | 20069.78 | 1840 | 10.907 | 251.7 | 429.5 | 10.3/50 (59) |
| dev46-gpu-1 | 29.883104 | 0 | 23 | 통과 3315 | 8043.54 | 1840 | 4.371 | 690.0 | 1141.5 | 8.6/36 (56) |
| dev46-cpu-2 | 30.970119 | 0 | 23 | 꺼짐 | 20072.00 | 1840 | 10.909 | 252.3 | 425.5 | 8.3/57 (59) |
| dev46-gpu-2 | 28.915738 | 0 | 23 | 통과 1409 | 6643.57 | 1840 | 3.611 | 690.2 | 1136.1 | 12.1/51 (55) |

평균 elapsed_to_idle_seconds 30.959 대 29.399초. 서버 메모리는 관측된 private bytes 최대, Job은 자식 포함 커밋 최대다. nvidia-smi는 extracting 단계에서 약 500ms 간격으로 장치 전체를 관측했다. server.out.log에 gpu_inference_fallback_reason 필드는 네 실행 모두 없었고 daemon_progress의 관측값은 모두 null이었다. GPU inference check passed 전까지 CPU가 처리하므로 GPU 행에는 CPU 추론도 포함된다.

각 실행 dupesift_profile 46줄의 onnx_infer_ms 합을 inferred_frames 합으로 나눴다. 추론 누적 시간은 2.73배 차이가 나지만 병렬 작업 시간이 겹친다. 파일별 wall_ms 합은 표 순서로 87.59, 83.26, 87.38, 80.87초이고 ffmpeg_read_wait_ms 합은 79.80, 76.66, 79.61, 76.14초다. 이 자료에서는 입력 대기가 길어 추론 단축이 전체 검사에 그대로 반영되지 않았다. 대기 시간만으로 디코더 연산 비중을 산출할 수 없다.

### batch_hist 집계 (배치 크기:호출 수)

```text
cpu-1  1:18 2:911
gpu-1  1:5 2:187 4:2 5:1 6:5 7:3 8:1 9:1 10:2 11:6 12:8 15:2 16:73
cpu-2  1:18 2:911
gpu-2  1:5 2:65 4:2 5:1 6:5 7:3 8:2 9:1 10:2 11:6 12:9 15:2 16:87
```

### 디코드 로그

각 실행 4줄의 공통 형식과 순서대로 대입할 N 값이다. 모든 카운터가 0이었다.

```text
decode fallbacks since the last match pass files_decoded=N surface_retry=0 hardware_to_software=0 hardware_to_software_partway=0 timestamp_grid=0 split_to_standard=0 native_to_ffmpeg=0
cpu-1  3 16 16 11
gpu-1  3 16 24 3
cpu-2  3 16 16 11
gpu-2  3 16 23 4
```

## B. FP16 후보 선별

채택 지표는 동일 바이너리·동일 임계값의 제품과 후보가 내는 서버 쌍 집합이다. hard·VCSL 각각 후보에만 있는 실제 FP가 0이고 유형별 recall이 기준선 이상이어야 한다. 잃은 TP와 신규 TP를 각각 ID로 대조하고 영역 재검증을 포함한 최종 판정을 사용한다. 이 PC에서는 두 코퍼스의 서버 게이트를 검증하지 못해 FP16 전체 검사 반복을 보류했다.

dev-20261227-speaker-02의 RGB 256² 2,878장에 ImageNet 정규화를 적용했다. onnxconverter-common 1.16.0 keep_io_types=True로 변환한 FP16 SHA-256은 07991a1375287039f1d8faf904477849e19e4da6e9a8de068bf5027a3bfd8d5c. Python ORT DirectML 1.24.4, 순차 실행, 메모리 패턴 끔, 세션별 30배치 예열 후 FP32 → FP16 → FP16 → FP32 순서로 session.run 시간을 합산했다. 호스트 입출력 포함, 전처리 제외. 마지막 배치는 남은 장수로 실행했다.

| 배치 | FP32 ms 두 번 | FP16 ms 두 번 | 처리량 비 | 코사인 최솟값 / 평균 | 0.99 미만 |
|---|---|---|---:|---|---:|
| 16 | 1129.649 / 1154.042 | 741.401 / 764.146 | 1.517배 | 0.999920 / 0.999986 | 0 |
| 2 | 2844.246 / 2897.225 | 3151.613 / 3094.206 | 0.919배 | 0.999921 / 0.999988 | 0 |

각 정밀도의 마지막 출력으로 계산했다. 코사인 0.70 이상이 양성의 정답 시차 구간에서 3표 이상이면 검출, 고정 배경 음성은 어느 한 시차에 3표 이상이면 오탐으로 집계했다. 두 배치·두 정밀도 모두 partial 60/100, mask 98/100, fixed FP 40/100으로 바뀐 쌍은 0개였다. 프레임 진단에는 서버의 추가 검증이 빠져 있다.

배치 16 추론 시간 절감은 약 34.1%다. 추정 예시로 전체 GPU 검사 시간 중 10%만 이 속도로 단축 가능하다면 전체 처리량은 약 1.035배가 된다. 실제 해당 비중은 미측정이다. 개발 PC CPU의 90%를 GPU에 적용하지 않았다. 다음 검증은 VCSL 실영상이 있는 PC에서 기존 GPU 경로의 전체 처리량 재측정을 우선한다.
