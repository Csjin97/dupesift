# 멀티모달(영상+오디오) 결합 및 다단계 후보 검색 아키텍처 설계 검토 (2026-11)

- **작성일:** 2026-11-17
- **작성 브랜치:** `agy/multimodal-design` (기준: 로컬 `main` `28697f8`)
- **검토 대상:** [docs/plan.md](../plan.md) 3·4번 항목, [docs/research/recall-diag-2026-11.md](recall-diag-2026-11.md), vault `03-Benchmarks/2026-11-Archive-SSCD-And-Real-Datasets` (former docs/research/sscd-rescue-v2.md @ f45964e, sscd-license-mit.md @ 703d3aa), 기준선 v2·letterbox format 2([phash-baselines](phash-baselines-2026-11.md)), 오디오 기준선·거부권 측정([audio-veto-frame-quality](audio-veto-frame-quality-2026-11.md) 9절), Obsidian 노트 `dupesift/03-Benchmarks/2026-11-Same-Background-FP-and-Audio-Veto`
- **참고 문헌 및 실제 시스템:**
  1. Wang et al., *Transformer-based audio-visual features for video copy detection*, JKSUCIS 2026 (`s44443-026-00578-w`)
  2. Wang et al., *MLT-Dedup: Efficient Large-Scale Online Video Deduplication via Multi-Level Representations and Spatial-Temporal Matching*, KDD 2026 (TikTok)
  3. Hu et al., *A Review of Partial Video Copy Detection: Technical Advances, Evaluation Frameworks, and Future Trends*, IEEE Access 2026 (`10.1109/ACCESS.2026.3707321`)
  4. Pizzi et al., *A Self-Supervised Descriptor for Image Copy Detection* (SSCD), CVPR 2022 & Meta AI VSC2022 / DVSC23 (Score Normalization, `VSC22-Submission` WeChat CV 1st / LINE 3rd)
  5. Kim et al., *RDCD: Relational Self-Supervised Distillation with Compact Descriptors*, WACV 2025
  6. Kordopatis-Zilos et al., *ViSiL* (ICCV 2019) & *DnS: Distill-and-Select* (IJCV 2022); He et al., *TransVCL* (AAAI 2023); Lu et al., *RTR* (ECCV 2024)
  7. Meta ThreatExchange (`PDQ`, `vPDQ`, `TMK+PDQF`) & YouTube Content ID 아키텍처
- **성격:** 독립 설계 검토 보고서 (제품 코드 수정 없음)

---

## 1. 문제 정의 및 핵심 제약 조건 (완화된 제약 반영)

`codex/audio-veto`(`c326ff0`)에서 오디오 거부권(Veto)이 합성 오탐 27건 중 단 1건도 제거하지 못해 기각된 후, [docs/plan.md](../plan.md) 4번은 오디오를 **보완적 재현율(Recall) 결합 신호**로 방향 전환하였다. 최신 기준선 v2(`8db8711`) 및 `format2`(`27ab989`)의 잔여 미탐(`VCSL News 15/20`, `Animation 6/28`, `FIVR ND 1/7`, `FIVR DS 29/34`, `Paul_Vixie letterbox 4건`)을 해결하기 위해 멀티모달(영상+오디오) 융합과 다단계 후보 검색 구조로의 진화를 검토한다.

본 설계는 **최소화된 하드 제약**만 고정하고, 기존 구현 관성(CPU 전용, 무모델, 현행 LSH 구조 고수)은 비용 대 효과가 입증되면 **교체·확장 가능(negotiable)**한 것으로 본다:

| 구분 | 제약 조건 | 비고 |
| :--- | :--- | :--- |
| **하드 제약 (불변)** | 1. **완전 로컬·오프라인 실행** (런타임 네트워크 호출 불가)<br>2. **MIT 배포 호환 라이선스** (번들 내 GPL 불가, 모델 가중치의 비상업/NC 조항 배제)<br>3. **측정 기반 채택 순서:** **오탐(FP) → 정확도(Recall) → 속도 → 자원** | Windows/Linux 지원, 1만~3만 파일(NAS/Unraid 포함), 결정성/버전 게이트(`FORMAT_VERSION` 및 파생 색인 키) 유지 |
| **협상 가능 (비용 대비 채택)** | • **선택적 GPU 가속:** ONNX Runtime (`ort` crate, MIT)의 DirectML(Windows DX12)·CUDA·OpenVINO 활용 및 CPU 폴백<br>• **학습된 시각/오디오 임베딩:** SSCD, RDCD, 경량 log-Mel CNN 등<br>• **파이프라인 재설계:** 다단계(Clip-level + Frame-level) 색인 및 유사도 행렬 기반 정렬 도입<br>• **신규 의존성 및 `FORMAT_VERSION` 승격** | 단, GPU 없는 NAS/Unraid·구형 PC(예: GT 640)에서도 CPU 단독 또는 선택적 가속 모드로 실용적인 시간 내 완료되어야 함 |

---

## 2. 문헌 및 실제 시스템 전이 가능성 분석 (Transferability Assessment)

### 2.1 제공된 핵심 논문 3편

