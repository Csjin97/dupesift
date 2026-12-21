# Codex Near 시간 정렬(Near Temporal Alignment) 평가 보고서 (2026-11)

- **평가 대상 브랜치:** `codex/near-align` (커밋 `fb4228d`, `dc08d9f`)
- **기반 커밋:** `25700c5 docs(research): address review feedback for step 2 false positive decomposition`
- **평가 실행 브랜치:** `agy/probe-clippy`
- **비교 기준선:** `docs/research/fp-decomp-2026-11.md` (2단계 동일 배경 오탐 분해 기준선)
- **평가 서버 바이너리 SHA256:** `94dac831e885ea2c8e0f04dd6df594f00ece8f043e60ee39371644ca1040308e`

---

## 1. 개요 및 변경 사항

Codex의 `codex/near-align` 브랜치(`fb4228d`, `dc08d9f`)는 Near 단계(`crates/dupesift-matcher/src/near.rs`)에서 양방향 본편 20% 장면 커버리지 외에, 단일 시차(offset bucket)에서 순서를 유지하는 일대일 장면 일치(부분 정렬 허용 오차 기반 `temporally_agree`)를 추가하여 Near 검증 규칙을 v3(`NEAR_SCENE_VERIFY_VERSION = 3`)으로 상향했다.

본 보고서에서는 2단계 기준선(`docs/research/fp-decomp-2026-11.md`)과 완전히 동일한 조건(하드 네거티브 단독 88편, 혼합 코퍼스 300편) 및 제품 실행 설정(`balanced`, `worker_limit = 0`, `ffmpeg_decode_slots = 3`, 4096MB 메모리 한도)으로 재측정하고 실데이터 게이트(VCSL, FIVR)를 점검하여 채택 여부를 판정한다.

---

## 2. 전후 평가 결과 비교 (Before vs After)

### 조건 1: 하드 네거티브 코퍼스 단독 (`corpus_hard_neg`, 88편)

| 지표 | 기준선 (25700c5) | Codex near-align (dc08d9f) | 변동 (Diff) |
|:---|:---:|:---:|:---:|
| **총 오탐 쌍 (FP Total)** | **76쌍** | **70쌍** | **-6쌍 (-7.9%)** |
| - Near 단계 오탐 | 45쌍 (direct 41, trans 4) | 39쌍 (direct 35, trans 4) | -6쌍 (-13.3%) |
| - Partial 단계 오탐 | 31쌍 | 31쌍 | 0 (변화 없음) |
| - Exact / Whole 단계 오탐 | 0쌍 / 0쌍 | 0쌍 / 0쌍 | 0 |
| **Near 정밀도 (Precision)** | 59.8% (67/112) | 61.8% (63/102) | +2.0%p |
| **Partial 정밀도 (Precision)** | 71.8% (79/110) | 71.8% (79/110) | 0.0%p |
| **양성 대조군 Dup Recall** | 14 / 15 (93.3%) | 14 / 15 (93.3%) | 0.0%p (동일) |
| - 놓친 Dup (Missed) | 1건 (`Mahabir Pun partA` ↔ `dup_crop`) | 1건 (`Mahabir Pun partA` ↔ `dup_crop`) | 미회수 (동일) |
| **양성 대조군 Clip Recall** | **80 / 82 (97.6%)** | **79 / 82 (96.3%)** | **-1건 (재현율 회귀)** |
| **매칭 시간 (Elapsed to Idle)** | 35.60초 | 20.43초 | 캐시 영향 외 동등 |
| **피크 커밋 메모리 (Job Peak)** | 65.2 MB (65,196,032 B) | 199.1 MB (199,098,368 B) | +133.9 MB |
| **서버 Private Bytes** | 26.4 MB (26,439,680 B) | 29.7 MB (29,667,328 B) | +3.3 MB |
| **DB 파일 크기** | 675,840 바이트 | 647,168 바이트 | -28.7 KB |

---

### 조건 2: 혼합 코퍼스 (`corpus_mixed`, 300편 = hard-neg 88 + normal 140 + hard 72)

