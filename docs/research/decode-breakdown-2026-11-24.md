# Decode Time Breakdown and Model-Independent Candidate Ceilings (2026-11-24)

목표: 속도 계획 2번(디코드)의 남은 모델 독립 후보들에 대해 실제 인코딩 영상(VCSL·FIVR·원본 소스·x265 기본 재인코딩, 테스트 패턴 배제)에서 처음 검사(cold scan) 시간 분해와 Amdahl 상한을 실측하고, 5% Amdahl 기준으로 우선순위와 채택 여부를 가린다. 임베딩 모델 교체(SSCD → 증류 학생 모델)는 별도 과제이므로 모델에 의존하는 최적화(예: 정밀 검사의 키프레임 표본)는 범위 밖이다. 제품 코드는 변경하지 않았다.

기준 소스: `db66e95a` (`dupesift-server.exe` release, SHA-256 `5118cf4f3d6990bbbb1ead1a7feef1de4e66c726cbf7d4c14cc26d91bbf0ced7`).

## 0. 측정 환경과 표본 분포

- **장비**: AMD Ryzen 5 5600G (6C/12T, 최대 클럭 3.901 GHz, AVX2, 비-VNNI), Windows, 데이터 저장장치 `D:` (`ST1000DM014-2UB10D`, 7200 RPM SATA HDD).
- **FFmpeg**: 제품 번들 LGPL `n9.0.1-11-ge47273f4d9-20260831` (`<저장소>/vendor/ffmpeg/windows-x86_64/ffmpeg.exe`). HEVC x265 기본 재인코딩 생성에만 `<저장소>/data/eval/ffmpeg/ffmpeg.exe` (`libx265`)를 썼고, 모든 디코드·프로브·해시 측정은 제품 번들로 실행했다.
- **실행 규칙**: 모든 무거운 측정은 PC 전체에서 하나씩, `BelowNormal` 우선순위, 임시 파일은 `D:`(`test-results/decode-breakdown-20261124/`). Windows FFmpeg CPU 시간은 `QueryProcessCycleTime`으로 계측했다(`docs/performance-maintenance.md`).
- **제품 서버 설정**: `ThrottleMode=full`, `WorkerLimit=6`, `RUST_LOG=info,dupesift_profile=info,dupesift_daemon::indexing=debug`. `D:`가 HDD로 감지되어 제품 `storage.rs`가 I/O 워커 상한 `capacity=2`, FFmpeg 디코드 슬롯 `ffmpeg_decode_slots=1`로 자동 제한했다.

### 표본 분포 (코덱·해상도·길이·평균 GOP)

| 표본군 | 파일 수 | 총 크기 | 코덱 / 해상도 | 평균 GOP (프레임) | 용도 |
| --- | ---: | ---: | --- | ---: | --- |
| VCSL 전체 (`data/eval/real/vcsl/videos`) | 46 (42 디코드, 4 EXACT 생략) | 667.3 MiB | H.264 268p–480p | 37–127 (표본 5편) | 제품 표준 cold scan, 꼬리 유휴 |
| FIVR 전체 (`data/eval/real/fivr/videos`) | 55 (55 디코드) | 284.0 MiB | H.264 268p–480p | 75–163 (표본 5편) | 제품 표준 cold scan, 꼬리 유휴 |
| 15편 분해 표본 (VCSL 5 + FIVR 5 + 소스 3 + HEVC 2) | 15 | 1,030.6 MiB | H.264 12편, MPEG-4 1편(`ED_1024.avi` 576p), HEVC 2편(1080p·720p) | VCSL 37.3–127.3, FIVR 74.7–162.6, `caminandes` 29.7, `tears` 17.7, `ED_1024` 80.1, HEVC 102.9–125.1 | FFmpeg 단계 분해(3라운드 교대), streamhash, ffprobe |
| 정밀 10편 부분집합 (VCSL 5 + FIVR 5) | 10 | 86.2 MiB | H.264 322p–480p (1,334 표본) | 37.3–162.6 | 제품 정밀 패스(`-Precise -PreciseSessions 1`) |
| HEVC 참조 그래프 6편 | 6 | 116.7 MiB | HEVC x265 기본 (`keyint=250`): 1080p 1편, 720p 1편, 360p `gopnat_hevc` 4편 | 101.5–129.8 | HEVC 참조 그래프 sparse decode 상한 |

---

## 1. 표준(Normal) 처음 검사 시간 분해

### 1.1 제품 `dupesift-server` 처음 검사 분해 (`dupesift_profile=info`)

`D:` HDD에서 `ffmpeg_decode_slots=1`, `capacity=2`로 실제 제품 처음 검사를 돌린 결과다. 분모는 스캔 시작(`HDD scan root detected`)부터 마지막 매칭 완료(`match pass timings`)까지의 벽시각이다.

> **계측 주의(검증됨)**: `base fingerprint pipeline profile`의 `total_ms`는 `probe_and_decode_sparse_budgets_streaming_planned_with_hwaccel` 진입 시점부터 재므로, `capacity=2` 워커 중 2번 워커가 1번 워커의 단일 HDD FFmpeg 슬롯(`decode_conc`)을 기다리는 대기 시간이 `base_fp.total_ms - uniform_stream.total_ms`에 포함된다(1번 파일 단독 차이는 `1543.3 - 1542.1 = 1.2 ms`로 실제 네이티브 MP4 프로브+마무리 비용만 반영). 따라서 전체 벽시각 분해는 직렬화된 `uniform_stream` 합계와 실제 스캔 벽시각으로 나눈다.

