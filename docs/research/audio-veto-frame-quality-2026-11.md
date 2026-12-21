# 동일 배경 오탐과 오디오: 거부권·프레임 가중치 조사, 분리 가능성 진단, `c326ff0` 측정 (2026-11)

> **현재 결론(2026-11-19)**: 1~7절(2026-11-16 조사)이 권한 대안 B의 정적 런 감쇄는 측정에서 오탐을 하나도 줄이지 못해 미채택이고, 오디오 거부권(`c326ff0`)도 8~9절 측정으로 미채택이다(둘 다 [rejected-attempts](../rejected-attempts.md)). 오디오는 정밀 검사의 후보 경로와 비대칭 부스트로만 쓴다([오디오 경로 설계](../design/precise-audio-route.md)). 아래 코드 위치·`FORMAT_VERSION = 1` 등은 조사 당시 값이며, 현재 값은 소스에서 확인한다.

- **작성일:** 2026-11-16 (8절 2026-11-16, 9절 2026-11-17 추가)
- **작성 브랜치:** `agy/fp-ideas` (기반: 로컬 `main` `46a0db4`)
- **관련 계획 및 선행 문서:**
  - [2026-11-16-same-background-fp.md](../superpowers/plans/2026-11-16-same-background-fp.md)
  - [fp-decomp-2026-11.md](fp-decomp-2026-11.md)
  - [rejected-attempts.md](../rejected-attempts.md) (2026-10-30 오프라인 오디오 오프셋 시도 기각)
  - vault `03-Benchmarks/2026-10-Archive-Audio-Early-Research` (former docs/research/audio-partial-design.md @ dd8fb20)
  - [near-align-2026-11.md](near-align-2026-11.md)

---

## 1. 개요 및 배경

동일 배경·동일 인물의 서로 다른 영상 구간(예: 대담·강의 시리즈의 partA ↔ partB 및 클립)이 Near(45건) 및 Partial(31건) 단계에서 총 76건의 오탐(False Positive)으로 묶이는 현상이 보고되었다([fp-decomp-2026-11.md](fp-decomp-2026-11.md)).
이를 해소하기 위한 유력한 두 가지 가설적 대안이 제시되었다:

- **대안 (A) 오디오 거부권 전용(Audio as a Veto Only):** 시각적 pHash가 일치 판정을 내린 후보 쌍에 대해, 양쪽 영상의 정렬된 구간에 오디오가 존재하고 침묵이 아닌 경우 오디오 지문을 비교하여 오디오가 확연히 다르면 기각(veto)한다. 오디오만으로 일치를 확정하지 않으며, 한쪽이라도 오디오가 없거나 무음이면 거부권을 건너뛴다.
- **대안 (B) 프레임 정보 가중치(Per-Frame Information Weighting):** MPEG-7 Video Signature의 프레임 신뢰도(Frame Confidence)나 Meta vPDQ의 품질 점수(PDQ Quality Score)처럼, 정보량이 적거나 신뢰도가 낮은 프레임의 기여도를 감쇄시켜 정적 배경 프레임만으로 매칭 임계치를 넘지 못하도록 한다.

본 보고서는 코드 변경 없이 두 대안의 라이선스·번들 현황, 실제 데이터셋 현황, 기존 코드의 잔존 여부, 지문 형식(FORMAT_VERSION) 영향, 구체적 설계 및 측정 방안과 재현율(Recall) 손실 위험을 검증하고 비교한다.

---

## 2. 라이선스 및 코드 위치 검증 (Task 1)

관련 오픈소스 알고리즘 및 도구들의 코드 위치, 정확한 라이선스 파일, 적용 라이선스는 아래와 같다:

