# Split-`noref` Offline Probe on Synthetic v2, VCSL, and FIVR (2026-11-25)

Offline evaluation of feeding the learned (SSCD) branch with the P1 `split-noref` FFmpeg decode (`-skip_frame noref -skip_loop_filter all`, 1 fps, 320×320 RGB) without changing product code. Follows the reordered single-pipeline plan (`docs/superpowers/plans/2026-11-25-single-pipeline.md`, `main` `bf409e70`).

## Verdict (FP first)

- **FP gate: PASS (0 new FPs across all 3 corpora)** — `synthetic_v2` FP `27 -> 27` (`same_background_neg` 23/243, `series_intro_neg` 3/35, `black_screen_neg` 0/81, `partial_clip_pos` 1), `vcsl` FP `0 -> 0`, `fivr` FP `0 -> 0`.
- **Recall & grade gate: FAIL as an uncalibrated SSCD drop-in; VIABLE for the student swap with training/recalibration** — `synthetic_v2` and `fivr` recall/grades are unchanged, but `vcsl` loses **1 TP** (`143/151 -> 142/151`, `animation` `28/28 -> 27/28`) and downgrades **3 `CONFIRMED` pHash TPs to `NEEDS_REVIEW`** (`129/0 -> 126/3`), all involving one heavy-B-frame file (`f0f4bc5488df454da8076c7cc26b46dd.mp4`, `cos_mean=0.8902`).
- **Action**: Do not adopt `split-noref` with uncalibrated SSCD. Keep `split-noref` as the target decode topology for the **student swap**, and include `no-loop-filter`/blocking robustness + `split-noref` threshold recalibration (`precise_regrade`) + 4-dataset FP/recall gating (checking `vcsl` `animation` and `f0f4bc54...` specifically).

## Method & Parity Verification

- **Baseline**: P0 frozen artifact `pipeline-base-31da80c7` (`main` `31da80c7`), runs `p0-synth-v2-precise-001`, `p0-vcsl-precise-001`, `p0-fivr-precise-001`.
- **Extractor**: `scripts/research/run_split_noref_probe.py` + `scripts/research/run-split-noref-corpus.ps1` (one heavy job at a time, `BelowNormal`, all temp/outputs on `D:`, `intra_threads=1`, `BATCH_SIZE=16`, exact-copy `content_hash` reuse, frozen-frame pHash reuse, Rust-exact `int8 * (1/127)` quantization).
- **Pre-run parity proof (`--no-noref --limit 2`)**: Reproduced P0 `learned_embeddings.blob` and `phashes` **100% byte-for-byte** (`exact=True`, `cos_mean=1.0000`, `cos_min=1.0000` across 40/40 frames).
- **Regrade & scoring**: Replaced `learned_embeddings` in **copies** of the P0 DBs (`data/eval/noref-probe-{synth-v2,vcsl,fivr}`), cleared `learned_verified`, `learned_relations`, `duplicate_groups WHERE origin='learned'`, and `precise_last_pass_finished_at`, then booted frozen `pipeline-base-31da80c7/dupesift-server.exe` to execute the exact product Level 1 / Route L / audio boost / shared-opening / grading / reconcile pass, followed by frozen `eval_precision.exe` / `eval_real.exe` and `scripts/dump_pipeline_parity.py`.

## Accuracy, Grades, and Pair Diffs vs P0