| 단계 | VCSL (46편, 42 디코드, 7,834프레임) | VCSL 비중 | FIVR (55편, 55 디코드, 4,688프레임) | FIVR 비중 |
| --- | ---: | ---: | ---: | ---: |
| **스캔 전체 벽시각 (시작→매칭 완료)** | **46,631.1 ms** | **100.00%** | **25,695.9 ms** | **100.00%** |
| FFmpeg 대기 (`stdout_read_ms`: 디코드+필터+파이프) | 42,263.1 ms | **90.63%** | 22,651.1 ms | **88.15%** |
| Rust 지문 콜백 합계 (`callback_ms`) | 3,389.8 ms | **7.27%** | 1,838.7 ms | **7.16%** |
| ↳ 기본 지문 (`base_fingerprint_ms`: pHash+뷰) | 1,658.5 ms | 3.56% | 961.9 ms | 3.74% |
| ↳ 선명도 (`quality_ms`: Laplacian 분산) | 1,432.3 ms | 3.07% | 779.0 ms | 3.03% |
| ↳ 부분 지문 (`partial_fingerprint_ms`) | 289.2 ms | 0.62% | 89.1 ms | 0.35% |
| ↳ 썸네일 캡처 (`thumbnail_ms`) | 5.1 ms | 0.01% | 6.0 ms | 0.02% |
| FFmpeg 프로세스 생성 (`spawn_ms`) | 696.8 ms | **1.49%** (16.6 ms/편) | 942.3 ms | **3.67%** (17.1 ms/편) |
| PTS 수신 대기 + 프레임 복사 (`timestamp_wait + pixel_copy`) | 3.0 ms | **0.01%** | 1.7 ms | **0.01%** |
| 자식 종료 대기·기타 (`post_wait` 등) | 134.3 ms | **0.29%** | 168.3 ms | **0.66%** |
| 매칭 (`exact+near+whole+partial+ranking`) | 35.0 ms | **0.08%** | 16.0 ms | **0.06%** |
| 비겹침 프로브·해시·DB 저장·스케줄링 | 109.1 ms | **0.23%** | 77.7 ms | **0.30%** |

- **DB·해시·프로브**: `index-store` 전용 쓰기 스레드와 2번 워커의 네이티브 MP4 프로브(`~1–2 ms/편`)·`quick_hash`가 디코드와 완전히 겹쳐 비겹침 벽시각은 **0.23–0.30%**, 마지막 파일 완료 후 매칭 시작 지연(`last_file_to_match_start_ms`)은 **1 ms**였다. 네이티브 파서가 지원하지 않는 컨테이너의 `ffprobe` 폴백은 단독 측정에서 **45.3 ms/편**(15편 합계 `0.680 s`, 디코드 대비 1.77%).

### 1.2 FFmpeg 내부 단계 분해 (15편 실제 영상, 3라운드 교대 중앙값 합계)

`scripts/research/measure-decode-breakdown.ps1 -Action ablation -Rounds 3`로 제품 `uniform_stream.rs` 인자를 단계별로 떼어내며 벽시각과 `QueryProcessCycleTime` CPU 시간을 쟀다.

| 모드 (제품 인자 누적) | 전체 15편 벽시각 | 벽시각 증분(%) | 전체 15편 CPU | CPU 증분(%) | VCSL 5편 벽시각 | FIVR 5편 벽시각 | HD 소스 3편 벽시각 | HEVC 2편 벽시각 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `decode_null` (`-skip_frame noref -skip_loop_filter all -threads:v 2 -f null -`) | **38.002 s** | **98.90%** (기저) | **51.847 s** | **91.82%** (기저) | 4.367 s | 2.735 s | 22.446 s | 8.455 s |
| `filter_null` (+ `select,showinfo,setparams,format=gray -f null -`) | **38.412 s** | **+1.07%** (+0.410 s) | **55.571 s** | **+6.60%** (+3.724 s) | 4.350 s | 2.692 s | 22.548 s | 8.823 s |
| `pipe_raw` (+ `-f rawvideo -pix_fmt gray -`, 제품 동일) | **38.424 s** | **+0.03%** (+0.012 s) | **56.463 s** | **+1.58%** (+0.892 s) | 4.321 s | 2.722 s | 22.541 s | 8.840 s |
| `precise_rgb` (`precise/decode.rs`: noref 없음, `fps=1,scale=320:320,rgb24`) | 52.991 s | +37.9% vs `pipe_raw` | 102.881 s | +82.2% vs `pipe_raw` | 6.796 s | 3.912 s | 30.369 s | 11.915 s |
| `streamhash` (`-map 0:v:0 -c:v copy -f streamhash -`, warm) | 3.392 s | 3.17 s/GB | 3.828 s | 3.58 CPU-s/GB | 0.390 s | 0.294 s | 2.527 s | 0.180 s |
| `ffprobe` (`-print_format json -show_format -show_streams`) | 0.680 s | 45.3 ms/편 | 0.527 s | 35.1 ms/편 | 0.232 s | 0.229 s | 0.143 s | 0.076 s |

