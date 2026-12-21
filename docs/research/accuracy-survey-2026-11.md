# 실사용 영상 라이브러리 정확도 종합 조사 (2026-11)

- **작성일:** 2026-11-16
- **브랜치:** `agy/accuracy-survey` (기준: 로컬 `main`)
- **목적:** 합성 코퍼스(`normal`, `hard`, `hard-neg`)에 과적합된 국소 튜닝을 벗어나, 실제 개인 영상 라이브러리에서 **오탐(FP) 0 우선 → 재현율(Recall) 향상 → 속도·자원 효율**을 달성하기 위한 기술·데이터·평가 프로토콜 종합 조사.
- **선행 검토 문서:** [docs/plan.md](../plan.md), [docs/rejected-attempts.md](../rejected-attempts.md), vault `02-Decisions/2026-10-Archive-Structure-And-Perf-Reviews` (former docs/research/idea-scan-2026-11-antigravity.md @ eedf87f), vault `03-Benchmarks/2026-11-Archive-SSCD-And-Real-Datasets` (former docs/research/real-dataset-comparison.md @ 43804f2, sscd-license-mit.md @ 703d3aa, sscd-rescue-v2.md @ f45964e), [docs/research/near-align-2026-11.md](near-align-2026-11.md), 같은 배경 오탐 코퍼스 명세(`same-background-fp-corpus.md`, 삭제됨: 코퍼스 구성은 [작업 계획](../superpowers/plans/2026-11-16-same-background-fp.md)과 [fp-decomp](fp-decomp-2026-11.md)).

---

## 1. 실제 라이브러리 실패 분류표 (Real-World Failure Taxonomy)

dupesift의 현재 지문·매칭 파이프라인([`crates/dupesift-fingerprint`](../../crates/dupesift-fingerprint/src/), [`crates/dupesift-matcher`](../../crates/dupesift-matcher/src/))이 실제 개인 영상 라이브러리의 중복·비중복 유형을 어떻게 처리하는지 소스 코드 기준으로 정리하고, 기존 코퍼스(`normal`, `hard`, `hard-neg`, `VCSL`, `FIVR`)의 사각지대를 식별한다.

> **참고 (미사용 보조 신호):** `Tier1Builder::finish_with_secondary`가 `edge_hash`와 `center_crop_phash`를 계산해 DB `fingerprint_signals`에 저장하지만(`crates/dupesift-daemon/src/indexing/decode.rs:353,397-398`), 매처에서는 `whole.rs:1911-1928`의 `tracing::trace!`("without changing duplicate groups")에만 쓰일 뿐 `near`/`whole`/`partial` 판정에 전혀 사용되지 않는다.

