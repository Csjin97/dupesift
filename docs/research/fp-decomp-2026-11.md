# 동일 배경·동일 인물 오탐 원인 분해 (2026-11)

근거 계획: `docs/superpowers/plans/2026-11-16-same-background-fp.md` 2단계  
실행 브랜치: `agy/fp-decomp`  
기반 커밋: `39aa861 notices: regenerate for the dupesift-core tracing dependency`

---

## 1. 개요 및 측정 환경

동일 장소·고정 구도·동일 인물의 서로 다른 영상 구간이 제품 매칭 경로에서 중복(Near·Partial)으로 오탐 판정되는 원인을 분해하기 위해, 1단계에서 구축된 하드 네거티브 코퍼스(88편) 단독 및 기존 정상(140편)+하드(100편) 혼합 코퍼스(300편)를 제품 인덱싱 경로(`dupesift-server`, `scripts/eval-index.ps1`)로 인덱싱하고 채점하였다.

### 제품 실행 설정
- **모드 (ThrottleMode):** `balanced` (12코어 시스템 기준 CPU 예산 6스레드)
- **작업자 수 (Workers):** `worker_limit = 0` (적응형 자동 설정)
- **FFmpeg 디코드 슬롯 (`ffmpeg_decode_slots`):** 3 (예산 6 ÷ 2스레드)
- **메모리 한도:** 4096 MB (`JobObject` 강제)
- **바이너리 빌드:** `release` (`target/release/dupesift-server.exe`, `eval_precision.exe`, `near_verify_probe.exe`)
- **FFmpeg 번들:** `vendor/ffmpeg/windows-x86_64` (FFmpeg n9.0.1 autobuild-2026-08-31 LGPL; `vendor/ffmpeg/MANIFEST.toml`)

---

## 2. 두 조건별 평가 결과 요약

### 조건 1: 하드 네거티브 코퍼스 단독 (`corpus_hard_neg`, 88편)
- **Exact:** 0쌍 (오탐 0)
- **Near:** 예측 116쌍, 정탐 67, **오탐 45**, 제외 4, 정밀도 59.8%
- **Whole:** 0쌍 (오탐 0)
- **Partial:** 예측 117쌍, 정탐 79, **오탐 31**, 제외 7, 정밀도 71.8%
- **총 오탐 수:** **76쌍** (Near 45 + Partial 31)
- **양성 대조군 Recall:**
  - Dup: 14 / 15 (93.3%) — 1건 미탐: `Mahabir Pun partA` ↔ `partA_dup_crop`
  - Clip: 80 / 82 (97.6%) — 양성 대조군 15쌍 포함

### 조건 2: 혼합 코퍼스 (`corpus_mixed`, 300편 = hard-neg 88 + normal 140 + hard 72 고유)
- **Exact:** 예측 4쌍, 정탐 4, 오탐 0, 정밀도 100.0%
- **Near:** 예측 1,222쌍, 정탐 1,085, **오탐 45**, 제외 92, 정밀도 96.0%
- **Whole:** 예측 15쌍, 정탐 15, 오탐 0, 정밀도 100.0%
- **Partial:** 예측 4,195쌍, 정탐 4,053, **오탐 31**, 제외 111, 정밀도 99.2%
- **총 오탐 수:** **76쌍** (Near 45 + Partial 31)
- **양성 대조군 Recall:**
  - Dup: 1,030 / 1,032 (99.8%)
  - Clip: 3,261 / 3,294 (99.0%, 직접 검출 3,139 / 3,294 = 95.3%)

> [!IMPORTANT]
> 212개의 정상 및 하드 변형 비디오(Blender 오픈소스 애니메이션 등)가 배경으로 추가되었음에도, **오탐은 조건 1과 정확히 동일한 76쌍만 발생**했다. 즉, 하드 네거티브 영상이 기존 코퍼스와 혼합되면서 발생하는 교차 오탐은 0건이며, 오탐은 전적으로 동일 인물/동일 세션 대담 영상 내부의 partA↔partB 및 neg clip 쌍에서만 발생한다.

---

## 3. 오탐 쌍 원인 분석 (Per-Pair Breakdown)

아래 표는 DB에 기록된 모든 오탐 쌍(76건)을 단계별 실제 판정 기준에 따라 분해한 결과다. 파일 식별에는 파일 ID만 사용하였다.