- **핵심 결론**: 표준 처음 검사 벽시각의 **~87–90%는 순수 FFmpeg 디코드(`decode_null`)** 다. 필터(`select`+`showinfo`+`format=gray`)는 별도 필터 스레드에서 디코드와 겹쳐 벽시각 증분이 **+1.07%**(CPU **+6.60%**)에 불과하며, `rawvideo` 파이프 전송 증분은 벽시각 **+0.03%**(CPU **+1.58%**)다.

---

## 2. 정밀(Precise) 패스 분해 및 모델 가속(10x·40x) 투영

10편 실제 영상(VCSL 5 + FIVR 5, 1,334 표본, 그중 229개 = 17.2%는 기존 pHash 재사용)에 `dupesift-server -Precise -PreciseSessions 1`을 실행해 `precise extraction profile`을 수집했다.

- **현재 실측(SSCD FP32, 320 px, 2 intra threads)**:
  - 총 추출 시간 `88.880 s` (`66.63 ms/표본`):
    - **ONNX 추론**: `83.890 s` (`62.89 ms/표본`, 재사용 제외 추론 프레임당 `75.92 ms`, **94.39%**)
    - **파이프 노출 디코드 대기(`precise/mod.rs::decode_ms`)**: `3.247 s` (`2.43 ms/표본`, **3.65%**)
    - **전처리(`preprocess_ms`: RGB→CHW + pHash)**: `1.743 s` (`1.31 ms/표본`, **1.96%**)
    - **디코드+전처리 합계(현재 노출)**: `4.990 s` (`3.74 ms/표본`, **5.61%**)
- **숨겨진 실제 FFmpeg 디코드 비용**: 같은 10편의 단독 `precise_rgb` 벽시각 합계는 **`10.708 s` (`8.03 ms/표본`)** 다(CPU `20.89 s`). 현재는 추론(`62.89 ms/표본`)이 훨씬 느려 OS 파이프 버퍼 뒤에서 FFmpeg 디코드의 `7.46 s`(70%)가 추론과 겹쳐 숨겨진다.
- **학생 모델 가속 투영** (`docs/research/precise-model-swap-candidates-2026-11-23.md`의 `8.4 ms/f` [~10x], `1.9 ms/f` [~40x] 기준):

| 시나리오 | 추론 (ms/f) | 파이프 겹침 하한 기준 (`decode=2.43 ms/f`) | 비겹침/총작업 기준 (`decode=8.03 ms/f`) | 병목 판정 |
| --- | ---: | --- | --- | --- |
| **현재 (SSCD 실측)** | 62.89 | decode **3.7%**, pre 2.0%, 합 **5.6%** (총 66.63 ms/f) | decode **11.1%**, pre 1.8%, 합 **12.9%** (총 72.22 ms/f) | 추론 지배 (94.4%) |
| **10x 학생 (`8.4 ms/f`)** | 8.40 | decode **20.0%**, pre 10.8%, 합 **30.8%** (총 12.14 ms/f) | decode **45.3%**, pre 7.4%, 합 **52.6%** (총 17.74 ms/f) | 디코드≈추론 (공동 병목) |
| **40x 학생 (`1.9 ms/f`)** | 1.90 | decode **43.2%**, pre 23.2%, 합 **66.3%** (총 5.64 ms/f) | decode **71.5%**, pre 11.6%, 합 **83.1%** (총 11.24 ms/f) | **디코드가 주 병목** (추론보다 4.2배 느림) |

> **해석**: 현재 SSCD에서는 디코드 최적화가 정밀 패스에서 3.7%(5% 미만)지만, 학생 모델이 `8.4 ms/f`에 도달하면 디코드+전처리가 **31–53%**, `1.9 ms/f`에서는 FFmpeg 단독 디코드(`8.03 ms/f`) 자체가 추론(`1.90 ms/f`)을 4.2배 초과해 **66–83%** 의 지배적 병목이 된다.

---

## 3. 후보별 실측 Amdahl 상한

### 3a. In-process `libav` (CLI 파이프·프로세스 생성 제거)

- **제거 가능 구간**: `spawn_ms` + 파이프 전송(`pipe_raw - filter_null`) + `timestamp_wait_ms` + `pixel_copy_ms` + `post_wait_ms`.
- **실측 상한**:
  - **VCSL (42편, 평균 186프레임)**: `spawn` 1.49% + `pipe` 0.03% + `ts+copy` 0.01% + `post_wait` 0.29% = **1.82%** (벽시각), CPU 기준 파이프 증분 +1.58% 포함 시 **~3.4%**.
  - **FIVR (55편, 짧은 클립 평균 85프레임)**: `spawn` 3.67% + `pipe` 0.03% + `ts+copy` 0.01% + `post_wait` 0.66% = **4.37%** (벽시각).
  - **1080p·720p 장편 소스**: 파일당 `spawn` ~17 ms / 디코드 ~7,500 ms = **0.23%**, 파이프 **0.03%** → 합계 **< 0.5%**.
  - 비-MP4/MKV에서 `ffprobe`까지 통합해도 추가 상한은 파일당 45 ms(15편 전체 1.77%, 장편 0.6%).