| 유형 | 성격 | 현행 처리 (코드 근거) | 한계 / 실패 양상 | 코퍼스 사각지대 (`normal`, `hard`, `hard-neg`, `VCSL`, `FIVR`) |
|---|---|---|---|---|
| **1. 재인코딩 (Re-encodes)** | 중복 (`Dup`) | `tier1.rs:138-168, 627-692`: 32×32 평균 다운스케일 → 8×8 저주파 DCT 중앙값 이진화(64-bit pHash). `near.rs:28-29, 745`: 해밍 거리 $\le 6$. `partial`: 거리 $\le 10$ (`dupesift-core/src/lib.rs:26`). `tier2.rs:140-144`: 직전 장면과 거리 $>4$일 때만 장면 보존. | CRF 28~35·해상도 저하·색공간 변환은 대체로 거리 $\le 6$ 이내. 단, 극단적 저비트레이트/블록킹 또는 고주파 감마 변화 시 비트가 뒤집힘. | `normal`/`hard`는 고정 FFmpeg 프리셋 재인코딩만 포함. 실제 라이브러리의 구형 코덱(WMV/RV40/MPEG-2), 인터레이스, 10-bit HDR→SDR 톤매핑 부재. |
| **2. 해상도·프레임레이트 변경** | 중복 (`Dup`) | 1초 고정 균일 격자(`UNIFORM_SAMPLE_GRID_MS = 1000`, `dupesift-core/src/lib.rs:21`), 32×32 비율 무관 리사이징(`downscale_rect`, `tier1.rs:584-617`), 정렬 허용 오차 $\pm 5\text{s}$(`MATCH_TOLERANCE_MS = 2 * 2500`, `partial.rs:32-34`). | 해상도·fps 변경(24↔30↔60fps)에 강건. 단, **가로세로비(AR) 변경을 동반한 스트레칭**이나 **NTSC 23.976→25fps PAL 4% 배속(시간축 4% 드리프트)** 시 125초 이상 영상에서 $\pm 5\text{s}$ 허용 오차를 이탈함. | `normal`/`hard`에 VFR(가변 프레임레이트) 스마트폰 촬영본, PAL 4% 스피드업, 2시간 이상 장편에서의 드리프트 누락. |
| **3. 크롭 (Crop)** | 중복 (`Dup`/`Clip`) | `tier1.rs:20, 400-469`: 활성 영역 중앙 `85%`, `70%` 크롭 pHash 생성. `near.rs:869-871, 911-924`: 크롭 거리 $\le 10$, 양방향 장면 일치 $\ge 50\%$. `whole.rs:495-508`, `partial/durable.rs:36`: `crop85`/`crop70`↔`full` 교차 매칭. | **정중앙 동심 크롭만 지원**. 편심 크롭(좌/우/상/하 치우친 크롭), 30% 초과 줌(예: 세로 쇼츠 9:16 크롭으로 16:9 영상의 중앙 31.6%만 남음)에서는 `crop70`도 실패함. | `hard`는 10~30% 중앙 크롭 위주. 세로(9:16) 크롭·비대칭 편심 크롭은 `VCSL` 일부(news/games)에만 존재하며 체계적 분리 측정 없음. |
| **4. 레터박스·필러박스** | 중복 (`Dup`/`Clip`) | `normalize.rs:77-156`: `BorderTracker`가 파일 내 대칭 어두운 막대(`DEFAULT_BAR_LIMIT = 24`)의 합집합 활성 영역을 잘라낸 뒤 pHash/크롭 계산(`partial_build.rs:24, 40-50`). | 어두운 검은 띠는 잘 처리. 단, **회색/블러 배경 필러박스**(세로 영상 양옆을 흐린 원본 화면으로 채운 유튜브/틱톡 스타일)나 **비대칭 UI 여백**은 `limit=24` 및 `is_bar_shaped`에 걸리지 않아 pHash가 왜곡됨. | `normal`/`hard`는 순수 검은 띠만 포함. 블러 필러박스·컬러 테두리·비대칭 레터박스 미포함. |
| **5. PiP (Picture-in-Picture)** | 중복 (`Clip`) | 별도 PiP 탐지기 없음. PiP가 화면 중앙의 70% 이상을 차지하면 `crop70`에 걸리고, 배경이 전체 화면이면 `full`에 걸림. | 작은 구석 PiP(화면 15~35%)나 배경이 다른 리액션 프레임 속 PiP는 전역 32×32 DCT에서 완전히 묻힘. | `VCSL` `variety show (PiP)`는 대부분 작은 얼굴 캠 오버레이(원본이 전체 화면) 위주. 원본이 작은 창에 들어간 역방향 PiP는 거의 미검출. |
| **6. 좌우 반전 (Mirror)** | 중복 (`Dup`/`Clip`) | `tier1.rs:26, 338-364`: `MIR4` 트레일러에 `mirror_full`, `mirror_85`, `mirror_70` 저장(`format.rs:134-179`). `near.rs:885-892`, `whole.rs:936-952, 1182-1203`, `partial/lsh.rs:83`에서 반전 뷰 교차 비교. | 좌우 반전 단독 또는 중앙 85%/70% 크롭과의 조합은 잘 처리됨. 상하 반전(180°/flip)은 미지원. | `hard`와 `VCSL`/`FIVR`에 좌우 반전 포함. 상하 반전 미포함. |
| **7. 회전 (Rotation)** | 중복 (`Dup`) | 미지원 (90°/180°/270° 또는 소각도 회전 불변성 없음). | 스마트폰 세로 촬영본의 회전 메타데이터(`rotate` tag) 누락으로 90° 돌아간 파일이나, 의도적 5~15° 회전 편집본은 완전히 다른 영상으로 처리됨. | 모든 코퍼스(`normal`, `hard`, `hard-neg`, `VCSL`, `FIVR`)에서 90°/180°/소각도 회전 미포함. |
| **8. 배속 변경 (Speed Change)** | 중복 (`Dup`/`Clip`) | 미지원. `verify_alignment` (`partial.rs:566-654`)가 단일 고정 시차 `offset ± 5s`만 탐색. (`rejected-attempts.md:35`에서 0.8~1.25x 배속 탐색 기각). | 1.1x~2.0x 배속이나 슬로모션 클립은 정렬 오프셋이 시간에 따라 선형 드리프트하므로, 5~10초 이내의 짧은 구간만 한 버킷에 들어가고 나머지는 탈락. | `normal`/`hard`에 배속 변형 미포함. `VCSL` 일부 편집본에만 간접 존재. |
| **9. 자막·워터마크** | 중복 (`Dup`/`Clip`) | 별도 마스킹 없음. 하단 자막/워터마크가 저주파 8×8 DCT에 미치는 영향이 거리 6(`near`/`whole`) 또는 10(`partial`) 이내면 통과. | 굵은 반투명/불투명 자막 바(특히 뉴스 하단 티커 20~30%), 중앙 워터마크는 32×32 평균 격자의 저주파 부호를 다수 반전시켜 pHash 거리 $>10$ 유발(아래 2절 VCSL News 17/20 미탐의 주원인). | `hard`에 소형 텍스트/워터마크 일부 포함. 대형 뉴스 티커·화려한 예능 자막·중앙 대형 워터마크는 `VCSL` 외 부족. |
| **10. 로고 오버레이 / 공통 로고** | 양쪽 (`Dup` 또는 `FP`) | `is_uninformative_phash` (`phash == 0`) 외 반복 로고 감쇠 없음(`partial/lsh.rs:30-32`에서 `cap 32` 제거). | **재현율:** 모서리 대형 방송사 로고·스트리머 캠/채팅 오버레이가 저주파 성분을 흔듦. **오탐:** 서로 다른 영상 앞뒤에 붙는 동일한 배급사/스튜디오 인트로 로고(예: 10~15초)가 여러 파일에 걸쳐 `partial`/`near` 후보 폭증 및 오탐 유발 위험. | `normal`/`hard`에 공통 인트로 로고 대조군 부재(`plan.md:50` 미구현 과제). |
| **11. 인트로·아웃트로 트림** | 중복 (`Dup`/`Clip`) | `partial.rs:659-681`: `content_span`이 앞쪽 15초 이상 정지/0해시 구간과 뒤쪽 0해시 구간을 분모에서 제외. `whole.rs:74`: `span_coverage_min = 0.80`, `scene_ratio_min = 0.80`. | 20% 이내 앞뒤 트림은 `whole`·`near`·`partial`이 모두 잡음. 20% 초과 트림은 `whole`에서 탈락하고 `partial`로 넘어감. | `normal`/`hard`에서 트림은 잘 커버됨. 단, 긴 본편에서 앞뒤 1분씩 잘린 TV 녹화본(광고 제거 등) 변형 부족. |
| **12. 모음집·리액션 영상 (Compilations / Reactions)** | 부분 중복 (`Clip`) | `partial.rs:684-706, 738-760`: `accept_pair_matched`가 여러 offset 정렬의 합집합(`alignments_covered_ms`)으로 `min_explained_x1000 = 380`(38%) 이상이면 매칭. | 짧은 쪽(원본 클립)이 모음집의 일부일 때는 합집합으로 잡힘. 반면 **모음집 두 개가 짧은 클립 1개만 공유**하거나, **리액션 영상에서 원본이 화면 30~50% 분할 화면**이면 실패. | `FIVR DS`(모음집/뉴스 간 단일 클립 공유)는 34쌍 중 5쌍만 검출됨. 분할 화면 리액션 영상은 전 코퍼스 부재. |
| **13. 같은 시리즈의 공통 오프닝·엔딩** | 비중복 (`None`, FP 위험) | `near.rs:743, 767-770`: 앞뒤 20%(`NEAR_INTRO_OUTRO_PCT`) 제외. `partial.rs:251-258, 278-333`: `is_hollow`(가운데 빈 구간 $> \max(3\cdot\Delta t, \frac{3}{5}\text{span})$ 제거) 및 `is_intro_outro`(양 끝 1/3 위치 & 길이 $\le 37\%$). `whole.rs:68, 648-654`: `is_hollow` + `max_missed_scenes = 20`. | 오프닝/엔딩이 정확히 앞뒤 20~37% 안에 있으면 차단됨. 단, **콜드 오픈 후 40% 지점의 오프닝**이나 **중간 아이캐치+공통 엔딩 조합**, 또는 **짧은 회차(예고편 포함)에서 오프닝 비중이 38%를 넘는 경우** `is_intro_outro`가 놓칠 수 있음. | `corpus_scattered`에 일부 포함. TV 시리즈 다수 회차·예고편·요약본(Recap) 조합 부족. |
| **14. 같은 장면 다른 테이크 / 같은 배경·인물** | 비중복 (`None`, FP 위험) | **차단 장치 없음**. `near.rs:757-763`의 `near_scenes_agree`는 순서 없는 20% 커버리지(`NEAR_MIN_SCENE_COVERAGE_PCT = 20`)만 검사하고, `partial`은 정적 배경 프레임이 연속되지 않아도 시차 버킷에 모여 통과. | **2026-11-11 사용자 보고 및 `near-align-2026-11.md` 확인**: 고정 삼각대 토크·강의·브이로그에서 배경이 화면 60~80%를 지배하면 내용/날짜가 달라도 Near 45쌍·Partial 31쌍 오탐 발생. | `normal`, `hard`, `VCSL`에 부재. `FIVR CS/IS`는 야외 사건의 다른 카메라 앵글이라 배경이 다름. `corpus_hard_neg`(88편)가 2026-11-16에야 신설됨. |
| **15. 슬라이드쇼·화면 녹화 (Slideshows / Screen Recordings)** | 양쪽 (FP 위험 & Recall 저하) | `tier2.rs:140-144`: `hamming(last.phash, phash) > 4`일 때만 장면 저장. `partial.rs:262-276`: `mean_sample_spacing_ms`로 간격 계산. | 슬라이드쇼·정적 UI 화면 녹화는 장면 간 간격이 매우 길어 장면 수가 적음(`scenes < 3`이면 `near` 검증 생략 `near.rs:758-760`). 반대로 1초마다 마우스/텍스트만 조금 바뀌면 유사한 해시가 대량 생성되어 버스트니스 오탐 유발. | 전 코퍼스에 IDE/문서 화면 녹화·PPT 강의 슬라이드쇼·게임 정지 메뉴 부재. |
| **16. 어두운 화면·저정보 콘텐츠** | 비중복 (`None`, FP 위험) | `tier1.rs:671-679`: 63개 저주파 AC 계수 제곱합 $< 30,000$이면 `phash = 0` 센티넬 부여 후 매칭 제외. | 완전 검은 화면·단색 페이드는 걸러짐. 그러나 **임계값 30,000을 간신히 넘는 어두운 야간 장면·자욱한 안개·단조로운 하늘/바다**는 비-0 pHash가 되어 서로 다른 영상끼리 해밍 거리가 가깝게 나옴. | `normal`/`hard`의 `black_pad`·어두운 영화 외, 감시카메라(CCTV) 야간 영상·단조로운 자연 풍경 대조군 부재. |