| Corpus | Metric | P0 (`main` `31da80c7`) | `split-noref` probe | Delta |
|---|---|---:|---:|---|
| `synthetic_v2` (127 files) | Dup / Clip recall | 689/689 (100.0%) / 180/180 (100.0%) | 689/689 (100.0%) / 180/180 (100.0%) | 0 |
| `synthetic_v2` | Total FP (`same_bg` / `intro` / `black` / `clip`) | 27 (23 / 3 / 0 / 1) | 27 (23 / 3 / 0 / 1) | 0 (0 `report.txt` diffs) |
| `synthetic_v2` | Grades (`CONFIRMED` / `NEEDS_REVIEW`) | 883 / 1 | 883 / 1 | 0 (`learned_relations` matched/grade/veto 0 diffs) |
| `vcsl` (46 files) | TP / recall (151 pos) | 143 / 94.7% | 142 / 94.0% | **-1 TP** (`animation` 28->27; TV 5/5, games 53/53, mv 0/1, news 13/20, PiP 44/44 unchanged) |
| `vcsl` | FP (315 neg) / unlabeled | 0 / 5 | 0 / 5 | 0 |
| `vcsl` | Grades (`CONFIRMED` / `NEEDS_REVIEW`) | 129 / 0 | 126 / 3 | **-3 `CONFIRMED`, +3 `NEEDS_REVIEW`** (`learned_groups` 19->18) |
| `fivr` (55 files) | ND (7) / DS (34) recall | 7/7 (100.0%) / 9/34 (26.5%) | 7/7 (100.0%) / 9/34 (26.5%) | 0 |
| `fivr` | FP (12 true neg) / unlabeled | 0 / 67 | 0 / 61 | 0 FP, -6 unlabeled (`learned_groups` 53->47) |
| `fivr` | Grades (`CONFIRMED` / `NEEDS_REVIEW`) | 28 / 2 | 28 / 2 | 0 |

### Gained / Lost Pairs and Grade Changes

- **`synthetic_v2`**: 0 lost matches, 0 gained matches, 0 grade changes, 0 veto changes. Only 19/127 files changed embeddings (the `gopnat_*` / B-frame re-encodes); the remaining 108/127 were byte-identical to P0.
- **`vcsl`**:
  - **Lost TP (1, `animation`, Partial, learned-only)**: `93a66f1954e845c1b744e7e1eb087f7d.mp4` ↔ `f5de9f53e32c4d51a0c4722267048369.mp4` (P0 `score=210, expl=575` → unmatched; file cosines `mean=0.9721 / 0.9642`, `min=0.5408 / 0.4454`).
  - **Grade downgrades (3, all `games`, `phash_found=1`, `CONFIRMED -> NEEDS_REVIEW`)**: all 3 involve `f0f4bc5488df454da8076c7cc26b46dd.mp4` (`samples=95, cos_mean=0.8902, med=0.9218, p5=0.7055, min=0.4512`) paired with `043bee7a...` (P0 `score=94, expl=755`), `1b4e0480...` (`146, 750`), and `d4eaa417...` (`73, 414`).
  - **Gained matches**: 0.
- **`fivr`**:
  - **Lost matches (5, all unlabeled learned-only)**: `0Yax5XiumjE`↔`xE5y8vnY4is`, `5HACQFjmZ_0`↔`hO4KdXi1OO4`, `7jcOkaArQS0`↔`ZlK0GOp0WSY` (was vetoed in P0), `G3PtyW8gDnw`↔`UN6Jgulj-5A`, `RNUnUzQv9jI`↔`g_bVKoC1pyc`.
  - **Gained matches (1, unlabeled learned-only)**: `5HACQFjmZ_0`↔`G3PtyW8gDnw` (`score=57, expl=397`).
  - **Veto / shared-opening shifts**: 3 additional veto hits (`7_1FRlXG_bY`↔`ZN0A_MUymms`, `G3PtyW8gDnw`↔`mOoLY4xmnz8`, `ZlK0GOp0WSY`↔`mOoLY4xmnz8`); `shared_openings` `4 -> 6`. No ND/DS/FP pair changed.

## All-Frame Cosine Distribution (`split-noref` vs P0, 20,102 frames)

Zero frame-count mismatches across all 228 files (`6,170 + 9,086 + 4,846 = 20,102` frames).