- **판정**: 모든 실제 분포에서 **5% 미만**(장편 < 1%, 짧은 클립 1.8–4.4%). 프로세스 격리(디코더 크래시·메모리 누수 방지, `catch_unwind`+watchdog)와 LGPL 동적 링크 유지 비용을 감수할 근거 없음. **기각(5% 미만)**.

### 3b. 표준(pHash) + 정밀(Precise) 단일 공유 디코드

- **실측 비교 (10편 실제 영상, VCSL 5 + FIVR 5)**:
  - 표준 디코드(`uniform_stream`, `noref` + `skip_loop_filter all` + 흑백): **`7.043 s`** (제품 cold scan 벽시각 `7.246 s`).
  - 정밀 디코드(`precise_rgb`, 전체 프레임 + 디블록킹 + `fps=1,scale=320:320,rgb24`): **`10.708 s`** (표준보다 **+52% 느림**, CPU는 `20.89 s` vs `9.33 s`로 **+124%**).
  - 공유 디코드를 하려면 표준 패스가 `noref`/`skip_loop_filter` 없이 정밀과 동일한 디코드를 수행해야 하므로(또는 표준 패스에서 320×320 RGB를 함께 뽑아야 하므로 — `skip_loop_filter all` 유무가 pHash golden bit를 바꾸고 정밀 정확도 재검증이 필요함), **순 절감 상한은 `min(표준, 정밀)` = 표준 디코드 시간 `7.04 s`** 다(`10.71 s`를 아끼는 대신 표준이 `7.04 → 10.71 s`로 `+3.67 s` 늘어남).
- **표준+정밀 합산 벽시각 대비 Amdahl 상한**:
  - **현재 (SSCD, 총 `7.25 + 88.88 = 96.13 s`)**: 정밀 디코드의 70%가 추론과 겹쳐 있으므로 실제 벽시각 절감은 노출 대기분 `3.25 s`에서 표준 증가분 `3.67 s`를 빼면 **~0% 이하(순손실 가능)**, 비겹침 단순 합산 기준 상한도 `7.04 / 96.13` = **7.3%** 지만 현재는 실익 없음.
  - **10x 학생 (`8.4 ms/f`, 합산 벽시각 추정 `~23–25 s`)**: 순 절감 `7.04 s` → 상한 **~28–31%**.
  - **40x 학생 (`1.9 ms/f`, 합산 벽시각 추정 `~18–20 s`)**: 순 절감 `7.04 s` → 상한 **~35–39%**.
- **메모리·저장공간 비용**:
  - `320×320×3 = 307,200 B/프레임` (`~300 KiB/s`, **분당 18 MiB**, **1시간 영상 1편당 1.08 GiB** raw RGB). 1,000시간 라이브러리는 1 TB 이상이라 디스크에 원시 프레임을 저장하는 방식은 비현실적.
  - 선택지는 두 가지: (1) 정밀 모드에서 표준+정밀을 **같은 파이프에서 동시에 소비**(추가 저장 0, 메모리 배치 16프레임 ≈ 5 MiB; 단 정밀 추론 속도가 디코드 속도를 따라잡는 학생 모델 이후에야 표준 스캔이 막히지 않음), 또는 (2) JPEG q90 임시 캐시(~15–25 KiB/프레임, 시간당 ~60–90 MiB) — 다만 인코드/디코드 비용과 색 공간 오차 검증이 필요.
- **판정**: 현재 SSCD에서는 **보류(실익 없음)**. **학생 모델 교체(10x~40x) 이후 1순위 디코드 후보(상한 28–39%)** 로 재검토.

### 3c. 파일 내부 키프레임 경계 병렬 디코드 (QuickCodec 스타일)

여러 파일을 동시에 디코드하는 제품 구조에서는 **대기 큐가 비어 슬롯이 놀기 시작하는 꼬리 구간(tail idle)** 에서만 이득이 난다. `scripts/research/measure-decode-breakdown.ps1 -Action tail`로 실제 파일군을 폴더·이름 순(제품 `watcher.rs` 순서)으로 실행해 슬롯 유휴율을 쟀다.

| 실행 조건 | 파일 수 | 슬롯(`P`) | Makespan | 큐 소진 시각 | 꼬리 구간 | 전체 슬롯 유휴율 | 꼬리 슬롯 유휴율 (**Amdahl 상한**) | 가장 느린 파일 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| HDD 기본 (제품 `D:`) | 46 / 55 | 1 | 46.63 s / 25.70 s | — | 0 s | **0.00%** | **0.00%** | 단일 슬롯 100% 점유 |
| VCSL+FIVR (`Balanced` 유휴) | 102 | 3 | 31.63 s | 30.88 s | 0.75 s | 1.84% | **1.28%** | `c6b75977...mp4` (11.04 s) |
| VCSL+FIVR (`Full` SSD) | 102 | 6 | 22.01 s | 19.79 s | 2.21 s | 7.54% | **7.02%** | `c6b75977...mp4` (14.24 s) |
| VCSL+FIVR + 장편 HD 6편을 **맨 끝** 배치 (최악) | 108 | 6 | 35.23 s | 24.10 s | 11.13 s | 15.98% | **15.67%** | `c6b75977` (15.85 s), `tears` (14.10 s) |