| 구성 요소 | 공식 저장소 및 소스 경로 | 라이선스 파일 | 라이선스 종류 | 비고 |
|:---|:---|:---|:---|:---|
| **Chromaprint** | [acoustid/chromaprint](https://github.com/acoustid/chromaprint) | [`LICENSE.md`](https://github.com/acoustid/chromaprint/blob/master/LICENSE.md) | **LGPL-2.1-or-later** | 기본 빌드 및 FFmpeg/KissFFT 백엔드는 LGPL-2.1+. 단, FFTW3 백엔드 사용 시 GPL 전파. |
| **FFmpeg Chromaprint Muxer** | FFmpeg [`libavformat/chromaprint.c`](https://github.com/FFmpeg/FFmpeg/blob/master/libavformat/chromaprint.c) | `COPYING.LGPLv2.1` (파일 헤더 명시) | **LGPL-2.1-or-later** | Copyright (c) 2015 rcombs. FFmpeg 내 LGPL 기본 배포군에 포함. |
| **FFmpeg Signature Filter (`vf_signature`)** | FFmpeg [`libavfilter/vf_signature.c`](https://github.com/FFmpeg/FFmpeg/blob/master/libavfilter/vf_signature.c) | `COPYING.GPLv2` (파일 헤더 명시) | **GPL-2.0-or-later** | Copyright (c) 2017 Gerion Entrup. MPEG-7 서명 필터. **FFmpeg `--enable-gpl` 필수 컴포넌트.** |
| **Meta ThreatExchange PDQ** | [facebook/ThreatExchange](https://github.com/facebook/ThreatExchange) `/pdq` (`pdq/cpp`) | [`LICENSE`](https://github.com/facebook/ThreatExchange/blob/main/LICENSE) | **BSD 3-Clause** | Meta Platforms, Inc. 256비트 이미지 지문 및 0~100 품질 점수. |
| **Meta ThreatExchange vPDQ** | [facebook/ThreatExchange](https://github.com/facebook/ThreatExchange) `/vpdq` (`vpdq/cpp`, `vpdq/python`) | [`LICENSE`](https://github.com/facebook/ThreatExchange/blob/main/LICENSE) | **BSD 3-Clause** | Meta Platforms, Inc. 비디오 프레임별 PDQ 추출 및 시간축 매칭. |

---

## 3. 핀된 FFmpeg 번들 점검 및 LGPL 제약 (Task 2)

저장소의 핀된 FFmpeg 번들([vendor/ffmpeg/MANIFEST.toml](../../vendor/ffmpeg/MANIFEST.toml), `DUPESIFT_FFMPEG_DIR = <repo>/vendor/ffmpeg/windows-x86_64`)을 점검한 결과는 다음과 같다:

### (1) 명령 실행 결과
1. **Muxer 확인 (`ffmpeg -hide_banner -muxers`):**
   ```text
     E  chromaprint     Chromaprint
   ```
   → `chromaprint` muxer가 정상 활성화되어 있다.
2. **Filter 확인 (`ffmpeg -hide_banner -filters`):**
   ```powershell
   & ffmpeg -hide_banner -filters | Select-String "signature"
   # 출력 없음
   ```
   → `signature` 필터(`vf_signature`)는 **포함되어 있지 않다.**
3. **빌드 설정 확인 (`ffmpeg -hide_banner -buildconf`):**
   ```text
       --enable-chromaprint
   ```
   → `--enable-chromaprint`가 활성화되어 있으나, **`--enable-gpl`은 비활성화**되어 있다.

### (2) LGPL 제약과 배포 영향 분석
- dupesift는 MIT 라이선스 프로젝트이며, 번들되는 FFmpeg 바이너리는 LGPL 컴플라이언스를 준수하는 **LGPL-only 빌드**(`win64-lgpl-shared-9.0.zip`, `linux64-lgpl-9.0.tar.xz`)로 고정되어 있다.
- **`vf_signature.c`의 한계:** FFmpeg의 `vf_signature` 필터는 소스 헤더에 명시된 대로 **GPL-2.0-or-later** 전용 컴포넌트이며, FFmpeg 빌드 시 `--enable-gpl`을 주어야만 컴파일된다. 만약 `vf_signature`를 활성화한 바이너리를 번들하면 FFmpeg 전체 바이너리가 GPL로 오염(taint)되며, dupesift 전체 배포본이 GPL 전파를 받아 MIT 단독 배포 원칙이 깨진다.
- **Chromaprint의 적합성:** 반면 Chromaprint 및 `libavformat/chromaprint.c`는 **LGPL-2.1-or-later**이므로, 현재 번들 빌드에 이미 포함되어 있으며 추가적인 GPL 전파 없이 자유롭게 사용할 수 있다.

---

## 4. 대안 A (오디오 거부권) 심층 분석 (Task 3)

### (1) 하드 네거티브 코퍼스 오디오 보유 현황 (ffprobe 실사)
하드 네거티브 코퍼스 디렉터리(`data/eval/corpus_hard_neg`, 88편)의 모든 `.mp4` 파일에 대해 `ffprobe`(`-select_streams a`) 조사를 수행하였다:

- **총 파일 수:** 88편
- **오디오 스트림을 가진 파일:** **0편 (0%)**
- **오디오 스트림이 없는 파일:** **88편 (100%)**
- **오탐 76쌍(Near 45 + Partial 31) 중 오디오가 존재하는 쌍:** **0쌍**

> [!WARNING]
> 현재 `corpus_hard_neg`의 모든 비디오에는 오디오 트랙이 존재하지 않는다.
> 원인: `crates/dupesift-membench/src/eval/hard_neg.rs`가 비디오를 자르고 변형할 때 사용하는 `dupesift_synth::plan`(당시 `crates/dupesift-synth/src/plan.rs:83`)이 기본적으로 **`-an` (오디오 제거)** 옵션을 강제 주입하기 때문이다.
> 원본 다운로드 소스(`data/eval/sources/*.webm`, Alanna Mitchell 등 10편)에는 Opus/Vorbis 오디오가 온전히 존재하나, 합성 렌더링 단계에서 모두 탈락했다.
> 
> 따라서 **현재 코퍼스 상태에서는 대안 (A)의 "오디오가 없으면 거부권 건너뜀" 규칙에 의해 76건의 오탐 중 단 1건도 거부되지 않는다(오탐 차단 0건).** 대안 (A)를 시험하려면 먼저 `hard_neg.rs`를 수정하여 오디오 트랙을 보존하도록 코퍼스를 재생성해야 한다.

### (2) 과거 기각된 오디오 코드 잔존 여부 및 재사용성
- **과거 시도 추적:** 2026-10-30 기각된 시도([rejected-attempts](../rejected-attempts.md) "Audio offsets for partial clips")에서 사용되었던 오프라인 측정 도구 `crates/vidcull-membench/src/bin/audio_offset_probe.rs`는 커밋 `704def238` ("membench: drop finished probes")에서 **완전히 삭제**되었다.
- **코드 재사용성 평가:**
  - `audio_offset_probe.rs` 소스 상단 주석:
    ```rust
    //! shortcut: zero crossings describe the seeded single-tone fixtures only; real
    //! speech/music requires a separately calibrated spectral/chroma experiment.
    ```
  - 과거 코드는 8kHz PCM의 500ms 윈도우 영교차(Zero-crossing) 수를 기반으로 한 합성 단일 톤(sine wave) 전용 검출기였다.
  - 실제 음성 대담(speech)이나 음악(music)은 다성(polyphony), 화음, 노이즈, 잔향으로 인해 단순 영교차 빈도가 극도로 불안정하므로, **해당 코드는 실제 음성 대담의 거부권 판정에 전혀 재사용할 수 없다.**
- **당시 저장소 내 잔존 오디오 코드** (둘 다 이후 삭제됨. 2026-11-19 기준 `audio_fingerprint.rs`·`audio_similarity` 없음, `audio_fingerprint_enabled`는 이전 설정 envelope 구조체(`protocol.rs`)에만 남음. 지금의 오디오는 정밀 검사 AUD2):
  - `crates/dupesift-daemon/src/audio_fingerprint.rs`: 전체 영상의 10%, 50%, 90% 지점에서 20초 윈도우 3개를 추출하여 최대 1 KiB 블롭으로 만드는 버전 1 전역 지문.
  - `crates/dupesift-matcher/src/whole.rs` `audio_similarity` (Whole 단계의 shadow 텔레메트리 전용, 복제 그룹 결정에 영향 없음).
  - 이는 임의 구간의 Partial/Near 시간 정렬을 비교할 수 없는 고정 윈도우 전역 지문이므로, 구간별 거부권으로 쓰려면 시간축 연속 지문이 새로 필요하다.

---

## 5. 대안 B (프레임 정보 가중치) 심층 분석 (Task 4)

### (1) 저장 데이터만으로 장면별 품질 점수 계산 가능 여부 (FORMAT_VERSION 영향)
현재 dupesift 지문 및 DB 저장 구조는 다음과 같다:

1. **지문 포맷 ([crates/dupesift-fingerprint/src/format.rs](../../crates/dupesift-fingerprint/src/format.rs), 당시 `FORMAT_VERSION = 1`, 지금은 2):**
   - `Tier2Fingerprint`: `scenes: Vec<SceneHash>`
   - `SceneHash` 구조체([crates/dupesift-fingerprint/src/tier2.rs](../../crates/dupesift-fingerprint/src/tier2.rs)):
     ```rust
     pub struct SceneHash {
         pub timestamp_ms: u64,
         pub phash: u64,
     }
     ```
   - 부가 저장: 크롭 pHash `CropHashes` (`[u64; 2]`), `Tier1` 전역 pHash.
2. **DB 테이블 (`files`, `fingerprint_signals`):**
   - `files.dct_energy REAL`, `files.laplacian_variance REAL`: **파일 전체 평균 스칼라 1개**만 저장됨([crates/dupesift-db/src/schema/v001.sql](../../crates/dupesift-db/src/schema/v001.sql)). 프레임/장면별 에너지는 디코드 후 즉시 합산되어 폐기됨.
   - `fingerprint_signals`: 파일당 `edge_hash` (u64), `center_crop_phash` (u64), `audio_fingerprint` (1 KiB).

#### 판정 결과
- **프레임별 공간 품질 점수(PDQ Quality / DCT Energy / Laplacian Variance):**
  - 현재 저장된 `SceneHash`에는 `phash`만 존재하며, 주파수 크기나 고주파 에너지 값이 보존되지 않는다.
  - 프레임별 공간 품질 점수(예: 8비트 정규화 품질값 `quality: u8`)를 보존하려면 `SceneHash`의 레이아웃을 확장해야 하므로 **반드시 `FORMAT_VERSION = 2`와 전체 DB 재구축(`fingerprint_profile::requires_rebuild`)이 필요하다.**
- **기존 데이터로 계산 가능한 가중치 (`FORMAT_VERSION = 1` 유지):**
  - **정적 런 감쇄 (Consecutive Static Run Weighting):** `SceneHash` 시퀀스에서 $d(h_t, h_{t+1}) \le 2$로 연속되는 정적 장면의 런 길이 $L$을 매칭 시점에 동적으로 계산하여 가중치 $w_t = 1 / \sqrt{L}$을 적용하는 것은 **포맷 변경 없이 100% 즉시 가능**하다.
  - **코퍼스 키 빈도 (IDF Weighting):** 매칭 단계의 전도 색인(inverted index)에서 공통 배경 키의 문서 빈도 $df(h)$를 집계하여 $w(h) = \ln(1 + N/df(h))$를 부여하는 것 역시 **포맷 변경 없이 즉시 가능**하다.
  - **저정보 프레임(Flat/Black) 필터:** 이미 `LOW_INFORMATION_AC_ENERGY_THRESHOLD = 30000.0`(`crates/dupesift-fingerprint/src/tier1.rs`)에 의해 저정보 프레임은 `phash = 0` 센티널로 매칭에서 제외되고 있다.

### (2) 동일 배경 오탐에 대한 공간 품질 점수(PDQ/MPEG-7)의 본질적 한계
- Meta PDQ의 품질 점수(0~100)나 MPEG-7 Video Signature의 프레임 신뢰도는 **"단색 화면, 블러, 뭉개짐, 텍스처 부재"**를 감지하는 **공간적 상세도(Spatial Richness)** 지표다.
- 그러나 대담·인터뷰 영상(Alanna Mitchell, Dennis Jennings 등)의 스튜디오 배경은 책장, 스튜디오 조명, 벽면 로고, 고대비 가구 등 **고주파 텍스처와 디테일이 매우 풍부하다.**
- 따라서 이들 동일 배경 프레임은 PDQ 품질 점수나 DCT 에너지 측정 시 **최상위권 품질 점수(80~95점)**를 받게 된다.
- **결론:** 순수한 단일 프레임 공간 품질 가중치는 동일 배경 오탐을 막는 데 거의 기여하지 못하며, 오히려 디테일이 풍부한 가짜 배경 일치에 더 높은 가중치를 주는 역효과를 낳을 수 있다. 동일 배경을 막는 핵심은 **시간축 모션 부재(정적 런)와 전역 빈도(IDF)**의 감쇄다.

---

## 6. 대안 A와 B의 구체적 설계, 측정 방안 및 위험 비교 (Task 5)

### (1) 대안 A: 오디오 거부권 (Audio Veto) 설계 및 위험

```mermaid
flowchart TD
    VisualCandidate["시각적 매칭 후보 (Near / Partial)"] --> CheckAmbiguity{"시각적 모호 구간?<br/>(정적 배경 비율 높음 or 경계 점수)"}
    CheckAmbiguity -- No (압도적 시각 일치) --> AcceptVisual["사본 수락 (Accept)"]
    CheckAmbiguity -- Yes --> CheckAudio{"양쪽 파일 모두<br/>유효 오디오 존재 & 비침묵?"}
    CheckAudio -- No (오디오 없음/무음) --> SkipVeto["거부권 Skip (시각 판정 유지)"]
    CheckAudio -- Yes --> CompareAudio["정렬 구간 [Ta, Ta+D] vs [Tb, Tb+D]<br/>Chromaprint 서브지문 비교"]
    CompareAudio --> AudioDiff{"오디오 유사도 << 임계치?<br/>(명백히 다른 오디오)"}
    AudioDiff -- Yes (확연한 불일치) --> VetoPair["기각 (Veto / Reject)"]
    AudioDiff -- No (일치 or 모호) --> AcceptVisual
```

#### 구체적 설계
1. **오디오 엔진:** 번들된 FFmpeg의 `chromaprint` muxer(LGPL-2.1+)를 활용하여 1초당 1~2개의 32비트 서브지문 워드를 추출한다.
2. **거부권 전용 게이트:**
   - 시각적 pHash 거리가 0~1로 매우 가깝고 모션 장면이 일치하는 명백한 복제는 오디오 비교를 거치지 않고 바로 수락한다(더빙 사본 보호).
   - 시각적 일치 장면의 70% 이상이 정적 런($d \le 2$)으로 구성된 '동일 배경 의심 구간'에 한해서만 정렬된 구간 $[\tau_a, \tau_a + \Delta]$와 $[\tau_b, \tau_b + \Delta]$의 오디오 지문 유사도를 계산한다.
   - 오디오 유사도가 유의미하게 낮고($\text{sim} < 0.15$) 양쪽 모두 무음이 아닐 때만 엣지를 기각한다.
3. **치명적 위험 (Recall Collapse on Variations):**
   - **재더빙(Re-dubbing) / 다국어 음성:** 영화·애니메이션·다큐멘터리의 외화 더빙판(한국어/영어/일본어)은 시각적으로 100% 동일 사본임에도 오디오가 완전히 달라 오탐으로 판정되어 기각된다(정답 소실).
   - **BGM 교체(Music-swapped):** 유튜브 쇼츠, 틱톡, 릴스 등 숏폼 플랫폼에서 흔한 배경음악 교체 편집본이 전량 기각된다.
   - **코멘터리 / 음성 해설 트랙:** 감독 코멘터리 사본 등이 별개 영상으로 분류된다.
4. **추가 자원 비용:**
   - 비디오 외에 오디오 디코드 및 지문 추출이 추가되어 첫 검사 I/O 및 시간 증가(과거 stage2 조사에서 오디오 추출 추가 시 +21초 오버헤드 확인).

---

### (2) 대안 B: 프레임 정보 가중치 (Frame Information Weighting) 설계 및 위험

```mermaid
flowchart TD
    Tier2Scenes["Tier 2 장면 시퀀스 (timestamp, phash)"] --> StaticRun["1. 시간축 정적 런 길이 L 계산<br/>(d(h_t, h_t+1) <= 2)"]
    Tier2Scenes --> IDFCalc["2. 전도 색인 키 빈도 df(h) 집계"]
    StaticRun --> WeightCalc["장면 가중치 w_t = (1 / sqrt(L)) * ln(1 + N / df(h))"]
    IDFCalc --> WeightCalc
    WeightCalc --> PartialVote["Partial/Near 2단계 설명율 및 투표 반영<br/>(단순 장면 수가 아닌 가중 시간/가중 점수 합산)"]
    PartialVote --> Gate{"가중 설명율 >= 임계치?"}
    Gate -- Yes --> AcceptEdge["사본 수락"]
    Gate -- No --> RejectEdge["기각 (오탐 차단)"]
```

#### 구체적 설계 (단계별 접근)
- **1단계 (즉시 적용 권장, `FORMAT_VERSION = 1` 유지, DB 마이그레이션 불필요):**
  1. **정적 런 감쇄 ($w_{\text{motion}}$):**
     한 비디오 내에서 $k$개 이상 연속으로 $d(h_t, h_{t+1}) \le 2$인 장면들에 대해 $w_{\text{run}} = \max(w_{\min}, 1.0 / \sqrt{\text{run\_len}})$을 적용한다. 배경만 고정된 대담 영상의 설명 시간이 1/3 이하로 줄어들어 `min_explained = 380` 임계치를 넘지 못한다.
  2. **코퍼스 역빈도 가중 ($w_{\text{idf}}$):**
     LSH 버킷 또는 장면 역색인에서 여러 파일에 공통으로 나타나는 배경 해시($df \ge 4$)의 가중치를 $w_{\text{idf}} = \ln(1 + \frac{N}{df})$로 감쇄한다.
  3. **시간축 단조 정렬 결합:** Near 단계에서 본편 커버리지 외에 단조 시간 순서 일치율($\ge 0.70$) 게이트를 적용한다.
- **2단계 (장기 검토, `FORMAT_VERSION = 2` 필요 시):**
  프레임 간 모션 변화량(Hamming delta)을 지문 생성 시 압축 바이트로 패킹. (단, 단순 공간 디테일 점수는 동일 배경 차단에 효과가 없으므로 제외).
- **위험 요소:**
  - 극도로 정적인 양성 영상(예: 정적 슬라이드 위주의 발표 영상 복제본)의 재현율이 소폭 저하될 수 있으므로, 최소 가중치 하한 $w_{\min}$ (예: 0.2)을 반드시 두어야 한다.

---

### (3) 대안 A vs 대안 B 종합 비교표

| 비교 기준 | 대안 (A) 오디오 거부권 (Audio Veto) | 대안 (B) 프레임 정보/동적 가중치 (Frame Weighting) |
|:---|:---|:---|
| **오탐 차단 효과** | 음성이 다른 대담 영상에 대해 이론상 100% 차단 가능. (단, 현재 코퍼스는 오디오가 없어 0% 차단) | 정적 배경 누적 점수 감쇄로 Near 45건, Partial 31건 대부분 직접 차단 가능 |
| **재현율 위험 (Recall Risk)** | **매우 높음** (외화 재더빙, BGM 교체 숏폼, 코멘터리 사본 전량 누락) | **매우 낮음** (하한 $w_{\min}$ 및 시간 정렬 결합 시 정답 사본 보존) |
| **지문 형식 변경** | 별도 오디오 지문 저장 시 `FORMAT_VERSION` 또는 새 테이블/마이그레이션 필요 | **`FORMAT_VERSION = 1` 유지 가능** (매칭 엔진 로직만 변경, DB 무변경) |
| **처리 속도 및 자원** | 오디오 스트림 추가 디코드/추출로 첫 검사 속도 저하 (+10~20% 추정) | 추가 I/O 없음. 매칭 시 메모리 내 가중치 계산만 수행 (CPU 오버헤드 < 2%) |
| **FFmpeg 라이선스** | Chromaprint(LGPL-2.1+) 사용 시 문제 없음 | FFmpeg 변경 없음 |
| **현재 코퍼스 검증성** | **불가** (`corpus_hard_neg`에 오디오가 없으므로 코퍼스 재합성 선행 필수) | **즉시 검증 가능** (`corpus_hard_neg` 및 `corpus_mixed` 즉시 채점 가능) |

---

## 7. 결론 및 최종 제언

1. **대안 (B) '정적 런 감쇄 + IDF 가중치'를 최우선 채택:**
   - 지문 포맷(`FORMAT_VERSION = 1`)과 DB 스키마를 전혀 변경하지 않고, 매칭 엔진(`crates/dupesift-matcher/src/partial.rs`, `near.rs`)의 투표/설명 시간 계산에 정적 런 감쇄 및 IDF를 적용하는 것이 가장 안전하고 즉각적인 해결책이다.
   - 단, 단순 공간적 디테일(PDQ Quality / MPEG-7 Confidence)은 텍스처가 풍부한 스튜디오 배경을 거르지 못하므로 배제하고, **시간축 정적 런(모션 부재) 감쇄**를 핵심 가중치로 사용해야 한다.
2. **대안 (A) '오디오 거부권'은 보조적 실험 과제로 분류:**
   - 외화 더빙 및 BGM 교체 영상에 대한 치명적인 재현율 손실(Recall Drop) 위험이 존재하므로, 제품 기본 동작으로 채택하기에는 부작용이 크다.
   - 대안 (A)를 시험하기 위해서는 먼저 `crates/dupesift-membench/src/eval/hard_neg.rs`에서 `-an`을 제거하고 오디오를 보존하도록 코퍼스 생성 파이프라인을 개선하는 작업이 선행되어야 한다.
   - FFmpeg의 `vf_signature`는 GPL 라이선스 문제로 dupesift 번들에 탑재할 수 없으며, 오디오 지문 도입 시에는 LGPL 번들에 이미 포함된 `chromaprint`를 활용해야 한다.

---

## 8. 오디오-시각 결합 분리 가능성 진단 (2026-11-16, Antigravity `agy/audio-visual-separability`, 기반 `main` `30ee4c5`)

원래 `audio-visual-separability-2026-11.md`. 도구: `crates/dupesift-membench/src/bin/fp_separability_probe.rs`(기각 뒤 2026-12-02 삭제, git 이력)와 임시 Python 분석. 결론: **Chromaprint와 시각 증거의 결합은 합성 FP 27건을 TP 손실 없이 분리하지 못한다.** 오디오는 시각 후보를 올리는 가산 부스트로만 검토하고 거부권으로 쓰지 않는다.

- **번들 FFmpeg**: `--enable-chromaprint`, `--enable-gpl` 없음. `-vn -ac 1 -ar 11025 -f chromaprint -fp_format raw pipe:1`은 32비트 LE `u32` 워드를 hop 1,365 샘플(약 123.8 ms, 초당 약 8.08개)로 낸다.
- **추출 시간**(단일 스레드, 파일당 중앙값): 합성 0.047 s(오디오 없음 조기 감지), FIVR 0.082 s, VCSL 0.181 s(약 540배 실시간), 원본 고해상도 0.532 s. 184개 합계 21.87 s.
- **당시 코퍼스 상태**: 합성 파일은 `eval_corpus.rs::normalize_source`의 기본 `AudioMode::Strip`(`-an`) 때문에 모두 오디오가 없었다(9절 측정 전 `acfe594`에서 재생성). 그래서 "디스크 그대로"와 원본 오디오를 구간에 맞춰 붙인 "반사실" 두 조건으로 쟀다.
- **시각 오프셋 ±250 ms 비트 일치율 중앙값**(무관 오디오 ≈ 0.50, 완전 일치 ≥ 0.85): 합성 FP(반사실) 0.552, 합성 TP 0.536, dub 0.523, music_swap 0.523, VCSL TP 0.637, FIVR TP 0.848.

| 규칙 | 정의 | FP 제거 (전체/Dev/Hold) | TP 손실 (489쌍 중) |
| --- | --- | --- | --- |
| A1 | 디스크 오디오 단독, 엄격(오디오 없음 또는 < 0.65 기각) | 27/12/15 | 431 (88.1%) |
| A2 | 디스크 오디오 단독, 관용(오디오 없음 통과) | 0/0/0 | 79 (16.2%, VCSL 76) |
| A3 | 반사실 오디오 < 0.60 기각 | 24/9/15 | 356 (72.8%) |
| A4 | 반사실 오디오 < 0.70 기각 | 26/11/15 | 371 (75.9%) |
| B1 | 오디오 < 0.65 그리고 동적 증거 약함(DynShare < 0.50 또는 DynDist > 4.0) | 24/9/15 | 181 (37.0%) |
| B2 | 오디오 < 0.65 그리고 동적 장면 pHash 거리 > 4.2 | 20/5/15 | 179 (36.6%) |
| B3 | 오디오 < 0.65 그리고 (DynShare < 0.80 또는 MonoShare < 0.75) | 14/3/11 | 211 (43.1%) |
| B4 | 오디오 < 0.65 그리고 가장자리 해시 거리 ≤ 3 | 18/6/12 | 128 (26.2%) |
| C1 | Dev에서 학습한 2특질 경계 | 24/9/15 | 181 (37.0%) |

TP 489쌍 = 합성 27 + dub 161 + music_swap 164 + VCSL 126 + FIVR 11. 실패 원인: 더빙·음악 교체는 영상이 같고 오디오만 다르다(반사실 0.65 기준 dub 136/161, music 139/164 탈락). VCSL 실제 사본은 76/126이 0.65 미만이다(녹음·지연·음량 처리). 대담 FP는 화자 움직임으로 동적 증거가 생겨 결합 규칙도 피한다. 같은 배경 FP는 오디오 부재가 아니라 정적 배경이 화면 70% 이상을 차지하고 가장자리 해시 거리가 1~3인 시각 문제다.

---

## 9. 오디오 거부권 후보 `c326ff0` 측정 (2026-11-17, Antigravity `agy/audio-baseline`, 기준선 `main` `acfe594`)

원래 `docs/test-runs/20261117-audio-baseline-and-veto.md`. 후보: `codex/audio-veto` `c326ff0`(베이스 `8392163`), `audio_fingerprint_enabled = true`. Windows, BelowNormal, 단일 순차 실행. 합성 코퍼스는 같은 시드 `0x0E7A_1C0B`로 오디오를 보존해 재생성했다(127개 전부 오디오 있음, dub·music_swap은 다른 원본 오디오로 교체).

- **정확도**: 기준선과 후보가 모두 같다. 합성 FP 27(same_background 23/243, series_intro 3/35, partial_clip_pos 1, black_screen 0/81), Dup 676/689, Clip 173/180, dub 35/35, music_swap 15/15, VCSL 126/151(FP 0/315), FIVR ND 6/7·DS 5/34(FP 0/12). 후보는 동적 장면 일치(`DYNAMIC_MIN_MATCHES = 3`, `DYNAMIC_MIN_SHARE_X1000 = 200`)가 있으면 거부하지 않는데, 대담 FP는 얼굴·손짓 때문에 이 조건을 채웠다.

| 데이터 | 시간(기준 → 후보) | `dupesift.db`(기준 → 후보) | 피크 커밋 메모리 |
| --- | --- | --- | --- |
| 합성 127개 | 20.38 → 25.41 s (+24.7%), 오디오 추출 약 39.6 ms/파일 | 760 → 1,012 KB (+33.1%) | 201 → 232 MB |
| VCSL 46개 | 35.50 → 40.57 s (+14.3%) | 816 → 1,200 KB (+47.1%) | 118 → 125 MB |
| FIVR 55개 | 25.40 → 30.42 s (+19.8%) | 624 → 856 KB (+37.2%) | 95 → 103 MB |

- **VCSL 126 TP의 오디오 정렬**(11,025 Hz, 워드 약 123.8 ms):

| 기준 | 시각 오프셋 ±250 ms 미달 | ±8 워드(≈ ±1 s, `audio.rs` 기본) 미달 | ±2 s 미달 | ±2 s로 구제 |
| --- | --- | --- | --- | --- |
| S < 0.55 (후보 거부 임계치) | 41 (32.5%) | 26 (20.6%) | 19 (15.1%) | 22쌍(좁은 창 대비), 7쌍(8워드 대비) |
| S < 0.65 | 75 (59.5%) | 65 (51.6%) | 60 (47.6%) | 15쌍 |

  예: games `2986e105`↔`6a896651` 0.539 → ±2 s에서 0.744(+1,857 ms). 재업로드 사본은 컷 트림·A/V 1~2초 비동기·타임스탬프 왜곡이 흔하다.
- **판정**: 이득은 FP 제거 0·recall 0, 비용은 시간 +14~25%·DB +33~47%. 미채택([rejected-attempts](../rejected-attempts.md)). 오디오는 이후 [오디오 경로 설계](../design/precise-audio-route.md)대로 후보·부스트로만 쓴다.