| 논문 | dupesift로 **전이되는 핵심 통찰** | dupesift에 **전이 불가능 / 기각할 요소** |
| :--- | :--- | :--- |
| **Wang et al.**<br>(JKSUCIS 2026) | • **상보적 시너지 실증:** VCSL 세그먼트 F1이 시각 단독 `48.23%`, 청각 단독 `19.82%`에서 결합 시 `65.98%`로 급등(VCDB `66.03% / 23.15% → 75.12%`). 오디오 단독은 약하지만 시각 훼손 시 강력한 보완 신호.<br>• **1초 동기 단위:** 1fps 프레임과 1초 오디오 윈도우 정렬.<br>• **비동기 실패 분석(4.3절):** `variety show`에서 A/V 비동기(립싱크 불일치·배경음 삽입)로 TN 대비 F1이 `-5.28p` 하락 → **±2s 시차 허용** 및 가산적 융합 필수. | • `ResNet-152 + ResNeXt-101` (4096-d) + `ResDAVEnet` (4096-d) + $O(N^2)$ `VAFT` Cross-Attention: 검색 색인 없이 전 쌍 연산, RTX 3090 전제.<br>• `ISM` 소형 구간 탐지기: VCSL FAR을 `1.15% → 3.79%`로 3배 악화(Precision `71.9% → 64.9%`) → FP 우선 원칙 위반.<br>• VCDB/VCSL 80% 지도 학습 의존. |
| **MLT-Dedup**<br>(KDD 2026, TikTok) | • **2계층 저장·검색 분리(ML-VE + On-Demand Matching):** 성긴 클립 단위 임베딩만 인메모리 ANN 색인(HNSW)에 올려 **인덱스 수용량 5배 확대**, 밀집 프레임 단위 임베딩은 **디스크에 두고 Top-K 후보에만 로드**.<br>• **차분 특징($\Delta f_t$):** 프레임 간 변화량을 함께 매칭해 스티커/워터마크 오버레이 Recall **+9.13p**, 배속 변형 **+11.96p** 향상.<br>• **겹침 비율 정책:** 클립 길이 대비 설명 비율 기준(dupesift `min_explained`와 일치). | • `Swin-Large` + `Perceiver Resampler` + `7M` 이미지 내면 증류(KD) 학습 + 대규모 GPU 서버 HNSW 클러스터 + `Deep-Sim`/`YOLOX-s` 640×640 2D 탐지기. |
| **Hu et al. Review**<br>(IEEE Access 2026) | • **Coarse-to-Fine + LSH + 시간 대각 정렬**의 대규모 아키텍처 타당성.<br>• 공간 DCT 지문의 복합 오버레이(티커+로고+크롭) 취약성과, 시맨틱 심층 표현의 **Content-Structure Entanglement**(유사 배경/인물 혼동 → 우리 `same_background_neg`) 진단. | • `3D-CNN` / `ViViT` / `LLM-VLM` 자연어 시맨틱 기술 정합: 로컬 지연 및 `same_background_neg` 오탐 악화. |

### 2.2 추가 문헌 및 실제 대규모 시스템 (VSC2022/DVSC23, Meta, YouTube)

1. **Meta VSC2022 / DVSC23 (`Pizzi et al.`, 1위 `WeChat CV`, 3위 `LINE`)**:
   - **핵심 교훈 — Score Normalization & Negative Embedding Subtraction:** VSC2022 공식 `SSCD` 베이스라인은 순수 코사인 유사도만 쓰면 **Hubness 문제**(검은 화면, 단조로운 배경, 정지 스튜디오가 수많은 무관 쿼리와 0.9+로 매칭됨)로 Descriptor $\mu AP$가 `0.4754`에 머무르나, 배경 분포 기반 **Score Normalization** 적용 시 `0.6499`(+17.5%p)로 도약한다. 1위 팀(`FeipengMa6/VSC22-Submission`: Descriptor `0.8717`, Matching `0.9153` $\mu AP$)과 `ISC21` 1위(`lyakaap`)는 여기에 **하드 네거티브 임베딩 차감(Negative Embedding Subtraction)**과 **시각 편집 탐지(VED) + 프레임 시퀀스 정렬(SAM)**을 결합했다.
   - **dupesift 시사점:** dupesift가 `RDCD`/`SSCD` 등 학습 임베딩을 도입할 경우, 원시 코사인 유사도를 그대로 쓰면 `same_background_neg` 오탐이 폭증할 수 있다. 오프라인에서도 **사용자 라이브러리 자체의 빈출 배경 통계(또는 소형 내장 배경 뱅크)를 이용한 Score Normalization / Negative Subtraction**이 필수 안전장치다.
2. **SSCD (CVPR 2022, MIT) & RDCD (WACV 2025, MIT) & DnS (`Distill-and-Select`, IJCV 2022, Apache-2.0)**:
   - `SSCD`(`sscd_disc_mixup` / `sscd_imagenet_mixup`, ResNet-50, 512-d, ~100 MB FP32)와 `RDCD`(EfficientNet-B0 증류, 4.8M, ~19 MB FP32, 0.83 GFLOPs — SSCD의 1/10 연산)는 모두 **MIT 라이선스**로 상업/재배포가 자유롭다. (`sscd_imagenet_mixup`은 ImageNet-1K만 사용해 DISC21 데이터셋 약관 우려도 원천 배제).
   - `DnS`의 **Student 필터 → Selective Teacher 재검증** 패턴은 dupesift의 "1차 pHash 빠른 처리 → 미검출/저신뢰 영역만 학습 임베딩 추출·검증"이라는 **연쇄(Cascade) 아키텍처**로 이식 가능하다.
3. **Meta ThreatExchange (`PDQ` / `vPDQ` / `TMK+PDQF`, BSD-3-Clause) & YouTube Content ID**:
   - `vPDQ`의 **프레임 품질 점수(0~100)**는 dupesift의 단순 AC 에너지 임계값(`30000`)보다 정교하게 저정보/단조로움을 걸러낼 아이디어를 제공한다.
   - `TMK+PDQF`의 2단계(1 KB 전역 푸리에 프리픽스 필터 → 전체 커널 정밀 비교) 및 `YouTube Content ID`의 **이중 트랙(오디오 스펙트럼+비디오 시공간) 병렬 역색인 + 신뢰도 계층 분리**는 "오디오+비디오를 후보 단계에서 독립 회수한 뒤 검증 단계에서 결합"하는 설계의 산업계 정본이다.