| 지표 | 기준선 (25700c5) | Codex near-align (dc08d9f) | 변동 (Diff) |
|:---|:---:|:---:|:---:|
| **총 오탐 쌍 (FP Total)** | **76쌍** | **70쌍** | **-6쌍 (-7.9%)** |
| - Near 단계 오탐 | 45쌍 | 39쌍 | -6쌍 (-13.3%) |
| - Partial 단계 오탐 | 31쌍 | 31쌍 | 0 (변화 없음) |
| - Exact / Whole 단계 오탐 | 0쌍 / 0쌍 | 0쌍 / 0쌍 | 0 |
| **Near 정밀도 (Precision)** | 96.0% (1,085/1,130) | 96.5% (1,077/1,116) | +0.5%p |
| **Partial 정밀도 (Precision)** | 99.2% (4,053/4,084) | 99.2% (4,053/4,084) | 0.0%p |
| **전체 코퍼스 Dup Recall** | 1,030 / 1,032 (99.8%) | 1,030 / 1,032 (99.8%) | 0.0%p (동일) |
| - 놓친 Dup (Missed) | 2건 (Mahabir Pun, Caminandes crop/zoom) | 2건 (Mahabir Pun, Caminandes crop/zoom) | 동일 |
| **전체 코퍼스 Clip Recall** | **3,261 / 3,294 (99.0%)** | **3,260 / 3,294 (99.0%)** | **-1건 (재현율 회귀)** |
| - Clip 직접 검출 (Direct) | 3,139 / 3,294 (95.3%) | 3,138 / 3,294 (95.3%) | -1건 |
| **매칭 시간 (Elapsed to Idle)** | 247.57초 (콜드 디스크) | 157.65초 (웜 캐시) | 캐시 영향 외 동등 |
| **피크 커밋 메모리 (Job Peak)** | 258.1 MB (258,052,096 B) | 286.3 MB (286,326,784 B) | +28.2 MB |
| **서버 Private Bytes** | 54.8 MB (54,824,960 B) | 58.1 MB (58,093,568 B) | +3.3 MB |
| **DB 파일 크기** | 6,012,928 바이트 | 6,094,848 바이트 | +81.9 KB |

---

## 3. 실데이터 게이트 점검 (VCSL & FIVR)

동일한 `codex/near-align` 서버 바이너리(`scene_verify=3`, SHA256 `94dac831e885ea2c8e0f04dd6df594f00ece8f043e60ee39371644ca1040308e`)로 인덱싱 및 점수화를 완료한 결과:

| 데이터셋 | 라벨된 음성 (True Negatives) | 검출된 오탐 (FP) | 게이트 판정 | 양성 검출 (Recall) | DB `near_index_params_v1` 검증 |
|:---|:---:|:---:|:---:|:---:|:---:|
| **VCSL** (46편) | 315쌍 | **0쌍** (0.0%) | **PASS (오탐 0건)** | 120 / 151 (79.5%) | `bands=7;distance=6;scene_verify=3;crop=1;mirror=1;fp_profile=1` |
| **FIVR-200K** (55편) | 12쌍 (CS/IS) | **0쌍** (0.0%) | **PASS (오탐 0건)** | ND 6/7 (85.7%), DS 5/34 (14.7%) | `bands=7;distance=6;scene_verify=3;crop=1;mirror=1;fp_profile=1` |

실데이터셋(VCSL, FIVR)에서 오탐이 0건으로 유지되어 실데이터 회귀 게이트는 통과하였다.

---

## 4. 정밀 분석: 제거된 6쌍, 잔존 39쌍, 신규 미탐 1쌍의 원인

### (1) 신규 누락된 Clip 쌍 (1건 회귀)
- **누락된 파일 쌍:**
  `talk_Internet_Hall_of_Fame_2014-_Susan_Estrada_clip30_neg1.mp4` ↔ `talk_Internet_Hall_of_Fame_2014-_Susan_Estrada_partA_dup_crop.mp4`
- **거절 원인 (비대칭 max 장면 수와 과도한 needed 요구):**
  1. `temporally_agree`의 크롭 검증 분기(`full == false`) 구현:
     ```rust
     let needed = (a.len().max(b.len()) * NEAR_CROP_MIN_SCENE_COVERAGE_PCT).div_ceil(100);
     ```
     `NEAR_CROP_MIN_SCENE_COVERAGE_PCT`는 50%이다.
  2. `Susan_Estrada_partA_dup_crop.mp4`는 21개의 장면을 가지고 있다. 따라서 크롭 비교 시 `needed`는 `max(len, 21) * 50% = 11`개가 된다.
  3. 그러나 `Susan_Estrada_partA.mp4`는 전체 장면 수가 8개, `clip30_neg1.mp4`는 정보 있는 장면 수가 **단 1개**에 불과하다. 상대 영상의 전체 장면 수가 11개 미만이므로, 물리적으로 어떤 시차(offset bucket)에서도 11개 일치를 달성할 수 없다(`votes >= 11`이 절대 성립 불가).
  4. 심지어 정답 사본인 `Susan_Estrada_partA` ↔ `Susan_Estrada_partA_dup_crop`조차 오프셋 0ms에서 일치 장면 수가 5개에 불과하여 `needed=11`을 넘지 못하고 Near edge에서 탈락했다.
  5. 기준선(DECOMP)에서는 `partA_dup_crop`이 Near 전이 연결(Group 103)을 통해 그룹에 포함되어 `(clip30_neg1, partA_dup_crop)` 쌍이 검출되었으나, `codex/near-align`에서는 `partA_dup_crop`에 연결되는 모든 Near edge가 탈락하면서 Near 그룹에서 고립되었다. Partial 단계에서도 30초 네거티브 클립과 크롭 영상 간 edge가 생성되지 않아 양쪽 코퍼스 모두에서 Clip 재현율이 1건씩 회귀하였다.

