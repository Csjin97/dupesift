# 학생 모델 QAT INT8과 hard-negative 학습 계획 (2026-12-15)

`docs/plan.md` 4번 "정밀 검사 후속"의 남은 두 학습 작업이다. 둘 다 학습 장비(GPU)가 있어야 돌릴 수 있다. 코드 준비와 CPU smoke 테스트는 지금 개발 PC에서 할 수 있다. 완료·기각 시 이 파일을 지우고 결과는 커밋 메시지와 [rejected-attempts](../../rejected-attempts.md)에 남긴다.

## 0. 공통 전제

### 현재 근거

- 제품 모델은 `student_medium256_ep30_v1`이다(MobileNetV4-Conv-Medium, 256 px, 512-d, `sscd_pca128_v2` 재사용, `theta=0.70`·`audio_boost=0.63`·`diff_theta=0.40`). 학습 ON 시간의 약 80%가 이 모델 추론이다([student-swap 평가](../../research/student-swap-eval-2026-11-28.md)).
- PTQ INT8은 2026-12-06에 기각됐다.
  - 속도: Ryzen 5 5600G(VNNI 없음)에서 19.5 → 11.3 ms/프레임, 추론 시간 -41%였다.
  - 정확도: FP32 대비 코사인은 평균 0.971, 최저 0.92였다. VCSL은 144 → 143/151로 줄었다.
  - `theta`를 다시 잡아도 오탐과 재현율을 함께 지키는 값이 없었다.
  - 재시도 조건: QAT로 코사인 ≥ 0.99를 만든 뒤 VCDB를 포함해 다시 잰다([rejected-attempts](../../rejected-attempts.md) "학생 모델 INT8 정적 양자화").
- 같은 배경 오탐(`plan.md` 2번)은 시각 지문만으로는 갈리지 않았다. 합성 오탐 27건 중 23건이 같은 배경이었고, 정밀 검사도 이를 줄이지 못했다(23 그대로). 교사(SSCD)부터 두 장면을 비슷하게 보므로, 학생이 교사를 따라 하기만 해서는 나아질 수 없다.

### 장비·데이터

| 항목 | 용도 | 비고 |
| --- | --- | --- |
| 학습 GPU(CUDA 권장, DirectML 가능) | A·B 학습 | `scripts/distill/README.md` 환경 그대로 |
| `student_medium256_ep30` PyTorch 체크포인트 | A·B 미세조정 시작점 | 학습 PC의 `D:\dupesift-distill\runs\...`에 있다(이 PC에는 없음). 잃었다면 A0-3 참조 |
| 기존 학습 데이터(125k, Open Images + Commons CC0/PDM)와 교사 캐시 | A·B | 교사 캐시를 그대로 재사용한다 |
| VNNI CPU(Intel Ice Lake+ 또는 Zen 4+) | A 속도 | 개발 PC(Zen 3)는 비-VNNI 기준 |
| VCDB(528편) | A·B 정확도 게이트 | 평가 전용 |
| 상업 사용 가능한 대담·강의 영상 | B 학습 데이터 | 새로 내려받으므로 저장·전송 승인 필요 |

### 지켜야 할 경계

- **데이터 누출 금지**: VCSL·FIVR·VCDB·synthetic v2·hard-neg 평가 코퍼스의 원본·사본·근접 프레임은 학습에 넣지 않는다. 기존 2단계 누출 필터를 쓴다(메타데이터 거부 목록 + 교사 서술자 정확 중복 검사). hard-neg 평가 코퍼스의 원본 대담 영상도 거부 목록에 더한다.
- **라이선스**: 출시 모델은 CC0·PDM·CC BY 프레임만 쓴다. DISC21은 검증용으로만 쓴다. Apache·MIT 고지는 기존 `vendor/models/THIRD-PARTY-PRECISE-SCAN.txt` 형식을 따른다.
- **승인 지점**: 아래 셋은 각각 그 단계를 시작하기 전에 승인받는다.
  - 제품 모델 교체: `model_id` 변경 → 임베딩 재구축, `vendor/models`, 고지문.
  - CPU 기능별 모델 선택 코드.
  - 새 영상 다운로드.