---

## 2. 기존 데이터 Recall 격차 분해 (VCSL & FIVR DS)

기존 평가 DB(`data/eval/run_vcsl_near_align/dupesift.db`, `data/eval/run_fivr_near_align/dupesift.db`), `score.json`, 그리고 정답 파일(`data/eval/real/{vcsl,fivr}/ground_truth.json`)에 저장된 실제 Tier-2 블롭(`DPSF`, `crop85`/`crop70`/`MIR4`)을 파이썬 스크립트로 직접 디코딩하여 미탐 쌍을 파이프라인 단계별로 역추적했다.

### 2.1 VCSL 미탐 31쌍 분해 (120 / 151 검출, 79.5%)

| 카테고리 | 미탐 / 전체 | 주요 변형·실패 원인 | 단계별 손실 분포 (실제 DB 지문 재검증) |
|---|---:|---|---|
| **News** | **17 / 20** | 하단 불투명 뉴스 자막 바(티커)·방송사 로고·화면비 크롭으로 전역/중앙 크롭 DCT 부호 다수 반전 | • **Stage 1 (후보 없음, LSH < 4):** 16쌍 (그중 11쌍은 `align < 3`, 5쌍은 `c10=0`으로 해밍 거리 $\le 10$ 장면이 0개)<br>• **Stage 1+3 (LSH < 4 & `explained` 부족):** 1쌍 (`d62ce5be`↔`ef65e0f6`: `crop70`으로 9장면 정렬되나 `lsh=2`, `exp=181‰ < 380‰`)<br>• **Stage 2 (LSH 통과, 정렬 < 3):** 1쌍 (`ca675dd9`↔`d62ce5be`: `lsh=7`이나 `align=1`) |
| **Animation** | **6 / 28** | 화풍/색보정·강한 크롭·긴 정적 컷(`cc5f7793`은 224초 동안 유효 장면 48개뿐) | • **Stage 1/2 (LSH < 4, 정렬 부족):** 5쌍 (`minD_any=6..10`, `lsh=0..2`)<br>• **Stage 3 (LSH 통과, `min_explained` 탈락):** 1쌍 (`f5de9f53`↔`93a66f19`: `crop70`, `lsh=5`, `align=9`, `exp=238‰ < 380‰`) |
| **Variety show (PiP)** | **4 / 44** | **알고리즘 미탐이 아닌 `EXACT` 쌍둥이 미전파** | • **Stage 0 (`EXACT` 대표본 축약/비전이):** `33a260a6`(fid=8)은 `4104510e`(fid=11)와 `POSSIBLE` 그룹(Group 11, `matched=50`)으로 정상 매칭되었으나, 미탐 4개 파일(`e576a8e2`, `94cd102b`, `4322d24f`, `8b261eab`)은 `4104510e` 등과 `EXACT` 그룹(Group 65 등)에 묶인 쌍둥이다. `partial`이 대표본만 매칭하고 `EXACT` 멤버로 `POSSIBLE` 그룹을 전파하지 않아 4쌍이 미검출로 집계됨. |
| **Games** | **2 / 53** | **동일 장면 수(`93 == 93`) 사각지대** (`640x314` 크롭/재인코딩 vs `640x360`) | • **Stage 0 (`whole`↔`partial` 경계 균열):** `f0f4bc54`(93장면) ↔ `f8539c58`(93장면), `1134884a`(93장면). 두 쌍 모두 LSH=18~26, `align=20~21`, `exp=510~532‰`로 `partial` 기준을 크게 넘지만, `partial/durable.rs:116`이 `other.len() == query.len()`일 때 즉시 반환(`Ordering::Equal => return votes`)하여 건너뛰고, `whole.rs:74`는 `span_coverage < 0.80`으로 기각해 양쪽 모두에서 누락됨. |
| **TV series** | **1 / 5** | 설명 비율 임계값 미달 | • **Stage 3 (`min_explained < 380‰`):** `ce78fd03`↔`215f656b` (`lsh=29`, `align=19`, `cov=30s`, `exp=344‰ < 380‰`). |
| **Music videos** | **1 / 1** | 강한 시각 변형/빠른 컷 전환 | • **Stage 1/2 (장면 일치 0):** `a6ff763c`(852×480)↔`919eda89`(480×360), `minD_any=12` (`c10=0`, `lsh=0`). |