### (2) 차단된 Near 오탐 6쌍
제거된 6쌍의 목록:
1. `talk_Internet_Hall_of_Fame_2014-_Dennis_Jennings_clip30_neg1.mp4` ↔ `talk_Internet_Hall_of_Fame_2014-_Dennis_Jennings_partB.mp4`
2. `talk_Internet_Hall_of_Fame_2014-_Dennis_Jennings_clip30_neg2.mp4` ↔ `talk_Internet_Hall_of_Fame_2014-_Dennis_Jennings_partB.mp4`
3. `talk_Internet_Hall_of_Fame_2014-_Dennis_Jennings_partA.mp4` ↔ `talk_Internet_Hall_of_Fame_2014-_Dennis_Jennings_partB.mp4`
4. `talk_Internet_Hall_of_Fame_2014-_Dennis_Jennings_partA_clip45.mp4` ↔ `talk_Internet_Hall_of_Fame_2014-_Dennis_Jennings_partB.mp4`
5. `talk_Internet_Hall_of_Fame_2014-_Dennis_Jennings_partA_dup_crop.mp4` ↔ `talk_Internet_Hall_of_Fame_2014-_Dennis_Jennings_partB.mp4`
6. `talk_Internet_Hall_of_Fame_2014-_Susan_Estrada_partA_dup_crop.mp4` ↔ `talk_Internet_Hall_of_Fame_2014-_Susan_Estrada_partB.mp4`

- **차단 원인:**
  - Dennis Jennings 인터뷰 영상은 인물이 자주 움직이고 컷 전환이 잦아 장면 수가 많다(`partA` 56개, `partB` 52개; 본편 기준 `needed = 7`). 서로 다른 회차인 `partA`와 `partB` 간의 배경 pHash 일치 쌍들은 오프셋이 -56초부터 -5초까지 시간축 전체에 무작위로 분산되어 있어, 단일 시차 버킷에 7개 이상 일치하는 구간이 존재하지 않아 성공적으로 차단되었다.
  - `Susan_Estrada_partA_dup_crop` ↔ `partB`는 위 (1)과 동일하게 `partB`의 전체 장면 수(5개)가 `partA_dup_crop`의 요구치(`needed = 11`)에 미달하여 차단되었다.

### (3) 여전히 통과하는 Near 오탐 39쌍
- **잔존 분포:** Chester Soong 16쌍, John Cioffi 6쌍, Paul Vixie 6쌍, Mahabir Pun 5쌍, Susan Estrada 5쌍, Dennis Jennings (`clip30_neg1` ↔ `neg2`) 1쌍.
- **잔존 원인 (정적 배경 버스트가 단일 시차 만족):**
  - 짧은 클립(30~90초)의 대담 영상은 장면 수가 10~20개로 적어 본편 20% 임계치 `needed`가 **불과 2~3개**에 그친다.
  - 인터뷰 영상의 특성상 발언자가 동일한 고정 카메라/스튜디오 배경 앞에 머무르기 때문에, 비디오 전반에 걸쳐 배경 pHash가 동일한 정적 장면들이 다수 발생한다.
  - 예를 들어 `Chester_Soong_partA` ↔ `partB`의 경우, `needed`는 3개인데 우연히 단일 시차 버킷(`offset = +12,000 ms`)에서 4개의 정적 장면(`tsA: 12s, 15s, 18s, 38s` ↔ `tsB: 24s, 27s, 30s, 50s`)이 양쪽 모두 엄격한 단조 증가 순서로 일치하여 `verify_alignment`를 손쉽게 통과해 버린다.
  - 따라서 20% 수준의 낮은 장면 수 기준은 정적 배경 오탐의 86.7%(39/45)를 차단하지 못한다.

---

## 5. 이전 측정 무효 원인 및 절차 수정 사항