- **측정 규칙**: 오탐 → 재현율 → 속도 → 자원 순으로 판정한다. 같은 빌드·같은 코퍼스에서 학습 ON(`-Precise`)으로 비교한다. 재지 않은 값은 "추정"으로 적는다.
- **무거운 작업**: 학습·평가는 PC 전체에서 한 번에 하나씩, 낮은 우선순위로 돌린다. 경로는 모두 `D:` 아래에 둔다. 긴 작업은 `scripts/run-notify.ps1`로 돌린다.

## A. QAT INT8 (먼저 진행)

목표: 정확도는 FP32와 같게 유지하면서 추론을 INT8로 바꿔 학습 ON 처음 검사 시간을 줄인다. PTQ가 비-VNNI에서도 -41%였으므로 VNNI 장비만이 아니라 전 CPU가 대상이다.

### A0. 코드 준비 (장비 불필요, 개발 PC) — 2026-12-15 구현, 사용법은 `scripts/distill/README.md` 5절

1. `train.py --init-checkpoint`: 가중치만 불러와 새 optimizer·epoch 0으로 미세조정한다. FP32 미세조정도 QAT처럼 시작 때 BN을 접는다(학습 모드 BN이 수렴한·이미 접힌 가중치를 다시 정규화하지 않게, FP32 대조군과 QAT가 같은 구조). `--resume`은 같은 실행 이어 받기이며 데이터·손실·QAT·hard-negative 설정이 다르면 거부한다.
2. `train.py --qat`(`qat.py`): ORT `quantize_static` QDQ가 만드는 격자를 그대로 흉내 낸다.
   - BN은 시작 가중치의 통계로 처음에 conv에 접는다(원래 안의 "1 epoch 뒤 고정" 대신, 수렴한 모델의 미세조정이라 접은 뒤 학습하면 학습·배포 가중치가 같다).
   - 가중치: per-channel 대칭, 매 step max-abs 간격(ORT per-channel MinMax와 같은 규칙). `reduce`(7비트, AVX2 비-VNNI 포화 회피, PTQ 최선 형식)와 `full`(±127)을 고른다.
   - 활성값: uint8 비대칭, EMA min/max 관측기를 `--qat-observer-freeze-step` 뒤 고정한다. 학습 가능한 간격(LSQ)은 쓰지 않았다(내보낼 때 ORT에 같은 범위를 고정하기 위해 관측 범위를 쓴다).
   - ORT가 양자화하는 텐서와 같은 곳만 흉내 낸다: conv 입력은 생산자 쪽(잔차 경로도 양자화 값을 보게), 활성화가 붙은 conv 출력은 제외(ORT가 활성화를 합침), GeM 입력, 투영 출력, int32 bias.
   - 손실은 기존 증류 손실 그대로다(QKD 방식). 의존성 추가 없음(PyTorch `fake_quantize_*` + ORT quantization).
3. `import_onnx.py`: 제품 ONNX에서 학습용 FP32 체크포인트를 되살린다. 제품 모델로 확인했다(코사인 1.0, 최대 오차 1.9e-7). 학습 PC 체크포인트가 없어도 A1을 시작할 수 있다.
4. `export.py --qdq-output`: 접힌 float 그래프 → ORT QDQ. 모든 양자화 텐서를 학습한 범위로 고정한다(`--range-source observers`; `calibration`은 같은 가중치의 PTQ 기준). 관측기 미고정, float로 남은 층, 적용 안 된 범위, `QLinearConv`가 아닌 conv가 있으면 실패한다(제품 medium: 77층 INT8, 97 텐서 고정, QLinearConv 76).
5. `compare_models.py`: A2 게이트(제품 FP32 대비 프레임별 코사인, 최악 프레임은 파일 이름만).
6. 테스트 `scripts/distill/tests`(53개 통과, Antigravity·Copilot 교차 리뷰 15건 반영): BN 접기 동치, 가중치·bias·활성값 격자와 ORT 규칙 일치, Q 노드 수 = 흉내 수(전부 고정), `QLinearConv` 생성, 체크포인트 왕복, ONNX 가져오기, 학습 smoke(QAT + hard negative + resume 거부).
7. 파이프라인 확인(학습 없음, 제품 가중치, FIVR 357 보정·VCSL 320 비교): QDQ 대 제품 코사인 평균 0.966(같은 가중치 ORT 보정 PTQ 0.968, 기각된 PTQ 0.971과 같은 수준). QDQ 대 PyTorch 흉내 일치 평균 0.992로, ORT int8 커널 대 ORT QDQ 그래프 자체 차이(0.992)와 같다. 학습 전 양자화 망이 작은 반올림 차이를 키우는 것이 남은 차이다(PyTorch만으로 입력 잡음 1e-6에 0.9986). QAT 뒤 이 일치도도 A2와 함께 다시 본다.