4. **학습 기반 오디오 지문(`Neural Audio FP`, `GraFPrint`, `BYOL-A`, `AST`) 및 라이선스 주의**:
   - 학계 대표 신경망 오디오 지문인 `mimbres/neural-audio-fp` (ICASSP 2021)나 `neural-music-fp` (AGPLv3), `GraFPrint` (ICASSP 2025, CC-BY) 등은 **AGPLv3·연구용 라이선스가 혼재**하여 MIT 배포 제품에 그대로 번들할 수 없다.
   - 반면 `BYOL-A` (`nttcslab/byol-a`, 64×96 log-Mel CNN `AudioNTT2020`, 512~2048-d, MIT 계열 구현)나 MIT/Apache-2.0 오디오 백본을 ONNX(`ort` crate MIT/Apache-2.0)로 직접 구성·가중치 감사할 경우 라이선스 호환이 가능하다.

---

## 3. dupesift 아키텍처 진화 옵션 비교

제약이 완화된 조건에서, dupesift의 진화 축은 **(A) 2차 시각 서술자 도입 방식**, **(B) 오디오 특징 표현**, **(C) 다단계 후보 검색 구조**, **(D) 모달리티 융합 위치**의 조합으로 설계할 수 있다.

### 3.1 시각 파이프라인 진화 옵션 (Visual Axis)

| 옵션 | 구성 및 동작 | 장점 | 단점 및 리스크 | 비용 (3만 파일 / 파일당) |
| :--- | :--- | :--- | :--- | :--- |
| **V0. 현행 pHash + 다중 크롭** | 64-bit pHash (`full`, `crop85`, `crop70`, `MIR4`) | 0 MB 모델, 최고 속도, 결정성 완벽 | 뉴스 티커/상단 로고 복합 훼손(`VCSL News 15/20`), 구석 PiP, 회전/30%+ 줌 실패 | 56 B/scene, ~10–15 KB/파일 |
| **V1. pHash + 0-Byte LSH 완화 + `vPDQ` 품질/사분면** | `partial/lsh.rs` 24→16/18-bit 또는 시간 창 키 + 상단75%/4사분면 pHash | 모델 의존성 0, CPU 부담 경미 | 색보정·심한 블러·회전·소형 PiP에는 여전히 DCT 한계 (참고: `recall-diag`에서 상단 75% 단독은 뉴스 상단 로고 때문에 0건 회수) | +16~32 B/scene (FORMAT 승격), 매칭 후보 증가 |
| **V2-Cascade. pHash 1차 + 선택적 SSL 임베딩 구제 (`RDCD`/`SSCD`)** | 1) pHash로 전체/명확한 사본(약 80~95%) 즉시 처리<br>2) **미매칭 파일 또는 오디오/저신뢰 후보에만** 1fps `RDCD`(19 MB) 또는 `SSCD`(INT8/FP16) 추출·매칭 (DnS 패턴) | **CPU 부담 80%+ 절감**, 기존 pHash 정확도 보존, 뉴스 티커·PiP·강한 크롭·색보정 돌파 | 2패스 디코드 가능성(1차 통과 안 된 파일만 2차 디코드 시 I/O 추가) | GPU(DirectML) ~1–3 ms/f, CPU(`RDCD`) ~5–10 ms/f.<br>임베딩 128-d int8 @1Hz ≈ 128 B/s |
| **V2-FirstClass. 1차 pHash + 1fps SSL 프레임 임베딩 동시 추출** | 단일 FFmpeg 디코드 패스에서 1초 프레임마다 pHash와 `RDCD`/`SSCD` 임베딩 동시 추출 (ONNX Runtime CPU/DirectML) | **단일 디코드 I/O**(NAS 유리), 모든 파일에 1급 서술자 구비, **MLT-Dedup식 성긴 풀링 색인 + 밀집 검증** 직접 지원 | 모든 파일 추론 CPU/GPU 비용, DB 크기 대폭 증가, `Score Normalization` 미적용 시 `same_background_neg` 오탐 위험 | 128-d int8 @1Hz = 38 KB/5분(3만 파일 **~1.1 GB**); 64-d int8 = **~550 MB**. |

### 3.2 오디오 특징 표현 옵션 (Audio Axis)

| 옵션 | 방식 & 모델 크기 | 라이선스 | 음성/뉴스 성능 vs 음악 | 비용 (CPU / DB / I/O) |
| :--- | :--- | :--- | :--- | :--- |
| **A1. 번들 Chromaprint (`AUD2`)** | FFmpeg `--enable-chromaprint`, 32-bit `u32` (~8.08 words/s). 모델 **0 MB** | **LGPL-2.1+** (번들 FFmpeg 내장) | 음악/BGM 최강, **뉴스 발화 약함**(VCSL TP 중앙값 0.637) | 0.67–1.88 s(cold), 0.15–0.60 s(warm); ~40.4 B/s (3만 파일 ~218 MB) |
| **A2. 순수 Rust 대역 에너지 차분 해시** | 11kHz PCM → 33-band Bark/Mel 로그 에너지 시간·주파수 차분 32-bit 해시. 모델 **0 MB** | **MIT** | 음악 + **음성/현장음 과도 응답**에 A1보다 유리(추정) | A1과 동일 I/O, CPU 수 ms; ~32 B/s |
| **A3. 경량 Log-Mel CNN 임베딩 (`AudioNTT`/`BYOL-A` 계열, ONNX)** | 1024-pt FFT → 40–64 log-Mel → 1D/2D 경량 CNN, 1초당 64-d int8. 모델 **5–15 MB** (+ `ort` 런타임 ~15–30 MB) | **MIT / Apache-2.0** (가중치 감사 필수) | **음성·잡음·압축·음고 미세 변화에 최고 천장** | CPU ~10–30 ms/초 오디오 (또는 DirectML GPU), 64 B/s (3만 파일 ~345 MB) |