| Corpus | Frames (changed files) | Min | p1 | p5 | p10 | p25 | Median | Mean | p95 | `<0.95` | `<0.90` | `<0.80` | `<0.65` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `synthetic_v2` | 6,170 (19/127) | 0.0862 | 0.9416 | 0.9835 | 1.0000 | 1.0000 | 1.0000 | 0.9962 | 1.0000 | 1.3% | 0.5% | 0.3% | 0.2% |
| `vcsl` | 9,086 (46/46) | 0.0089 | 0.6606 | 0.8573 | 0.9065 | 0.9541 | 0.9796 | 0.9581 | 0.9972 | 22.8% | 9.0% | 2.9% | 0.9% |
| `fivr` | 4,846 (55/55) | 0.0645 | 0.7836 | 0.8957 | 0.9307 | 0.9629 | 0.9819 | 0.9680 | 0.9981 | 16.2% | 5.4% | 1.2% | 0.4% |

Real-world B-frame encodings (`vcsl`, `fivr`) show a substantial lower tail (`5.4–9.0%` of frames `< 0.90`, `p1 = 0.66–0.78`, `min = 0.01–0.06` at scene cuts shifted across the 1 s boundary by `-skip_frame noref`). This explains why `synthetic_v2` alone (where 108/127 files have no non-reference B-frames) is not a sufficient gate for `split-noref`.

## Extraction & Pass Timing (`noref` vs P0 Current)

All runs single-session (`intra_threads=1`), `BelowNormal`. Note that `split-noref` ran via Python (`onnxruntime` 1.32 + NumPy preprocess) while P0 ran via Rust `dupesift-server.exe` (`ort`), so Python preprocessing adds ~6–8 s; SSCD inference (92–97%) dominates both.

| Corpus | P0 extract total (dec / pre / inf) s | `split-noref` extract total (dec / pre / inf) s | Exposed `decode_ms` delta | P0 L1+grade pass (s) | `split-noref` L1+grade pass (s) |
|---|---:|---:|---:|---:|---:|
| `synthetic_v2` (127 ext) | 749.0 (14.0 / 8.2 / 726.7) | 817.6 (41.0* / 15.6 / 756.5) | +192%* | 6.03 | 4.07 |
| `vcsl` (42 ext, 4 exact) | 976.4 (16.3 / 10.5 / 949.6) | 967.3 (12.0 / 18.9 / 935.4) | **-26%** | 8.75 | 8.19 |
| `fivr` (55 ext) | 563.5 (13.8 / 6.2 / 543.5) | 562.0 (8.2 / 10.7 / 542.4) | **-41%** | 1.92 | 1.88 |

\* `synthetic_v2` has 127 short clips; Python `subprocess.Popen` spawn + first-frame wait is included in `decode_ms` while Rust's `decode_ms` measures pipe read inside an already-piped stream. On longer real videos (`vcsl`, `fivr`), exposed `decode_ms` drops 26–41% even while 70% of decode remains hidden behind SSCD inference (standalone decode savings remain -59% per P1).

## Artifacts & Parity Checksums

- Probe runs (copied DBs, `extract_summary.json`, `server.out.log`, `report.txt`/`score.json`, `parity.json`):
  - `data/eval/noref-probe-synth-v2` (`embeddings_sha256=6d67fa20f4c3e93a...`, `learned_relations_sha256=5af6d2c5e39b7544...`)
  - `data/eval/noref-probe-vcsl` (`embeddings_sha256=23c597d2b1e49410...`, `learned_relations_sha256=402e1abec30e5aa1...`)
  - `data/eval/noref-probe-fivr` (`embeddings_sha256=e9c10488dccf8932...`, `learned_relations_sha256=8bbed503bc47862a...`)
- Scripts: `scripts/research/run_split_noref_probe.py`, `scripts/research/run-split-noref-corpus.ps1`.

---

## Student Model Gate (`student_medium256_ep30_v1`, 2026-11-28)