### A1. 학습 (학습 장비)

- 시작점: ep30 체크포인트(없으면 `import_onnx.py` 결과). 같은 125k 데이터와 교사 캐시를 쓴다.
- 대조군: 같은 데이터·같은 step 수로 FP32 미세조정만 한 모델을 함께 만든다. 개선이 QAT 덕분인지, 추가 학습 덕분인지 가르기 위해서다.
- 설정 시작값(추정, 조정 대상): 낮은 학습률(ep30 마지막 학습률 이하), 3~5 epoch, 활성값 관측기 고정 2,000 step(`--qat-observer-freeze-step`). BN은 A0대로 시작 때 접는다.

### A2. 오프라인 게이트 (장비 불필요, 개발 PC 가능)

입력은 VCSL·FIVR·synthetic v2의 실제 1 fps 프레임이다(PTQ 측정과 같은 357·320 프레임 + VCDB 표본). 학습 데이터와 겹치지 않는다.

| 지표 | 통과 기준 |
| --- | --- |
| QAT INT8 vs 교사(SSCD) 코사인(`evaluate.py`) | 평균·P5가 제품 FP32 이상 |
| QAT INT8 vs 자기 float 그래프 코사인 | 기록(양자화 손실, 참고용) |
| QAT INT8 vs 제품 FP32 코사인 | 기록(표현 이동, 참고용) |
| `qdq_loss_debug` 층별 SQNR | 특정 층 집중 여부 기록(참고용) |

2026-12-18 기준 변경(사용자 승인): 원래 기준(제품 FP32 대비 평균 ≥ 0.99, 하위 1% ≥ 0.97)은 미세조정이 임베딩을 옮기는 것을 품질 저하로 셌다. A1의 FP32 대조군도 제품 대비 0.94였고, 교사 대비로는 제품보다 가까웠다. A1 결과(교사 대비 평균, 5,000장, CPU): 제품 0.6127, FP32 대조군 0.6493, QAT float 0.6326, QAT INT8 0.6301. 제품 대비(VCSL 320): QAT INT8 0.919, FP32 대조군 0.942. 표현이 옮겨 갔으므로 A3에서 `theta` 재보정 여부를 함께 본다.

- 실패하면 활성값 per-channel이나 일부 층 FP16·FP32 유지를 한 번 시도한다. PTQ에서는 층 제외가 효과 없었다.
- 그래도 실패하면 A를 기각하고 rejected-attempts에 기록한다.

### A3. 제품 경로 정확도 게이트

1. `stage_for_precise_eval.py`로 후보를 `D:\dupesift-eval-models\<id>`에 둔다(`model_id` 예: `student_medium256_ep30_qat_v1`). `DUPESIFT_MODEL_DIR`로 지정한다.
2. 같은 artifact로 `normal`·`hard_neg_p3_2`·`vcsl`·`fivr`·`vcdb`를 학습 ON(`-Precise`)으로 평가한다.
3. 기준선은 같은 artifact의 FP32 실행이다(normal 오탐 12, VCSL 144/151, FIVR DS 7/34, VCDB 3,034/5,612 근처. 같은 빌드로 다시 잰다).
4. 통과 조건:
   - 새 오탐 0(추가·제거된 쌍 목록 대조).
   - 재현율 손실 없음(VCSL·FIVR 쌍 단위, VCDB는 반복 편차 안).
5. `theta`를 다시 잡아야 하면 `precise_regrade` sweep을 한다(0.60~0.76). 이때 합성 regrade 오탐과 VCSL을 함께 본다(PTQ 기각과 같은 기준).

### A4. 속도·자원

| # | 장비 | 측정 | 기준 |
| --- | --- | --- | --- |
| A4-1 | 개발 PC(Zen 3, 비-VNNI) | FP32 vs QAT INT8, 배치 1·8·16, 학습 ON 처음 검사 벽시각 | 처음 검사 벽시각 -5% 이상(Amdahl 기준) |
| A4-2 | VNNI CPU | 같은 측정 | 같은 기준 |
| A4-3 | GPU 경로(DirectML·OpenVINO·CUDA EP) | QDQ 모델의 GPU EP 지원 여부·속도 | 느리거나 미지원이면 GPU는 FP32 모델 유지 |