- **해석**:
  - HDD(`P=1`)와 Balanced(`P=3`, 1.28%)에서는 **5% 미만**.
  - SSD `P=6`에서는 102편 웹 클립에서 **7.02%**, 장편 6편이 맨 뒤에 몰린 최악 순서에서 **15.67%** 가 나왔다.
  - **중요**: 장편이 꼬리에 몰리는 문제는 **파일 내부 분할 없이 파일 크기(또는 예상 길이) 내림차순 스케줄링(LPT)** 만으로 대부분 사라진다. 또한 1,000편 이상 실제 라이브러리에서는 꼬리 유휴 비율이 $O(L_{\max} / (N \cdot \bar{L}))$로 줄어 1% 미만으로 수렴한다. 파일 내부 키프레임 분할은 **단일 장편(예: 2시간 4K 영화 1~3편)만 새로 추가하는 증분 스캔**의 대기 시간 단축에만 의미가 있으며, `select` 필터의 전역 시간 격자 연속성·open-GOP 경계 검증 비용이 크다.
- **판정**: 대규모 처음 검사 기준 **기각(실제 대규모·Balanced/HDD < 5%, 소규모 꼬리는 LPT 스케줄링이 선행 대안)**.

### 3d. HEVC 참조 그래프 Sparse Decode vs 현재 `-skip_frame noref`

`scripts/research/analyze-hevc-refgraph.py`로 `ffmpeg -c:v copy -bsf:v trace_headers`에서 모든 슬라이스의 HEVC NAL 유형·POC·단기 참조 픽처 집합(RPS)을 파싱해 **정확한 GOP별 참조 DAG**를 복원하고, 1 fps 균일 표본(`select='isnan(prev_selected_t)+gte(t,prev_selected_t+1.000)'`)에 필요한 최소 전이 폐포(transitive closure) 프레임 수를 계산했다. 6편 전 파일에서 `unresolved_refs = 0`이었고, NAL 비참조 제외 프레임 수(`N_noref_nal`)가 실제 `ffmpeg -skip_frame noref` 디코드 프레임 수(`N_noref_ffmpeg`)와 **단 한 프레임의 오차도 없이 일치**했다.

| HEVC 파일 (`x265` 기본 `keyint=250`) | 해상도 | 전체 프레임 | 평균 GOP | `-skip_frame noref` 디코드 (=ffmpeg 검증) | `noref` 이미 절감 | 참조 그래프 최소 필요 (`N_sparse`) | `noref` 대비 불필요 프레임 (**프레임 상한**) | 헤더 파싱 시간 (`trace_headers`) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `caminandes_1080p_hevc_x265def.mp4` | 1920×1080 | 3,504 | 125.1 | 1,873 (=1,873) | 46.5% | 1,750 | **6.6%** (123장) | 0.978 s |
| `tears_720p_120s_hevc_x265def.mp4` | 1280×534 | 2,880 | 102.9 | 1,438 (=1,438) | 50.1% | 1,289 | **10.4%** (149장) | 0.643 s |
| `caminandes_360p_gopnat_hevc.mp4` | 640×360 | 3,504 | 129.8 | 1,428 (=1,428) | 59.2% | 1,314 | **8.0%** (114장) | 0.750 s |
| `BigBuckBunny_360p_gopnat_hevc.mp4` | 640×360 | 14,316 | 101.5 | 5,856 (=5,856) | 59.1% | 5,170 | **11.7%** (686장) | 2.811 s |
| `ED_1024_360p_gopnat_hevc.mp4` | 640×360 | 15,691 | 119.8 | 6,408 (=6,408) | 59.2% | 5,884 | **8.2%** (524장) | 3.081 s |
| `tears_360p_gopnat_hevc.mp4` | 640×360 | 17,620 | 108.1 | 7,198 (=7,198) | 59.1% | 6,437 | **10.6%** (761장) | 3.522 s |
| **합계 (가중 평균)** | — | **57,515** | — | **24,201** | **57.9%** | **21,844** | **9.7%** (2,357장) | — |

- **왜 Song 등(32.9–55.4%)보다 훨씬 작은가?**:
  1. 제품이 이미 `-skip_frame noref`로 전체 프레임의 **46.5–59.2%** 를 건너뛰고 있다(논문 비교 기준은 순차 전체 디코드).
  2. 논문은 GOP 32 프레임에 성긴 랜덤 접근(카메라당 10프레임)이지만, dupesift는 **매 1초(24–30프레임마다)** 촘촘하게 표본을 뽑는다. 평균 100–130프레임 계층적 B-피라미드 GOP 안에 1초 표본이 4–5개 들어가므로, 거의 모든 참조 프레임이 최소 한 표본의 참조 사슬에 걸린다.