Re-ran the offline `split-noref` probe (`-skip_frame noref -skip_loop_filter all`, 1 fps, `256×256` RGB) with the shipped distilled student (`vendor/models/student_medium256_ep30_v1.onnx`, trained on 75,000 `split-noref` video frames + 50,000 Open Images with no-loop-filter augmentation) and regraded through the real product server binary (`student-swap-84356588`, commit `84356588`, `SAMPLE_THRESHOLD = 0.70`, `AUDIO_BOOST_SAMPLE_THRESHOLD = 0.63`, `DIFF_THRESHOLD = 0.40`, `sscd_pca128_v2`).

### Verdict: **GO for building P2–P4 on `split-noref`**

- **FP gate: PASS (0 new FPs across all 3 corpora)** — `synthetic_v2` `27 -> 27` (100% byte-identical `report.txt`), `vcsl` `0 -> 0`, `fivr` `0 -> 0`.
- **Recall gate: PASS (0 lost TPs across all 3 corpora)** — `synthetic_v2` Dup `689/689` / Clip `180/180` unchanged, `vcsl` `143/151 -> 143/151` (exact same TP pair set; the SSCD-era lost `animation` pair `93a66f19...` ↔ `f5de9f53...` is preserved), `fivr` ND `7/7` / DS `10/34` unchanged.
- **Grade gate: PASS / IMPROVED** — `synthetic_v2` `883/1 -> 883/1` (0 diffs), `fivr` `28/2 -> 28/2` (0 diffs), `vcsl` **`127/2 -> 128/1` (+1 `CONFIRMED`, -1 `NEEDS_REVIEW`)**. All 3 SSCD-era downgrades on heavy-B-frame `f0f4bc54...` are gone (`f0f4bc54...` frame cosine jumped from SSCD `mean=0.8902, p5=0.7055, min=0.4512` to student `mean=0.9463, p5=0.8455, min=0.6646`).
- **Threshold stability (`precise_regrade`, `0.680..0.720`)**: No recalibration needed — `synthetic_v2` keeps the exact same `0.680 -> 0.685` FP knee (`47 -> 32`, `+0.015` safety margin at `theta = 0.700`), `vcsl` regrade at `0.700` is `143/151` (0 FP, +1 vs full-decode regrade `142/151`), `fivr` regrade is flat at `18/41` (0 FP) across `0.680..0.720`.
- **Action**: **GO** to build plan steps P2–P4 (single-pass shared decode with `split-noref`, pHash unchanged, learned branch from the `noref` stream) on `student_medium256_ep30_v1` with current product thresholds (`0.70 / 0.63 / 0.40`). Verify held-out VCDB in P5 once P2–P4 is implemented.

### Method & Pre-Run Parity Proof

- **Full-decode student baselines (step 5, artifact `student-swap-84356588`)**: `student-swap-synth-v2-001`, `student-swap-vcsl-001`, `student-swap-fivr-001`.
- **Pre-run parity proof (`--no-noref --limit 2`)**: `scripts/research/run_split_noref_probe.py` (auto-detected `input_size=256`, `tile=8` luma downscale) reproduced `student-swap-synth-v2-001` `learned_embeddings.blob` and `phashes` **100% byte-for-byte** (`blob_exact=True`, `phashes_exact=True`, `cos_mean=1.0000`, `cos_min=1.0000` across 40/40 frames).
- **Regrade & scoring**: Copied the step-5 student DBs into `data/eval/noref-probe-student-{synth-v2,vcsl,fivr}`, replaced `learned_embeddings` with `split-noref` embeddings, cleared `learned_verified` / `learned_relations` / learned groups / `precise_last_pass_finished_at`, and booted `student-swap-84356588/dupesift-server.exe` to execute the exact product Level 1 / Route L / audio boost / shared-opening / grading / reconcile pass, then scored with `student-swap-84356588/{eval_precision,eval_real}.exe`.

### Accuracy, Grades, and Pair Diffs vs Full-Decode Student (`theta = 0.70 / 0.63 / 0.40`)

