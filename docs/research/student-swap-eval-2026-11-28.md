# Distilled Student Precise-Scan Swap Evaluation (2026-11-28)

Approved plan step 3 evaluation (`docs/superpowers/plans/2026-11-25-single-pipeline.md`): swap SSCD (`sscd_disc_mixup_fp32_onnx_v1`, 320 px, 98.2 MB) for a distilled MobileNetV4 student ONNX in the precise scan pipeline via `DUPESIFT_MODEL_DIR`, recalibrate thresholds with `precise_regrade` (`scripts/recalibrate-precise-thresholds.py`), and evaluate across `synthetic_v2`, `vcsl`, `fivr`, and held-out `vcdb` (best candidate only).

`vendor/models/model.json` was **not** changed in this branch; product swap is a separate approved step after review of these numbers.

## Decision Recommendation

Adoption priority order: **FP -> recall -> speed -> resources** (differences within noise treated as equal).

- **Adopt `student-medium-256-ep30.onnx`** (`model_id: student_medium256_ep30_v1`, input `256x256` NCHW ImageNet mean/std, output `512`-d) with **recalibrated Stage-2 verification threshold `theta = 0.700`** (`audio_boost_theta = 0.630`, `diff_theta = 0.400`), reusing the existing **`sscd_pca128_v2`** PCA-128 projection.
  - **FP gate (PASS)**: After recalibration to `theta = 0.700`, **zero new false positives** across all 4 datasets vs P0 SSCD (`synthetic_v2` 32/7,142 exact same pair set; `vcsl` 0/315; `fivr` 0/12; `vcdb` 0/1,134), with a **+0.015 margin** above the `0.680 -> 0.685` FP knee on `synthetic_v2`.
  - **Recall & grades (PASS / IMPROVED)**: Matches P0 SSCD at 100.0% on `synthetic_v2` (850/850, `CONFIRMED/NEEDS_REVIEW = 883/1`), beats P0 on `vcsl` (+1 TP: 142/151 regrade, 144/151 union; `127/2` = P0 regrade `127/2`), beats P0 on `fivr` (+1 TP: 18/41 [ND 7/7, DS 11/34], `28/2`), and beats SSCD by **+210 union TPs (+3.74 pp)** and **+82 `CONFIRMED` pHash pairs** on held-out `vcdb` (3,063/5,612 vs SSCD 2,853/5,612; regrade 2,922 vs 2,634; grades `2,137/158` vs `2,055/240`).
  - **Speed (4.0x-4.6x faster end-to-end, 6.6x-6.8x faster inference)**: Total active wall time drops from `795s -> 174s` (`synthetic_v2`), `1,042s -> 235s` (`vcsl`), `598s -> 133s` (`fivr`), and `13,809s (3h 50m) -> 3,443s (57m 23s)` (`vcdb`).
  - **Resources (-27% to -45% peak memory, -69% model size)**: ONNX size `98.2 MB -> 30.7 MB`; peak Job committed memory drops from `730-738 MiB -> 401-417 MiB` on the 3 core corpora and `1,200.2 MiB -> 874.3 MiB` on `vcdb`.
  - **PCA-128 reuse (`sscd_pca128_v2`)**: **Sufficient (no student-fitted PCA needed).** Level-1 missed `0/850` (`synthetic_v2`), `0/142` (`vcsl`), `0/18` (`fivr`), and only `5/2,922` (`0.17%`, 99.83% L1 recall) on `vcdb` (comparable to SSCD's `3/2,634` = 99.89%).
- **Reject `student-small-224.onnx`** (`student_small224_v1`, 224 px, 7.0 MB):
  - **Fails the FP-first gate.** Although inference is ~37x faster than SSCD (`14.7-26.1 s`) and peak memory is `180-195 MiB`, uncalibrated FP explodes (`synthetic_v2` 328 report / 349 regrade FP; `vcsl` 8 FP; `fivr` 1 regrade FP). Raising `theta` to `0.800` to restore `synthetic_v2` FP to baseline (`32`) collapses `vcsl` regrade recall from `141/151 (93.4%)` to **`115/151 (76.2%, -26 TP)`** and `synthetic_v2` recall from `850/850` to `839/850 (98.7%)`.

## Setup, Artifacts, and Run IDs

- **Source / binary artifact**: `student-eval-05371313` built cleanly via `scripts/dev-env.ps1 build -Targets all` from `main` `05371313` (`dupesift-server.exe`, `eval_precision.exe`, `eval_real.exe`). Regrade binary: `target/release/precise_regrade.exe` (unchanged matcher/membench since P0).
- **Conditions (identical to P0)**: `WorkerLimit=1`, `ThrottleMode=full` (BelowNormal Windows Job Object), `PreciseBackend=exact`, `PreciseSessions=1`, one heavy workload at a time, all temp/DB/model files on `D:`.
- **Staged model manifests** (created with updated `scripts/distill/stage_for_precise_eval.py`, schema v1, reusing `vendor/models/sscd_pca128_v2.bin`):
  - `student_medium256_ep30_v1`: `models/student-medium-256-ep30.onnx` (30,687,724 B, SHA-256 `BA2F4CC45D90D4DBBB12A8F0BB164899C76413F15B1214123FDAA899EC4BF4A5`, input `256`, output `512`)
  - `student_small224_v1`: `models/student-small-224.onnx` (6,993,463 B, SHA-256 `40986E42EC0ED44D57A42CF96461B27E12CE4B49B2B798E33096FCFC5997BBB9`, input `224`, output `512`)
- **Run IDs** (`data/eval/<run-id>`):
  - P0 SSCD baselines: `p0-synth-v2-precise-001`, `p0-vcsl-precise-001`, `p0-fivr-precise-001`, `vcdb-prules-001`
  - `student-medium-256-ep30`: `student-m256e30-synth-v2-001`, `student-m256e30-vcsl-001`, `student-m256e30-fivr-001`, `student-m256e30-vcdb-001`
  - `student-small-224`: `student-s224-synth-v2-001`, `student-s224-vcsl-001`, `student-s224-fivr-001`

## 1. Speed, Profile Breakdown, and Resource Usage vs P0 SSCD

Active wall time removes the fixed ~14 s idle-stabilization polling tail from `elapsed_to_observed_idle_seconds` (matching P0's convention). Profile sums come from `dupesift_profile: precise extraction profile` lines in `server.out.log`.

| Corpus | Model & Run ID | Active wall (s) | Split: idx+match / extract / L1+grade (s) | Extract profile: dec / pre / inf (s) | Inf share | Peak commit (MiB) | Job IO read / write (MiB) |
|---|---|---:|---|---|---:|---:|---:|
| `synthetic_v2` (127 files, 6,170 frames) | SSCD `p0-synth-v2-precise-001` | 795.2 | 31.2 / 756.8 / 6.0 | 14.0 / 8.2 / 726.7 | 97.0% | 734.4 | 5,693.8 / 3,064.2 |
| `synthetic_v2` | `m256e30` `student-m256e30-synth-v2-001` | **174.2** (4.56x) | 38.6 / 129.5 / 6.1 | 14.8 / 5.8 / **107.3** (6.77x) | 83.9% | **417.1** (-43%) | 4,898.9 / 2,413.4 |
| `synthetic_v2` | `s224` `student-s224-synth-v2-001` | 87.6 (9.08x) | 37.5 / 43.2 / 6.9 | 17.4 / 4.6 / 19.4 (37.5x) | 46.8% | 195.3 (-73%) | 4,628.3 / 2,142.5 |
| `vcsl` (46 files, 8,154 ext frames) | SSCD `p0-vcsl-precise-001` | 1,042.2 | 47.8 / 984.6 / 9.6 | 16.3 / 10.5 / 949.6 | 97.3% | 738.3 | 6,235.9 / 4,622.5 |
| `vcsl` | `m256e30` `student-m256e30-vcsl-001` | **234.9** (4.44x) | 50.9 / 174.3 / 9.7 | 20.8 / 7.3 / **144.0** (6.59x) | 83.6% | **405.7** (-45%) | 5,233.6 / 3,762.2 |
| `vcsl` | `s224` `student-s224-vcsl-001` | 148.6 (7.01x) | 51.6 / 84.6 / 12.4 | 50.4 / 5.9 / 26.1 (36.4x) | 31.7% | 179.9 (-76%) | 4,826.7 / 3,403.8 |
| `fivr` (55 files, 4,846 frames) | SSCD `p0-fivr-precise-001` | 597.9 | 26.7 / 569.0 / 1.9 | 13.8 / 6.2 / 543.5 | 96.5% | 729.8 | 3,406.6 / 2,624.2 |
| `fivr` | `m256e30` `student-m256e30-fivr-001` | **133.3** (4.49x) | 25.5 / 105.3 / 2.5 | 16.5 / 4.4 / **82.3** (6.60x) | 79.7% | **401.4** (-45%) | 2,754.3 / 2,113.0 |
| `fivr` | `s224` `student-s224-fivr-001` | 77.5 (7.71x) | 27.6 / 46.7 / 3.2 | 26.2 / 3.4 / 14.7 (37.0x) | 33.2% | 179.8 (-75%) | 2,493.8 / 1,900.1 |
| `vcdb` (528 files, 96,955 frames) | SSCD `vcdb-prules-001` | 13,809.3 | 662.0 / 12,665.1 / 482.2 | 224.9 / 135.2 / 12,289.3 | 97.2% | 1,200.2 | n/a* |
| `vcdb` | `m256e30` `student-m256e30-vcdb-001` | **3,442.7** (4.01x) | 717.3 / 2,155.2 / 570.2 | 253.7 / 91.6 / **1,802.4** (6.82x) | 83.9% | **874.3** (-27%) | 75,223.0 / 42,396.1 |

\* `vcdb-prules-001` was recorded before `job_io_counters` was added to `eval-real-index.ps1`.

Key performance observations:
- Under `student-medium-256-ep30`, inference remains 80-84% of precise extraction time (`~18-20 ms/frame` vs SSCD `~138 ms/frame`), so single-pass `split-noref` decode (plan P2-P4) and optional GPU/INT8 acceleration remain high-leverage follow-ups, while total first-scan time is already cut by **>75%**.
- On `student-small-224`, inference drops to `~3-4 ms/frame` (32-47% of extraction), exposing FFmpeg decode (`50.4 s` on `vcsl`) as the dominant extraction cost.

## 2. Accuracy and Grades Before Recalibration (`theta = 0.65`, Server Product Outputs)

These numbers come directly from `eval_precision` (`report.txt`), `eval_real` (`score.json`), and `precise scan pass done` logs at the uncalibrated SSCD default threshold (`theta = 0.650`, `audio_boost = 0.580`, `diff = 0.400`).

| Corpus | Model | Grades (`CONFIRMED / NEEDS_REVIEW`) | `candidates / matched / learned_groups` | FP | Recall / Per-Type Accuracy |
|---|---|---|---|---:|---|
| `synthetic_v2` | P0 SSCD | 883 / 1 | 6,472 / 891 / 4 | 27 | Dup 689/689 (100%), Clip 180/180 (100%); FP: `same_bg` 23, `series_intro` 3, `partial_clip` 1, `black` 0 |
| `synthetic_v2` | `m256e30` (uncal) | 883 / 1 | 6,581 / 1,000 / 113 | **136 (+109)** | Dup 689/689 (100%), Clip 180/180 (100%); FP: `same_bg` 87, `black` 4, `series_intro` 4, cross-interview `Partial` +109 |
| `synthetic_v2` | `s224` (uncal) | 883 / 1 | 6,621 / 1,208 / 305 | **328 (+301)** | Dup 689/689 (100%), Clip 180/180 (100%); FP: `same_bg` 185, `black` 12, `series_intro` 5 |
| `vcsl` | P0 SSCD | 129 / 0 | 1,035 / 148 / 19 | 0 | **143/151 (94.7%)** (TV 5/5, anim 28/28, games 53/53, mv 0/1, news 13/20, PiP 44/44; unl 5) |
| `vcsl` | `m256e30` (uncal) | 129 / 0 | 1,035 / 151 / 21 | 0 | **145/151 (96.0%)** (TV 5/5, anim 27/28*, games 53/53, mv 0/1, news 16/20, PiP 44/44; unl 5) |
| `vcsl` | `s224` (uncal) | 129 / 0 | 1,035 / 168 / 39 | **8 (+8)** | 148/151 (98.0%) (TV 5/5, anim 27/28, games 53/53, mv 0/1, news 19/20, PiP 44/44; unl 12) |
| `fivr` | P0 SSCD | 28 / 2 | 1,129 / 86 / 53 | 0 | ND **7/7 (100%)**, DS **9/34 (26.5%)** (unl 67) |
| `fivr` | `m256e30` (uncal) | 28 / 2 | 1,167 / 98 / 63 | 0 | ND **7/7 (100%)**, DS **11/34 (32.4%)** (unl 75) |
| `fivr` | `s224` (uncal) | 28 / 2 | 1,220 / 126 / 77 | 0 | ND **7/7 (100%)**, DS **9/34 (26.5%)** (unl 91) |
| `vcdb` | SSCD `vcdb-prules-001` | 2,078 / 217 | 52,451 / 2,801 / 696 | 0 | **2,854/5,612 (50.86%)** (unl 137) |
| `vcdb` | `m256e30` (uncal) | 2,207 / 88 | 56,648 / 3,499 / 1,223 | **1 (+1)** | **3,284/5,612 (58.52%)** (unl 233; 1 FP: `2283dfec...` <-> `3f551cfb...`) |

\* At `theta = 0.65`, `m256e30` triggered 1 `shared_openings` suppression on `vcsl` (`open=1` vs P0 `open=0`), which hid 1 `animation` pair in the server pass; `precise_regrade` (which does not apply cross-file shared-opening suppression) matches `28/28` animation pairs across `0.650..0.710`.

Why uncalibrated `theta = 0.65` fails: both students produce slightly higher baseline cosine similarities on static/same-background negatives (especially the `Internet_Hall_of_Fame_2014` interview clips sharing a blue conference backdrop), causing `+109` FPs on `m256e30` (`+301` on `s224`) and `+1` FP on `vcdb`.

## 3. Threshold Recalibration (`precise_regrade`)

Parity check (`--validate-db-relations` at `0.65 / 0.58 / 0.40`): `matched_equal` was `100.00%` on `synthetic_v2` (all 3 models), `100.00%` on `vcsl` (`m256e30`, `s224`; `1033/1035` on P0 where Level-1 offset hint helped 2 pairs), and `100.00%` (`m256e30`, P0) / `99.51%` (`s224`) on `fivr`.

### `student-medium-256-ep30` Fine Sweep (`diff_theta = 0.400`, `audio_boost = theta - 0.070`)

| `theta` | `synth_v2` regrade TP / FP (850 / 7,142) | `synth_v2` C/NR | `vcsl` regrade TP / FP (151 / 315) | `vcsl` union TP | `vcsl` C/NR | `fivr` regrade TP / FP (41 / 12) | `fivr` C/NR | `vcdb` regrade TP / FP (5,612 / 1,134) | `vcdb` union(pH+L1) TP | `vcdb` C/NR |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **P0 SSCD (`0.650`)** | **850 / 32** | **883 / 1** | **141 / 0** | **143** | **127 / 2*** | **17 / 0** | **28 / 2** | **2,634 / 0** | **2,853** | **2,055 / 240*** |
| `0.650` (uncal) | 850 / 141 | 883 / 1 | 146 / 0 | 146 | 129 / 0 | 20 / 0 | 28 / 2 | 3,258 / 1 | 3,318 | 2,206 / 89 |
| `0.680` | 850 / 47 | 883 / 1 | 144 / 0 | 144 | 129 / 0 | 19 / 0 | 28 / 2 | - | - | - |
| `0.685` | 850 / **32** | 883 / 1 | 144 / 0 | 144 | 129 / 0 | 19 / 0 | 28 / 2 | 3,025 / **0** | 3,143 | 2,159 / 136 |
| `0.690` | 850 / **32** | 883 / 1 | 143 / 0 | 144 | 128 / 1 | 19 / 0 | 28 / 2 | 2,986 / **0** | 3,110 | 2,153 / 142 |
| `0.695` | 850 / **32** | 883 / 1 | 142 / 0 | 144 | 127 / 2 | 18 / 0 | 28 / 2 | - | - | - |
| **`0.700` (recommended)** | **850 / 32** | **883 / 1** | **142 / 0** | **144** | **127 / 2** | **18 / 0** | **28 / 2** | **2,922 / 0** | **3,063** | **2,137 / 158** |
| `0.710` | 850 / **32** | 883 / 1 | 139 / 0 | 144 | 124 / 5 | 18 / 0 | 28 / 2 | 2,855 / **0** | 3,010 | 2,125 / 170 |
| `0.720` | 850 / **32** | 883 / 1 | 138 / 0 | 144 | 123 / 6 | 18 / 0 | 28 / 2 | - | - | - |

\* Note on `precise_regrade` vs server `CONFIRMED / NEEDS_REVIEW`: `precise_regrade` passes `hint = None` (whereas the server passes the Level-1 offset hint), so on the same P0 SSCD DBs `precise_regrade` reports `127/2` (vs server `129/0`) on `vcsl` and `2,055/240` (vs server `2,078/217`) on `vcdb`. Comparing apples-to-apples under `precise_regrade`, `m256e30` at `theta = 0.700` matches P0 exactly on `synthetic_v2` (`883/1`), `vcsl` (`127/2`), and `fivr` (`28/2`), and improves `vcdb` by **+82 `CONFIRMED`** (`2,137/158` vs `2,055/240`).

Additional checks on `student-medium-256-ep30` at `theta = 0.700`:
- **Exact `synthetic_v2` FP set parity**: At both `0.685` and `0.700`, the 32 accepted negative pairs are **100% identical** to P0 SSCD (`extra_all = 0`, `removed_all = 0`, `extra_learned_only = 0`, `removed_learned_only = 0`).
- **VCSL per-category parity**: Every one of the 143 VCSL positives detected by P0 (`TV 5/5`, `animation 28/28`, `games 53/53`, `news 13/20`, `PiP 44/44`) is preserved (`143/143`) across `0.685..0.710`, plus `+1` additional `news` positive (`144/151` union).
- **`diff_theta` sensitivity at `theta = 0.700`**: Sweeping `diff_theta` across `{0.35, 0.40, 0.45, 0.50}` produced identical TP, FP, and veto counts on all 3 core datasets (`synthetic_v2` 850/32, `vcsl` 142/0, `fivr` 18/0). Keep `diff_theta = 0.400`.
- **Why `0.700` over `0.685`/`0.690`**: `0.685` sits only `+0.005` above `0.680` (where `synthetic_v2` still has `+15` excess FPs). `0.700` provides a `+0.015` safety margin above the FP knee while still beating P0 SSCD on `vcsl`, `fivr`, and `vcdb` with identical grades on all 3 core datasets.

### `student-small-224` Sweep (`diff_theta = 0.400`)

| `theta` | `synth_v2` regrade TP / FP (850 / 7,142) | `synth_v2` C/NR | `vcsl` regrade TP / FP (151 / 315) | `vcsl` C/NR | `fivr` regrade TP / FP (41 / 12) | `fivr` C/NR |
|---:|---:|---:|---:|---:|---:|---:|
| **P0 SSCD (`0.650`)** | **850 / 32** | **883 / 1** | **141 / 0** | **127 / 2** | **17 / 0** | **28 / 2** |
| `0.650` | 850 / 349 | 883 / 1 | 148 / 8 | 129 / 0 | 19 / 1 | 28 / 2 |
| `0.700` | 850 / 254 | - | 143 / 1 | - | 21 / 1 | - |
| `0.720` | 850 / 214 | 883 / 1 | 139 / 0 | 122 / 7 | 22 / 0 | 28 / 2 |
| `0.760` | 849 / 126 | 882 / 2 | 123 / 0 | 111 / 18 | 20 / 0 | 28 / 2 |
| `0.780` | 845 / 80 | 878 / 6 | 119 / 0 | 108 / 21 | 19 / 0 | 28 / 2 |
| `0.800` | 839 / **32** | 872 / 12 | **115 / 0** (-26) | 105 / 24 | 18 / 0 | 28 / 2 |

`student-small-224` cannot reach `synthetic_v2` FP parity (`32`) until `theta = 0.800`, where `vcsl` recall drops by 17.2 pp (`115/151`) and `synthetic_v2` loses 11 TPs and 11 `CONFIRMED` grades.

## 4. PCA-128 Reuse Assessment (`sscd_pca128_v2`)

| Corpus | GT positives in L1 (`learned_relations`) | `m256e30` (`theta=0.700`) L1-missed accepted TPs | SSCD (`theta=0.650`) L1-missed accepted TPs | L1 candidate count (`m256e30` vs SSCD) |
|---|---:|---:|---:|---:|
| `synthetic_v2` | 850 / 850 | **0** (100.00% L1 recall) | 0 | 6,581 vs 6,472 (+1.7%) |
| `vcsl` | 151 / 151 | **0** (100.00% L1 recall) | 0 | 1,035 vs 1,035 (0.0%) |
| `fivr` | 39 / 41 | **0** (100.00% L1 recall) | 0 | 1,167 vs 1,129 (+3.4%) |
| `vcdb` | 4,623 / 5,612 (SSCD: 4,407) | **5 / 2,922** (99.83% L1 recall) | 3 / 2,634 (99.89%) | 56,648 vs 52,451 (+8.0%) |

Because `student-medium-256-ep30` projects into the SSCD teacher space, reusing `sscd_pca128_v2` passes the gate without fitting a student-specific PCA matrix. During the product swap step, optionally raising the Level-1 window threshold (`LEVEL1_THRESHOLD`, currently `0.640`) alongside Stage-2 `theta` (`0.650 -> 0.700`) can be checked to trim the `+8.0%` VCDB L1 candidate/time increase (`482s -> 570s`) while verifying L1 recall stays `>= 99.8%`.

## 5. What Was Not Measured (Before Product Swap)

1. **Full server re-run with `theta = 0.700` baked into Rust**: **Verified in Section 6 below** after the product swap (`student-swap-84356588`, commit `84356588`).
2. **Level-1 threshold (`LEVEL1_THRESHOLD`) recalibration & IVF backend**: All runs used `PreciseBackend=exact` and default `l1t = 0.640`. Recalibrating `l1t` (e.g. `0.64 -> 0.68`) and re-testing `PreciseBackend=ivf` remain optional follow-ups.
3. **Combined `split-noref` + student evaluation**: These runs used the current product precise extractor (full decode, 1 fps). Re-testing `student_medium256_ep30_v1` under `split-noref` (`-skip_frame noref -skip_loop_filter all`) is recorded in `docs/research/split-noref-probe-2026-11-25.md`.
4. **Other checkpoints in `models/`**: `student-medium-224.onnx`, `student-medium-224-ep30.onnx`, and `student-medium-256.onnx` (earlier epoch) were outside this task's scope and pruned on product swap.
5. **Licensing / release provenance check**: Completed in `vendor/models/MANIFEST.toml`, `vendor/models/THIRD-PARTY-PRECISE-SCAN.txt`, and `app/static/third-party-notices.txt` (Apache-2.0 MobileNetV4/timm derivative + MIT SSCD teacher attribution + 125k cleared Open Images/Wikimedia Commons CC0/PDM frames; `disc21_training_inclusion = false`).

## 6. End-to-End Product Server Re-Verification (`student-swap-84356588`)

After swapping the product default model to `vendor/models/student_medium256_ep30_v1.onnx` (`model_id: student_medium256_ep30_v1`, `INPUT_SIZE = 256`, `SAMPLE_THRESHOLD = 0.70`, `AUDIO_BOOST_SAMPLE_THRESHOLD = 0.63`, `DIFF_THRESHOLD = 0.40`, reusing `sscd_pca128_v2`; commit `84356588`), a fresh release artifact (`student-swap-84356588`) was built via `scripts/dev-env.ps1 build -Targets all` and evaluated end-to-end across all 4 corpora with **no `DUPESIFT_MODEL_DIR` override** under identical P0 conditions (`WorkerLimit=1`, `ThrottleMode=full`, `PreciseBackend=exact`, `PreciseSessions=1`, `BelowNormal`).

| Corpus | Run ID | Active wall (s) [vs P0] | Extract profile: dec / pre / inf (s) | Peak commit (MiB) | Grades (`C / NR`) | `cand / match / open / grp` | FP [vs P0] | Recall [vs P0] |
|---|---|---:|---|---:|---:|---|---:|---|
| `synthetic_v2` (127) | `student-swap-synth-v2-001` | **164.5** (4.83×) | 13.9 / 5.5 / 104.0 (84.2%) | **429.3** (-42%) | **883 / 1** | 6,581 / 891 / 4 / 4 | **27** (== P0) | Dup **689/689 (100%)**, Clip **180/180 (100%)** (== P0) |
| `vcsl` (46) | `student-swap-vcsl-001` | **229.2** (4.55×) | 19.1 / 7.0 / 137.4 (84.1%) | **417.2** (-43%) | **127 / 2** | 1,035 / 147 / 1 / 19 | **0** (== P0) | **143/151 (94.7%)** (== P0; news 14/20 [+1], anim 27/28 [-1 via `open=1`]) |
| `fivr` (55) | `student-swap-fivr-001` | **128.3** (4.66×) | 14.8 / 4.1 / 78.4 (80.6%) | **405.3** (-44%) | **28 / 2** | 1,167 / 86 / 5 / 53 | **0** (== P0) | **ND 7/7 (100%), DS 10/34 (29.4%)** (**+1 DS** vs P0 9/34; unl 66) |
| `vcdb` (528) | `student-swap-vcdb-001` | **3,316.7** (4.16×) | 232.9 / 90.5 / 1,781.1 (84.6%) | **875.2** (-27%) | **2,147 / 148** | 56,665 / 3,128 / 61 / 919 | **0** (== P0) | **3,030/5,612 (53.99%)** (**+176 TP / +3.13 pp** vs P0 2,854/5,612; unl 184) |

Gate result: **PASS** on all 4 datasets through the real server path (FP no higher than P0 on any corpus, recall equal or higher on every corpus, exact `synthetic_v2` FP and grade parity, VCDB +176 TP and +69 `CONFIRMED` at 4.16× faster wall time). Note that compared to the offline `precise_regrade` table in §3, the real server pass applies cross-file `shared_opening` suppression (`vcsl` `open=1`: 144→143, `fivr` `open=5`: DS 11→10, `vcdb` `open=61`: 3,063→3,030) and Level-1 offset hints (`vcdb` `CONFIRMED` 2,137→2,147).