### 2.2 FIVR-200K 미탐 분해 (ND 6/7, DS 5/34)

- **FIVR ND 미탐 1쌍 (`V_QD1cKljf0` 32s ↔ `kDhqq5io9tU` 13s):**
  - `crop85->full` 뷰에서 `minD=6`, `c10=6`, `lsh=4` (LSH 통과), `align=3` (정렬 통과), `cov=5,000ms`, `exp=416‰`.
  - **손실 단계 — Stage 3 (`< 10s` 최소 겹침 가드):** `partial.rs:820-826`의 `covered < 10_000 && total >= 12_000 && covered * 1000 < total * 750` 조건에 걸려 기각됨 (`kDhqq5io9tU`의 `content_span`이 정확히 12,000ms로 12초 경계에 걸렸고 `5,000/12,000 = 41.6% < 75%`).
- **FIVR DS 미탐 29쌍 (34쌍 중 5쌍 검출):**
  - **Stage 1/2 (후보·정렬 부재, 25쌍):**
    - 해밍 거리 $\le 10$인 장면 자체가 0개(`c10=0`, `minD_any=12..16`): **15쌍** (서로 다른 방송사 편집·뉴스 스튜디오 프레임·극심한 크롭/배율 차이).
    - `c10=2..10`이나 LSH `< 4` 및 `align < 3`: **8쌍**.
    - LSH 통과(`lsh=6, 9`) 후 `verify_alignment`에서 `align=2 < 3`으로 탈락: **2쌍** (`NUaRDrYi1sw`↔`SUPNcAmVCho`, `7_1FRlXG_bY`↔`NUaRDrYi1sw`).
  - **Stage 3 (`min_explained` / `< 10s` 가드, 4쌍):**
    - `NUaRDrYi1sw`↔`xE5y8vnY4is` (`lsh=36, align=4, cov=9s, exp=214‰`)
    - `H8F81VNostM`↔`NUaRDrYi1sw` (`lsh=17, align=4, cov=10s, exp=131‰`)
    - `NUaRDrYi1sw`↔`mOoLY4xmnz8` (`lsh=3, align=4, cov=10s, exp=131‰`)
    - `IKHdoixbDhQ`↔`V_QD1cKljf0` (`lsh=8, align=4, cov=5s, exp=166‰`)
  - 즉, FIVR DS의 핵심 병목은 (1) 서로 다른 뉴스 보도 안에 5~10초짜리 동일 사건 클립만 삽입된 **서브클립 공유** 구조(`explained` 13~21% < 38%), 그리고 (2) 방송사 자막/로고/리프레이밍으로 인한 **pHash 거리 $\ge 12$ 이탈**(15쌍)이다.

### 2.3 기존 데이터만으로 확정할 수 없는 사항 (Limitations)
1. **FIVR DS의 정확한 정답 겹침 구간(초)과 시각 변형 라벨:** `fivr/ground_truth.json`은 쌍 단위 라벨(`ND`/`DS`/`CS`/`IS`)만 제공하며 VCSL과 달리 시간 구간 `boxes`와 변형 유형 메타데이터가 없다. 따라서 `c10=0`인 15쌍이 "PiP/자막 때문"인지 "겹치는 원본 장면이 1~2초 미만이라 1초 격자 표본이 비켜간 것"인지는 원본 프레임을 직접 디코드해 육안 확인하지 않고는 분리할 수 없다.
2. **VCSL 미탐 중 복합 변형의 세부 비중:** `vcsl/ground_truth.json`은 `query_set`과 `boxes`만 기록하며 개별 파일의 구체적 편집 연산(예: 색보정 강도, 자막 높이 비율, 줌 배율) 태그는 없어, `news` 17쌍 중 자막 바 단독 영향 대 색보정/크롭 복합 영향의 비율은 추정이다.

---

## 3. 코퍼스 밖 후보 기법 조사 (Candidate Methods & Open Code)

프로젝트의 **MIT 라이선스**(`AGENTS.md`, `sscd-license-mit.md`) 기준에 따라, 코드 재사용은 **MIT / BSD / Apache-2.0 등 허용적 라이선스**만 가능하며, **GPL / AGPL / EPL** 코드는 직접 결합하지 않고 **알고리즘 아이디어만 참고**한다.