### 3.3 다단계(Multi-Level) 후보 검색 및 모달리티 융합 구조

#### 왜 다단계 분리가 필수적인가?
1. **현행 pHash LSH의 거리 병목:** `partial/lsh.rs` (`KEY_BITS=24`, `TABLES=32`, `MIN_VOTES=4`)는 해밍 거리 $d=14$에서 장면당 충돌 확률이 **6.8%**, $d=16$에서는 **2.4%**로 급락한다. 자막 티커나 저밀도 컷(`Paul_Vixie` 2~3장면, `cc5f7793` 47장면)은 Stage 2 임계값을 낮춰도 **Stage 1 자체가 후보를 잃는다.**
2. **학습 임베딩 도입 시 RAM 한계:** 3만 파일(평균 5분 = 300초)의 1fps 128-d int8 프레임 임베딩을 전부 RAM에 올리면 **~1.15 GB** 이상이며 512-d f32면 **~18 GB**로 로컬 PC/NAS에서 불가능하다. **MLT-Dedup의 2계층 분리** 없이는 학습 임베딩을 1~3만 파일에 확장할 수 없다.

#### 권장 아키텍처: 2-Level Multimodal Pipeline

```text
[Level 1: 성긴 클립/윈도우 단위 인메모리 색인 (OR 합집합 후보 회수)]
  ├─ Route V-Hash : 현행 24-bit×32 scene LSH (+ 짧은/저밀도 파일용 16-bit 완화 LSH 또는 윈도우 시퀀스 키)
  ├─ Route V-SSL  : (선택/도입 시) 8~16초 풀링된 64~128-d int8/binary 클립 벡터 HNSW/IVF (~50–150 MB @ 30k 파일)
  └─ Route A-Coarse: (오디오 활성 시) 4초 윈도우당 1~2개 24/32-bit 오디오 키 역색인 (~10–20 MB @ 30k 파일)
         │
         ▼  합집합 후보 풀: (file_a, file_b, offset_hint) + Top-K / 빈도 캡
[Level 2: 디스크(SQLite) 온디맨드 로드 → 1초 단위 멀티모달 유사도 맵 & 정밀 검증]
  1) 시각 단독 고속 패스: 현행 Tier-2 pHash 정렬 (거리≤10, sameview=1) → 통과 시 즉시 확정
  2) 보완 멀티모달 유사도 맵 패스 (미통과 후보 또는 저신뢰 후보):
     • SQLite에서 후보 쌍의 밀집 1fps 시각 서술자(Tier-2 pHash 및/또는 RDCD/SSCD + Score Norm)와 오디오(AUD2/Log-Mel)를 온디맨드 로드
     • 1초 격자 위 시간 정렬(±2s A/V 비동기 창 탐색 + 1D 시간 대각선 투표 또는 경량 DP) 수행
     • [융합 판정 규칙]
       - 시각 Score-Norm 임베딩 + 시간 차분(Δf_t)이 엄격 기준 통과 → 수락 (무음·더빙 보존)
       - 시각 단독 미달 & 강한 오디오 구간 일치(S_audio ≥ T_high, 유효 ≥ 10s 또는 단편 ≥ 5s) → O_audio ± 2s 내 완화된 시각 바닥선 충족 시 수락
       - 오디오 단독 수락 절대 금지 / `is_intro_outro` · `is_hollow` 가드 필수 유지
```

---

## 4. 미탐 분해 기준 기대 이득 · 비용 · 오탐(FP) 리스크

### 4.1 아키텍처별 예상 회수 상한 (기준선 v2 / format2 잔여 미탐 기준, 추정 포함)

기준선 v2(`8db8711`) 및 `format2`(`27ab989`)의 `recall_diag` 실측 잔여 미탐:
- **합성 v2:** Dup 0/689, Clip 4/180 (`Paul_Vixie letterbox40/60` vs `clip`, Stage 1 `min_dist=14..16`, 모두 오디오 보존)
- **VCSL (129/151, 잔여 22쌍):** News 15/20 (Stage 1 11, Stage 2 2, Stage 3 1, 기타 1), Animation 6/28 (Stage 2 3, Stage 1 1, Stage 3 1, 기타 1), Music videos 1/1 (`min_dist=16`)
- **FIVR:** ND 1/7 (`V_QD1cKljf0↔kDhqq5io9tU`, `minD=6` on `crop85` / `min_dist=12` on `full`, `5s < 10s guard` on 12s), DS 29/34 (Stage 1 27, Stage 2 1, Stage 3 1)

| 구성 진화 | 합성 Clip (176/180) | VCSL (129/151 = 85.4%) | FIVR ND (6/7) | FIVR DS (5/34) | 근거 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **경로 1: pHash + Chromaprint(`AUD2`) 결합** | **179~180/180** (+3~4) | **135~142/151** (89~94%, News +3~8, Anim +2~4, Music +1) *(추정)* | **7/7** (+1, 오디오 조건부 10s guard 예외 시) | **6~9/34** (+1~4) | 뉴스 보이스오버 교체 및 저밀도 발화에서 Chromaprint 변별력 한계 존재 |
| **경로 2: pHash + 학습 SSL 시각(`RDCD`/`SSCD` + Score Norm) + Chromaprint/Audio CNN** | **180/180** (+4) | **144~149/151** (95~98%+) *(추정)* | **7/7** (+1) | **10~20/34** (목표 정책 허용 범위 내) | `sscd-rescue-v2.md` 과거 시뮬레이션에서도 SSCD 단독만으로 VCSL +17(News +7) & FIVR ND 6/7(3→6) 달성; Score Norm + Audio 결합 시 News 티커/PiP/더빙 동시 정복 |

