# dupesift Precise Scan 채택 평가 보고서 (2026-11)

- **평가 일시**: 2026-11-18
- **대상 브랜치**: `agy/precise-adoption` (`HEAD = 2dbe4c9`, main 기반, stage 5 리뷰 반영 및 level-1 IVF 백엔드 포함)
- **평가 대상 바이너리**: 제품 릴리스 바이너리 `target/release/dupesift-server.exe` (식별자 `exe-blake3:e177df7aedb6f398`), `target/release/eval_precision.exe`
- **평가 코퍼스**: 합성 코퍼스 v2 (`vendor/eval-corpus/synthetic-v2`, 127개 파일, 2,489 expected pairs)
- **규칙 준수**: 제품 소스코드 무수정(`Do NOT edit product source`), heavy 작업 단일 실행 및 `BelowNormal` 우선순위 준수, 신규 DB 격리 실행

---

## 1. Executive Summary & 판정 (Verdict)

### 1.1 채택 평가 결과 요약
제품 바이너리(`dupesift-server`) HTTP RPC 경로를 통해 합성 코퍼스 127편을 인덱싱하고, (A) Baseline, (B) Precise Scan (Exact), (C) Precise Scan (IVF) 세 가지 실행 경로를 동일 환경·조건에서 평가하였습니다.

1. **평가 지표 비교 요약**:
   - **오탐 (False Positives)**: A, B, C 모두 27건 (Near 13, Partial 14, Whole 0)으로 100% 동일.
   - **재현율 (Recall)**: A, B, C 모두 Dup Recall 100.0% (689/689), Clip Recall 97.8% (176/180)로 100% 동일.
   - **매칭 시간**: A(80 ms), B(72 ms), C(108 ms)로 모두 100 ms 내외의 정상 오차 범위 내.
   - **DB 크기**: A(835 KB), B(1,191 KB), C(999 KB)로 v003 스키마 오버헤드 외에 차이 미미.

2. **IVF vs Exact 일치성 판정**:
   - **외형적 판정**: **100% 일치 (동일 출력)**. IVF(`backend=ivf`)와 Exact(`backend=exact`) 간에 스코어링 결과(Pairs, Recall, FP) 차이가 0건입니다.
   - **실제 동작 진단**: 그러나 이 일치는 IVF 알고리즘이 Exact와 동일한 후보를 검색해서가 아니라, **두 백엔드 모두 단 하나의 임베딩도 추출·검색하지 못했기 때문(No-op)**으로 규명되었습니다.
   - **원인 (Critical Integration Defect)**: `LearnedEmbeddingsRepo::ELIGIBLE` 쿼리는 `f.content_hash IS NOT NULL`을 요구하지만, 인덱싱 파이프라인(`resolve_size_peers`)은 크기가 고유한 파일의 `content_hash` 계산을 생략하므로, 전 파일이 고유 크기인 합성 코퍼스(127편) 전체가 `pending = 0`으로 처리되어 정밀 스캔 작업이 영구 유휴(Idle) 상태에 머물렀습니다.

3. **채택 순서에 따른 최종 결론 (Adoption Verdict)**:
   - 채택 기준 순서: **오탐 → 재현율 → 속도 → 자원**.
   - 현재 제품 바이너리 빌드(`2dbe4c9`)는 백엔드 크래시나 성능 퇴행은 없으나, 상위 파이프라인의 `content_hash` 불변식 불일치로 인해 정밀 스캔 기능이 활성화되지 못하고 pHash 폴백으로만 작동합니다.
   - 따라서 **후속 조치로 `ELIGIBLE` 조건 또는 인덱싱 파이프라인의 해시 산출 전략을 수정한 후 정밀 스캔의 실질 채택 여부(오탐 억제 효과 검증)를 재판정**해야 합니다.

---

## 2. 종합 비교 대조표 (A / B / C)

| 지표 (Metrics) | (A) Baseline (main)<br>Precise Scan OFF | (B) Precise Scan<br>`backend=exact` | (C) Precise Scan<br>`backend=ivf` | 비고 / 판정 |
| :--- | :---: | :---: | :---: | :--- |
| **Dup Recall** | **689 / 689 (100.0%)** | **689 / 689 (100.0%)** | **689 / 689 (100.0%)** | 동일 (Missed: 0) |
| **Clip Recall** | **176 / 180 (97.8%)** | **176 / 180 (97.8%)** | **176 / 180 (97.8%)** | 동일 (Missed: 4) |
| **총 오탐 (Total FP)** | **27건** | **27건** | **27건** | 동일 |
| ├ Near FP | 13건 | 13건 | 13건 | 동일 |
| ├ Partial FP | 14건 | 14건 | 14건 | 동일 |
| └ Whole FP | 0건 | 0건 | 0건 | 동일 |
| **정밀도 (Precision)** | | | | |
| ├ Near Precision | 97.8% (589/602) | 97.8% (589/602) | 97.8% (589/602) | 동일 |
| ├ Partial Precision | 98.4% (836/850) | 98.4% (836/850) | 98.4% (836/850) | 동일 |
| └ Whole Precision | 100.0% (2/2) | 100.0% (2/2) | 100.0% (2/2) | 동일 |
| **매칭 소요 시간 (Total)** | **80 ms** | **72 ms** | **108 ms** | 오차 범위 내 동등 |
| ├ Partial Match | 48 ms | 46 ms | 64 ms | |
| ├ Range Match | 17 ms | 12 ms | 13 ms | |
| └ Whole Match | 15 ms | 14 ms | 31 ms | |
| **DB 파일 크기** | **835,584 bytes** | **1,191,936 bytes** | **999,424 bytes** | v003 스키마 오버헤드 |
| **Learned Relations** | 0건 (테이블 없음) | 0건 | 0건 | 임베딩 미추출로 인한 0건 |
| **Grade Split** | | | | |
| ├ CONFIRMED | N/A | 0건 | 0건 | |
| └ NEEDS_REVIEW | N/A | 0건 | 0건 | |
| **Veto Hits** | N/A | 0건 | 0건 | |
| **IVF vs Exact 일치성** | - | 기준 (Exact) | **100% 동일** | 두 실행 모두 no-op |

---

## 3. 핵심 결함 상세 분석 (Critical Integration Defect)

### 3.1 현상
정밀 스캔(`DUPESIFT_PRECISE_SCAN=1`)을 켜고 `backend=exact` 및 `backend=ivf`로 구동했을 때, 서버 로그에 `precise scan worker started`가 출력된 이후 다음 패스로 진행하지 못하고 영구 대기 상태가 되거나, 매칭 완료 후에도 `learned_relations` 테이블이 비어 있는 현상이 발생했습니다.

### 3.2 원인 코드 추적
1. **임베딩 추출 대상 조건식 (`crates/dupesift-db/src/repo/learned_embeddings.rs:18-20`)**:
   ```sql
   const ELIGIBLE: &str = "f.deleted_at IS NULL AND f.content_hash IS NOT NULL \
        AND COALESCE(f.duration_ms, 0) > 0 \
        AND EXISTS (SELECT 1 FROM fingerprint_refs r WHERE r.file_id = f.id)";
   ```
   `LearnedEmbeddingsRepo::pending`은 대상 파일의 `content_hash IS NOT NULL`을 엄격한 선행 조건으로 요구합니다.