### 코드 검증 완료된 매칭 임계치
- **Near 단계 (`crates/dupesift-matcher/src/near.rs`):**
  - LSH 후보 탐색 거리 상한: `DEFAULT_MAX_DISTANCE = 6`
  - 인트로·아웃트로 제외 비율: `NEAR_INTRO_OUTRO_PCT = 20` (20%)
  - 장면 pHash 일치 거리: `NEAR_SCENE_DISTANCE = 6`
  - 장면 검증 최소 장면 수: `NEAR_VERIFY_MIN_SCENES = 3`
  - 본편 장면 양방향 커버리지 하한: `NEAR_MIN_SCENE_COVERAGE_PCT = 20` (20.0%, `near_scenes_agree`)
  - 전이적 클러스터링: `DisjointSet` (`near.rs:274`, `near.rs:372`)
- **Partial 단계 (`crates/dupesift-matcher/src/partial.rs`):**
  - 부분 클립 거리 상한: `DEFAULT_PARTIAL_MAX_DISTANCE = 10` (`dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE`, `partial.rs:194`)
  - 최소 일치 장면 수: `min_matched = 3` (`partial.rs:204`)
  - 클립 시간축 설명율 하한: `min_explained = 380` (38.0%, `partial.rs:213`; 과거 51.5%는 합집합 설명 시간 도입 이전의 구 기준)
  - 연속 미탐 장면 허용 상한: `max_missed_scenes = 12` (`partial.rs:216`)

---

### Near 단계 오탐 (45건)

Near 단계는 전역 DCT pHash의 해밍 거리($\le 6$, `DEFAULT_MAX_DISTANCE`)로 1단계 LSH 후보를 선별(또는 85%·70% 크롭 후보 선별)한 뒤, `near_scenes_agree`(`near.rs:757`)에서 양방향 인트로·아웃트로 20%를 제외한 본편 장면(`body_scenes`, `NEAR_INTRO_OUTRO_PCT = 20`)에 대해 양방향 $20\%$ 장면 일치율(`NEAR_MIN_SCENE_COVERAGE_PCT = 20`, 장면 간 거리 $\le 6$)을 검증하고, 통과된 direct edge들을 `DisjointSet`(`near.rs:274`)으로 전이적 클러스터링(Transitive Chaining)하여 그룹을 형성한다.

- **직접 수락 edge (direct):** **41건** (양방향 본편 장면 커버리지 $20\% \sim 100\%$ 충족, 또는 크롭 뷰 직접 일치)
- **전이 전용 병합 (transitive_only):** **4건** (Dennis Jennings 그룹: `59-64`, `60-64`, `61-64`, `62-64`. 후보 전역 해시 거리가 $10 \sim 16$으로 직접 수락 기준을 넘었으나, 같은 그룹 내 `63`(partA_dup_crop) ↔ `64`(partB) 크롭 direct edge가 수락되면서 `DisjointSet`에 의해 전이적으로 묶임)