Windows CPU 계측은 `docs/performance-maintenance.md`를 따른다(QueryProcessCycleTime). 최대 메모리와 모델 크기도 기록한다.

### A5. 채택 형태 (승인 필요)

- A4-1과 A4-2가 모두 통과하면 INT8 모델 하나로 CPU 경로를 교체한다. GPU 경로는 A4-3 결과에 따른다.
- 비-VNNI에서만 미달하면 CPU 기능 감지로 VNNI 장비만 INT8을 쓰고, 번들에 두 모델을 둔다(+약 8 MB, 추정).
- 교체 시 `model_id`가 바뀌어 임베딩을 재구축한다. `vendor/models/MANIFEST.toml`·`model.json`·고지문을 함께 바꾼다. 실패·취소·복구 테스트도 확인한다.

## B. Hard-negative 학습 (A와 독립, FP32로 진행)

목표: 같은 스튜디오·같은 인물의 서로 다른 구간(같은 배경 오탐)을 학습 서술자가 떼어 놓게 한다. 이때 실제 복사본(재인코딩·잘림·자막·반전)의 유사도는 유지해야 한다.

### B0. 상한부터 확인 (장비 불필요)

1. hard-neg 기준선을 다시 잰다(`tech-debt.md` "hard-neg 평가 기준선 재측정"). 이 결과가 B의 비교 기준이다.
2. 현재 오탐을 쌍별로 분류한다.
   - 학습 판정(`learned_verify`)이 만든 쌍인지, pHash 경로가 만든 쌍인지 가른다. 학습 서술자를 바꿔도 pHash 쌍은 그대로다.
   - 직접 일치 쌍인지, 그룹 전이로만 이어진 쌍인지 가른다.
3. 저장된 임베딩으로 같은 배경 오탐 쌍과 정탐 쌍의 코사인 분포를 그린다. 학습 판정 쌍이 오탐의 일부뿐이라 고쳐도 줄일 수 있는 수가 작으면, B를 시작하지 않고 기록만 남긴다.

#### B0 결과 (2026-12-15, 학습 ON, 매칭 코드 `25ad9dab`와 같음)

오프라인 분석이다(평가 DB 사본, 제품 코드 수정 없음). 판정 단계별로 이렇게 셌다.
- 쌍이 속한 그룹의 `origin`.
- `similarity_edges`로 직접 연결됐는지.
- `learned_relations`.
- 짧은 파일의 1 fps 샘플마다 상대 파일과의 최고 코사인(중앙값 `best_median`).

| 코퍼스 | 오탐 쌍 | pHash 경로 | 학습 경로만 | 학습 경로가 함께 일치 |
| --- | --- | --- | --- | --- |
| hard-neg 대체(`corpus_p3_2_hard_neg`, run `b0-hardneg-on`) | 36(보고 40행) | 35 | 1 | 36/36 |
| normal(`intro3-normal-on-cand`) | 12 | 0 | 12 | 12/12 |
| VCSL(`b0-vcsl-on`, recall 144/151) | 0 | – | – | – |
| FIVR(`intro3-fivr-on-cand`, DS 10/34) | 0 | – | – | – |

- **오탐은 모두 직접 일치다.** 그룹 전이로만 이어진 오탐은 없다.
- **기준선:** 대체 hard-neg 코퍼스 `same_background_neg` 15/33(45.5%), 전체 오탐 40행.
  - 이 코퍼스는 Blender 4편으로 합성했다. 실제 대담 영상 기준선은 원본이 없어 재지 못했다(B1 다운로드 승인 필요).
- **같은 배경 오탐(B의 목표)은 35/36이 pHash 경로다.**
  - 학습 서술자를 바꿔도 pHash 그룹은 그대로이므로, B 학습만으로 직접 줄일 수 있는 것은 1/36이다.
- **학습 판정을 pHash 쌍 거부에 쓰는 안(가정)은 지금 서술자로 불가하다.**
  - hard-neg에서는 `best_median` 0.85 미만 거부로 오탐 32/36이 빠지고 정탐 손실은 0/32다.
  - 그러나 같은 기준에서 pHash 정탐이 normal 321/1557, VCSL 58/131, FIVR 8/30(라벨 없는 쌍 포함) 빠진다(자르기·레터박스·부분 클립).
