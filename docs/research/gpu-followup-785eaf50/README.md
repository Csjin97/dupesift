# GPU 후속 실험 1–5

공개 785eaf50 서버 hdd-785eaf50, Windows 7800X3D, RTX 5070 Ti 616.56. 제품 코드·임계값·HDD 설정 변경 없음. 로컬 진단 자료다.

## 1. 합성 오탐의 실제 경로

기존 gpu-synth-01을 같은 입력으로 다시 실행했다. score.json 쌍을 DB의 similarity_edges, duplicate_groups.origin, learned_relations와 대조했다. grid-precise.csv에서 음성 420쌍 모두 learned 정렬에 성공했다. 169쌍은 veto_hit=1, 나머지 251쌍은 phash_found=0, veto_hit=0으로 모두 learned-POSSIBLE 직접 연결이었다. 251쌍 모두 score_x1000=1000이고 210쌍은 12/12, 38쌍은 20/20, 3쌍은 90/90 장면이 맞았다. 단순 경계값이나 그룹 전파로 설명되지 않는다. 전체 화면과 영역 재검증 중 내부 분기는 이 DB만으로 특정하지 못했다.

grid-basic.csv의 정밀 OFF 대조는 FP 0, TP 13이다. 정밀 ON에서만 찾은 edit08–orig08과 edit11–orig11도 learned-POSSIBLE이므로 일괄 차단 시 손실이 있다. 다양한 도형의 gpu-synth-02에서 발생한 FP 11개도 모두 learned-POSSIBLE이었다. 합성 결과로 실제 영상 오탐률을 추정하지 않는다.

## 2. TensorRT 캐시

TensorRT 10.16.1.11, FP16 ONNX, 고정 배치 16. 모델 SHA-256, 장치, 드라이버, CUDA·TensorRT 버전과 빌드 설정으로 키를 만든다. 같은 PC에서 직접 생성한 엔진만 사용한다. digest는 손상 확인용이며 외부 파일을 인증하지 않는다. 엔진 18,000,940바이트. 런타임과 GPU 버퍼 준비 뒤 빌드·직렬화·재로딩·첫 추론 20.757초, 별도 프로세스 2회 캐시 읽기·해시 확인·첫 추론 0.085/0.071초. 모듈 로드 등을 포함한 스크립트 경과는 39.47초 대비 2.08/1.99초. 고정 난수 한 배치의 출력 최대 차이 0. 제품 배포용 캐시나 동적 배치 검증은 아니다.

## 재현 자료

GPU가 없는 PC에서는 [서버 실행표](server.csv), [격자 정밀 ON](grid-precise.csv), [격자 정밀 OFF](grid-basic.csv), [도형 정밀 ON](varied-precise.csv)을 바로 대조할 수 있다. 각 쌍별 CSV에는 검출된 쌍만 있다. 접미사 `-b`는 두 번째 실행이다. `precise`는 제품 FP32, `fp16`은 후보 모델이다.

아래 스크립트는 학습 PC 실험용이다. 모델·영상·엔진은 포함하지 않았다.

- 저장소 루트에서 빈 출력 폴더를 사용해 `generate.py`와 `varied.py`를 실행하면 각각 gpu-synth-01과 gpu-synth-02를 만든다. NumPy, Pillow, FFmpeg, ffprobe 및 NVENC가 필요하다. 기존 파일을 재사용하고 목록을 다시 쓰므로 이미 평가한 자료와 분리한다.
- 캐시 실험은 Windows, Python 3.11, PyTorch CUDA 13.4, TensorRT 10.16.1.11, NumPy 환경에서 수행했다. 이 폴더의 `cache.py`, `transfer.py`만 비어 있는 `test-results/gpu-followup-785eaf50/`로 복사한다. `test-results/gpu-lab-b94f6c62/`에 [실험용 설정](model-fp16.json)의 파일명과 SHA-256이 일치하는 FP16 ONNX를 준비한다. 변환에는 onnxconverter-common 1.16.0의 keep_io_types=True를 사용했다.
- 저장소 루트에서 `python -B test-results/gpu-followup-785eaf50/cache.py build` 실행 후 별도 프로세스로 마지막 인자를 `reuse`, `copy` 순으로 바꿔 실행한다. Python 최적화 옵션은 사용하지 않는다. copy는 로컬 DEV RGB 배열 `stage3-pilot/dev-v2.npy`(uint8, 2878×256×256×3)가 필요하다. [캐시 측정값](cache.jsonl)과 [복사 측정값](copy.jsonl)을 첨부했다.

## 3. FP16 제품 서버 실험

DirectML, 정밀 ON, 3세션 설정, WorkerLimit 6, full, 새 DB. DUPESIFT_MODEL_DIR로 검사 전용 model.json과 FP16 모델을 제공했다. PCA와 임계값 동일. DB에서 모든 파일의 모델 ID와 GPU 점검 통과 및 배치 16 호출을 확인했다. FP16 실행에는 사전 점검 시 CPU도 FP16 변환 모델을 쓰므로 FP32 CPU 폴백 정책은 미검증이다. 이 단계의 서버는 TensorRT를 사용하지 않는다.

| 세트 | FP32 첫 idle 초 | FP16 첫 idle 초 | FP32 FP | FP16 FP | 각 TP |
|---|---|---|---|---|---|
| 격자 | 9.323 / 11.364 | 11.395 / 12.421 | 251 / 251 | 251 / 251 | 15/15 |
| 도형 | 11.369 / 13.540 | 12.384 / 17.023 | 11 / 11 | 11 / 10 | 15/15 |

FP16 신규 FP 및 잃은 TP 0. 도형 edit09–orig04는 FP32 두 번 모두 3/12, FP16 첫 회 4/12, 두 번째 정렬 실패다. 안정적인 개선으로 채택하지 않는다. FP16 경과 시간이 두 세트 모두 평균적으로 길어 FP32 유지. server.csv 및 실행별 CSV 참조.

## 4. 전처리와 복사

TensorRT 단독 프로토타입에서 RGB uint8 그대로 전송 후 GPU에서 레이아웃 변환·정규화했다. FP32 전처리 결과를 전송할 때보다 입력 전송 바이트가 75% 줄었다. DEV 2,878장, 배치 16, 2라운드 각 방식 4회 평균 시간 기준 PyTorch CPU 전처리 784장/초, GPU 전처리 9,580장/초, 고정 호스트 메모리 경유 GPU 전처리 9,600장/초. 모든 출력 최대 절대 차이 0. 고정 메모리 추가 이득은 1% 미만. 이 비교의 CPU 구현은 PyTorch다. 실제 Rust 서버는 조회표 기반이며 8회 rgb_preprocess_ms 합 / wall_ms 합 비율이 실행별 1% 미만이다. 서버 전체 가속 근거가 부족해 제품 반영 보류.

## 5. 최종 검증

접근 가능한 로컬 VCSL은 1편뿐이다. 이전 HTTP 403 차단을 유지했다. 개발 PC의 기존 허가된 46편과 ground_truth.json, download_results.json이 있는 폴더를 연결해 성공 UUID 해시 1deff185781bdc7f를 확인한 뒤 같은 빌드에서 FP32/FP16을 대조해야 한다. VCSL 채택 판정은 미실시.