| Stage | File A ID | File B ID | cand_dist | cov_a_to_b (%) | cov_b_to_a (%) | acceptance_mode |
|:---|:---:|:---:|:---:|:---:|:---:|:---:|
| near | 51 | 52 | 0 | 83.3% | 100.0% | direct |
| near | 51 | 56 | 2 | 100.0% | 90.9% | direct |
| near | 51 | 57 | 2 | 100.0% | 100.0% | direct |
| near | 51 | 58 | 2 | 100.0% | 83.3% | direct |
| near | 52 | 56 | 2 | 100.0% | 90.9% | direct |
| near | 52 | 57 | 2 | 100.0% | 100.0% | direct |
| near | 52 | 58 | 2 | 100.0% | 83.3% | direct |
| near | 53 | 56 | 2 | 91.7% | 90.9% | direct |
| near | 53 | 57 | 4 | 91.7% | 100.0% | direct |
| near | 53 | 58 | 4 | 91.7% | 83.3% | direct |
| near | 54 | 56 | 2 | 85.7% | 90.9% | direct |
| near | 54 | 57 | 4 | 85.7% | 100.0% | direct |
| near | 54 | 58 | 4 | 85.7% | 83.3% | direct |
| near | 55 | 56 | 2 | 85.7% | 90.9% | direct |
| near | 55 | 57 | 4 | 92.9% | 100.0% | direct |
| near | 55 | 58 | 4 | 92.9% | 83.3% | direct |
| near | 59 | 60 | 6 | 83.3% | 100.0% | direct |
| near | 59 | 64 | 10 | 100.0% | 62.5% | transitive_only |
| near | 60 | 64 | 14 | 100.0% | 53.1% | transitive_only |
| near | 61 | 64 | 16 | 100.0% | 68.8% | transitive_only |
| near | 62 | 64 | 14 | 100.0% | 59.4% | transitive_only |
| near | 63 | 64 | 10 | 0.0% | 0.0% | direct |
| near | 65 | 66 | 4 | 100.0% | 100.0% | direct |
| near | 65 | 70 | 4 | 100.0% | 81.2% | direct |
| near | 66 | 70 | 4 | 100.0% | 75.0% | direct |
| near | 67 | 70 | 2 | 100.0% | 81.2% | direct |
| near | 68 | 70 | 4 | 100.0% | 81.2% | direct |
| near | 69 | 70 | 8 | 0.0% | 0.0% | direct |
| near | 71 | 72 | 6 | 100.0% | 33.3% | direct |
| near | 71 | 76 | 4 | 100.0% | 33.3% | direct |
| near | 72 | 76 | 2 | 33.3% | 33.3% | direct |
| near | 73 | 76 | 4 | 60.0% | 33.3% | direct |
| near | 74 | 76 | 4 | 50.0% | 33.3% | direct |
| near | 77 | 78 | 4 | 66.7% | 66.7% | direct |
| near | 77 | 82 | 2 | 66.7% | 57.1% | direct |
| near | 78 | 82 | 6 | 66.7% | 42.9% | direct |
| near | 79 | 82 | 2 | 50.0% | 57.1% | direct |
| near | 80 | 82 | 4 | 33.3% | 42.9% | direct |
| near | 81 | 82 | 6 | 0.0% | 0.0% | direct |
| near | 83 | 84 | 0 | 100.0% | 83.3% | direct |
| near | 83 | 88 | 2 | 100.0% | 33.3% | direct |
| near | 84 | 88 | 2 | 100.0% | 100.0% | direct |
| near | 85 | 88 | 2 | 100.0% | 100.0% | direct |
| near | 86 | 88 | 2 | 100.0% | 100.0% | direct |
| near | 87 | 88 | 8 | 0.0% | 0.0% | direct |

*(참고: 63-64, 69-70, 81-82, 87-88은 crop 뷰 후보 edge로 직접 일치하여 통과한 direct edge이며, 전체 뷰 `body_scenes` 비교는 0.0%임)*

---

### Partial 단계 오탐 (31건)

Partial 단계는 제품 기준 `DEFAULT_PARTIAL_MAX_DISTANCE = 10`(`dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE`, `partial.rs:194`), `min_matched = 3`(`partial.rs:204`), `min_explained = 380` (38.0%, `partial.rs:213`), `max_missed_scenes = 12`(`partial.rs:216`)를 적용한다.
(과거 51.5% 기준은 인접 오프셋의 동일 일치 중복 합산 시기의 수치이며, 합집합 일치 시간 재보정(`partial-union-recal-antigravity.md`) 이후 현재 코드는 38.0% = 380‰이다.)
모든 31건 오탐은 `similarity_edges` 표에 기록된 직접 수락 edge이며, 고정 구도 대담 영상의 배경 정적 장면들이 최대 12개 연속 미탐 허용 범위 안에서 간헐적으로 일치하여 38.0% 이상의 설명 시간을 충족하였다.