### 이전 무효 실행의 근본 원인 (Root Cause)
1. **PowerShell 유틸리티 누락으로 인한 비정상 종료:**
   `scripts/eval-real-index.ps1` 194번 줄에서 `(Get-FileHash -LiteralPath $server).Hash`를 호출하였다. 그러나 일부 Windows PowerShell 실행 환경(제약된 runspace 또는 모듈 미로드 환경)에서는 `Get-FileHash` cmdlet이 존재하지 않아 CommandNotFoundException 예외를 던지며 인덱싱 종료 후 `result.json`을 생성하지 못하고 중단되었다.
2. **이전 서버 바이너리 참조:**
   이전 측정(15:02~15:06) 당시 새 Near 시간 정렬 서버 바이너리가 `data/eval/bin_codex_near_align/`에 빌드·배치(15:09)되기 전에 스크립트가 실행되어, 이전 버전 바이너리(`scene_verify=2`)로 인덱싱된 무효한 DB(`run_vcsl_near_align`, `run_fivr_near_align`)가 생성되었다.

### 절차 수정 (Procedure Fix)
1. **`scripts/eval-real-index.ps1` 수정:**
   194번 줄의 `Get-FileHash` 호출을 이미 29번 줄에서 dot-sourcing되고 있던 `scripts/dev-env-common.ps1`의 `(Get-DevHash $server)`로 교체하였다. `Get-DevHash`는 .NET의 `[System.Security.Cryptography.SHA256]`을 직접 사용하므로 PowerShell 환경 제약 없이 안정적으로 동작한다.
2. **VCSL 및 FIVR 게이트 재실행 및 검증:**
   수정된 인덱서와 `scene_verify=3` 바이너리(SHA256 `94dac831e885ea2c8e0f04dd6df594f00ece8f043e60ee39371644ca1040308e`)를 사용하여 VCSL과 FIVR을 다시 인덱싱하고, `system_metadata`의 `near_index_params_v1`에 `scene_verify=3`이 기록되었음을 확인하였으며, `result.json` 및 `score.json`(오탐 0건) 정상 작성을 검증하였다.

---

## 6. 채택 판정 (Adoption Verdict)

저장소 규칙([AGENTS.md](../../AGENTS.md) "채택은 측정으로: **오탐 → 정확도(recall) → 속도 → 자원**")에 따른 종합 판정:

1. **오탐 (False Positives) [-6건 개선 / 한계 명확]:**
   - Near 오탐 45건 중 6건(13.3%)이 제거되었으나, 39건(86.7%)은 여전히 차단되지 못함.
2. **정확도 (Recall) [최우선 결함: REJECT]:**
   - 크롭 시간 정렬의 비대칭 `max()` 계산 버그로 인해 양성 대조군 Clip 재현율이 80/82에서 79/82(혼합 코퍼스 3261/3294에서 3260/3294)로 **1건 회귀**함.
   - 미탐된 크롭 사본(`Mahabir Pun partA` ↔ `dup_crop`) 역시 미회수.
3. **속도 및 자원 (Speed & Resources) [중립]:**
   - 매칭 속도 및 DB 크기는 동등 수준이나, 메모리 피크가 다소 상승함.

### 최종 결론: **REJECT (미채택 / 기각)**
Codex의 Near 시간 정렬(`codex/near-align`)은 Dennis Jennings 등의 오탐 6건을 줄였으나, 39건의 동일 배경 오탐을 여전히 막지 못할 뿐만 아니라, 크롭 시간 정렬의 비대칭 장면 수 판정 결함으로 인해 **양성 대조군 Clip 재현율을 회귀**시키므로 현 상태로는 채택할 수 없다.

동일 배경 오탐을 근본적으로 해결하면서 재현율을 유지하려면:
1. 크롭 검증 시 `max()`가 아닌 짧은 쪽 기준(`min()`)이나 상대 시각 커버리지로 수정.
2. 고정 배경의 우연한 단일 시차 일치를 배제하기 위해 **상대 시각 커버리지(`cov_ord_min` $\ge 0.70$)** 또는 **보조 해시 거리(`edge_hash` $\le 6$, `center_crop_phash` $\le 6$)** 게이트를 결합해야 한다.

---

## 7. 남은 미검증 사항

- Partial 단계 31건 오탐은 별도 가설(IDF 키 감쇄, 30초 미만 클립 설명율 강화)로 검증 필요.
- 크롭 미탐 1건(`Mahabir Pun partA` ↔ `partA_dup_crop`) 회수를 위한 크롭 뷰 해시 허용 마진 조정 필요.
