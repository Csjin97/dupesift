# DirectML FP16 및 입력 복사 실험 (2026-12-31)

공개 511ffd77, synth-511ffd77 서버, Windows RTX 5070 Ti 616.56, ORT DirectML 1.24.4. motion5 미적용. 신규 오탐 0, 기존 TP 손실 0, 프레임 코사인 0.99 이상을 먼저 확인하고 전체 검사 시간 개선을 요구했다. 반복 범위가 겹치는 작은 차이는 개선으로 판정하지 않았다. 제품 FP32를 유지한다.

## 서버 결과

| 합성 세트 | FP32 idle 초 | FP16 idle 초 | 평균 시간 증가 | 두 모델 FP | 두 모델 TP |
|---|---|---|---:|---:|---:|
| gpu-synth-01 격자 | 10.723 / 9.544 | 10.570 / 10.645 | 4.7% | 84/420 | 15/15 |
| gpu-synth-02 도형 | 11.730 / 11.654 | 12.720 / 12.735 | 8.9% | 11/420 | 15/15 |

정밀 ON, GPU 추론, 세션 3, 워커 6, full, 매번 새 DB. 실행 순서는 1-32-a, 1-16-a, 2-16-a, 2-32-a, 2-32-b, 2-16-b, 1-16-b, 1-32-b. 각 30파일의 모델 ID, 표본 수, pHash 배열, 정규화한 FP·TP 쌍, GPU 점검 통과를 대조했다. 쌍 차이 0. 실영상 표준 코퍼스 통과 여부는 미측정이다.

[server.csv](server.csv)의 before/overlap/after는 로그 기록 시각과 파일 wall_ms로 추정한 GPU 점검 전 완료·점검과 겹침·점검 후 시작 파일 수다. 실제 장치별 호출 추적은 아니다. GPU 점검 중 CPU의 배치 상한은 제품 SHA에서 2, 후보에서 16이다. 점검 시 CPU도 후보를 사용하므로 FP32 자동 복귀는 검증하지 않았다. 점검 후 시작한 파일만 합산해도 FP32 6854ms/1988장, FP16 10602ms/2042장 수준이다. 실행당 파일 구성이 달라 아래 고정 배치 실험으로 다시 확인했다.

파일별 wall 합 대비 Rust RGB 전처리는 0.71~0.94%, FFmpeg 입력 대기는 64.7~77.7%였다. 여러 파일과 단계가 겹치므로 이 비율은 전체 경과 시간의 절감률이 아니다. 전처리를 전부 제거해도 파일 시간 합 기준 1% 미만이다. 대기는 디코드와 공급 지연을 포함하며 디스크 원인으로 단정할 수 없다.

## DirectML 단독 비교

동일 DEV 256장을 예열 후 순서 교대로 4회 처리한 평균 ms. 호스트 전처리와 세션 생성은 제외했다. 배치별 행을 같은 실험 안에서 비교한다.

| 배치 | FP32 | RGB uint8 입력 + 그래프 전처리 | FP16 내부 연산 |
|---:|---:|---:|---:|
| 2 | 304.2 | 299.5 | 321.1 |
| 16 | 473.4 | 478.3 | 707.3 |

RGB 입력은 장당 786432→196608바이트로 줄였다. 실제 PCIe 전송량과 연산별 실행 장치는 미측정이다. 그래프에서 Transpose, Cast, Mul, Add를 실행했다. DEV 전체 2878장 PCA 전 FP32 출력 대비 최소 코사인은 RGB 0.999999999998, FP16 0.99992045였다. 누락과 0.99 미만은 모두 0장이다. [원시 결과](probe.txt)

| 배치 | 일반 호출 | CPU 입력 바인딩 | GPU 상주 입력 바인딩 |
|---:|---:|---:|---:|
| 2 | 297.3 | 286.8 | 285.6 |
| 4 | 1574.2 | 1580.2 | 1561.5 |
| 8 | 821.0 | 848.0 | 833.6 |
| 16 | 465.4 | 448.0 | 448.0 |

두 바인딩 모두 CPU 출력 버퍼를 재사용했다. GPU 상주 방식은 입력 업로드를 측정 전에 완료한 낙관적 조건이다. 모든 배치 출력은 FP32 일반 호출과 rtol=atol=1e-5 안에서 일치했다. GPU 상주와 CPU 바인딩의 차이는 배치 2에서 1.2ms, 16에서 0.1ms 이내였다. 일반 호출 대비 최대 이득도 4% 미만이라 제품 경로 변경은 보류했다. Rust 입력은 이미 TensorRef로 빌린다. Python 호출 비용과 Rust 호출 비용은 다르다. [원시 결과](binding.txt)

배치 2가 두 실험에서 가장 빨랐다. 장치별 차이와 공급 대기 때문에 서버 가속률은 추정하지 않았다. 다음 실험은 동일 FP32 서버에서 GPU 배치만 분리해 비교할 가치가 있다. 이 결과로 CPU 배치나 GPU 기본값을 바꾸지 않는다.

## 재현

- 서버는 기존 experiments/gpu-followup-785eaf50의 model-fp16.json과 동일한 manifest를 사용했다. DUPESIFT_MODEL_DIR에 manifest를 model.json으로 두고 대응 ONNX와 동일 PCA를 제공한다. 정밀도별로 별도 폴더를 사용한다.
- 로컬 real 코퍼스 syn1, syn2를 각 videos 폴더와 ground_truth.json에 연결한다. scripts/dev-env.ps1 eval -ArtifactId synth-511ffd77 -Corpus syn1 -RunId dml2-1-32-a -Precise -PreciseSessions 3 -WorkerLimit 6 -ThrottleMode full -GpuInference 를 위 순서대로 바꿔 실행한다. 저장소 루트에서 python results.py 대신 아래 상대 경로를 사용한다.
- python docs/research/dml-511ffd77/results.py
- python docs/research/dml-511ffd77/probe.py DEV.npy FP16.onnx
- python docs/research/dml-511ffd77/binding.py DEV.npy
- Python 3.11, ONNX 1.19.1, onnxruntime-directml 1.24.4, NumPy. 단일 세션 순차 실행. DEV RGB 배열은 uint8 NHWC 2878×256×256×3이며 원소 바이트 해시는 probe.txt 첫 줄에 있다.
- SHA-256 FP32 ba2f4cc45d90d4dbbb12a8f0bb164899c76413f15b1214123fdaa899ec4bf4a5, FP16 07991a1375287039f1d8faf904477849e19e4da6e9a8de068bf5027a3bfd8d5c. PCA sscd_pca128_v2와 판정 임계값 고정.
- 영상 60개를 inventory.json의 SHA-256과 대조했다. 목록 SHA-256은 격자 5f9019b47d601f7c1e9704d80141ec74c99f2b7bc0893dec4f43095cb2bca92e, 도형 f88a4c56f63d2c3afb5a3eba80d860d618eb17e754fb9a24a2564835af8a1148. 공통 정답 목록 SHA-256은 78d96bda591f06611faceb583d5a278deb17e7cdc976ec53c37d2028c01b8a84.