- **normal의 오탐 12쌍은 학습 경로만의 오탐이다.**
  - 레터박스·밝기 변형된 서로 다른 Blender 영화 5쌍, 같은 원본의 인접 구간 클립 7쌍이다.
  - 같은 배경 유형이 아니고, 학습 경로만으로 찾은 정탐 192쌍과 맞바꾼 결과다.
- **실제 대담 코퍼스 재측정**:
  - 코퍼스는 `scripts/fetch-eval-sources.ps1`의 Wikimedia CC-BY 대담 10편과 Blender 4편으로 `eval_corpus --hard-neg`가 만든 88편(`data/eval/corpus_hard_neg_talk`, 오디오 유지)이다.
  - 학습 OFF(`b0-talk-off`): 오탐 75행(48쌍, 전부 pHash 직접 일치), Dup 14/15, Clip 79/82.
  - 학습 ON(`b0-talk-on`): 오탐 96행(69쌍 = pHash 48 + 학습 경로만 21, 전부 직접 일치), Dup 15/15, Clip 82/82.
  - 오탐은 모두 같은 인터뷰의 서로 겹치지 않는 구간 쌍(`clip30_neg*`↔`partB*`)이다.
  - 학습 서술자도 이 오탐을 가르지 못한다.
    - `best_median`은 오탐 중앙값 0.973, 비오탐 0.996(최저 0.869)이다.
    - 0.85 미만 거부는 오탐 15/69, 정탐 손실 0/105다. 0.90 미만은 오탐 20/69를 지우지만 정탐도 20/105 잃는다.
  - 따라서 실제 대담에서는 학습 경로가 오탐의 30%(21/69)를 직접 만들고 서술자 분리도 약하다. B(hard-negative 학습)는 다시 유효한 후보이고, pHash 경로(48/69) 개선도 함께 필요하다.
  - 남은 약점(Antigravity 조사 4절): 원본 10편이 서로 상관돼 있다(같은 시리즈 다수). 원본 단위 Dev/Holdout 분리, 정지 슬라이드 양성, 0.5초 위상 이동 대조군이 없다.
- **2026-12-15 결정**: 화면 기반 pHash 변형(쌍 내부 배경 대조, 배경 제거 잔차, 전경 영역 해시)은 실영상 정탐 손실이나 근거 부족으로 모두 기각·보류했다(`docs/rejected-attempts.md`). 학습 경로는 B(hard-negative 학습)로 진행하고, 오디오 조건부 확인은 Antigravity가 별도 트랙(`agy/audio-gate`)으로 측정한다.
  - 대체 코퍼스의 `same_background_neg`는 정지 사진 한 장(화면 88%) 위에 220×124 PiP(12%)만 다른 합성물이다(`scripts/eval/build-hard-neg-corpus.ps1`). 어떤 전역 서술자도 구분하기 어렵게 만든 구조라, "pHash 경로 35/36"은 실제 대담 영상의 성질이 아니라 이 코퍼스 구성의 결과일 수 있다(학습 서술자도 같은 쌍을 중앙값 0.79로 맞춤).
  - 실제 대담 원본(`scripts/fetch-eval-sources.ps1`의 Wikimedia CC-BY 대담, SHA-256 고정)으로 `eval_corpus --hard-neg` 코퍼스를 다시 만들어 같은 분석을 돌린 뒤 판단한다(분석 스크립트는 저장소 밖 `D:\dupesift-distill\b0\b0_fp_origin.py`, 필요하면 `scripts/distill`로 옮긴다).
  - 2026-11-17 "시각 지문으로는 가를 수 없다" 결론도 당시 코퍼스 하나(대담 10편의 partA↔partB)와 임시 보호 조건(예: 동적 일치 3개 또는 20%)에서 나온 것이라 같은 코퍼스로 다시 확인한다.