| Corpus | Metric | Full-decode student (`student-swap-*-001`) | `split-noref` student (`noref-probe-student-*`) | Delta |
|---|---|---:|---:|---|
| `synthetic_v2` (127 files) | Dup / Clip recall | 689/689 (100.0%) / 180/180 (100.0%) | 689/689 (100.0%) / 180/180 (100.0%) | **0** |
| `synthetic_v2` | Total FP (`same_bg` / `intro` / `black` / `clip`) | 27 (23 / 3 / 0 / 1) | 27 (23 / 3 / 0 / 1) | **0** (0 `report.txt` diffs) |
| `synthetic_v2` | Grades (`CONFIRMED` / `NEEDS_REVIEW`) | 883 / 1 | 883 / 1 | **0** (0 matched/grade/veto diffs) |
| `vcsl` (46 files) | TP / recall (151 pos) | 143 / 94.7% | 143 / 94.7% | **0** (exact same TP set; TV 5/5, anim 27/28, games 53/53, mv 0/1, news 14/20, PiP 44/44) |
| `vcsl` | FP (315 neg) / unlabeled | 0 / 5 | 0 / 5 | **0** |
| `vcsl` | Grades (`CONFIRMED` / `NEEDS_REVIEW`) | 127 / 2 | **128 / 1** | **+1 `CONFIRMED`, -1 `NEEDS_REVIEW`** (`matched` 147→148, `learned_groups` 19→19) |
| `fivr` (55 files) | ND (7) / DS (34) recall | 7/7 (100.0%) / 10/34 (29.4%) | 7/7 (100.0%) / 10/34 (29.4%) | **0** |
| `fivr` | FP (12 true neg) / unlabeled | 0 / 66 | 0 / 63 | **0 FP**, -3 unlabeled (`learned_groups` 53→50) |
| `fivr` | Grades (`CONFIRMED` / `NEEDS_REVIEW`) | 28 / 2 | 28 / 2 | **0** (0 grade/veto diffs) |

Pair/grade diffs (`learned_relations`):
- **`synthetic_v2`**: 0 lost matches, 0 gained matches, 0 grade changes, 0 veto changes (only 18/127 files changed embeddings).
- **`vcsl`**: 0 lost TPs, 0 gained TPs, 0 veto changes. Three `games` pHash pairs involving `043bee7a...` shifted grade with net `+1 CONFIRMED`: `043bee7a...`↔`1134884a...` (`NEEDS_REVIEW -> CONFIRMED`), `043bee7a...`↔`817a8bce...` (`NEEDS_REVIEW -> CONFIRMED`), `043bee7a...`↔`a7bc9778...` (`CONFIRMED -> NEEDS_REVIEW`). Watch files from the SSCD probe: `f0f4bc54...` (`cos_mean=0.9463`, 0 grade downgrades), `93a66f19...` (`cos_mean=0.9834`), `f5de9f53...` (`cos_mean=0.9774`).
- **`fivr`**: 0 ND/DS/FP/grade/veto changes; 4 unlabeled learned-only matches lost (`7_1FRlXG_bY`↔`hO4KdXi1OO4`, `ZN0A_MUymms`↔`ZlK0GOp0WSY`, `ZN0A_MUymms`↔`nkjQM4iv27Q`, `hO4KdXi1OO4`↔`u2lzqESQ5ok`) and 1 unlabeled learned-only match gained (`Je4KsB0iro4`↔`ZN0A_MUymms`).

### Student All-Frame Cosine Distribution (`split-noref` vs Full-Decode Student, 20,102 frames)

Zero frame-count mismatches across all 228 files (`6,170 + 9,086 + 4,846 = 20,102` frames). Compared to SSCD above, the distilled student cuts `<0.95` and `<0.90` frame drift by **2.5×–2.8×** on real-world B-frame encodings:

| Corpus | Frames (changed files) | Min | p1 | p5 | p10 | p25 | Median | Mean | p95 | `<0.95` | `<0.90` | `<0.80` | `<0.70` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `synthetic_v2` | 6,170 (18/127) | 0.1281 | 0.9715 | 0.9929 | 1.0000 | 1.0000 | 1.0000 | 0.9983 | 1.0000 | 0.5% (SSCD 1.3%) | 0.2% (0.5%) | 0.1% (0.3%) | 0.1% |
| `vcsl` | 9,086 (46/46) | 0.1060 | 0.7767 | 0.9234 | 0.9529 | 0.9771 | 0.9901 | 0.9769 | 0.9986 | **9.2%** (SSCD 22.8%) | **3.2%** (9.0%) | **1.1%** (2.9%) | 0.6% |
| `fivr` | 4,846 (55/55) | 0.1093 | 0.8555 | 0.9416 | 0.9614 | 0.9799 | 0.9903 | 0.9810 | 0.9988 | **6.5%** (SSCD 16.2%) | **2.0%** (5.4%) | **0.6%** (1.2%) | 0.4% |

### Student `precise_regrade` Sweep on `split-noref` DBs (`diff_theta = 0.400`, `audio_boost = theta - 0.070`)

| `theta` | `synth_v2` TP / FP (850 / 7,142) | `vcsl` TP / FP (151 / 315) | `fivr` TP / FP (41 / 12) |
|---:|---:|---:|---:|
| `0.680` | 850 / 47 | 144 / 0 | 18 / 0 |
| `0.685` | 850 / 32 | 144 / 0 | 18 / 0 |
| `0.690` | 850 / 32 | 145 / 0 | 18 / 0 |
| `0.695` | 850 / 32 | 145 / 0 | 18 / 0 |
| **`0.700` (product default)** | **850 / 32** | **143 / 0** | **18 / 0** |
| `0.710` | 850 / 32 | 143 / 0 | 18 / 0 |
| `0.720` | 850 / 32 | 139 / 0 | 18 / 0 |

### Student Extraction & Pass Timing (`split-noref` vs Full-Decode Student)

| Corpus | Full-decode student extract (dec / pre / inf) s | `split-noref` student extract (dec / pre / inf) s | Exposed `decode_ms` delta | Full-decode L1+grade (s) | `split-noref` L1+grade (s) |
|---|---:|---:|---:|---:|---:|
| `synthetic_v2` (127 ext) | 123.5 (13.9 / 5.5 / 104.0) | 126.8 (11.8 / 7.8 / 105.7) | **-15%** | 6.15 | 4.19 |
| `vcsl` (42 ext, 4 exact) | 163.4 (19.1 / 7.0 / 137.4) | 158.5 (8.3 / 10.3 / 138.9) | **-56%** | 9.07 | 8.08 |
| `fivr` (55 ext) | 97.3 (14.8 / 4.1 / 78.4) | 94.4 (8.0 / 5.9 / 79.6) | **-46%** | 2.13 | 2.08 |

### Student Probe Artifacts, Checksums & Not Measured

- Probe runs (copied DBs, `extract_summary.json`, `server.out.log`, `report.txt`/`score.json`, `parity.json`):
  - `data/eval/noref-probe-student-synth-v2` (`embeddings_sha256=d9c572fe54d2572d...`, `learned_relations_sha256=74356733565b7a4d...`)
  - `data/eval/noref-probe-student-vcsl` (`embeddings_sha256=c031d2e38fd46e21...`, `learned_relations_sha256=d24dd0a2b0438756...`)
  - `data/eval/noref-probe-student-fivr` (`embeddings_sha256=4a868bb9d4568686...`, `learned_relations_sha256=36824580c980d38e...`)
- **Not measured in this probe**: Held-out VCDB under `split-noref` (out of scope for the 3-corpus gate; will be evaluated end-to-end in plan phase P5 once P2–P4 is implemented).