### 4.2 비용 및 라이선스 종합 비교

| 항목 | 경로 1 (`pHash` + `AUD2` Chromaprint) | 경로 2-A (`pHash` → Cascade `RDCD` 19MB + `AUD2`) | 경로 2-B (`pHash` + 1st-class `RDCD`/`SSCD` + Audio CNN) |
| :--- | :--- | :--- | :--- |
| **모델/런타임 크기** | **0 MB** | `RDCD` ONNX INT8 **~5–10 MB** (FP32 19 MB) + `ort` **~15–30 MB** | 모델 **10–35 MB** + `ort` **~15–30 MB** |
| **라이선스** | MIT + FFmpeg LGPL-2.1 | MIT (`RDCD`·`ort`) + FFmpeg LGPL-2.1 | MIT (`RDCD`/`SSCD`·`ort`) + 오디오 모델 감사 필수 |
| **추출 속도(파일당)** | 시각 + **0.67–1.88 s(cold)** 오디오 순차 읽기 (NAS I/O ×2 주의) | 대부분 pHash만; 미매칭/후보 파일만 `RDCD` (CPU ~0.3–0.6 s/분, DirectML GPU ~0.06–0.18 s/분) + 선택 오디오 | 단일 디코드 패스 시 I/O 최적, 전 파일 추론 CPU ~0.5–1.5 s/분 (GPU 시 ~0.1–0.3 s/분) |
| **DB 용량 (3만 파일×5분)** | 시각 ~300 MB + `AUD2` **~360 MB** | 시각 ~300 MB + 후보분 `RDCD` + `AUD2` | 시각 + `RDCD` 128d int8 (~1.1 GB) + 오디오 (~300 MB) |
| **인메모리 색인 RAM** | ~50–80 MB (시각 LSH + 성긴 오디오 키) | Level 1 풀링 클립 키 **~80–150 MB** | Level 1 풀링 클립 키 **~100–200 MB** |

### 4.3 오탐(FP) 핵심 리스크와 필수 방어선

1. **학습 임베딩의 정지/단조/동일 배경 Hubness 폭증 (`same_background_neg` 23/243):**
   - VSC2022 5.4절 및 `accuracy-survey-2026-11.md`에서 확인되었듯 `SSCD`·`RDCD`는 검은 화면이나 동일 스튜디오 배경에서 코사인 `0.9+`를 반환한다.
   - **방어선:** (a) **Score Normalization / Negative Embedding Subtraction**(라이브러리 내 빈출 프레임 또는 내장 소형 배경 뱅크 대비 정규화) 필수 적용, (b) **MLT-Dedup식 시간 차분($\Delta f_t$) 또는 저모션/정지 프레임 억제**, (c) 기존 `LOW_INFORMATION_AC_ENERGY_THRESHOLD` / `vPDQ` 품질 필터로 저정보 프레임 사전 제거.
2. **공통 BGM · 시리즈 인트로 오디오 오탐 (`series_intro_neg` 3/35):**
   - **방어선:** 오디오 단독 수락 절대 금지. 오디오 일치 시에도 시각 바닥선 + **`is_intro_outro` / `is_hollow` 가드** 반드시 통과.
3. **단조 험/무음 Chromaprint 충돌:**
   - **방어선:** `AUD2`의 `valid` 비트 + 윈도우 내 워드 엔트로피(반복률) 검사.

---

## 5. 저비용 조기 기각형 단계별 측정 계획 (Staged Measurement Plan)

| 단계 | 실험 내용 | 조기 기각(Reject) 기준 |
| :--- | :--- | :--- |
| **Stage 0: 0-DB-Byte 시각 다단계 + `AUD2` 천장 진단**<br>*(제품 변경 없음, `membench` 전용)* | 1) `c326ff0`의 `AUD2` 추출로 합성 v2·VCSL·FIVR 미탐 전수의 `±2s` Chromaprint 천장과 모든 음성 세트의 오탐을 Dev/Holdout으로 측정.<br>2) 동시/병렬로 현행 `tier2`만으로 Stage 1 LSH 완화(`16~20-bit`/다중 뷰) 시 오디오 없이 회수되는 몫을 분리 측정. | 오디오 순수 증분 회수(시각 다단계 제외 후) < +4쌍이거나, 회피 불가 FP > 0이면 Chromaprint 단독 보완 보류. |
| **Stage 1: 학습 SSL 시각 서술자 (`RDCD`/`SSCD` + Score Norm) 검증** | 출처·해시가 검증된 `RDCD` / `sscd_imagenet_mixup` ONNX를 CPU 및 DirectML GPU로 **cold 재추출**(속도·RSS 실측). 특히 **`same_background_neg` 243쌍에서 Score Normalization 유무에 따른 FP 변화**와 VCSL News/FIVR 회수를 측정. | Score Norm + 시간 정렬 적용 후에도 `same_background_neg` 또는 `series_intro_neg` FP가 Baseline(27건) 대비 +1건이라도 늘면 채택 기각. |
| **Stage 2: 오디오 대안 비교 (필요 시)** | Stage 0에서 Chromaprint가 VCSL News 발화에 실패하고 Stage 1 시각 SSL로도 놓친(예: 극심한 회전/초저화질) 쌍이 유의미하게 남을 때만 Rust 대역 차분 해시(A2) vs 경량 log-Mel CNN(A3) 프로브 비교. | 추가 이득이 의존성/CPU 비용 대비 미미하면 기각. |
| **Stage 3: 2계층 제품 통합 & 대규모/NAS 검증** | 승격된 서술자를 `Level 1 성긴 클립 색인(OR) + Level 2 온디맨드 디스크 검증`으로 조립(`FORMAT_VERSION` 및 파생 색인 게이트). 1~3만 파일 규모 벤치에서 RAM/매칭 속도/NAS cold 디코드 측정 후 **VCDB 1회 홀드아웃 게이트** 실행. | FP > 0 또는 3만 파일 매칭/메모리 목표 이탈 시 기각. |