- **2026-12-15 오디오 조건부 확인 결과·결정** (`agy/audio-gate` `b7784413`, 아티팩트 `agy-audio-gate-2`, `-Precise`, 보고서 `test-results/_tmp/orca/audio-gate-agy-report.md` 7절):
  - hard_neg_talk 오탐 96 → 21(같은 빌드 OFF 대조, Dup 15/15·Clip 82/82 유지), VCSL 144/151·FIVR ND 7/7·DS 10/34·오탐 0으로 쌍 단위 차이 0, 매칭+학습 +142 ms.
  - 위험: 고정 카메라 영상의 오디오만 통째로 바꾼 사본(타 화자 더빙·음악 교체)은 24쌍 중 14쌍 오거부(무음·무오디오 12/12 보존). 게이트가 near·whole·partial·learned 모두에 걸려 다른 경로가 보충하지 않는다.
  - 결정(사용자): 오디오를 통째로 바꾼 사본은 드물어 이 손실을 받아들이고 게이트를 채택 방향으로 진행한다. 남은 일: 교차 리뷰, 환경 변수 실험 게이트를 제품 기본값으로 전환, normal·hard 포함 전후 평가 뒤 병합.
- **2026-12-16 병합** (기본값 전환 `962aeb70`을 현재 main 위로 옮긴 `exp/audio-gate-main`, 리뷰 MED 수정 `2981b45f`: 재시작 뒤 복원한 부분 일치의 `source_offset`이 0이라 게이트가 다른 대각선을 보던 문제, 아티팩트 `audio-gate-m1`, 기준 `intro-mask4`):
  - 학습 OFF: series2·talk·p3_2·VCSL·FIVR·normal·audio_dub 모두 기준과 같다.
  - 학습 ON: talk 오탐 96 → 21(75쌍 제거, 새 오탐 0, Dup 15/15·Clip 82/82 유지). normal·p3_2·series2 오탐 쌍 목록 차이 0, 재현율 같음. VCSL 144/151·FIVR ND 7/7·DS 10/34·오탐 0 같음.
  - 오디오 교체 위험 코퍼스 `audio_dub`(대담 6편 × 화자 더빙·음악 교체·무음·무오디오, 저장소 밖 `D:\dupesift-distill\b0\dub\make_dub_corpus.py`): Dup 66 → 54, Clip 60 → 44. 놓친 쌍은 화자·음악 교체 사본이고 무음·무오디오는 모두 남는다. 움직이는 화면 대담에서도 1쌍(음악 클립 ↔ 화자 클립)을 놓쳤다.
  - 시간: talk partial 51 → 127 ms, normal 2863 → 2802 ms(오차 안). 비용은 DB 읽기(호출당 1 ms 미만)가 아니라 판정 계산이었다. partial 쌍별 판정 캐시(`4a31c718`, 파일 변경·오디오 지문 해시 변경 시 무효화 `a4201a9d`)로 talk partial 중앙값 135 → 82 ms(3회씩), 오탐 쌍 목록·재현율 같음. near 판정(약 27 ms)은 캐시하지 않았다.
  - `hard` 코퍼스는 지워져 있어 재지 못했다.

### B1. 데이터 (다운로드 승인 필요)

- 원본: 상업 사용 가능한(CC0·PDM·CC BY) 대담·강의·뉴스 데스크 영상을 쓴다. 고정 카메라와 같은 화자가 긴 시간 나오는 것이 좋다. 기존 `prepare_video_data.py`의 출처 검증·누출 필터를 그대로 쓴다.
- 음성 쌍(hard negative): 같은 영상에서 60초 이상 떨어지고 장면 경계가 다른 프레임, 같은 채널의 다른 회차를 쓴다. 기존 temporal 양성(같은 샷 1~5초)과 겹치지 않게 간격을 둔다.
- 마이닝: 교사 캐시에서 교사 코사인이 높은(현재 오탐을 만드는 구간) 음성 쌍을 상위 k개 골라 쓴다. 쉬운 음성은 이미 떨어져 있어 학습 신호가 없다.
- 양성: 기존 증강(재인코딩 프록시·잘림·자막·PiP·반전)을 그대로 둔다. 실제 사본이 멀어지면 바로 실패로 본다.

### B2. 손실 — 2026-12-15 구현(`hard_negatives.py` 마이닝, `train.py --hard-negatives`)