- **실제 벽시각 상한**:
  - 100% HEVC 라이브러리에서도 프레임 수 상한이 **6.6–11.7% (가중 9.7%, 1080p는 6.6%)** 이다. 남는 프레임에 I-프레임(디코드 비용이 가장 큼)이 전부 포함되고, 그래프 구성·커스텀 디코더 오버헤드를 빼면 실제 벽시각 절감은 **~4–8%** 수준으로 추정된다.
  - H.264/MPEG-4/VP9 등이 섞인 일반 라이브러리에서 HEVC 비중이 50% 미만이면 전체 처음 검사 상한은 **< 5%** 로 떨어진다.
  - **라이선스·구현 제약**: `codec4AI`의 커스텀 FFmpeg 패치는 **GPL-3.0-or-later**라 MIT + LGPL FFmpeg인 dupesift에 통합할 수 없고, NVIDIA ACCV-Lab 구현은 NVDEC(지원 GPU) 전용이다.
- **판정**: **기각(또는 100% HEVC·성긴 표본 전용 장기 보류)**. 1 fps + `-skip_frame noref` 환경에서는 상한이 너무 작고 라이선스·복잡도 비용이 압도적으로 크다.

### 3e. 리먹스 `streamhash` 재사용

실제 라이브러리에서 리먹스 쌍 비율은 미지이므로, 후보 판별 패스(`ffmpeg -v error -nostdin -i <file> -map 0:v:0 -c:v copy -f streamhash -`)의 **GB당 비용**과 손익분기점을 보고한다.

| 표본군 | 총 크기 | Warm 벽시각 | Warm 비용 (s/GB) | Warm 처리량 | Warm CPU (CPU-s/GB) | 표준 디코드 대비 비용 비율 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 전체 15편 | 1.070 GB | 3.392 s | **3.17 s/GB** | 316 MB/s | 3.58 CPU-s/GB | 8.8% (`3.39 / 38.42 s`) |
| 대형 HD 소스 3편 (120–425 MiB) | 0.944 GB | 2.527 s | **2.68 s/GB** | 374 MB/s | 3.14 CPU-s/GB | 11.2% (`2.53 / 22.54 s`) |
| VCSL 5편 (5–22 MiB) | 0.065 GB | 0.390 s | **5.97 s/GB** | 168 MB/s | 6.19 CPU-s/GB | 9.0% (`0.39 / 4.32 s`) |
| FIVR 5편 (1–10 MiB) | 0.025 GB | 0.294 s | **11.76 s/GB** | 85 MB/s | 10.91 CPU-s/GB | 10.8% (`0.29 / 2.72 s`) |
| HEVC 2편 (7–27 MiB) | 0.036 GB | 0.180 s | **5.04 s/GB** | 198 MB/s | 5.23 CPU-s/GB | 2.0% (`0.18 / 8.84 s`) |

- **Cold HDD I/O 바닥**: `D:` HDD의 미캐시 순차 읽기 속도는 `105.2 MiB/s` (`9.5 s/GB`, `docs/rejected-attempts.md` 2026-11-20 실측). 파일이 페이지 캐시에 없는 cold 스캔에서 별도 패스로 `streamhash`를 돌리면 **최소 ~9.5 s/GB** 의 추가 디스크 읽기가 들며(디코드 전 선행 시 디코드 때 페이지 캐시 적중으로 일부 상쇄 가능), warm 기준으로는 **2.68–3.17 s/GB**(짧은 클립은 spawn 포함 6–12 s/GB)다.
- **손익분기점**: 모든 파일에 `streamhash`를 먼저 돌리면 표준 디코드 시간의 **~8.8–11.2%** 비용이 무조건 추가된다(HEVC는 2.0%). 따라서 라이브러리 전체에서 **리먹스 중복 파일 비율이 최소 ~10–15% 이상**(5% 순이득 기준 **~15–20% 이상**)이어야 Amdahl 5%를 넘는다. 단일 패스로 디코드와 동시에 해시하면 후보 판별은 0이지만 첫 파일의 디코드는 이미 끝난 뒤라 **두 번째 리먹스 파일에만** 적용되려면 패킷 해시가 디코드 *앞*에 있어야 한다.
- **판정**: 일반 라이브러리에서는 **기각/보류** (대량 리먹스가 흔한 특수 워크로드가 확인되기 전에는 5% 순이득 근거 없음).

---

## 4. 후보 순위 요약 (5% Amdahl 기준)