---

## 6. 종합 권고안 및 `docs/plan.md` 4번 항목에 대한 비판적 반론

### 6.1 자체 권고안

제약이 완화된(GPU/학습 모델/파이프라인 재설계 허용) 현 시점에서 가장 지렛대가 큰 진화 경로는 다음 **3축 결합**이다:
1. **시각 주력 도약 (Cascade 또는 1st-class `RDCD`/`SSCD` + Score Normalization):** VCSL News 15/20, PiP, 복합 크롭의 근본 원인은 64-bit 전역 DCT pHash의 공간 왜곡 민감성이므로, MIT 라이선스 SSL 복사 탐지 서술자(`RDCD` 19 MB 또는 `SSCD` ONNX + 선택적 DirectML GPU 가속)와 **VSC2022식 Score Normalization(내장/라이브러리 배경 차감)**을 결합해 `same_background_neg` 오탐을 억제하면서 시각 천장을 끌어올린다.
2. **오디오 상보 결합 (부스트 전용, ±2s 비동기 허용):** `AUD2` Chromaprint(또는 발화 강건 대안)는 단독 판정이 아닌 **유사도 맵/정렬 단계의 비대칭 부스트**로 결합해 시각 훼손 + 원음 보존 구간(더빙 반대편·음악 비디오·레터박스 클립·일부 뉴스)을 구제한다.
3. **2계층(Multi-Level) 저장·검색 구조:** 1~3만 파일에서 128~512-d 임베딩이나 `AUD2`를 RAM에 다 올리지 않고, **성긴 클립/윈도우 키(Route V ∪ Route A)만 인메모리 색인에 두고 밀집 프레임/오디오 시퀀스는 SQLite에서 후보 쌍에 한해 온디맨드 로드**한다.

### 6.2 `docs/plan.md` 4번 항목에 대한 비판적 반론 (Disagreements)

[docs/plan.md](../plan.md) 4번(72~83행)은 여전히 보수적 CPU/무모델 전제 하에 작성되어 있으며 다음 네 지점에서 수정이 필요하다:

1. **"At library scale the gain is candidate coverage, not index capacity" (74행) 반론:**
   - `AUD2`(+33~47% DB 증가, 3만 파일 ~218–360 MB)나 향후 학습 프레임 임베딩(3만 파일 ~1.1 GB)을 추가하는 순간, **인덱스 메모리·디스크 용량 자체가 병목**이 된다. MLT-Dedup의 "성긴 클립 임베딩은 색인(RAM), 밀집 프레임 임베딩은 디스크(온디맨드)" 분리는 선택이 아니라 1~3만 파일 규모를 위한 필수 구조다.
2. **시각 다단계/학습 서술자 대비 오디오(`Chromaprint`) 우선순위 역전 (76–78행) 반론:**
   - `plan.md` 4번은 Chromaprint 결합 후보를 먼저 구현하고 다중 초 클립 키를 뒤로 미뤘다. 그러나 Chromaprint는 **뉴스 발화에 취약**(이미 VCSL TP의 32.5%가 ±250ms `<0.55`)하며 **전 파일 순차 읽기 I/O(cold 0.67–1.88 s/파일)**를 요구한다. 반면 0-byte 시각 Stage 1 완화 및 Cascade 학습 SSL 서술자(`RDCD` + Score Norm)는 무음/보이스오버 교체 영상까지 모두 커버하며 뉴스 티커 천장이 훨씬 높다.
3. **Stage 1 키의 "시각+오디오 단일 결합(`combine`)" 표현 위험 (77행) 반론:**
   - 77행의 *"window keys that combine visual and audio"*는 후보 단계에서 두 모달리티를 하나의 해시에 섞는(`AND`) 오해를 부른다. 단일 해시에 섞으면 한쪽 모달리티만 편집되어도(`dub_pos`, `music_swap_pos`, 뉴스 자막) 키가 깨진다. 후보 단계(Level 1)는 **독립 모달 색인의 합집합(OR)**이어야 한다.
4. **미탐 원인 분류 및 비용 수치 정정 (76·81행):**
   - `FIVR ND 1` (`V_QD1cKljf0↔kDhqq5io9tU`)은 `sameview=1` 이전 `crop85→full`에서 이미 Stage 1/2를 통과하고 **Stage 3의 `10s guard` (`5s/12s = 41.6% < 75%`)**에서 기각된 쌍이다([docs/research/accuracy-survey-2026-11.md](accuracy-survey-2026-11.md) 2.2절). 후보 탐색 결함이 아니라 오디오 강일치 조건부 `10s guard` 예외 규칙이 본질이다.
   - 81행의 `0.15–0.6 s`는 **OS 캐시 적중(warm) 수치**이며, `c326ff0`의 실제 **첫 스캔(cold) 비용은 0.67–1.88 s/파일**이다. NAS I/O 비용 계산 시 반드시 cold 수치를 기준으로 삼아야 한다.

---

## 7. 외부 설계 노트(Claude)에 대한 교차 검토 및 비평