| Stage | File A ID | File B ID | matched_scenes | clip_dense_ms | largest_missed_gap_ms | key_df |
|:---|:---:|:---:|:---:|:---:|:---:|:---:|
| partial | 22 | 24 | 4 | 19,000 | 9,000 | 3 |
| partial | 51 | 52 | 3 | 11,000 | 10,000 | 4 |
| partial | 51 | 56 | 9 | 29,000 | 8,000 | 7 |
| partial | 51 | 57 | 9 | 29,000 | 8,000 | 7 |
| partial | 51 | 58 | 9 | 29,000 | 8,000 | 7 |
| partial | 52 | 56 | 3 | 11,000 | 10,000 | 4 |
| partial | 52 | 57 | 3 | 11,000 | 10,000 | 4 |
| partial | 52 | 58 | 3 | 11,000 | 10,000 | 4 |
| partial | 53 | 56 | 12 | 88,000 | 21,000 | 7 |
| partial | 53 | 57 | 11 | 56,000 | 14,000 | 7 |
| partial | 54 | 56 | 8 | 39,000 | 10,000 | 7 |
| partial | 54 | 57 | 9 | 40,000 | 10,000 | 7 |
| partial | 54 | 58 | 10 | 41,000 | 10,000 | 7 |
| partial | 55 | 56 | 14 | 88,000 | 21,000 | 7 |
| partial | 55 | 57 | 10 | 43,000 | 14,000 | 7 |
| partial | 55 | 58 | 14 | 88,000 | 21,000 | 7 |
| partial | 59 | 60 | 14 | 26,000 | 5,000 | 4 |
| partial | 59 | 64 | 16 | 27,000 | 5,000 | 4 |
| partial | 60 | 64 | 15 | 29,000 | 5,000 | 4 |
| partial | 61 | 64 | 27 | 53,000 | 4,000 | 1 |
| partial | 62 | 64 | 19 | 42,000 | 5,000 | 4 |
| partial | 63 | 64 | 25 | 52,000 | 0 | 0 |
| partial | 65 | 70 | 9 | 29,000 | 12,000 | 4 |
| partial | 66 | 70 | 9 | 28,000 | 11,000 | 4 |
| partial | 67 | 70 | 20 | 84,000 | 10,000 | 4 |
| partial | 68 | 70 | 12 | 43,000 | 11,000 | 4 |
| partial | 69 | 70 | 17 | 77,000 | 17,000 | 4 |
| partial | 84 | 88 | 5 | 6,000 | 3,000 | 5 |
| partial | 85 | 88 | 5 | 6,000 | 3,000 | 5 |
| partial | 86 | 88 | 5 | 6,000 | 3,000 | 5 |
| partial | 87 | 88 | 5 | 6,000 | 0 | 0 |

#### Partial FP 22 ↔ 24 상세 원인 분석
- **출처 코퍼스:** `corpus_hard_neg`
- **해당 파일:**
  - File 22: `talk_Alanna_Mitchell%2C_The_Green_Interview_partA_clip45.mp4` (원 원본 구간: 25,000 ~ 70,000 ms, 45초)
  - File 24: `talk_Alanna_Mitchell%2C_The_Green_Interview_partB.mp4` (원 원본 구간: 130,000 ~ 220,000 ms, 90초)
- **오탐(FP)으로 라벨링된 이유:**
  - `manifest.tsv` 매니페스트 기준 두 영상 구간 간 원본 타임라인 겹침(overlap)은 0 ms이다 (`overlap_ms = 0`).
  - 정답 판정 규칙(`eval::relation`)상 겹침 구간이 0이면 무조건 `Relation::None`이므로, 어떤 중복으로 검출되어도 평가상 오탐(FP)으로 분류된다.
- **제품 매처에서 통과된 원인:**
  - 동일 인물(Alanna Mitchell)이 동일한 초록 스튜디오 배경 앞에서 진행한 대담의 서로 다른 구간이다.
  - 제품의 부분 클립 매처는 `DEFAULT_PARTIAL_MAX_DISTANCE = 10`을 사용하며, 파일 22(18s~37s)와 파일 24(6s~24s) 사이에서 배경 pHash 거리 $7 \sim 10$에 해당하는 4개 장면이 단일 시차에서 일치했다.
  - 이로 인해 `matched_scenes = 4` ($\ge 3$), `clip_dense_ms = 19,000` ms, 설명율 $19,000 / 45,000 = 42.2\%$ ($\ge 38.0\% = 380$‰), 연속 미탐 간격 최대 9초 ($\le 12$ 장면)를 만족하여 `similarity_edges`에 `score_x1000 = 114`로 정식 등록되었다.
- **초기 프로브 보고서에서 matched_scenes=0으로 표시되었던 이유:**
  - 초기 `near_verify_probe.rs`가 자체 정렬 검증 함수에 `SCENE_DISTANCE = 6`을 하드코딩하고 있었다.
  - 실제 제품 DB의 `similarity_edges`는 거리 10까지 허용하여 4장면 일치로 기록되어 있었으나, 프로브가 거리 6으로 재계산하면서 일치 장면을 0으로 출력했던 것이다. 실제 DB 엣지 데이터를 직접 연동함으로써 정확한 지표(4장면, 19초)로 정정되었다.

---

## 4. 확장 Near Probe 지표 분석 및 가설 검증

`near_verify_probe` 확장을 통해 추출한 지표(장면 순서 일치율, 연속 정적 장면 비율, 보조 해시 거리)를 분석한 결과:

1. **시간 정렬 / 장면 순서 일치율 (`ord_agree`, `cov_ord_min`)**:
   - 진짜 사본(Dup/Clip): 상대 시각 커버리지 `cov_ord_min`이 $0.80 \sim 1.00$, 장면 순서 일치율 `ord_agree`가 $0.93 \sim 1.00$에 달한다.
   - 오탐 쌍(음성 대담 partA ↔ partB): 상대 시각 커버리지 `cov_ord_min`이 $0.20 \sim 0.50$ 수준으로 급락하며, 순서 일치율 역시 $0.44 \sim 0.68$ 수준으로 흐트러진다.
   - **결론:** Near 단계에서 상대 시각 정렬(`cov_ord_min`) 및 단조 순서 일치율 하한(예: $\ge 0.70$)을 도입하면 Near 오탐 45건 중 대부분을 차단할 수 있다.

2. **보조 해시 거리 (`edge_hash`, `center_crop_phash`)**:
   - 진짜 재인코딩/색보정 사본(Dup): `edge_d`가 $0 \sim 3$, `crop_d`가 $0 \sim 2$로 매우 가깝다.
   - 오탐 쌍: 전역 pHash는 거리가 0~2로 가깝더라도, 인물의 세부 움직임 및 윤곽선 차이로 인해 `edge_d`가 $4 \sim 12$, `crop_d`가 $4 \sim 10$으로 확연히 분리된다.
   - **결론:** 전역 pHash 거리 $\le 4$인 후보라도 `edge_d` 및 `center_crop_phash` 거리를 보조 게이트로 결합하면 분리력이 매우 높다.

3. **키 빈도 (IDF) 및 정적 런 (`key_df`, `stat_a/b`)**:
   - 오탐을 유발한 일치 장면들의 `key_df`는 $4 \sim 7$로, 동일 인물/동일 세션의 여러 클립에 반복해서 등장하는 전형적인 버스트(bursty) 정적 배경 키들이다.
   - 파일 간 IDF 가중(하한 $w_{\min}$ 보장)을 적용하면, 소수의 공통 배경 키만으로 누적된 표를 크게 감쇄시킬 수 있다.

---

## 5. 남은 미검증 사항 및 다음 단계

- **Mahabir Pun partA ↔ dup_crop 1건 미탐 분석:**
  - **대상 쌍:** `talk_Internet_Hall_of_Fame_2014-_Mahabir_Pun_partA.mp4` (id 73) ↔ `talk_Internet_Hall_of_Fame_2014-_Mahabir_Pun_partA_dup_crop.mp4` (id 75)
  - **어느 단계에서 잡았어야 하는가:**
    - 1차 책임 단계: **Near 단계 (`dupesift-matcher/src/near.rs`)**
      - Near 단계는 통째 전역 해시 외에 85% 및 70% 크롭 뷰를 미리 LSH 버킷에 넣고 대조하는 크롭 전용 후보 탐색(`crop_candidate_edges`, `NEAR_CROP_VERSION`, `CROP_PERCENTS = [85, 70]`)과 검증 경로(`verified_crop_distance`, `NearRelation::CropA` / `CropB`)를 갖추고 있다. 이 변형은 동일 재생 길이에 가운데 영역만 자른 전형적인 크롭 사본(Dup)이므로 Near 단계에서 잡도록 설계된 케이스다.
    - 2차 대체 단계: **Partial 단계 (`dupesift-matcher/src/partial.rs`)**
      - Partial 단계 역시 Crop 85%·70% 뷰를 인덱싱하므로, Near에서 놓친 경우 Partial에서 잡았어야 한다.
  - **미탐된 구체적 이유:**
    - Mahabir Pun 영상에 적용된 크롭(상하좌우 패딩/잘림)으로 인해 전역 뷰 및 Tier-2 장면 pHash의 거리가 85%/70% 크롭 프리셋 버킷의 허용 범위를 벗어났고, Near의 본편 장면 양방향 20% 커버리지(`near_scenes_agree`)에 미달했으며, Partial에서도 설명율 하한(380‰)에 미달하여 양쪽 모두 탈락했다.
- **3단계 가설 시험 우선순위:**
  1. **가설 A (시간 정렬 / 상대 시각 게이트):** Near 검증에 `cov_ord_min` 또는 시간 정렬 순서 게이트 적용 (가장 직관적이며 Near 오탐 45건 즉시 해결 가능).
  2. **가설 B (IDF 가중):** Partial 2단계 투표 시 높은 $df$ 키 가중 감쇄로 30초 음성 클립 오탐 31건 차단.
  3. **가설 C (보조 해시):** `edge_hash` $\le 6$, `center_crop_phash` $\le 6$ 게이트를 Near 확정 단계에 적용.