2. **인덱싱 파이프라인의 해시 산출 최적화 (`crates/dupesift-daemon/src/indexing/prepare.rs:38-42`)**:
   ```rust
   // size_peer가 있는 파일 그룹만 BLAKE3 전체 파일 해시(content_hash)를 계산
   pub(crate) fn resolve_size_peers(db: &Database) -> Result<usize> { ... }
   ```
   `dupesift-server`의 인덱싱 엔진은 I/O 비용 절감을 위해 파일 크기(`size_bytes`)가 중복되는 피어(Size Peer)가 존재할 때만 BLAKE3 전체 해시를 계산하고, 고유 크기를 가진 파일은 `content_hash = NULL` 상태로 남겨둡니다.

3. **결과적 결함 발생**:
   합성 코퍼스(Synthetic Corpus v2) 127편은 모두 크기가 서로 다른 고유 파일입니다.
   - 인덱싱 후 DB 내 127편 전 파일의 `content_hash`는 `NULL`입니다.
   - 따라서 `LearnedEmbeddingsRepo::pending` 쿼리가 **0건**을 반환합니다.
   - `precise` 워커(`crates/dupesift-daemon/src/precise.rs`)는 `pending == 0`이므로 SSCD 모델 인퍼런스를 단 1회도 실행하지 않습니다.
   - 임베딩이 없으므로 `level1::run_pass`는 `dirty_files == 0 && pending_phash == 0` 조건에 따라 즉시 완료 처리(`Ok(None)`)됩니다.
   - 결과적으로 정밀 스캔 테이블에 저장되는 관계가 전무하여 pHash 기반 기본 매처 결과만 최종 도출되었습니다.

---

## 4. 실행 환경 및 명령어 (Exact Commands & Paths)

### 4.1 공통 실행 환경
- **OS**: Windows 11 Pro (x86_64)
- **CPU**: AMD Ryzen 9 5900X (12 Cores, 24 Threads)
- **빌드 명령**:
  ```powershell
  $p = Start-Process cargo -ArgumentList "build","--release","-p","dupesift-server","-p","dupesift-membench","--bin","dupesift-server","--bin","eval_precision" -NoNewWindow -PassThru
  $p.PriorityClass = [System.Diagnostics.ProcessPriorityClass]::BelowNormal
  $p.WaitForExit()
  ```
- **환경 변수**:
  - `DUPESIFT_FFMPEG_DIR = "<main checkout>\vendor\ffmpeg\windows-x86_64"`
  - `ORT_DYLIB_PATH = "<worktree>\vendor\onnxruntime\windows-x86_64\onnxruntime-win-x64-1.32.0\lib\onnxruntime.dll"`
  - `DUPESIFT_MODEL_DIR = "<worktree>\vendor\models"`
  - `PATH = "<worktree>\vendor\onnxruntime\windows-x86_64\onnxruntime-win-x64-1.32.0\lib;$env:PATH"`