독립 보고서(`097ffdb`) 작성 완료 후, 병렬로 작성된 Claude의 조사 노트(요지는 아래 8절)와 대조하여 **합의 지점**, **핵심 이견**, 그리고 **이견을 결착시킬 정량 실험**을 정리한다.

### 7.1 합의 지점 (Where We Agree)

1. **가장 큰 지렛대는 오디오가 아니라 학습된 SSL 시각 복사 탐지 서술자다:** 두 분석 모두 VSC2022 우승자·Bilibili·MLT-Dedup 및 과거 `sscd-rescue-v2` 결과를 근거로, 뉴스 자막 티커(`VCSL News 15/20`)·PiP·강한 크롭을 돌파할 1순위 무기는 `SSCD`/`RDCD` 계열의 학습 시각 서술자라는 데 일치한다.
2. **오디오는 단독 수락이나 사후 거부(veto)가 아니라 상보적 유사도·정렬 결합 신호다:** Wang et al. (JKSUCIS 2026)의 결합 F1 향상(48.2→66.0) 및 `c326ff0`의 거부권 실패를 바탕으로 오디오의 역할과 Chromaprint의 발화 취약성(`S < 0.55` 다수)에 동의한다.
3. **고속 경로 보존 (EXACT → pHash → 학습 경로 Cascade) 및 `same_background_neg` 최우선 검증:** 저렴한 경로로 대부분을 걸러 연산을 한정하고, 모든 단계에서 `same_background_neg` 오탐 검증을 첫 번째 통과 관문으로 두는 전략이 일치한다.
4. **결정성·버전 게이트·MIT 호환성:** 모델·런타임 스레드·양자화를 `FORMAT_VERSION`으로 고정하고 `ort`(MIT)·MIT/Apache 가중치만 사용해야 한다는 원칙이 동일하다.

### 7.2 이견 지점 (Where We Disagree)

| 쟁점 | Claude 노트 주장 | 본 보고서(Antigravity)의 반론 및 근거 |
| :--- | :--- | :--- |
| **1. Level-1 풀링 ANN 색인의 시점 및 메모리 제약** | *"At 10k–30k files the index size is not the issue"*, Level-1 ANN은 Stage 1~3 이후에도 `candidate-not-found` 미탐이 남을 때만 도입 | **반대 — 1~3만 파일 제품화 시 필수 기반이다.**<br>(a) 소규모 평가(47~127파일)에서는 전 쌍 비교가 가능하지만, 실제 3만 파일에서 **pHash Stage 1만 쓰면 `VCSL News` 11쌍·`Paul_Vixie` 4쌍·`FIVR DS` 27쌍이 Stage 1에서 이미 잘려 나가 Stage 2 `SSCD` 유사도 맵에 도달조차 못 한다.**<br>(b) 반대로 3만 파일(평균 5분)의 `512-d fp16` (1 KB/s) 밀집 임베딩을 전부 RAM에 두면 **~9 GB RAM** (1/2s여도 ~4.5 GB)이 필요하다. 따라서 **MLT-Dedup식 성긴 Level-1 색인(RAM) + 밀집 프레임 디스크 온디맨드 로드**는 후순위가 아니라 구조적 전제다. |
| **2. `SSCD`의 배경 Hubness / `same_background_neg` 오탐 방어 장치** | *"SSCD is trained for copy detection, so it is the right family. Same-background talk pairs still need checking first"* 수준 언급; `Score Normalization` 미포함 | **반대 — 원시 SSCD 코사인만 쓰면 `same_background_neg`에서 위험하다.**<br>VSC2022 공식 베이스라인에서 **SSCD조차 Score Normalization 없이는 Hubness(정지·단조 배경 0.9+ 폭증)로 $\mu AP$가 `0.4754`에 그쳤고(적용 시 `0.6499`)**, 우리 `same_background_neg`는 스튜디오 배경 70~80%가 픽셀 수준으로 동일하다. **Score Normalization / Negative Embedding Subtraction**과 **시간 차분($\Delta f_t$)·저모션 억제**를 처음부터 Stage 1 실험 변수로 포함해야 한다. |
| **3. 유사도 맵 결합 규칙 (`weighted or max fusion before alignment`)** | 1초당 시각 유사도와 1초당 오디오 유사도를 정렬 전 유사도 맵 단계에서 가중합 또는 **`max` 결합** | **반대 — `max` 융합은 치명적 FP, `0초 동기 가중합`은 A/V 비동기·더빙 취약.**<br>(a) `max(V, A)`는 인기 BGM·시리즈 주제곡이 같은 무관 영상 쌍을 **오디오만으로 정렬 통과**시켜 "오디오 단독 금지" 원칙을 깬다.<br>(b) 오디오 거부권 측정([audio-veto-frame-quality](audio-veto-frame-quality-2026-11.md) 9절) 실측상 VCSL TP 32.5%가 ±250ms에서 깨지고 22쌍이 **±2s**에서 회복되었으므로(Wang et al. 4.3절 `variety show` 비동기 실패와 동일), ±2s 창 탐색 없는 1초=1초 합산은 실패한다.<br>(c) `dub_pos`는 가중합에서 손해를 본다. 따라서 **비대칭 부스트(시각 단독 OR [강오디오(±2s) + 완화 시각 바닥선])**가 우월하다. |
| **4. 오디오 학습 백본 선택 (`YAMNet` / `PANNs` / `EfficientAT` / `NeuralFP`)** | `YAMNet ONNX (Apache-2.0)`, `PANNs`, `EfficientAT`, `NeuralFP` 스타일을 Chromaprint 대체 후보로 제시 | **신중/부분 반대:** `YAMNet`/`PANNs`/`EfficientAT`는 음향 이벤트 **태깅(분류)** 백본이므로, 서로 다른 두 뉴스 앵커/대담 발화를 구분하지 못하고 둘 다 "Speech + Studio"로 뭉개어 `same_background_neg` FP를 키울 위험이 있다(DINOv2/CLIP의 시각 시맨틱 오탐과 동형). 또한 `NeuralFP` 공개 코드 다수는 AGPLv3/연구용 라이선스다. **0-비용 Rust 대역 차분 해시(A2)** 및 인스턴스 지문 특화 모델의 발화 구분력을 먼저 점검해야 한다. |
| **5. `1 frame / 2 s` 희소 샘플링 (Bilibili 스타일)** | CPU/스토리지 절약을 위해 Bilibili의 `1 / 2 s` 샘플링 제안 | **반대 — 짧은 클립 타격:** dupesift는 과거 2.5초→1초 격자 전환으로 VCSL Recall을 57.0%→78.1%+로 높였다. 2초 간격으로 낮추면 `FIVR ND`(5초 겹침)·10초 클립에서 표본이 2~5개뿐이라 정렬 안정성이 깨진다. **1fps 유지 + 경량 백본(`RDCD` 19 MB)·Cascade·선택적 DirectML GPU**로 속도를 푸는 편이 낫다. |