- 기존 증류 손실은 그대로 두고, 음성 쌍에만 hinge 항을 더한다: `max(0, cos_s(a, n) - m)`. 음성 프레임 자체의 교사 point 항(`--hard-negative-point-weight`)을 함께 둬 교사 공간에서 떠나지 않게 한다. 음성 쌍은 relational·memory bank 항에 넣지 않는다(교사 유사도를 따라가라는 항과 정면 충돌).
- 마이닝은 같은 영상(간격 ≥ `--min-gap-sec`)·같은 `series` 행 중 교사 코사인이 띠(기본 0.55~0.92) 안인 것만 고른다. 띠 위는 실제 반복(인트로·자막 화면)으로 보고 건너뛴다.
- 여백 `m`은 제품 판정 공간을 기준으로 정한다(PCA-128 투영 뒤 `theta=0.70`보다 충분히 낮게, 시작값은 추정으로 정해 sweep).
- 가중치를 키울수록 교사 공간에서 멀어진다. 그래서 `sscd_pca128_v2` 재사용 가능 여부를 매 후보마다 확인한다(교사 대비 코사인 분포, Level-1 창 후보 누락).
  - PCA를 다시 맞춰야 하면 `theta`·Level-1 임계값 재보정까지 포함한 별도 단계로 승인받는다.
- 가중치 sweep은 3단계 이하로 한다(예: 0.1·0.25·0.5). 같은 데이터로 FP32 대조군(음성 항 0)을 함께 만든다.

### B3. 게이트

A3와 같은 5개 코퍼스를 학습 ON으로 평가한다. 판정 순서:

1. **오탐**: `hard_neg_p3_2`와 normal 오탐의 같은 배경 유형이 줄어야 한다. 다른 유형의 새 오탐은 0이어야 한다.
2. **재현율**: VCSL·FIVR·VCDB와 normal Dup·Clip 손실이 없어야 한다. 대담류 실제 사본(같은 회차 재업로드·잘라낸 클립)도 따로 센다.
3. 출처를 나눈 홀드아웃(학습에 쓴 채널과 다른 채널)에서도 같은 방향이어야 한다. 학습 채널에만 맞춘 결과는 채택하지 않는다.

- **2026-12-18 결과: 기각.** 네 후보(대조군, 0.1·0.25·0.5) 모두 새 오탐이 있고(최소 0.25의 6건, 0.5의 6건), talk·p3_2 같은 배경 오탐이 줄지 않았다. 평가 채널은 학습에서 이름으로 뺐으므로 평가 전체가 홀드아웃이다. 수치는 `docs/rejected-attempts.md`.

### B4. A와의 결합

- B가 채택되면 그 FP32 모델에 A의 QAT 절차를 다시 적용한다(A0 코드 재사용). 그 뒤 A2~A4 게이트를 다시 통과해야 한다.
- B가 기각되면 A의 결과(ep30 기반 QAT)만 남는다.
- 2026-12-18: A(A3)와 B(B3) 모두 기각되어 B4는 하지 않는다.

## 순서와 담당

| 순서 | 단계 | 장비 | 담당(제안) |
| --- | --- | --- | --- |
| 1 | A0 코드 준비·smoke(완료), B2 학습 코드(완료), B0 상한 분석(대체·실제 대담 코퍼스 완료) | 개발 PC | 에이전트 |
| 2 | A1 QAT 학습 + FP32 대조군 | 학습 GPU | 사용자 장비 |
| 3 | A2 오프라인 게이트 → A3 정확도 → A4-1 속도 | 개발 PC | 에이전트 |
| 4 | A4-2 VNNI 속도, A4-3 GPU EP | VNNI·GPU 장비 | 사용자 장비 |
| 5 | A5 제품 교체 | 개발 PC | 승인 후 |
| 6 | B1 데이터(승인 후) → B2 학습 → B3 게이트 | 학습 GPU + 개발 PC | 2026-12-15 착수 결정, B1 데이터 구성은 승인 후 |
| 7 | B4 결합 QAT | 학습 GPU | B 채택 시 |

## 출처

- QAT: Jacob et al., CVPR 2018; LSQ(arXiv:1902.08153); LSQ+(arXiv:2004.09576); QKD(arXiv:1911.12491); [ONNX Runtime quantization](https://onnxruntime.ai/docs/performance/model-optimizations/quantization.html); [NNCF](https://github.com/openvinotoolkit/nncf).
- 이전 조사: [2026-12-01 측정 계획](2026-12-01-learned-default-mixed-decode-measurement.md) 11순위-B, [single-pipeline 대안](../../research/single-pipeline-alternatives-2026-11-30.md), [모델 교체 후보](../../research/precise-model-swap-candidates-2026-11-23.md), [증류 라이선스](../../research/precise-distill-licensing-2026-11-24.md), `scripts/distill/README.md`.