| 순위 | 후보 | 대상 분모 | 실측 Amdahl 상한 | 5% 기준 | 판정 및 비고 |
| ---: | --- | --- | ---: | :---: | --- |
| **1** | **3b. 표준+정밀 단일 공유 디코드** | 표준+정밀 합산 (학생 모델 후) | 현재 **~0%** (SSCD 겹침) → 10x **28–31%**, 40x **35–39%** | **현재 미달 / 모델 교체 후 통과** | **모델 교체 후 1순위**. 현재 SSCD에서는 착수 금지. |
| 2 | **3d. HEVC 참조 그래프 sparse decode** | 표준 처음 검사 (HEVC) | HEVC 단독 프레임 **6.6–11.7%** (가중 9.7%, 1080p 6.6%); 혼합 라이브러리 **< 5%** | 조건부 경계 / 혼합 미달 | `-skip_frame noref`가 이미 47–59% 절감. `codec4AI`는 **GPL-3.0** 비호환. **기각**. |
| 3 | **3c. 파일 내부 키프레임 병렬 디코드** | 표준 처음 검사 (꼬리 유휴) | HDD(P=1) **0%**, Balanced(P=3) **1.28%**, SSD(P=6) 웹102 **7.02%**, 최악 108 **15.67%** | 대규모·HDD 미달 | 소규모 꼬리는 **LPT(긴 파일 우선) 스케줄링**이 훨씬 단순한 선행 대안. **기각**. |
| 4 | **3a. In-process `libav` (파이프 제거)** | 표준 처음 검사 | 장편 **< 0.5%**, VCSL **1.82%**, FIVR **4.37%** | **미달 (< 5%)** | 파이프 증분 0.03%, spawn 1.5–3.7%. 프로세스 격리 상실. **기각**. |
| 5 | **3e. 리먹스 `streamhash` 재사용** | 표준 처음 검사 | 미지 (비용 **2.68–3.17 s/GB** warm, **~9.5 s/GB** cold HDD; 디코드의 ~9–11%) | 리먹스 >15% 필요 | 일반 라이브러리 근거 없음. **기각/보류**. |

**종합 권고**:
1. **지금(표준 스캔·현재 SSCD 기준) 바로 착수할 모델 독립 디코드 변경은 없다.** 표준 스캔 벽시각의 ~88–90%가 순수 FFmpeg 참조 프레임 디코드(`decode_null`) 자체이며, 남은 모든 모델 독립 후보(libav, 키프레임 분할, HEVC 참조 그래프, streamhash)는 실제 분포에서 5% 기준을 넘지 못하거나 라이선스·전제 조건에 걸린다.
2. **다음 실제 투자 대상은 계획 3번(학생 모델 교체)** 이다. 추론이 `8.4 ms/f`→`1.9 ms/f`로 내려오면 정밀 패스의 디코드+전처리 비중이 **31–53% → 66–83%** 로 뛰어오르므로, 그 시점에 **3b(표준+정밀 공유 디코드)** 와 정밀 전처리/디코드 최적화를 다시 꺼내는 것이 순서상 맞다.
3. 만약 소규모 SSD 라이브러리(`P=6`)에서 장편 파일이 끝에 걸려 체감 꼬리가 길어지는 사례가 보고되면, 파일 내부 분할(3c) 대신 **큐 정렬(파일 크기 내림차순 LPT)** 만 먼저 검토한다.

---

## 5. 인용 문헌·도구 검증

사용자 메모에 포함된 6건의 출처를 원문·저장소 기준으로 확인했다. **6건 모두 실존**한다.