### 7.3 이견을 결착시킬 4가지 정량 실험 (Evidence That Settles It)

1. **실험 E1 (Hubness vs Score Norm — 이견 2 결착):** `corpus_v2`(`same_background_neg` 243쌍) + `VCSL`에서 `RDCD`/`sscd_imagenet_mixup` 원시 코사인 vs 라이브러리 배경 **Score Normalization / Negative Subtraction** vs **차분($\Delta f_t$)**의 FP 수와 News 회수를 비교한다. 원시 코사인이 `same_background_neg`를 폭증시키는지 즉시 판정된다.
2. **실험 E2 (pHash Stage 1 병목 — 이견 1 결착):** 현행 `partial/lsh.rs` Stage 1을 통과한 후보 집합만으로 `SSCD` 유사도 맵을 돌린 VCSL Recall vs 전 쌍(또는 8초 풀링 Level-1 ANN) `SSCD` Recall을 대조해, pHash Stage 1이 News 11쌍을 실제로 막는지 정량 검증한다.
3. **실험 E3 (유사도 맵 융합 규칙 — 이견 3 결착):** `corpus_v2`(`dub_pos`, `music_swap_pos`, `series_intro_neg`, `same_background_neg`) + `VCSL`에서 `max(V, A)` vs `0s/±2s 가중합` vs `비대칭 부스트` 3안을 비교해 `series_intro_neg` BGM/인트로 오탐 및 `dub_pos` 손실 여부를 확인한다.
4. **실험 E4 (발화 인스턴스 분리력 — 이견 4 결착):** `same_background_neg` 23쌍(다른 대담 발화)과 `VCSL News` 미탐 15쌍에서 `Chromaprint` vs `Rust 대역 차분 해시` vs `YAMNet`의 분리도(AUC)와 ±2s 오탐률을 측정해 음향 태깅 백본의 인스턴스 변별 한계를 검증한다.

---

## 8. Claude 조사 노트 요지 (2026-11-17, 원래 `multimodal-multilevel-claude-2026-11.md`)

같은 날 Claude가 따로 쓴 조사 노트다. 위 7절의 이견 표에 쓰인 주장 외에 남길 출처와 비용 추정만 옮긴다.

- 추가 출처: VSC2022 3위(LINE/Keio, [arXiv 2304.11964](https://arxiv.org/pdf/2304.11964), 이미지 복사 탐지 모델 + Temporal Network 정렬, 멀티 크롭·TTA), VSC22 1위 코드 [FeipengMa6/VSC22-Submission](https://github.com/FeipengMa6/VSC22-Submission)과 [DrivenData 우승팀 정리](https://blog.drivendata.org/blog/meta-vsc-winners)(프레임 단위 SSL 이미지 모델, 시간 공격에 약함), Bilibili 중복 탐지([정리](https://besthub.dev/articles/design-and-optimization-of-bilibili-s-large-scale-video-duplicate-detection-system-4682fe60cc72): 자체 학습 SSL ResNet-50, 검은 테두리 제거, 2초당 1프레임, PQ/IVF ANN → 프레임 시퀀스 정렬, recall 3.75배·precision 약 88%), AuSiL([arXiv 2010.08737](https://arxiv.org/abs/2010.08737), 오디오 단독 근중복 검색), NeuralFP([arXiv 2010.11910](https://arxiv.org/abs/2010.11910)), YAMNet ONNX(Apache-2.0)·PANNs(arXiv 2509.14049)·EfficientAT.
- 종합: 큰 지렛대는 오디오가 아니라 학습 시각 서술자(SSCD 계열)다. 오디오는 정렬 전 초 단위 유사도에 결합하는 채널로, 사후 veto나 오디오 단독 후보보다 낫다. Level 1은 5~10초 창 풀링 임베딩의 ANN, Level 2는 기존 정렬. EXACT → pHash → 학습 경로 순으로 비용을 제한한다.
- 비용 추정(측정 전): CPU에서 SSL ResNet-50 1 fps는 프레임당 50~200 ms, 512차원 fp16 1/s는 시간당 약 3.6 MB. 모델 추론은 ONNX Runtime 버전·스레드를 고정하고 모델 식별자를 형식 버전에 넣는다.
- 제안한 단계(1 시각 SSL 천장 → 2 오디오 임베딩 천장 → 3 결합 규칙 → 4 Level-1 색인 → 5 제품 설계)는 [정밀 검사 설계](../design/precise-scan.md)로 구현·채택됐다.