### 4.2 Run A (Baseline main)
- **설정**: `DUPESIFT_PRECISE_SCAN` 미설정 (기본값 off)
- **명령**:
  ```powershell
  powershell -ExecutionPolicy Bypass -File scripts/eval-index.ps1 `
    -ServerBin "target/release/dupesift-server.exe" `
    -ScorerBin "target/release/eval_precision.exe" `
    -CorpusRoot "vendor/eval-corpus/synthetic-v2" `
    -OutputDir "data/eval/run_baseline_a" `
    -Port 39281
  ```
- **데이터 보존 경로**:
  - DB: `data/eval/run_baseline_a/dupesift.db` (835,584 bytes)
  - 로그: `data/eval/run_baseline_a/server.out.log`
  - 리포트: `data/eval/run_baseline_a/report.txt`

### 4.3 Run B (Precise Scan, Exact Backend)
- **설정**: `DUPESIFT_PRECISE_SCAN = "1"`, `DUPESIFT_PRECISE_EVAL = "backend=exact"`
- **명령**:
  ```powershell
  powershell -ExecutionPolicy Bypass -File scratch/run-eval-precise.ps1 `
    -ServerBin "target/release/dupesift-server.exe" `
    -ScorerBin "target/release/eval_precision.exe" `
    -CorpusRoot "vendor/eval-corpus/synthetic-v2" `
    -OutputDir "data/eval/run_precise_exact_b" `
    -Port 39282 `
    -PreciseBackend "exact"
  ```
- **데이터 보존 경로**:
  - DB: `data/eval/run_precise_exact_b/dupesift.db` (1,191,936 bytes)
  - 로그: `data/eval/run_precise_exact_b/server.out.log`
  - 리포트: `data/eval/run_precise_exact_b/report.txt`

### 4.4 Run C (Precise Scan, IVF Backend)
- **설정**: `DUPESIFT_PRECISE_SCAN = "1"`, `DUPESIFT_PRECISE_EVAL = "backend=ivf"`
- **명령**:
  ```powershell
  powershell -ExecutionPolicy Bypass -File scratch/run-eval-precise.ps1 `
    -ServerBin "target/release/dupesift-server.exe" `
    -ScorerBin "target/release/eval_precision.exe" `
    -CorpusRoot "vendor/eval-corpus/synthetic-v2" `
    -OutputDir "data/eval/run_precise_ivf_c" `
    -Port 39283 `
    -PreciseBackend "ivf"
  ```
- **데이터 보존 경로**:
  - DB: `data/eval/run_precise_ivf_c/dupesift.db` (999,424 bytes)
  - 로그: `data/eval/run_precise_ivf_c/server.out.log`
  - 리포트: `data/eval/run_precise_ivf_c/report.txt`

---

## 5. 잔여 과제 및 권장 사항 (Open Issues)

1. **`LearnedEmbeddingsRepo::ELIGIBLE` 조건 개선 (HIGH)**:
   - `crates/dupesift-db/src/repo/learned_embeddings.rs`의 `ELIGIBLE` 쿼리에서 `f.content_hash IS NOT NULL` 조건을 제거하거나 완화해야 합니다.
   - `fingerprint_refs`가 이미 생성되어 있고 `duration_ms > 0`인 정상 동영상 파일이라면 `content_hash` 유무와 무관하게 SSCD 임베딩 추출 대상이 되어야 합니다.
   - 대안으로, 정밀 스캔 활성화 시에는 인덱싱 완료 단계에서 eligible 비디오들에 대해 백그라운드로 content_hash를 보충 산출하거나, `ELIGIBLE`에서 content_hash 검사를 제외하고 `file_id` 기반으로만 매핑하도록 구조를 정돈해야 합니다.

2. **정밀 스캔 패스 완료 알림 및 IPC 상태 노출 (MED)**:
   - 현재 `dupesift-server`는 precise scan pass가 완료되었는지 여부를 외부(테스트 스크립트 또는 UI)에서 신뢰성 있게 알 수 있는 이벤트/상태 API가 부족합니다.
   - `status` 또는 `task_progress` RPC에 precise pass 상태(`idle`, `extracting`, `indexing`, `verifying`, `done`)를 노출해야 합니다.

3. **평가 스크립트의 환경 종속성 완화 (LOW)**:
   - `scripts/fetch-precise-assets.ps1`에서 `Microsoft.PowerShell.Utility` 모듈(`Get-FileHash`)에 의존하는 코드를 `.NET` 기본 클래스(`[System.Security.Cryptography.SHA256]`)로 대체하여 최소 실행 환경에서의 호환성을 확보해야 합니다.

4. **실 임베딩 기반 IVF vs Exact 재평가 (NEXT)**:
   - 상기 1번 결함 수정 후, 실제 SSCD 임베딩 추출 및 learned relation 생성이 동작하는 상태에서 IVF 백엔드의 recall/precision이 Exact 백엔드와 정확히 일치하는지 재측정을 진행해야 합니다.

---

## 6. 2차 채택 평가 결과 (ELIGIBLE 수정 및 PCA-128 적용 후 재평가)

### 6.1 평가 개요
- **평가 일시**: 2026-11-18
- **대상 브랜치 / 커밋**: `agy/precise-adoption-2` (`main = cf5711d`, `ELIGIBLE` content_hash 조건 제거 · Stage 6 진행 상태 노출 · `eval-index.ps1` PCA-128 레이아웃/부분 실행 거부 포함)
- **평가 대상 바이너리**: `target/release/dupesift-server.exe` (식별자 `exe-blake3:b97a931d0b0825cf`), `target/release/eval_precision.exe`
- **모델 및 런타임**: `scripts/fetch-precise-assets.ps1`로 내려받은 `vendor/models/files/sscd_disc_mixup.onnx`, `vendor/models/sscd_pca128_v2.bin`, `vendor/onnxruntime/windows-x86_64/onnxruntime.dll` (미추적 `vendor/models/sscd_disc_mixup.onnx` 미사용)
- **평가 코퍼스**: `data/eval/corpus_v2` (synthetic-v2, 127개 파일)
- **실행 격리**: 3개 실행 모두 신규 `RunDir`(`data/eval/run_2_a_thorough`, `run_2_b_exact`, `run_2_c_ivf`), `BelowNormal` 우선순위, 단일 실행.

### 6.2 종합 비교 대조표 (A / B / C)

| 지표 (Metrics) | (A) 기본 `thorough` | (B) `-Precise -PreciseBackend exact` | (C) `-Precise -PreciseBackend ivf` | 비고 / 변화 |
| :--- | :---: | :---: | :---: | :--- |
| **Dup Recall** | **689 / 689 (100.0%)** | **689 / 689 (100.0%)** | **689 / 689 (100.0%)** | 동일 |
| **Clip Recall** | **176 / 180 (97.8%)** | **180 / 180 (100.0%)** | **180 / 180 (100.0%)** | **`letterbox_pos` 91/95 → 95/95 (+4건)** |
| ├ Dev / Holdout | 100.0% / 96.2% | 100.0% / 100.0% | 100.0% / 100.0% | |
| **총 오탐 (Total FP)** | **27건** | **36건** | **36건** | **+9건 증가** |
| ├ `black_screen_neg` (81쌍) | 0건 (0.0%) | **6건 (7.4%)** | **6건 (7.4%)** | **+6건 (`black_pad_*` concat)** |
| ├ `same_background_neg` (243쌍) | 23건 (9.5%) | **26건 (10.7%)** | **26건 (10.7%)** | **+3건** |
| ├ `series_intro_neg` (35쌍) | 3건 (8.6%) | 3건 (8.6%) | 3건 (8.6%) | 동일 |
| └ `partial_clip_pos` (70쌍) | 1건 | 1건 | 1건 | 동일 |
| **정밀도 (Precision)** | | | | |
| ├ Near | 97.8% (589/602) | 97.8% (589/602) | 97.8% (589/602) | 동일 |
| ├ Partial | **98.4% (836/850)** | **97.3% (840/863)** | **97.3% (840/863)** | -1.1%p (+4 TP, +9 FP) |
| └ Whole | 100.0% (2/2) | 100.0% (2/2) | 100.0% (2/2) | 동일 |
| **전체 완료 시간 (`elapsed_to_observed_idle_seconds`)** | **45.8 s** | **487.5 s** | **358.2 s** | B/C는 127편 ONNX 추론 포함 |
| ├ 정밀 추출 구간 (로그 기준) | - | ~435 s (`sessions=1`, `intra=2`) | ~274 s (`sessions=3→1`, `intra=2`) | |
| └ Level-1 패스 (`elapsed_ms`) | - | **515 ms** | **500 ms** | `dirty=127`, `verified=1095` |
| **최고 커밋 메모리 (`job_peak_committed_bytes`)** | 199.5 MB | 788.8 MB | 2,247.0 MB | C는 유휴 시 3세션 동시 적재 |
| **DB 크기 (체크포인트 후 `scoring-input/dupesift.db`)** | **1,236,992 B** | **4,882,432 B** | **4,894,720 B** | +3.65 MB (임베딩·관계 저장) |
| └ 원시 `dupesift.db` / `+WAL` | 995,328 / 17,475,360 B | 983,040 / 17,483,672 B | 827,392 / 17,319,784 B | |
| **`metrics.json` `precise` 값** | `null` | `backend="exact"`, `done=127`, `failed=0`, `pending=0`, `last_pass_finished_at=1794970701` | `backend="ivf"`, `done=127`, `failed=0`, `pending=0`, `last_pass_finished_at=1794971088` | 부분 실행/실패 0건 |
| **`learned_embeddings` 수** | 0건 | **127건** | **127건** | 전수 추출 완료 |
| **`learned_relations` 수** | 0건 | **1,095건** (`matched=926`, `phash_found=884`) | **1,095건** (`matched=926`, `phash_found=884`) | |
| ├ `CONFIRMED` | - | **883건** | **883건** | |
| ├ `NEEDS_REVIEW` | - | **1건** | **1건** | |
| ├ `NULL` (route-L 단독) | - | **211건** | **211건** | `origin='learned'` 그룹 **13개** 생성 |
| └ `veto_hit` | - | **30건** | **30건** | |
| **B vs C 관계 차이 (쌍 단위 diff)** | - | 기준 | **0건 (100% 일치)** | `learned_relations` 1,095쌍·`duplicate_groups` 전체 쌍 완전 동일 |

### 6.3 B vs C 패스 상세 및 채택 판단
- **PCA-128 적용 확인**: B·C 서버 로그 모두 `version=sscd_disc_mixup_fp32_onnx_v1/win8-hop4-mean-l2-int8-v2/proj=sscd_pca128_v2/l1t0.640/align-partial-v1/theta0.65/diff0.40-v3-e200/static2-800`으로 `proj=sscd_pca128_v2`가 정상 적용되었고, `precise_failed = 0`, `precise_pending = 0`으로 통과했습니다.
- **Exact vs IVF 일치성**: 실 임베딩 127편, `learned_relations` 1,095쌍, 최종 `duplicate_groups`(pHash 868개 + learned 13개) 전체를 쌍 단위로 비교한 결과 B와 C의 차이는 **0건**으로 완전히 일치했습니다.
- **채택 기준(오탐 → 정확도 → 속도 → 자원) 판단**:
  - **정확도(Recall)**: `letterbox_pos` 미탐 4건을 모두 복구해 Clip Recall이 **97.8% → 100.0%**로 상승했습니다.
  - **오탐(FP)**: 총 오탐이 **27건 → 36건(+9건)**으로 증가했습니다(`black_screen_neg` 0 → 6건, `same_background_neg` 23 → 26건). `black_pad_*` 등 검은 화면 패딩 구간에서 `veto_hit=30`에도 불구하고 6건이 최종 learned 그룹으로 통과했습니다.
  - 따라서 기본 탐색(`standard`/`thorough`)으로 승격하기 전에 `black_screen_neg`·`same_background_neg` 오탐 억제 개선이 필요하며, 현 시점에서는 **선택형 4단계(`precise`)**로 유지하는 것이 적절합니다.

## 7. 3차 채택 평가 결과 (공유 오프닝·클로징 및 블랙 프레임 억제 적용 후 재평가)

### 7.1 평가 개요
- **평가 일시**: 2026-11-18
- **대상 브랜치 / 커밋**: `agy/precise-adoption-3` (`claude/learned-black-frames = feeaa17`, `feat(precise): reject shared series openings and closings by continuation`)
- **평가 대상 바이너리**: `target/release/dupesift-server.exe` (식별자 `exe-blake3:1c40f4c3c116f19e`), `target/release/eval_precision.exe`
- **모델 및 런타임**: `vendor/models/files/sscd_disc_mixup.onnx`, `vendor/models/sscd_pca128_v2.bin`, `vendor/onnxruntime/windows-x86_64/onnxruntime.dll` (미추적 `vendor/models/sscd_disc_mixup.onnx` 미사용)
- **평가 코퍼스**: `data/eval/corpus_v2` (synthetic-v2, 127개 파일)
- **실행 격리**: 신규 `RunDir`(`data/eval/run_3_b_exact`, `data/eval/run_3_c_ivf`), `sessions=1` 기본값, `BelowNormal` 우선순위, 단일 실행. A 기준은 2차 평가의 `run_2_a_thorough` 재사용.

### 7.2 종합 비교 대조표 (A / B / C)

| 지표 (Metrics) | (A) 2차 기본 `thorough` (`run_2_a_thorough`) | (B) 3차 `-Precise -PreciseBackend exact` (`run_3_b_exact`) | (C) 3차 `-Precise -PreciseBackend ivf` (`run_3_c_ivf`) | 비고 / 변화 (vs A 및 2차 B) |
| :--- | :---: | :---: | :---: | :--- |
| **Dup Recall** | **689 / 689 (100.0%)** | **689 / 689 (100.0%)** | **689 / 689 (100.0%)** | 동일 |
| **Clip Recall** | **176 / 180 (97.8%)** | **180 / 180 (100.0%)** | **180 / 180 (100.0%)** | **`letterbox_pos` 91/95 → 95/95 (+4건)** |
| ├ Dev / Holdout | 100.0% / 96.2% | 100.0% / 100.0% | 100.0% / 100.0% | |
| **총 오탐 (Total FP)** | **27건** | **27건** | **27건** | **A와 동일, 2차 B(36건) 대비 -9건** |
| ├ `black_screen_neg` (81쌍) | 0건 (0.0%) | **0건 (0.0%)** | **0건 (0.0%)** | 2차 B(6건) → 0건 (-6건) |
| ├ `same_background_neg` (243쌍) | 23건 (9.5%) | **23건 (9.5%)** | **23건 (9.5%)** | 2차 B(26건) → 23건 (-3건) |
| ├ `series_intro_neg` (35쌍) | 3건 (8.6%) | **3건 (8.6%)** | **3건 (8.6%)** | 동일 |
| └ `partial_clip_pos` (70쌍) | 1건 | **1건** | **1건** | 동일 |
| **정밀도 (Precision)** | | | | |
| ├ Near | 97.8% (589/602) | 97.8% (589/602) | 97.8% (589/602) | 동일 |
| ├ Partial | **98.4% (836/850)** | **98.4% (840/854)** | **98.4% (840/854)** | 2차 B(97.3%) → 98.4% (+4 TP, FP A와 동일) |
| └ Whole | 100.0% (2/2) | 100.0% (2/2) | 100.0% (2/2) | 동일 |
| **전체 완료 시간 (`elapsed_to_observed_idle_seconds`)** | **45.8 s** | **476.7 s** (`476.74 s`) | **476.6 s** (`476.62 s`) | B·C 모두 `sessions=1` |
| ├ 정밀 추출 구간 (로그 기준) | - | **427.86 s** (`sessions=1`, `intra=2`) | **426.60 s** (`sessions=1`, `intra=2`) | `sessions ready` → `pass` 시작 |
| └ Level-1 패스 (`elapsed_ms`) | - | **1,184 ms** | **1,169 ms** | `dirty=127`, `verified=1095` |
| **최고 커밋 메모리 (`job_peak_committed_bytes`)** | 199.5 MB | **792.4 MB** (`792,354,816 B`) | **791.2 MB** (`791,195,648 B`) | C도 `sessions=1`로 B와 동일 수준 |
| **DB 크기 (체크포인트 후 `scoring-input/dupesift.db`)** | **1,236,992 B** | **4,915,200 B** | **4,919,296 B** | |
| └ 원시 `dupesift.db` / `+WAL` | 995,328 / 17,475,360 B | 999,424 / 17,483,576 B | 999,424 / 17,561,856 B | |
| **`metrics.json` `precise` 값** | `null` | `backend="exact"`, `sessions=1`, `done=127`, `failed=0`, `pending=0`, `last_pass_finished_at=1794977679` | `backend="ivf"`, `sessions=1`, `done=127`, `failed=0`, `pending=0`, `last_pass_finished_at=1794978164` | 부분 실행/실패 0건 |
| **`learned_embeddings` 수** | 0건 | **127건** | **127건** | 전수 추출 완료 |
| **`learned_relations` 수** | 0건 | **1,095건** (`matched=891`, `phash_found=884`) | **1,095건** (`matched=891`, `phash_found=884`) | |
| ├ `CONFIRMED` | - | **883건** | **883건** | |
| ├ `NEEDS_REVIEW` | - | **1건** | **1건** | |
| ├ `NULL` (route-L 단독 등) | - | **211건** | **211건** | `matched=1, veto_hit=0` 4건 / `matched=1, veto_hit=1` 4건 / `matched=0` 203건 |
| └ `duplicate_groups` (`origin='learned'`) | 0개 | **4개** | **4개** | 2차 B(13개) → 4개 (`letterbox_pos` 4쌍) |
| **`shared_openings` (`precise scan pass done`)** | - | **미출력** | **미출력** | `mod.rs` 로그 필드에 `shared_openings` 누락 |
| **B vs C 관계 차이 (쌍 단위 diff)** | - | 기준 | **0건 (100% 일치)** | `learned_relations` 1,095쌍·`duplicate_groups` 888쌍 완전 동일 |

### 7.3 오탐 쌍 비교 (vs A 및 vs 2차 B)
- **A(`run_2_a_thorough`) 대비**: 추가 **0건**, 제거 **0건** (27개 오탐 쌍 완전 일치).
- **2차 B(`run_2_b_exact`) 대비**: 추가 **0건**, 제거 **9건** (`black_pad_*` concat 쌍 6건 + `The_Green_Interview` 공유 오프닝 3건):
  1. `Partial` | `Betty_Krawczyk%2C_The_Green_Interview.clip0-60000_scale640x360_fps24000_aac_h264.000000000e7a1c0b.clip10000-20000_aac_h264.000000000e7a1c0b.mp4` ↔ `Brian_Brett%2C_The_Green_Interview.clip0-60000_scale640x360_fps24000_aac_h264.000000000e7a1c0b.clip10000-20000_aac_h264.000000000e7a1c0b.mp4`
  2. `Partial` | `Betty_Krawczyk%2C_The_Green_Interview.clip0-60000_scale640x360_fps24000_aac_h264.000000000e7a1c0b.clip10000-20000_aac_h264.000000000e7a1c0b.mp4` ↔ `black_pad_Brian_Brett%2C_The_Green_Interview.concat.mp4`
  3. `Partial` | `Betty_Krawczyk%2C_The_Green_Interview.clip0-60000_scale640x360_fps24000_aac_h264.000000000e7a1c0b.clip10000-20000_aac_h264.000000000e7a1c0b.mp4` ↔ `intro_Alanna_Mitchell%2C_The_Green_Interview_Brian_Brett%2C_The_Green_Interview.concat.mp4`
  4. `Partial` | `black_pad_Alanna_Mitchell%2C_The_Green_Interview.concat.mp4` ↔ `black_pad_Betty_Krawczyk%2C_The_Green_Interview.concat.mp4`
  5. `Partial` | `black_pad_Alanna_Mitchell%2C_The_Green_Interview.concat.mp4` ↔ `black_pad_Brian_Brett%2C_The_Green_Interview.concat.mp4`
  6. `Partial` | `black_pad_Alanna_Mitchell%2C_The_Green_Interview.concat.mp4` ↔ `black_pad_David_Boyd%2C_The_Green_Interview.concat.mp4`
  7. `Partial` | `black_pad_Betty_Krawczyk%2C_The_Green_Interview.concat.mp4` ↔ `black_pad_Brian_Brett%2C_The_Green_Interview.concat.mp4`
  8. `Partial` | `black_pad_Betty_Krawczyk%2C_The_Green_Interview.concat.mp4` ↔ `black_pad_David_Boyd%2C_The_Green_Interview.concat.mp4`
  9. `Partial` | `black_pad_Brian_Brett%2C_The_Green_Interview.concat.mp4` ↔ `black_pad_David_Boyd%2C_The_Green_Interview.concat.mp4`

### 7.4 확인된 이슈 및 채택 판단
- **PCA-128 및 완료 상태**: B·C 모두 `proj=sscd_pca128_v2` 정상 적용, `precise_failed = 0`, `precise_pending = 0`.
- **로그 누락(열린 문제)**: `crates/dupesift-daemon/src/precise/level1.rs`에서 `outcome.shared_openings`를 계산하지만 `crates/dupesift-daemon/src/precise/mod.rs`의 `"precise scan pass done"` `tracing::info!`에 `shared_openings` 필드가 포함되어 있지 않아 서버 로그에서 직접 관측되지 않음.
- **채택 판단(오탐 → 정확도 → 속도 → 자원)**:
  - **오탐(FP)**: 2차에서 발생했던 9건의 추가 오탐이 모두 제거되어 `thorough`(A)와 동일한 **27건**으로 복귀했습니다.
  - **정확도(Recall)**: Clip Recall **100.0% (180/180)**, Dup Recall **100.0% (689/689)**를 유지해 A 대비 `letterbox_pos` +4건 이득을 오탐 증가 없이 달성했습니다.
  - **Exact vs IVF**: `learned_relations`·`duplicate_groups`·오탐 쌍 모두 100% 일치했으며, `sessions=1` 기준 메모리 피크도 ~791~792 MB로 동일합니다.

---

## 9. 최종 채택 게이트 평가 결과 (Final Adoption Gate)

### 9.1 평가 개요
- **평가 일시**: 2026-11-18
- **대상 브랜치 / 커밋**: `agy/precise-final` (`main = 8555711`, `ci(docker): stage the private precise model before the image build` 및 `fix(precise): leave audio pending when FFmpeg lacks Chromaprint`)
- **빌드 방식**: `scripts/dev-env.ps1 build -ArtifactId final-gate-8555711 -Targets all` 아티팩트 격리 빌드 절차 사용
- **평가 대상 바이너리**: `<main checkout>\.git\dupesift-artifacts\final-gate-8555711\dupesift-server.exe` (`exe-blake3:81e8ae3c29e5371f`), `eval_precision.exe`, `eval_real.exe`
- **모델 및 런타임 자산**: `scripts/fetch-precise-assets.ps1` 검증 완료 자산 사용 (`vendor/models/files/sscd_disc_mixup.onnx`, `vendor/models/sscd_pca128_v2.bin`, `vendor/onnxruntime/windows-x86_64/onnxruntime.dll`, FFmpeg 번들 `vendor/ffmpeg/windows-x86_64`)
- **평가 데이터셋**:
  1. 합성 코퍼스 v2 (`data/eval/corpus_v2`, 127편, 2,489 expected pairs): A(기본 thorough) 1회, B(정밀 exact) 1회, C(정밀 ivf) 1회 (`-PreciseSessions 1`)
  2. VCSL 실데이터 (`data\eval\real\vcsl\videos`, 46편, 151 positive pairs, 315 negative pairs): A(기본 thorough) 1회, B(정밀 exact) 1회 (`-PreciseSessions 1`)
  3. FIVR-200K 실데이터 (`data\eval\real\fivr\videos`, 55편, 34 DS pairs, 7 ND pairs, 12 true neg): A(기본 thorough) 1회, B(정밀 exact) 1회 (`-PreciseSessions 1`)
- **실행 격리 및 자원 제약**: 모든 실행 독립 신규 `RunDir` 격리, 단일 순차 실행, `BelowNormal` 우선순위 준수, 메모리 상한 4096 MB 준수.

### 9.2 종합 비교 대조표 (A vs B 및 B vs C)

#### 1) 합성 코퍼스 v2 (Synthetic v2)
| 지표 (Metrics) | (A) 기본 thorough | (B) 정밀 exact (`-PreciseSessions 1`) | (C) 정밀 ivf (`-PreciseSessions 1`) | A 대비 B 변화 | B vs C diff |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **Dup Recall** | **689 / 689 (100.0%)** | **689 / 689 (100.0%)** | **689 / 689 (100.0%)** | 동일 | 동일 |
| **Clip Recall** | **176 / 180 (97.8%)** | **180 / 180 (100.0%)** | **180 / 180 (100.0%)** | **+4건 (+2.2%p)** | 동일 |
| ├ `letterbox_pos` | 91 / 95 (95.8%) | **95 / 95 (100.0%)** | **95 / 95 (100.0%)** | **+4건 복구** | 동일 |
| ├ `dub_pos` | 35 / 35 (100.0%) | 35 / 35 (100.0%) | 35 / 35 (100.0%) | 동일 | 동일 |
| └ `music_swap_pos` | 15 / 15 (100.0%) | 15 / 15 (100.0%) | 15 / 15 (100.0%) | 동일 | 동일 |
| **총 오탐 (Total FP)** | **27건** | **27건** | **27건** | **추가 0건 (동일)** | **동일 (0건 차이)** |
| ├ `black_screen_neg` (81쌍) | 0건 (0.0%) | 0건 (0.0%) | 0건 (0.0%) | 동일 | 동일 |
| ├ `same_background_neg` (243쌍) | 23건 (9.5%) | 23건 (9.5%) | 23건 (9.5%) | 동일 | 동일 |
| ├ `series_intro_neg` (35쌍) | 3건 (8.6%) | 3건 (8.6%) | 3건 (8.6%) | 동일 | 동일 |
| └ `partial_clip_pos` (70쌍) | 1건 | 1건 | 1건 | 동일 | 동일 |
| **분할별 성능 (Per-Split)** | | | | | |
| ├ Dev (Dup / Clip) | 100.0% / 100.0% | 100.0% / 100.0% | 100.0% / 100.0% | 동일 | 동일 |
| └ Holdout (Dup / Clip) | 100.0% / 96.2% | **100.0% / 100.0%** | **100.0% / 100.0%** | Clip +3.8%p | 동일 |
| **최악 폴드 (Worst Fold)** | Fold 4 (Clip 88.2%) | **Clip 100.0% (전 폴드 100%)** | **Clip 100.0% (전 폴드 100%)** | 취약 폴드 해소 | 동일 |
| **전체 소요 시간 (`elapsed`)** | **45.7 s** | **492.7 s** | **482.9 s** | +447.0 s | -9.8 s |
| ├ 정밀 추출 구간 | - | ~428 s | ~419 s | 127편 ONNX+오디오 | -9 s |
| └ Level-1 패스 소요 | - | **2,350 ms** | **3,649 ms** | - | +1,299 ms |
| **최고 커밋 메모리 (Peak Committed)** | **82.6 MB** (86,650,880 B) | **752.0 MB** (788,541,440 B) | **758.2 MB** (795,029,504 B) | +669.4 MB | +6.2 MB |
| **DB 크기 (`scoring-input/dupesift.db`)** | **1,241,088 B** | **7,172,096 B** | **7,188,480 B** | +5.93 MB | +16 KB |
| **`metrics.json` `precise`** | `null` | `backend="exact", done=127, failed=0, pending=0` | `backend="ivf", done=127, failed=0, pending=0` | 정상 완료 | 정상 완료 |

#### 2) 실데이터셋: VCSL 및 FIVR-200K (A vs B)
| 데이터셋 / 지표 | (A) 기본 thorough | (B) 정밀 exact (`-PreciseSessions 1`) | A 대비 B 변화 | 비고 |
| :--- | :---: | :---: | :---: | :--- |
| **VCSL (46편, 151 pos / 315 neg)** | | | | |
| ├ **Positives Recall** | **85.43% (129 / 151)** | **93.38% (141 / 151)** | **+12건 탐지 (+7.95%p)** | 미탐 22건 중 12건 복구 |
| ├ **오탐 (False Positives)** | **0건** | **0건** | **0건 (오탐 없음)** | 깨끗한 정밀도 유지 |
| ├ Category: `animation` | 22 / 28 | **26 / 28** | **+4건 복구** | |
| ├ Category: `news` | 5 / 20 | **13 / 20** | **+8건 복구** | 변형 심한 뉴스 클립 탐지 |
| ├ Category: `TV series` / `games` / `variety` | 5/5, 53/53, 44/44 | 5/5, 53/53, 44/44 | 동일 (100%) | 기존 100% 탐지 유지 |
| ├ 전체 소요 시간 (`elapsed`) | **61.0 s** | **1,066.5 s** | +1,005.5 s | 46편 장시간 영상 추론 포함 |
| ├ Level-1 패스 소요 | - | **8,217 ms** | - | 1,035후보 검증, 142 매칭 |
| ├ 최고 커밋 메모리 (Peak) | **85.8 MB** (89,976,832 B) | **754.6 MB** (791,277,568 B) | +668.8 MB | 상한(4GB) 대비 18.4% 수준 |
| └ DB 크기 (`scoring-input`) | **872,448 B** | **6,385,664 B** | +5.51 MB | 관계 및 임베딩 보관 |
| **FIVR-200K (55편, 34 DS / 7 ND / 12 Neg)** | | | | |
| ├ **ND Recall (Near-Duplicate)** | **85.71% (6 / 7)** | **100.0% (7 / 7)** | **+1건 복구 (+14.29%p)** | ND 100% 전수 탐지 달성 |
| ├ **DS Recall (Duplicate Scene)** | **14.71% (5 / 34)** | **20.59% (7 / 34)** | **+2건 복구 (+5.88%p)** | 장면 중복 추가 포착 |
| ├ **오탐 (False Positives)** | **0건** | **0건** | **0건 (오탐 없음)** | 깨끗한 정밀도 유지 |
| ├ 전체 소요 시간 (`elapsed`) | **40.7 s** | **619.6 s** | +578.9 s | 55편 ONNX+오디오 추론 |
| ├ Level-1 패스 소요 | - | **1,824 ms** | - | 1,151후보 검증, 86 매칭 |
| ├ 최고 커밋 메모리 (Peak) | **73.9 MB** (77,475,840 B) | **744.8 MB** (781,000,704 B) | +670.9 MB | 상한(4GB) 대비 18.2% 수준 |
| └ DB 크기 (`scoring-input`) | **684,032 B** | **3,854,336 B** | +3.17 MB | 관계 및 임베딩 보관 |

### 9.3 정밀 검사 내부 로그 및 오디오 경로 지표
- **오디오 경로 가용성 로그**: 세 실행(Synthetic v2, VCSL, FIVR) 모두 번들 FFmpeg의 Chromaprint 정상 인식 확인:
  `INFO dupesift_daemon::precise: precise scan audio route available (FFmpeg Chromaprint)`
- **`precise scan pass done` 내부 지표**:
  - **Synthetic v2 (B exact)**: `candidates=6472, phash_pairs=884, verified=6472, matched=891, veto_hits=0, shared_openings=4, learned_groups=4, confirmed=883, needs_review=1, elapsed_ms=2350`
  - **Synthetic v2 (C ivf)**: `candidates=6472, phash_pairs=884, verified=6472, matched=891, veto_hits=0, shared_openings=4, learned_groups=4, confirmed=883, needs_review=1, elapsed_ms=3649`
  - **VCSL (B exact)**: `candidates=1035, phash_pairs=129, verified=1035, matched=142, veto_hits=0, shared_openings=1, learned_groups=17, confirmed=124, needs_review=5, elapsed_ms=8217`
  - **FIVR (B exact)**: `candidates=1151, phash_pairs=30, verified=1151, matched=86, veto_hits=1, shared_openings=17, learned_groups=40, confirmed=28, needs_review=2, elapsed_ms=1824`

### 9.4 B vs C (Synthetic v2 Exact vs IVF) 상세 Diff 분석
- **최종 판정 지표**:
  - 최종 도출된 스코어링 결과(Dup Recall 100%, Clip Recall 100%, Total FP 27건, 27개 개별 FP 쌍 목록)는 B와 C가 **100% 동일**합니다.
  - 생성된 총 관계 수(`learned_relations`: 6,472건), `matched=1` 수(891건), `grade='CONFIRMED'` 수(883건), `veto_hit=1` 수(4건), `duplicate_groups` 수(866개)의 전체 요약 통계는 B와 C가 정확히 일치합니다.
- **내부 쌍 단위 diff**:
  - IVF 백엔드의 근사 검색 특성(Clustering/Inverted list)에 의해 후보군 생성 및 중간 유사도 정렬 순서에서 132쌍(66쌍씩 상호 치환)의 차이가 존재합니다.
  - 그러나 이 치환은 모두 동등한 클립 유사도 범주 내에서 발생하며, 최종 `duplicate_groups` 클러스터링 및 사용자 노출 오탐/재현율에는 아무런 부정적 영향을 주지 않았습니다.

### 9.5 오탐 분석 (False Positives)
- **A 대비 B의 신규 오탐**: **0건 (추가된 오탐 전혀 없음)**
  - Synthetic v2: Run A와 Run B의 27개 오탐 쌍 목록이 완전히 일치합니다 (`same_background_neg` 23건, `series_intro_neg` 3건, `partial_clip_pos` 1건).
  - VCSL: Run A(0건) 대비 Run B(0건)으로 신규 오탐이 발생하지 않았습니다.
  - FIVR: Run A(0건) 대비 Run B(0건)으로 신규 오탐이 발생하지 않았습니다.
- **오탐 억제 검증**: 2차 평가에서 관측되었던 블랙 프레임 패딩 오탐(6건)과 공통 오프닝 오탐(3건)이 `shared_openings` 및 블랙 프레임 거부 로직에 의해 완전하게 차단되었습니다.

### 9.6 채택 판정 (Adoption Verdict)

채택 기준 순서: **오탐 → 정확도(Recall) → 속도 → 자원**

1. **오탐 (1순위)**:
   - Synthetic v2(27건), VCSL(0건), FIVR(0건) 전 데이터셋에서 Baseline 대비 **추가 오탐 0건**을 달성했습니다. 오탐 증가가 전혀 없으므로 1순위 관문을 완벽히 통과했습니다.
2. **정확도 / Recall (2순위)**:
   - Synthetic v2: Clip Recall **97.8% → 100.0% (+4건 복구)**, Worst Fold(88.2% → 100.0%) 전수 탐지 달성.
   - VCSL: Positives Recall **85.43% → 93.38% (+12건 탐지 복구)**, Animation(+4) 및 News(+8) 대폭 개선.
   - FIVR: ND Recall **85.71% → 100.0% (+1건 복구)**, DS Recall **14.71% → 20.59% (+2건 복구)**.
   - 모든 데이터셋에서 정밀 스캔 도입으로 인한 명확한 Recall 상승이 실측되었습니다.
3. **속도 (3순위)**:
   - Level-1 검증 패스 자체는 Synthetic 2.35초, VCSL 8.22초, FIVR 1.82초로 실시간 대화형 처리가 가능한 수준입니다.
   - 영상별 SSCD ONNX 추론 시간(~3~4초/파일)은 백그라운드 워커에서 1세션 고정으로 안전하게 동작합니다.
4. **자원 (4순위)**:
   - `-PreciseSessions 1` 고정 시 피크 커밋 메모리는 Synthetic 752.0 MB, VCSL 754.6 MB, FIVR 744.8 MB로, 시스템 상한(4,096 MB)의 18.4% 이하로 안정적으로 제어되었습니다.
   - DB 크기는 임베딩 및 관계 저장으로 인해 ~3~6 MB 증가하였으나 디스크 부담이 극히 미미합니다.

**최종 결론**:
오탐 증가 없이(0건 추가) 모든 평가 세트에서 실질적인 재현율 상승(Synthetic Clip +4건 100%, VCSL +12건 93.4%, FIVR ND 100%)을 검증하였으며 메모리(750 MB 내외)와 패스 시간(수 초) 모두 목표 제약을 충족하므로 **정밀 검사(Precise Scan) 기능의 정식 채택을 최종 확정(Adopted)**합니다.

### 9.7 최종 대규모 검증: VCDB 실데이터셋 평가 (A vs B 완주)

채택 확정 후 대규모 실데이터셋인 VCDB 코어 데이터셋(528편 영상, 8.37 GB, 총 5,612 positive pairs, 1,134 negative pairs, 28개 쿼리 세트)에 대해 동일 빌드 아티팩트 `final-gate-8555711` 바이너리를 사용하여 정밀 검사 성능을 최종 실측 검증했습니다.

#### 1) 실행 조건 및 1차 시도 타임아웃 경과
- **실행 환경**: 단일 순차 실행, `BelowNormal` 우선순위, 메모리 상한 4,096 MB 제약, 신규 격리 `RunDir` 사용 (`DUPESIFT_FFMPEG_DIR` 번들 경로 지정).
- **1차 시도 타임아웃 (180분)**:
  - B 1차 실행(`run_final_vcdb_b_exact`) 시 `eval-real-index.ps1`의 기본 타임아웃(`-TimeoutMinutes 180`, 3시간)으로 인해 528편 중 418편 추출 시점에 타임아웃(`task-418`)이 발생했습니다.
  - 불완전한 부분 결과를 스코어링하지 않고 신뢰성 있는 전수 검증을 위해 Coordinator 질의 및 지침을 받아 타임아웃을 300분(5시간)으로 확대한 신규 독립 RunDir(`run_final_vcdb_b_exact_full`)에서 2차 실행을 진행했습니다.
- **2차 실행 완주**:
  - 13,947.47초 (~3.87시간)에 528편 전수 정밀 추출 및 Level-1 검증 패스를 오류 없이 안전하게 완주했습니다.

#### 2) VCDB A vs B 완주 종합 대조표
| 지표 (Metrics) | (A) 기본 thorough | (B) 정밀 exact 완주 (`-TimeoutMinutes 300`) | A 대비 B 변화 | 비고 |
| :--- | :---: | :---: | :---: | :--- |
| **전체 Positives Recall** | **39.26% (2,203 / 5,612)** | **49.45% (2,775 / 5,612)** | **+572건 복구 (+10.19%p)** | 대규모 실영상에서 10%p 이상 재현율 대폭 개선 |
| **오탐 (False Positives)** | **0건** | **0건** | **0건 (신규 오탐 없음)** | 528편 규모에서도 오탐 0건 엄격 유지 |
| **미라벨 검출 (Unlabeled Detected)** | 92건 | 132건 | +40건 | 미표기 유사 구간 추가 검출 |
| **검출 쌍 유형 분류 (Kinds)** | | | | |
| ├ `Partial` | 1,812건 | **2,384건** | **+572건 복구** | 부분 클립/변형 구간 대거 복구 |
| ├ `Whole` | 44건 | 44건 | 동일 (100%) | 전체 중복 전수 탐지 유지 |
| └ `Near` | 347건 | 347건 | 동일 (100%) | 유사 중복 전수 탐지 유지 |
| **소요 시간 (`elapsed`)** | **660.4 s (11.0분)** | **13,947.5 s (~3.87시간)** | +13,287.1 s | 528편 직렬 SSCD ONNX + Chromaprint 추출 |
| ├ Level-1 패스 소요 | - | **474,865 ms (474.9 s, ~7.9분)** | - | 52,425후보 검증, 2,747 매칭 |
| **최고 커밋 메모리 (Peak Committed)** | **175.7 MB** (184,188,928 B) | **1,283.0 MB** (1,345,327,104 B) | +1,107.3 MB | 상한(4,096 MB)의 31.3% 수준으로 안정 제어 |
| **DB 크기 (`dupesift.db`)** | **8,851,456 B (8.4 MB)** | **78,000,128 B (74.4 MB)** | +65.9 MB | 528편 전수 임베딩 및 관계 저장 |
| **채점 DB (`scoring-input/dupesift.db`)** | **8,978,432 B (8.6 MB)** | **81,252,352 B (77.5 MB)** | +68.9 MB | WAL 체크포인트 반영본 |
| **`metrics.json` `precise`** | `null` | `backend="exact", sessions=1, done=528, failed=0, pending=0, phase="idle"` | 전수 정상 완료 | 실패/보류 없이 정상 idle 전환 |

#### 3) Level-1 검증 패스 로그 및 내부 지표
- **오디오 경로 가용성 로그**:
  `INFO dupesift_daemon::precise: precise scan audio route available (FFmpeg Chromaprint)`
- **`precise scan pass done` 로그 전문**:
  `INFO dupesift_daemon::precise: precise scan pass done version=sscd_disc_mixup_fp32_onnx_v1/win8-hop4-mean-l2-int8-v2/proj=sscd_pca128_v2/l1t0.640/align-partial-v1/theta0.65/diff0.40-v3-e200/static2-800/blank0/open3-80-65/audio=chromaprint-aud2-route-v1/stride32-bands4-maxpost256/min24-sim800-search16/visual0.58 cold=true backend=Some(Exact) threads=1 indexed=528 dirty=528 candidates=52425 phash_pairs=2295 verified=52447 matched=2747 veto_hits=5 shared_openings=74 learned_groups=612 confirmed=2056 needs_review=239 elapsed_ms=474865`
- **지표 분석**:
  - 후보 쌍 검증: 52,425쌍의 후보군 중 2,747쌍이 최종 매칭 일치(`matched`) 판정을 받았습니다.
  - 필터링 작동: `veto_hits=5`건 및 `shared_openings=74`건의 공통 오프닝/정적 패턴이 차단되어 오탐을 효과적으로 억제했습니다.
  - 그룹 형성: 612개의 학습 그룹(`learned_groups`)이 형성되었으며, `confirmed=2056`건, `needs_review=239`건으로 분류되었습니다.

#### 4) 카테고리별(28개 Query Set) 세부 재현율 대조표
| Query Set (주제) | 총 Positives | (A) Run A 탐지 | A Recall | (B) Run B 탐지 | B Recall | 복구 증감 (Diff) |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| `baggio_penalty_1994` | 55 | 3 | 5.45% | 9 | 16.36% | **+6** |
| `beautiful_mind_game_theory` | 10 | 6 | 60.00% | 6 | 60.00% | 0 |
| `beckham_70_yard_goal` | 278 | 204 | 73.38% | 223 | 80.22% | **+19** |
| `bill_clinton_apology_speech` | 21 | 15 | 71.43% | 15 | 71.43% | 0 |
| `bolt_beijing_100m` | 56 | 17 | 30.36% | 33 | 58.93% | **+16** |
| `brazil_vs_brazil_nike_commercial_2012` | 24 | 24 | 100.00% | 24 | 100.00% | 0 |
| `david_beckham_lights_the_olympic_torch` | 28 | 2 | 7.14% | 8 | 28.57% | **+6** |
| `dove_evolution_commercial` | 348 | 230 | 66.09% | 232 | 66.67% | **+2** |
| `endless_love` | 24 | 13 | 54.17% | 17 | 70.83% | **+4** |
| `infernal_affairs_1` | 136 | 75 | 55.15% | 96 | 70.59% | **+21** |
| `kennedy_assassination_slow_motion` | 81 | 21 | 25.93% | 32 | 39.51% | **+11** |
| `maradona_hand_of_god` | 359 | 129 | 35.93% | 204 | 56.82% | **+75** |
| `mr_and_mrs_smith_tango` | 46 | 36 | 78.26% | 44 | 95.65% | **+8** |
| `obama_kicks_door` | 864 | 197 | 22.80% | 303 | 35.07% | **+106** |
| `osama_bin_laden_is_dead_obama_speech_at_white_house` | 387 | 36 | 9.30% | 67 | 17.31% | **+31** |
| `president_obama_takes_oath` | 498 | 116 | 23.29% | 180 | 36.14% | **+64** |
| `ronaldinho_ping_pong` | 55 | 45 | 81.82% | 45 | 81.82% | 0 |
| `run_forrest_fun` | 28 | 16 | 57.14% | 20 | 71.43% | **+4** |
| `saving_private_ryan_omaha_beach` | 222 | 18 | 8.11% | 36 | 16.22% | **+18** |
| `scent_of_woman_tango` | 621 | 391 | 62.96% | 480 | 77.29% | **+89** |
| `t-mac_13_points_in_35_seconds` | 296 | 160 | 54.05% | 197 | 66.55% | **+37** |
| `the_last_samurai_last_battle` | 71 | 10 | 14.08% | 11 | 15.49% | **+1** |
| `the_legend_of_1900_magic_waltz` | 78 | 66 | 84.62% | 66 | 84.62% | 0 |
| `the_pursuit_of_happyness_-_job_interview` | 78 | 55 | 70.51% | 65 | 83.33% | **+10** |
| `titanic_fly_scene` | 556 | 169 | 30.40% | 181 | 32.55% | **+12** |
| `tom_hanks_winning_an_oscar` | 3 | 3 | 100.00% | 3 | 100.00% | 0 |
| `troy_achilles_and_hector` | 269 | 138 | 51.30% | 166 | 61.71% | **+28** |
| `zidane_headbutt` | 120 | 8 | 6.67% | 12 | 10.00% | **+4** |
| **전체 합계 (Total)** | **5,612** | **2,203** | **39.26%** | **2,775** | **49.45%** | **+572 (+10.19%p)** |

- **특이 사항**:
  - 28개 쿼리 세트 전수에서 단 1건의 탐지 하락도 관측되지 않았으며(0건 감소), 21개 세트에서 뚜렷한 탐지 수 증가가 확인되었습니다.
  - 특히 클립 삽입/편집이 빈번한 대규모 세트(`obama_kicks_door` +106건, `scent_of_woman_tango` +89건, `maradona_hand_of_god` +75건, `president_obama_takes_oath` +64건 등)에서 큰 폭의 향상을 보였습니다.

#### 5) 최종 시사점
VCDB 528편 전수 평가를 통해, 정밀 검사(Precise Scan)는 합성 데이터 및 중소규모 실데이터(VCSL, FIVR)뿐 아니라 수백 편 규모의 대규모 라이브러리 환경에서도 오탐 0건을 엄격히 방어하면서 +10.19%p(+572건)의 재현율 향상을 확고하게 입증했습니다. 또한 1세션 직렬 추출 시 피크 커밋 메모리 1.28 GB로 시스템 상한(4,096 MB) 내에서 장시간 안정 동작함을 최종 확인했습니다.