| 항목 | 실존 여부 | 실제 제목·저자·주장 및 정확한 수치 | 코드 공개 및 라이선스 | dupesift 적용성 |
| --- | :---: | --- | --- | --- |
| **arXiv:2610.33079** (Song et al., `codec4AI`) | **실존** | *"Rethinking Video Storage for AI Training: Breaking Cross-Frame Dependencies for Efficient Random Access"* (Zetian Song 외). (1) **Dependency-Aware Sparse Decoding**: 기존 H.265 비트스트림에서 목표 프레임과 참조 조상만 복원(GOP 32, 카메라당 10프레임 랜덤 접근에서 순차 복원 대비 로딩 시간 **32.9–55.4% 감소**, 표 2). (2) **DDRA**: 오프라인 재인코딩으로 참조 깊이를 최대 2개 앵커(최대 3프레임 복원)로 제한, LeRobot v3 대비 **1.45× 처리량·58.7% 페이로드 절감**. | 공개됨: `github.com/kaname-madoka18/codec4AI` (**GPL-3.0-or-later**). | DDRA는 재인코딩이 필요해 원본 제자리 읽기 불변식 위반. Sparse decoding은 `-skip_frame noref` + 1 fps 기준 추가 상한 6.6–11.7%에 불과하고 **GPL-3.0 라이선스 비호환**. |
| **arXiv:2505.16175** (QuickVideo / QuickCodec) | **실존** | *"QuickVideo: Real-Time Long Video Understanding with System Algorithm Co-Design"* (TIGER-AI-Lab). 1시간 장편 VideoLLM 추론을 위한 시스템-알고리즘 공동 설계. (1) **QuickCodec**: 키프레임 경계 병렬 CPU 디코드로 순차 디코드 대비 **2–3× 가속**. (2) **QuickPrefill**: KV-캐시 프루닝으로 GPU 메모리 **50% 절감**, 정확도 **97% 유지**. (3) CPU 디코드+GPU 추론 파이프라인 겹침으로 종단 간 **3.5× 가속**(1시간 영상 ~70 s → ~20 s). | 공개됨: `github.com/TIGER-AI-Lab/QuickVideo`, `github.com/TIGER-AI-Lab/QuickCodec` (PyPI `quickcodec`). | 단일 장편 1편 처리용. dupesift는 이미 파일 단위 병렬 슬롯을 쓰므로 대규모 처음 검사에서는 꼬리 유휴(HDD 0%, P=3 1.3%, P=6 7.0%)에만 제한됨(3c). |
| **arXiv:2602.00153** (See Without Decoding) | **실존** | *"See Without Decoding: Motion-Vector-Based Tracking in Compressed Video"* (Axel Duché, Clément Chatelain, Gilles Gasso). I-프레임만 RGB 객체 탐지하고 P-프레임은 압축 도메인의 모션 벡터·변환 계수로 바운딩 박스를 전파하는 객체 추적기. MOTS15/17/20에서 RGB 기준 대비 최대 **3.7× 속도 향상**, 정확도 **~4% mAP@0.5 하락**. | 공개됨: `github.com/Fr4cti0n/See_without_decoding` (**라이선스 파일 없음 — All Rights Reserved**). | **다른 도메인(객체 추적)**. 재인코딩·크롭·색보정 중복 탐지는 픽셀 기반 시각 지문(pHash/임베딩)이 필요하며 모션 벡터는 재인코딩마다 달라짐. |
| **arXiv:2603.07694** (CDA-VSR) | **실존** | *"Compressed-Domain-Aware Online Video Super-Resolution"* (Yuhang Wang 외, **CVPR 2026 채택**). 저대역폭 온라인 초해상도(VSR)에서 비트스트림의 모션 벡터(MVGDA)·잔차 맵(RMGF)·프레임 유형(FTAR)을 활용해 REDS4 등에서 기존 온라인 VSR(TMP 등) 대비 높은 PSNR과 **~90 FPS** 추론 달성. | 공개됨: `github.com/sspBIT/CDA-VSR`. | **다른 도메인(초해상도 복원)**. 디코드 비용 절감이나 중복 탐지와 무관. |
| **TorchCodec** | **실존** | Meta의 PyTorch 네이티브 미디어 디코더(`meta-pytorch/torchcodec`). 내부적으로 FFmpeg `libav` C++ 바인딩을 사용해 CPU/CUDA에서 바로 PyTorch 텐서로 디코드. `seek_mode="approximate"` 등 ML 데이터로더용 랜덤 접근 최적화 제공. | 공개됨: `github.com/meta-pytorch/torchcodec` (BSD-3-Clause). | PyTorch/Python 전용 `libav` 래퍼. Rust 제품에서 `libav`를 직접 링크하는 효과의 상한은 3a에서 **< 0.5–4.4%** 로 측정됨. |
| **video-reader-rs** | **실존** | Rust + `ffmpeg-next`(`libav`) 기반 Python ML 비디오 로더(`gcanat/video_reader-rs`, 확장 포크 `wizyoung/video-reader-rs-next`). `decord` 대체용으로 키프레임 점프·배치 추출·디코드 시 리사이즈·비정상 PTS 처리 제공. | 공개됨: `github.com/gcanat/video_reader-rs`, `github.com/wizyoung/video-reader-rs-next`. | 내부 엔진이 동일한 FFmpeg `libav`이며, dupesift의 CLI 파이프 제거 상한은 3a에서 **< 0.5–4.4%** 로 5% 미만. |

---

## 6. 미측정 항목 및 한계

- **SSD 제품 서버 전체 스캔**: `D:`가 7200 RPM HDD라 제품 `dupesift-server` 실행은 `ffmpeg_decode_slots=1`로 자동 제한됐다. `P=3`/`P=6` 병렬 슬롯의 꼬리 유휴율은 독립 FFmpeg 큐 실행기(`measure-decode-breakdown.ps1 -Action tail`)로 측정했다.
- **`streamhash` cold HDD 단독 패스**: 15편 분해는 3라운드 교대 실행(페이지 캐시 warm) 기준 `2.68–3.17 s/GB`를 실측했고, cold HDD 바닥(`~9.5 s/GB`)은 같은 장비 `D:`의 기존 unbuffered 순차 읽기 실측(`105.2 MiB/s`, `docs/rejected-attempts.md`)에서 계산했다.
- **HEVC 실제 커스텀 디코더 벽시각**: `codec4AI` GPL-3.0 패치를 빌드하지 않고 비트스트림 참조 그래프의 정확한 프레임 수 상한(6.6–11.7%)만 실측했다.
- **정밀 10편의 오디오 병합(`merged_ffmpeg_args`) 분리**: 제품 정밀 실행은 영상+오디오 병합 경로를 사용했으며, 단독 `precise_rgb` 비교는 영상 전용(`ffmpeg_args`) 기준이다.

## 7. 재현 스크립트

- [scripts/research/measure-decode-breakdown.ps1](../../scripts/research/measure-decode-breakdown.ps1) — FFmpeg 단계 분해(`decode_null`, `filter_null`, `pipe_raw`, `precise_rgb`, `streamhash`, `ffprobe`, `QueryProcessCycleTime`) 및 멀티슬롯 꼬리 유휴 측정(`-Action tail`).
- [scripts/research/analyze-hevc-refgraph.py](../../scripts/research/analyze-hevc-refgraph.py) — HEVC `trace_headers` 기반 정확한 참조 DAG 복원 및 `-skip_frame noref` 대비 1 fps sparse decode 상한 계산.
- `summarize-decode-breakdown.py`(2026-12-11 삭제, 측정 결과 폴더가 남아 있지 않음; `git show d6d6b905:scripts/research/summarize-decode-breakdown.py`) — 제품 서버 로그(`dupesift_profile`), 꼬리 CSV, 표본 메타데이터 집계.