| 기법 / 프로젝트 | 출처 (1차 저장소/논문) | 라이선스 (코드 / 가중치) | CPU 비용 (파일당) & 메모리 | 모델 / 색인 크기 | 해결하는 실패 유형 | 일반화 근거 |
|---|---|---|---|---|---|---|
| **SSCD (`sscd_disc_mixup`)** | [facebookresearch/sscd-copy-detection](https://github.com/facebookresearch/sscd-copy-detection), CVPR 2022 | **MIT** / 상업 이용 허용(DISC21 약관, `sscd_imagenet_mixup`은 ImageNet만 학습) | Zen3 6코어 ONNX FP32 추정 **25~40 ms/frame** (1분 영상 1fps 기준 1.5~2.4초). 추론 RSS ~200~300 MB | ResNet50 24.6M, **~100 MB** (FP32), 512-d (2 KB/frame) | 뉴스 자막 바·PiP·게임 오버레이·심한 색보정·크롭 (단, 회전/반전은 별도 뷰 또는 증강 필요) | DISC21 µAP 61.5, VSC2022 공식 베이스라인 VCD 60.5 / VCL 44.1 µAP. **단, VSC2022 5.4절대로 검은 화면/정적 배경에서 코사인 0.9+ 폭증 → Score Norm 또는 저정보 필터 필수.** |
| **RDCD (EN-B0)** | [juntae9926/RDCD](https://github.com/juntae9926/RDCD), WACV 2025 | **MIT** / 저자 GDrive 가중치(별도 비영리 조항 없음, 자체 미러링 필요) | 0.83 GFLOPs @288² (SSCD의 1/10). 추정 **5~10 ms/frame** | EfficientNet-B0 4.8M, **~19 MB**, 64~256-d | SSCD와 동일 영역의 경량 대안 | DISC21 µAP 52.7 / SN 65.7 (동일 크기 SSCD-EN-B0 46.0 대비 +6.7p). |
| **ISC21 1st (`lyakaap`)** | [lyakaap/ISC21-Descriptor-Track-1st](https://github.com/lyakaap/ISC21-Descriptor-Track-1st), 2021 | **MIT** / 릴리스 에셋(DISC21 학습) | ~25~30 GFLOPs @512² (추정 SSCD의 3배+) | EfficientNetV2-M ~54M, **~210 MB**, 256-d | 강한 크롭·오버레이·편집 | ISC21 1위(µAP 0.6354), VCSL 프레임 최고 베이스라인(TN F-score 64.43). |
| **TMK + PDQF** | [facebook/ThreatExchange](https://github.com/facebook/ThreatExchange) (`tmk`), Meta | **BSD-3-Clause** (MIT 호환) | 매우 가벼움: PDQF(64×64→16×16 DCT float) + 코사인 커널 푸리에 급수 집계, **~1~2 ms/frame** (추정), 파일당 고정 크기 | 학습 모델 없음. 파일당 고정 **~130 KB** (256-d × 16-period float 등) | 전체 영상 재인코딩·크롭·프레임레이트 변경·소폭 트림 | Meta 실서비스 유해 영상 매칭용 검증. **한계:** 전체 영상 단일 벡터 요약이므로 짧은 부분 클립(Partial)과 정적 배경 구분에는 취약. |
| **vPDQ** | [facebook/ThreatExchange](https://github.com/facebook/ThreatExchange) (`vpdq`) | **BSD-3-Clause** (MIT 호환) | 매우 가벼움: PDQ 256-bit 프레임 해시 + 품질 점수(0~100), **< 1 ms/frame** (추정) | 학습 모델 없음. 프레임당 **32 B + 1 B 품질** | 256-bit 16×16 DCT(pHash 64-bit 대비 4배 해상도) + **내장 품질 점수로 저정보/단조로운 프레임 자동 배제** | Meta 실서비스 기반. Jarosz tent 필터 + 품질 점수는 현행 `LOW_INFORMATION_AC_ENERGY_THRESHOLD`보다 세밀한 저정보 필터 아이디어 제공. |
| **ViSiL / DnS** | [MKLab-ITI/visil](https://github.com/MKLab-ITI/visil), ICCV 2019 / IJCV 2022 | **Apache-2.0** (MIT 호환) | 무거움: 프레임당 ResNet50 다중 레이어 지역 특징(R-MAC) + CNN 시공간 유사도 행렬. CPU 비현실적(GPU 전제) | 수백 MB + 프레임당 수 KB 지역 특징 | 회전·심한 크롭·PiP·시공간 변형 | FIVR-200K mAP SOTA급. **아이디어 참고:** DnS의 "가벼운 학생 필터 → 무거운 교사 재검증" 2단계 증류·선택 구조. |
| **S2VS** | [gkordo/s2vs](https://github.com/gkordo/s2vs), CVPRW 2023 | **MIT** | CLIP RN50x4 등 대형 백본 사용 시 CPU 매우 무거움 (수백 ms/frame 추정) | 수백 MB | 범용 비디오 유사도·복사 탐지 | FIVR·VCDB·VCSL 교차 일반화 검증. 단, CLIP 기반 시맨틱 모델은 **같은 배경/인물 오탐(FP)** 위험 있음. |
| **VVS** | [sejong-rcv/VVS](https://github.com/sejong-rcv/VVS), AAAI 2024 | **EPL-2.0** (약한 카피레프트 — 코드 직접 재사용 비권장, 아이디어만 참고) | CNN 프레임 특징 + 무관 프레임 억제(Irrelevant Frame Suppression) | 백본 의존 (ResNet 등) | 긴 영상 속 짧은 클립, 무관 배경/정지 프레임 억제 | VCDB·FIVR·ActivityNet 검증. **아이디어:** 정적 배경/무관 프레임 가중치 억제. |
| **TransVCL & VCSL 베이스라인** | [alipay/VCSL](https://github.com/alipay/VCSL), CVPR 2022 / AAAI 2023 | **MIT** (코드는 MIT, 데이터셋은 학술 약관) | 프레임 유사도 행렬($N \times M$) 위 Transformer/DP 정렬. 특징 추출 제외 정렬 자체는 ms 단위(짧은 쌍), 긴 영상은 $O(NM)$ 메모리 | 경량 정렬 헤드 (~수 MB) + 별도 프레임 특징 필요 | 비선형 배속·드리프트·다중 삽입 클립의 정밀 구간 탐지 | VCSL·VCDB 대규모 검증. **아이디어:** 단일 오프셋 버킷 대신 유사도 행렬 위 국소 연속 대각선 탐지(Hough/DP). |
| **DINOv2 (ViT-S/14)** | [facebookresearch/dinov2](https://github.com/facebookresearch/dinov2), TMLR 2024 | **Apache-2.0** | ~6 GMACs @224², CPU ~20~35 ms/frame (추정) | 22.1M (~88 MB FP32) | 시점 변화·회전·시맨틱 유사 | **부적합(기각):** DISC21 µAP 32.2 수준으로 복사본 특화 모델보다 낮고, **같은 배경·같은 인물 오탐을 오히려 악화**시킴. |
| **FFmpeg `signature` (MPEG-7)** | FFmpeg `vf_signature.c` | **GPL v2+** (**직접 사용 불가 — 번들 FFmpeg LGPL 위반**) | FFmpeg 필터 파이프라인 내장 (CPU 저비용) | 학습 모델 없음 | 재인코딩·해상도·프레임레이트·밝기 변경 | ISO/IEC 15938 표준. **라이선스상 사용 불가**, Coarse/Fine 계층 구조 아이디어만 참고. |
| **오디오 지문 (Chromaprint / Audfprint / Dejavu)** | [acoustid/chromaprint](https://github.com/acoustid/chromaprint), [dpwe/audfprint](https://github.com/dpwe/audfprint), [worldveil/dejavu](https://github.com/worldveil/dejavu) | Chromaprint **LGPL-2.1** (FFmpeg FFT 사용 시; FFTW3 금지), Audfprint/Dejavu **MIT** | 파일당 디코드 + FFT 약 **+0.15초/파일** (`rejected-attempts.md:33`) | 무모델. Shazam 피크 쌍 또는 32-bit sub-fingerprint (~1 KB/분) | **PiP·극심한 크롭·회전·자막 바·어두운 화면**에서 시각이 완전히 망가져도 오디오가 같으면 검출 | `rejected-attempts.md:24`에서 **시각 확정 게이트 통과 조건** 하에 recall 이득 0으로 보류됨. 단, 이는 26파일 합성 톤 기준이며 **실제 뉴스/게임(VCSL)의 시각 미탐 구제 또는 같은 배경 오탐 Veto(오디오 완전 불일치 거부)**로는 미검증. |
| **기존 OSS 중복 도구 (`czkawka`, `videohash`, `video-simili`)** | `qarmin/czkawka`, `akamhy/videohash`, `theophanemayaud/video-simili-duplicate-cleaner` | `czkawka_core` **MIT** (GUI GPL-3.0), `videohash` **MIT**, `video-simili` **GPL-3.0** | `czkawka`/`video-simili`: 파일당 수 장 키프레임 pHash/dHash(매우 빠름). `videohash`: 1fps 콜라주 64-bit 해시 | 무모델 | 동일/단순 재인코딩 전체 중복 | **부분 클립·크롭·배경 오탐에 취약.** dupesift의 현행 1초 격자+크롭+미러+부분 정렬 파이프라인이 정확도 면에서 이미 크게 앞섬. |

---

## 4. 과적합 점검 및 평가 프로토콜 (Overfitting Check & Evaluation Protocol)

### 4.1 현재 코퍼스에 맞춰진 임계값·규칙 목록

코드와 주석에서 **합성 코퍼스(`normal`, `hard`, `corpus_scattered`) 및 소규모 `VCSL`/`FIVR` 숫자에 직접 맞춰 튜닝된 사실이 명시된 파라미터**는 다음과 같다:

1. **`near` 장면 일치율 하한 (`NEAR_MIN_SCENE_COVERAGE_PCT = 20`, `near.rs:748-750`):**
   - 주석: *"합성 코퍼스에서 정답 near 쌍의 최저값은 31%, 같은 채움 화면이 대부분인 서로 다른 영상은 11%였다(`near_verify_probe`). 그 사이에서 정답 쪽 여유를 더 둔다."*
   - **과적합 위험:** `hard-neg` 같은 고정 배경 영상은 20%를 쉽게 넘겨 45쌍 오탐을 유발(`near-align-2026-11.md`).
2. **`near` 앞뒤 제외 비율 (`NEAR_INTRO_OUTRO_PCT = 20`, `near.rs:741-743`):**
   - 주석: *"24분 회차의 오프닝·엔딩(각 약 1.5분)과 오프닝 앞 짧은 도입부까지 덮는다."*
   - **과적합 위험:** 30초~2분짜리 짧은 클립이나 콜드 오픈이 긴 영상에는 비현실적.
3. **`near` 크롭 거리·일치율 (`NEAR_CROP_MAX_DISTANCE = 10`, `NEAR_CROP_MIN_SCENE_COVERAGE_PCT = 50`, `near.rs:866-871`):**
   - 주석: *"합성 코퍼스에서 6~10, 무관한 쌍은 12 이상... 크롭 사본은 81~89%, 무관한 쌍은 7% 이하였다."*
4. **`partial` 설명 비율 & 연속 누락 상한 (`min_explained_x1000 = 380`, `max_missed_scenes = 12`, `partial.rs:206-216`):**
   - 주석: *"Recalibrated on the union... 380 ‰ with 12 missed keeps every corpus at 0 false positives (`corpus_scattered` 8 -> 0)... Neighbours: 15 missed adds a normal false positive, 10 missed or 400 ‰ lose 2-6 normal clips."*
   - **과적합 위험:** 12와 15 사이 단 3장면 차이에서 합성 코퍼스 FP 0과 Recall 2~6건 사이에 미세 조정됨. 실제 라이브러리에서는 장면 밀도가 다른 영상에 취약.
5. **`partial` 최소 겹침 10초 가드 (`covered < 10_000 && total >= 12_000 && covered * 1000 < total * 750`, `partial.rs:816-827`):**
   - 합성 매니페스트의 최소 클립 길이 10초 계약에 맞춤. **실제 데이터인 FIVR ND `kDhqq5io9tU`(12초, 겹침 5초) 1건을 탈락시키는 직접 원인.**
6. **`partial` 가운데 빈 정렬 판정 (`is_hollow`: `span * 3 / 5`, `partial.rs:246-258`):**
   - 주석: *"1/4은 부분 클립 정답 584 → 444쌍, 3/5는 566쌍이고 인트로·아웃로만 같은 회차의 빈 구간은 범위의 약 71%라 걸린다."*
7. **`partial` 인트로·아웃트로 위치·비율 (`INTRO_OUTRO_SPAN_PCT_X1000 = 370`, `span_position` 양 끝 1/3, `partial.rs:278-333`):**
   - 37%와 1/3 분할이 합성 시리즈 코퍼스에 맞춰져 있음.
8. **`whole` 연속 누락 상한 (`max_missed_scenes = 20`, `whole.rs:63-67, 78`):**
   - 주석: *"VCSL games pairs needed up to 20; 5 lost 2 of 118 pairs, 20 kept all with 0 false positives on normal, hard, VCSL."* — VCSL 2쌍을 살리기 위해 5에서 20으로 직접 상향됨.
9. **`partial` 최대 해밍 거리 (`DEFAULT_PARTIAL_MAX_DISTANCE = 10`, `dupesift-core/src/lib.rs:25-26`):**
   - 주석: *"(`partial_sweep`)"* — 합성 코퍼스 스윕으로 결정.
10. **저정보 AC 에너지 임계값 (`LOW_INFORMATION_AC_ENERGY_THRESHOLD = 30_000.0`, `tier1.rs:671`):**
    - 합성 어두운 영화/블랙 필러 기준으로 설정.

### 4.2 과적합 방지 평가 프로토콜 제안

임계값 하나를 바꿀 때마다 전체 코퍼스(튜닝 세트 겸 평가 세트)를 보고 숫자를 맞추는 현재 루프를 끊기 위해 4단계 프로토콜을 제안한다:

1. **개발(Dev) 세트와 홀드아웃(Held-out) 세트의 물리적 분리:**
   - **Dev 세트 (튜닝용):** `normal`, `hard`, `corpus_hard_neg`의 **50% 소스(원본 영화/인터뷰 단위 분할)** + `VCSL` 쿼리 셋 5개 + `FIVR` 쿼리 5개.
   - **Held-out 세트 (채택 게이트 전용 — 임계값 결정에 절대 사용 금지):**
     - `normal`/`hard`/`corpus_hard_neg`의 나머지 **50% 원본 소스** (원본이 다르면 클립/사본 변형도 완전히 분리됨 — **소스 단위 교차 검증, Source-Grouped Cross-Validation**).
     - `VCSL` 나머지 쿼리 셋 + `FIVR` 나머지 6개 쿼리.
     - **신규 외부 벤치마크 홀드아웃:** 아직 한 번도 파라미터 튜닝에 쓰지 않은 **VCDB (core 528 videos)** 또는 **VSC2022 공개 검증 셋 일부**를 1회성 최종 일반화 게이트로 보존.
2. **변형·실패 유형별 스트레스 분할(Slice Evaluation):**
   - 전체 평균 Recall(`99.3%`) 하나만 보면 소수 유형(편심 크롭·정적 배경·자막 바)의 붕괴가 가려진다.
   - `eval_precision` / `eval_real` 리포트에 **유형별 슬라이스**(`same_background_neg`, `series_intro_neg`, `heavy_subtitle`, `eccentric_crop`, `equal_len_reencode`, `subclip_10s`)를 고정 출력해 평균치 착시를 막는다.
3. **소스 기준 교차 검증 (Leave-One-Source-Out / K-Fold by Source):**
   - 현재 `corpus_hard_neg`처럼 10개 인물/스튜디오에서 파생된 88편은 같은 인물의 쌍이 많아 표본이 독립이 아니다. 임계값 경계 탐색 시 반드시 **원본 소스 ID 기준 K-fold(예: 5-fold)**를 적용해, 보지 못한 스튜디오/인물에 대한 최악 폴드(worst-fold) FP와 Recall을 보고한다.
4. **실사용자 리뷰 라벨(`review_decisions`) 활용 절차 (`plan.md:49` 연계):**
   - DB의 `review_decisions`(사용자가 "중복 아님" 또는 "삭제 확정"으로 판정한 쌍)는 가장 값진 실데이터지만, **시간·폴더 편향**이 강하다.
   - **운용 규칙:** (a) 사용자 DB 사본에서 `(file_a, file_b, decision, timestamp)`를 익명화(경로 해시만 유지, 실제 파일명/경로 저장소 반입 금지)해 추출하고, (b) **시간/클러스터 기준 분할**(초기 50% 리뷰 쌍은 원인 분석용, 최근 50% 또는 별도 폴더 클러스터는 검증용)로 누수를 막으며, (c) 회귀 방지용 **실사용 하드 네거티브 골든 셋**에 편입해 이후 모든 변경이 기존 사용자 오탐을 재발시키지 않는지 검사한다.

---

## 5. 순위별 권고안 (Ranked Recommendations)

채택 기준(**오탐 0 최우선 → 재현율 → 속도·자원**)과 과거 기각 이력(`rejected-attempts.md`)을 반영한 우선순위 권고다.

| 순위 | 권고 항목 | 기대 효과 (FP / Recall / 속도) | 구현·운영 비용 | 위험 및 주의점 | 채택 전 필수 측정 항목 |
|---:|---|---|---|---|---|
| **1** | **정적 배경·동일 인물 오탐 차단 게이트** (`same-background` 1순위 해결):<br>① `partial`·`near` 투표/검증에서 **프레임 내 정적 버스트니스 감쇠** (`Jégou 2009`: 연속 동일 `phash` 런 길이에 $\sqrt{n}$ 감쇠 또는 시차당 중복 제거)<br>② 이미 DB에 저장된 **`edge_hash` + `center_crop_phash` + `duration_ms` 비율**을 `near`/`partial` 2차 거부 게이트로 활성화(`near.rs`, `whole.rs:1911` shadow 해제)<br>③ `near` 전이 그룹(`DisjointSet`)의 **메도이드(대표본) 중심 재검증(Star-Verification)**으로 체인 말단 오탐 분리 | • **FP:** `corpus_hard_neg` 오탐(Near 39~45, Partial 31) 대폭 감소 목표<br>• **Recall:** 기존 `normal`/`hard`/`VCSL`/`FIVR` 유지<br>• **속도/자원:** `edge_hash`·`center_crop_phash`는 이미 디코드 시 추출·저장되므로 **디코드 비용 0, 지문 형식(`FORMAT_VERSION=1`) 변경 불필요** | **낮음~중간.** 매칭 로직(`near.rs`, `partial.rs`)과 파생 색인 버전만 상향 (`rebuild` 불필요). | 크롭 사본은 전체 `edge_hash`가 멀 수 있으므로 `center_crop_phash`와 OR 보완 설계 필요.(`near-align`처럼 `max()` 비대칭으로 크롭 recall을 깎지 않도록 주의). | `near_verify_probe`로 50% Dev 폴드에서 `(edge_dist, center_dist, run_len, duration_ratio)` 분포 확인 후, Held-out 50% 폴드 + VCSL/FIVR에서 FP 0·Recall 무회귀 확인. |
| **2** | **`whole`↔`partial` 동일 장면 수 사각지대 해소 + `EXACT` 쌍둥이 그룹 전파**:<br>① `partial/durable.rs:116`의 `Ordering::Equal => return votes` 제거(최소 `whole`을 통과하지 못한 동일 장면 수 쌍만 `partial` 허용, 단 `file_a < file_b` 대칭 1회만 비교)<br>② `EXACT` 그룹 내 대표본이 `POSSIBLE` 매칭을 얻으면 동일 `EXACT` 그룹 멤버도 그룹 관계에 반영(또는 `eval_real`·클러스터 계약 정비) | • **FP:** 0 유지 (`partial`의 기존 정렬/설명률 게이트 그대로 적용)<br>• **Recall:** **VCSL +6쌍** 즉시 회수 (`Games` 2쌍 + `Variety show PiP` 4쌍 → 120→**126/151, 83.4%** 예상, 추정)<br>• **속도:** 동일 장면 수 쌍만 추가되므로 전체 매칭 시간 영향 $< 1\%$ (추정) | **매우 낮음.** 지문 형식·DB 스키마 변경 없음. | `partial`에서 `a.len() == b.len()` 양방향 중복 비교 시 2배 작업 방지(`id_a < id_b` 가드 필수). | `eval_real` VCSL/FIVR 및 `normal`/`hard`/`corpus_hard_neg`에서 FP 0 유지와 VCSL +6쌍 회수 실측. |
| **3** | **상단 75% 뷰 (Lower-Third Exclusion View) + vPDQ식 프레임 품질 가중**:<br>뉴스 하단 25~30% 자막 바·스트리머 하단 오버레이를 피하는 **활성 영역 상단 75% pHash 뷰 1개** 추가 및 `vPDQ`식 프레임별 분산/품질 점수 도입 (`FORMAT_VERSION` 2 검토) | • **FP:** 저품질 프레임 가중 하락으로 우연 일치 감소<br>• **Recall:** **VCSL News (현재 3/20) 대폭 개선** 및 자막/오버레이 크롭 구제<br>• **속도/자원:** 장면당 8바이트(미러 포함 16B) 증가 → `TIER2_BUDGET_BYTES` 내 수용 가능, 디코드 재사용으로 CPU 추가 $< 2\%$ (추정) | **높음 (`FORMAT_VERSION` 2 승격 + 전체 `rebuild` 필요).** | 뷰가 1개 늘어나므로 우연 일치 오탐을 막기 위해 반드시 **동일 뷰 내부 일관성(`verify_alignment`)** 안에서만 인정해야 함. | 코드 반영 전 `crop_view_probe`로 기존 DB/원본에서 상단 75% 뷰 단독 시뮬레이션: VCSL News 17쌍 회수 수 vs VCSL 315 음성·`hard-neg` FP 0 검증. |
| **4** | **SSCD / RDCD 출처 검증(Provenance) 재벤치마크 + VSC2022 Score Normalization**:<br>기존 `sscd_rescue-v2.md`의 차단 사유(319개 캐시 provenance 부재)를 해소하고, `SSCD-R50` vs `RDCD-EN-B0`에 **VSC2022 배경 점수 정규화**를 붙여 유휴 시간(선택형 2차 구제) 후보로서 실제 비용·정확도 확정 | • **FP:** VSC2022 Score Norm으로 정적 배경/어두운 프레임 코사인 0.9+ 오탐 억제 기대<br>• **Recall:** News/Games/PiP 등 pHash 한계 영역 구제 가능성 검증<br>• **속도:** 전수 스캔 제외, 유휴/후처리 전용 (추정 5~40 ms/frame) | **중간 (연구·측정 트랙).** ONNX Runtime + ~19~100 MB 모델. | `corpus_hard_neg`(같은 배경)에서 학습 임베딩(특히 SSCD)이 배경에 반응해 오탐을 내는지 아직 미검증. | (1) 메타데이터 포함 신규 추출, (2) 5600G CPU Cold 시간(ms/frame, RSS) 실측, (3) `corpus_hard_neg` + VCSL/FIVR held-out FP 0 확인 전까지 제품 통합 보류. |
| **5** | **FIVR DS형 서브클립(Sub-segment Sharing) 제품 경계 재정의 및 선택적 모드 분리**:<br>"긴 두 영상이 10~20초짜리 클립 1개만 공유하는 경우(FIVR DS)"를 제품이 찾아야 하는지(모음집/뉴스 자료화면 탐지) 아니면 삭제 대상 중복이 아니므로 경계 밖인지(`plan.md` 명시) 결정. 도입 시 `min_explained` 대신 **엄격한 연속 일치(`missed == 0`, 거리 $\le 6$, 연속 $\ge 15\text{s}$)** 별도 트랙으로만 허용 | • **FP:** 일반 완화 시 공통 인트로 오탐 폭증 위험(`idea-scan` A2-2)<br>• **Recall:** FIVR DS(5/34) 및 모음집 매칭 가능 | **낮음~중간.** | 오프닝/엔딩·같은 배경 오탐과 정면 충돌하므로, 1순위 정적 배경 게이트 완성 전에는 열지 않음. | `corpus_scattered` + `corpus_hard_neg` + TV 시리즈 다회차에서 오탐 0 확인 후, 별도 UI 신뢰도/뱃지 분리 여부 결정. |

---

## 6. 요약 결론

1. 현재 dupesift의 **진짜 사각지대**는 합성 코퍼스가 가린 두 축에 있다: (a) **오탐 측**의 고정 배경·동일 인물 영상(보조 신호 `edge_hash`/`center_crop_phash`가 이미 DB에 있으나 미사용, 정적 프레임 버스트니스 미감쇠), (b) **재현율 측**의 하단 자막 바/편심 크롭(VCSL News 17/20 미탐), 동일 장면 수 경계 균열(VCSL Games 2쌍), `EXACT` 쌍둥이 미전파(VCSL PiP 4쌍).
2. **`FORMAT_VERSION` 변경이나 무거운 딥러닝 모델 없이도** 권고 1·2번만으로 오탐을 크게 줄이면서 VCSL Recall을 ~83%대로 끌어올릴 수 있는 여지가 실측 DB에서 확인되었다.
3. 이후 상단 75% 뷰(권고 3)나 SSCD/RDCD(권고 4)는 반드시 **소스 단위 50/50 Dev/Held-out 분할 및 외부 홀드아웃(VCDB 등)** 프로토콜을 먼저 세운 뒤 채택 여부를 판정해야 코퍼스 과적합을 반복하지 않는다.
