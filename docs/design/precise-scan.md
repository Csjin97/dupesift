# Precise scan mode (learned descriptor + multi-route candidates)

Status: **implemented and adopted** (2026-11-18 gate on synthetic v2, VCSL, FIVR and VCDB: no new FP, recall up; `docs/research/precise-adoption-eval-2026-11.md` §9; **student model swap adopted 2026-11-28**, `docs/research/student-swap-eval-2026-11-28.md`). This file keeps the stage history and the decisions behind the current code. The audio route is in [precise-audio-route.md](precise-audio-route.md). Open follow-ups: `docs/plan.md` items 3 (smaller student) and 5 (device measurements).

User decision (2026-11-17): the learned path ships as an **optional "precise scan" mode, default off**. The pHash path stays the default and unchanged.

## Shipped model (2026-11-28 student swap)

- **Model**: `student_medium256_ep30_v1` (`vendor/models/student_medium256_ep30_v1.onnx`, 30.7 MB ONNX FP32, SHA-256 `BA2F4CC45D90D4DBBB12A8F0BB164899C76413F15B1214123FDAA899EC4BF4A5`), committed directly under `vendor/models/` alongside `vendor/models/model.json` and `vendor/models/MANIFEST.toml` (no release-asset download required).
- **Contract**: 1 fps RGB `256×256` NCHW (`input`, ImageNet mean/std) → 512-d L2-normalized embedding (`output`), reusing `vendor/models/sscd_pca128_v2.bin` (`sscd_pca128_v2`, 128-d level-1 windows).
- **Verification thresholds** (`crates/dupesift-matcher/src/learned_verify.rs`): `SAMPLE_THRESHOLD = 0.70`, `AUDIO_BOOST_SAMPLE_THRESHOLD = 0.63`, `DIFF_THRESHOLD = 0.40` (`VERIFY_LAYOUT` `theta0.70`, `audio::PROFILE` `visual0.63`). Changing `model_id` (`sscd_disc_mixup_fp32_onnx_v1` → `student_medium256_ep30_v1`) automatically invalidates old embeddings, relations, and learned-only groups and triggers re-extraction and a cold pass.
- **Provenance & license**: distilled derivative of `timm/mobilenetv4_conv_medium.e500_r256_in1k` (**Apache-2.0** via `pytorch-image-models`, pretrained on ImageNet-1k) with a 512-d projection head, distilled from the **MIT** SSCD `sscd_disc_mixup` teacher (not distributed) on 125,000 cleared frames (50,000 Open Images + 75,000 Wikimedia Commons CC0-1.0/PDM-1.0 video frames, disjoint from eval sets; DISC21 validation-only and excluded from training). Notices live in `vendor/models/THIRD-PARTY-PRECISE-SCAN.txt` and `app/static/third-party-notices.txt`.
- **Adoption measurements (`docs/research/student-swap-eval-2026-11-28.md`)**: 0 new FP across all 4 corpora vs P0 SSCD (`synthetic_v2` 32/7,142 exact same pair set, `vcsl` 0/315, `fivr` 0/12, `vcdb` 0/1,134); recall matched/improved (`synthetic_v2` 850/850, `vcsl` 144/151 union [+1], `fivr` ND 7/7 + DS 11/34 [+2], `vcdb` 3,063/5,612 [+210 union TPs, +82 `CONFIRMED`]); active wall time cut **4.0×–4.6×** (inference **6.6×–6.8×**, `vcdb` `3h 50m → 57m 23s`); peak commit **-27% to -45%** (`730–738 MiB → 401–417 MiB`, `vcdb` `1,200 → 874 MiB`); model size **-69%** (`98.2 → 30.7 MB`).
- **Session-memory calibration (artifact `c4-memory-82a26907`, 2026-12-01)**: current single-pipeline `split-noref`, VCSL 46 files, learned ON, `ThrottleMode=full`, `PreciseBackend=exact`, BelowNormal, D: only. Job peak committed memory stayed `412.54 / 448.88 / 509.82 MiB` at `WorkerLimit=1`, sessions `1/2/4`; `WorkerLimit=2` was `447.66 / 512.32 MiB` at sessions `2/4`. The marginal maximum was `32.43 MiB/session`, and all five runs stayed FP 0, TP 144/151. Planner reserve is therefore `64 MiB/session` (about 98% over the measured marginal peak, rounded).

## Single-pipeline unified decode (`-skip_frame noref`, `FORMAT_VERSION = 3`, 2026-11-30)

- **Architecture**: replaced the separate precise extraction worker with one-pass FFmpeg NUT `split-noref` decode (`crates/dupesift-daemon/src/indexing/split_decode.rs`) feeding pHash gray (`select` 1 s grid), learned RGB (`fps=1,scale=256:256` into bounded per-file/global queues + `LearnedInferencePool` with frozen-frame and exact-twin reuse), and merged Chromaprint audio from a single read, followed by post-indexing incremental Level-1/Route-L/grading (`crates/dupesift-daemon/src/precise/post_stage.rs`). Single IPC v60 `learned_analysis_enabled` toggle replaces `scan_level`.
- **In-loop deblocking restored (`FORMAT_VERSION = 3`)**: `-skip_loop_filter all` caused un-deblocked H.264/FLV artifacts to propagate across P-frame references and dropped VCDB recall by `-72 TP` (`docs/rejected-attempts.md`). Per user decision Option 2, `-skip_loop_filter all` is dropped from **both** `uniform_stream.rs` (pHash-only) and `split_decode.rs` (pHash + learned), keeping `-skip_frame noref` single decode so pHash bytes remain identical across learned ON/OFF and hardware decoders. Existing format-2 libraries trigger the explicit profile rebuild gate (`fingerprint_profile::requires_rebuild`, `plan-fp-rebuild-v3-schema*`).
- **Adoption measurements (artifact `sp-noref-c544ee20`, commit `c544ee20`, 2026-11-30)**: P0/Part-A conditions (`WorkerLimit=1`, `ThrottleMode=full`, `PreciseBackend=exact`, `PreciseSessions=1`, `BelowNormal`, `D:` only, `theta=0.70/0.63/0.40`, `sscd_pca128_v2`). Zero failed files across all 7 runs; **0 pHash fingerprint byte diffs** between Learned OFF and Learned ON across all 228 files (`synthetic_v2` 127/127, `vcsl` 46/46, `fivr` 55/55; all `format_version = 3`). Active wall removes the fixed 14.0 s idle-stabilization tail (`elapsed_to_observed_idle_seconds - 14.0`).

  **Learned OFF (pHash only) vs P0 std (`p0-*-std-001`) & pre-Option-2 `sp-*-std`**:

  | Corpus | Run ID | Active wall (s) [vs P0 / `sp-std`] | Peak commit (MiB) | Job IO read (MiB) | FP [vs P0] | Recall [vs P0] |
  | --- | --- | ---: | ---: | ---: | ---: | --- |
  | `synthetic_v2` (127) | `sp-noref-synth-v2-std-001` | 41.9 [57.1 cold / 32.3] | 66.7 | 2,487.8 | **27** (== P0) | Dup **689/689 (100%)**, Clip **176/180 (97.8%)** (`letterbox 91/95`, all other pos 100%; == P0) |
  | `vcsl` (46) | `sp-noref-vcsl-std-001` | 72.5 [46.8 / 47.0] | 85.8 | 2,962.0 | **0/315** (== P0) | **131/151 (86.8%, +2 TP vs P0 129/151)** (`anim 23/28 [+1]`, `news 6/20 [+1]`, `TV 5/5`, `games 53/53`, `mv 0/1`, `PiP 44/44`) |
  | `fivr` (55) | `sp-noref-fivr-std-001` | 36.9 [26.6 / 26.6] | 62.8 | 1,496.1 | **0/12** (== P0) | **ND 6/7 (85.7%), DS 5/34 (14.7%)** (unl 19; == P0) |

  **Learned ON (single-pipeline `-skip_frame noref`) vs Part A student full-decode (`student-swap-*-001`)**:

  | Corpus | Run ID | Active wall (s) [vs Part A] | Peak commit (MiB) [vs Part A] | Job IO read (MiB) [vs Part A] | Grades (`C / NR`) [vs Part A] | `learned_groups` | FP [vs Part A] | Recall [vs Part A] |
  | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
  | `synthetic_v2` (127) | `sp-noref-synth-v2-precise-001` | **158.9** (-3.4% vs 164.5) | **409.1** (-4.7% vs 429.3) | **3,740.1** (-23.2% vs 4,867.5) | **883 / 1** (== 883/1) | 4 | **27** (== 27) | Dup **689/689**, Clip **180/180** (100%; == Part A) |
  | `vcsl` (46) | `sp-noref-vcsl-precise-001` | **199.6** (-12.9% vs 229.2) | 421.5 (+1.0% vs 417.2) | **4,563.8** (-12.8% vs 5,233.5) | **131 / 0** (+4 C vs 127/2) | 18 | **0/315** (== 0) | **144/151 (95.36%, +1 TP vs 143/151)** (`news 15/20 [+1]`, `anim 27/28`, `TV 5/5`, `games 53/53`, `mv 0/1`, `PiP 44/44`) |
  | `fivr` (55) | `sp-noref-fivr-precise-001` | **108.4** (-15.5% vs 128.3) | 412.9 (+1.9% vs 405.3) | **2,472.0** (-10.2% vs 2,754.2) | **28 / 2** (== 28/2) | 51 | **0/12** (== 0) | **ND 7/7 (100%), DS 10/34 (29.4%)** (unl 64; == Part A) |
  | `vcdb` (528) | `sp-noref-vcdb-precise-001` | **2,973.2** (-10.4% vs 3,316.7) | **840.3** (-4.0% vs 875.2) | **52,875.3** (-29.5% vs 75,053.2) | **2,154 / 151** (+7 C vs 2,147/148) | 916 | **0/1,134** (== 0) | **3,034/5,612 (54.06%, +4 TP vs 3,030/5,612; +76 TP vs `-skip_loop_filter all`)** (unl 187) |

  Re-check after pipeline defect fixes (artifact `defects-1e18569`, commit `1e18569f`, same conditions; adds `-filter_complex_threads 1`): FP and recall identical to the tables above on `synthetic_v2`/`vcsl`/`fivr` in both modes. Active wall OFF/ON: `synthetic_v2` 32.2/133.4 s, `vcsl` 57.5/163.6 s, `fivr` 31.7/93.2 s (Learned ON/OFF ratio 4.1×/2.8×/2.9×; peak commit ON 399–412 MiB; differences vs the tables include cache/run-order effects, not attributed to the change).

  Gate result: **PASS** on all 7 runs across all 4 corpora (0 new FP anywhere, recall equal or improved on every corpus/category in both modes, -3.4% to -15.5% Learned ON wall time, -10.2% to -29.5% IO read, -4.0% VCDB peak commit). Not measured in this pass: VCDB Learned OFF standalone (pHash pairs inside `sp-noref-vcdb-precise-001` rose `2,295 -> 2,305`), hardware-accelerated (`hwaccel_enabled`, now `hwaccel_decode` since IPC 61) decode, and IVF backend (`PreciseBackend=ivf`).

### Decode parity & actual-PTS timestamps (`FORMAT_VERSION = 4`, 2026-12-01)

- **Defect A (rotated video hwaccel autorotate)**: When a video carries Display Matrix rotation/flip metadata (`display_rotation_degrees.is_some()`), both `uniform_stream.rs` and `split_decode.rs` omit `-hwaccel_output_format` and `hwdownload,format=nv12,` so FFmpeg downloads to software before applying `-autorotate` identically to the CPU path (verified bit-identical pHash on NVIDIA GT 640 `d3d11va` for 90°/180° H.264).
- **Defect B (VFR / non-zero `start_time` / actual frame PTS)**: Both `uniform_stream.rs` and `split_decode.rs` prepend `setpts=PTS-STARTPTS`, keep the exact `isnan(prev_selected_t)+gte(t,prev_selected_t+{interval})` selection form (avoiding IEEE-754 1-ULP shifts and B-frame phase loss on CFR streams), and stamp actual decoded frame PTS (`showinfo` exact rational `pts` + `time_base` in `uniform_stream.rs`; NUT header/syncpoint PTS decoding in `nut.rs` for `split_decode.rs`) instead of the synthetic `timestamps[emitted]` grid. This eliminates VFR >1 s hold compression (up to 11 s) and fractional low-fps (7.5 fps) timestamp drift (`<= 2 ms` PTS error against actual decoded frames) while keeping CFR (`start_time == 0`) pHashes bit-identical to `FORMAT_VERSION = 3`.
- **Single rebuild gate (`FORMAT_VERSION` 3 → 4)**: Both A and B share one bump behind `fingerprint_profile::requires_rebuild` (`plan-fp-rebuild-v4-schema*`). Envelope layout and pHash algorithm golden bits are unchanged (only header byte 4 `0x03 -> 0x04`). Inputs whose stored fingerprints change vs FORMAT 3: rotated videos decoded with `hwaccel_enabled`, non-zero `start_time` videos (rebased to `t = 0`), and Tier-2 timestamps on VFR / fractional-fps / B-frame-boundary videos.
- **Gate measurements (artifact `agy-vfr-fmt4-ddb54915`, commit `ddb54915`, 2026-12-01)**: `WorkerLimit=1`, `ThrottleMode=full`, `PreciseBackend=exact`, `PreciseSessions=1`, `BelowNormal`, `D:` only. Zero failed files across all 6 runs.
  - **FORMAT 4 vs FORMAT 3 (`align-norm-main-5203ca0e`, `main` `5203ca0e`) byte diff across 228 files**: **0/228** files changed any pHash bit (`tier1_global`: 0/228, `tier2_temporal` scene pHashes: 0/228); **109/228** files updated Tier-2 timestamps to actual decoded PTS (`synthetic_v2` 8/127 HEVC [119/127 payload 100% byte-identical], `vcsl` 46/46, `fivr` 55/55).
  - **Learned OFF vs Learned ON parity (`agy-vfr-fmt4-ddb54915`)**: **0/228** pHash diffs (`synthetic_v2` 0/127, `vcsl` 0/46, `fivr` 0/55); Tier-2 timestamps byte-identical on 227/228 files (1/228: `vcsl` 991 s `1/16000` `c6b75977` differs by 1–2 ms due to NUT muxer time-base quantization).

  | Mode | Corpus | Active wall (s) | Peak commit (MiB) | Job IO read (MiB) | Grades (`C / NR`) | `learned_groups` | FP [vs baseline] | Recall [vs baseline] |
  | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
  | Learned OFF | `synthetic_v2` (127) | 37.4 | 81.7 | 2,487.3 | — | 0 | **27** (== 27) | Dup **689/689**, Clip **176/180** (`letterbox 91/95`; == baseline) |
  | Learned OFF | `vcsl` (46) | 56.9 | 85.8 | 2,961.5 | — | 0 | **0/315** (== 0) | **131/151 (86.8%)** (`anim 23/28`, `news 6/20`, `TV 5/5`, `games 53/53`, `mv 0/1`, `PiP 44/44`; == baseline) |
  | Learned OFF | `fivr` (55) | 31.7 | 66.6 | 1,495.7 | — | 0 | **0/12** (== 0) | **ND 6/7 (85.7%), DS 5/34 (14.7%)** (unl 19; == baseline) |
  | Learned ON | `synthetic_v2` (127) | 134.3 | 406.3 | 3,739.0 | **883 / 1** | 4 | **27** (== 27) | Dup **689/689**, Clip **180/180 (100%)** (`letterbox 95/95`; == baseline) |
  | Learned ON | `vcsl` (46) | 163.6 | 415.2 | 4,566.5 | **131 / 0** | 18 | **0/315** (== 0) | **144/151 (95.36%)** (`anim 27/28`, `news 15/20`, `TV 5/5`, `games 53/53`, `mv 0/1`, `PiP 44/44`; == baseline) |
  | Learned ON | `fivr` (55) | 103.0 | 399.9 | 2,473.1 | **28 / 2** | 51 | **0/12** (== 0) | **ND 7/7 (100%), DS 10/34 (29.4%)** (unl 64; == baseline) |

  Gate result: **PASS** on all 6 runs (0 FP increase, 0 recall drop across every corpus and category in both Learned OFF and Learned ON; 0/228 pHash regressions vs FORMAT 3).

## Precise modes (2026-11-23)

The precise level is split by the job it performs:

| Mode | Learned extraction | Route L / audio discovery | Learned-only groups | pHash grading |
| --- | --- | --- | --- | --- |
| `precise_verify` | pHash-group members only | off | removed as derived data | yes |
| `precise` | all eligible files | on | yes | yes |

Both modes use the same per-pair learned verifier and relation version, so a pHash pair's grade is
mode-independent. Verify progress also uses the pHash-member scope; embeddings already stored for
other files remain in the database. New pHash group members become pending because selection is
query-based. Switching to full precise therefore queues the remaining eligible files, while
switching to verify keeps embeddings and rows but reconciles learned-only groups out. Pair-based user
review decisions survive that derived-group regrouping.

Measured 2026-11-23 (eval artifact at `35d9c6d6`, 1 worker, throttle full, 1 session, CPU), verify vs full:

| Set | Extracted files | Time to idle | True pairs found | FP |
| --- | --- | --- | --- | --- |
| VCSL (46) | 37 / 46 | 724 s / 1040 s (-30%) | 129 / 141 | 0 / 0 |
| FIVR (55) | 18 / 55 | 148 s / 622 s (-76%) | DS 5 / 7, ND 6 / 7 | 0 / 0 |

The pairs verify gives up are exactly the learned-only discoveries (VCSL 12, FIVR 3).

**Removed (2026-11-25, never shipped; last release v0.4.3 lacked it)**: `ScanLevel::PreciseVerify` was removed because verify-only grading does not filter pHash false positives (synthetic v2: 26 of 27 pHash FPs graded `CONFIRMED`), and the planned single pipeline replaces separate precise levels. Full `precise` mode stays unchanged; persisted dev `precise_verify` settings normalize to `precise`. See [rejected-attempts.md](../rejected-attempts.md).

## Offline evidence (Python reimplementation of the alignment engine, `d1eff1c`)

- Union of pHash and SSCD@0.65 against pHash alone:
  - VCSL 125 → 142/151: news 5 → 13/20, animation 22 → 27/28, PiP 40 → 44/44.
  - FIVR ND 6 → 7/7, DS 5 → 7/34.
  - synthetic 845 → 850/850 (letterbox 90 → 95).
  - FP on VCSL 0/315 and FIVR 0/12 in both.
- The temporal-difference veto, applied only to relations found by the SSCD path alone (θ_diff 0.40, fixed on dev), removes the 36 SSCD black-screen FPs and brings same_background back to the pHash level (16 → 14). It would also reject the recovered FIVR ND camera-shake pair, so the rule needs a static-background condition.
- Level-1 8 s window ANN (128-d int8, 4 s hop, θ 0.65) kept 100% of the all-pairs candidates (synthetic 869, VCSL 134, FIVR 7) and cut 99.8% of pair comparisons.
- Extraction cost: 13.7 s per 5 min at 8 threads (21.9 fps; 4 threads 16.1 s), extractor RSS about 1.1 GB. At 30k × 5 min that is about 114 h, about 91 h with a 20% EXACT skip. The earlier 57 h projection assumed 35 fps and is wrong.
- Gaps to close in stage 5 (product measurement is authoritative):
  - The "pHash baseline" in this reimplementation (same_background 14, VCSL 125, synthetic 850 positives) does not match the official product baseline v2 / format 2 (23, 129, 869).
  - Black-screen counts appear as both 81 and 36.

## Target shape

```
indexing:  decode 1 fps ─┬─ pHash scenes (today)
                         └─ [precise] SSCD 512-d per second → int8 → store
                                            └─ 8 s pooled window (PCA 128-d int8) → level-1 ANN index

level 1 (candidates, OR):  route P  pHash LSH/MIH (today: near, partial, whole)
                           route L  window ANN over learned embeddings      [precise]
                           route A  sparse audio keys                        [later, E3/E4]
                             → union of (file_a, file_b, offset_hint, route), capped per route

level 2 (verify, AND only here):
   per-second similarity source: pHash distance | learned cosine (+ veto) | audio
   → existing alignment: offset voting, monotone chain, explained time,
     intro/outro, hollow, 10 s guard
   → accept rule: route P pass as today; learned pass with threshold θ;
                  audio only as an asymmetric boost (later)
   → relations → cluster (unchanged grades, new evidence label)
```

## Stages

Each stage is mergeable on its own. Stages 1–2 must change no outputs.

1. **Generalize verification (refactor, no behavior change)**
   - Introduce a per-second similarity source behind `partial.rs::verify_alignment` / `accept_pair_inner` and `near.rs::verify_near_edges` (pHash distance today), so alignment and guards take "match / no match per sample pair" instead of raw Hamming distance.
   - Check: t2-matcher, golden, and baseline v2 synthetic/VCSL/FIVR outputs identical (same groups, same provenance strings).
2. **Extract a candidate layer (refactor, no behavior change)**
   - Move candidate discovery out of whole/near/partial into routes that emit `(a, b, offset_hint, route)`. The pHash route wraps the existing LSH/MIH/whole index. Union, dedupe and per-route caps happen in one place. Incremental (changed file → its candidates) works the same as today.
   - Check: same as stage 1, plus incremental/cold parity and a 30k scaled_match_bench (no time regression beyond noise).
3. **Learned feature extraction (precise mode only)**
   - Runtime: ONNX Runtime via `ort` (MIT) or `tract` (MIT/Apache, pure Rust; evaluate speed). Model: SSCD `sscd_disc_mixup` FP32 ONNX (~94 MB, MIT), not quantized (int8 weights were 20× slower here). Pin runtime version and thread count, and do not claim bit-exact cross-CPU output; store the model id and version with every embedding.
   - Packaging: decide between shipping the model in the release bundle (+94 MB) and a one-time verified download when the user turns the mode on (SHA-256 pinned, no network at scan time otherwise).
   - Pipeline: reuse the 1 fps decoded frames from indexing (no second decode); BelowNormal priority, its own worker budget, cancellable and resumable per file; skip files settled as EXACT.
   - Storage: 512-d int8 per second (≈150 KB per 5 min). New table via **v002** migration (`learned_embeddings(file_id, model_id, blob, revision)`) with promotion tests. The pHash `FORMAT_VERSION` stays unchanged (additive data); a model change invalidates by `model_id`.
   - Settings/IPC: a `precise_scan_enabled` flag and progress fields → IPC bump, Rust and UI together. Turning it off stops extraction and optionally clears data (user choice).
   - Check: t1-db (migration and promotion), t3-daemon-indexing, cancel/crash/resume tests, CPU per file at 4/8 threads, peak RAM.
   - **Implemented (branch `claude/precise-stage3`)**: `vendor/models` + `vendor/onnxruntime` manifests and `scripts/fetch-precise-assets.ps1`; DB v002 `learned_embeddings`; IPC 52 (`precise_scan_enabled`, `precise_pending/done/failed`, settings blob DSET v3 reading v2); `crates/dupesift-daemon/src/precise/` background worker; notices and release packaging. Decisions made during the stage (conservative choices, review before stage 4):
     - **Superseded 2026-11-30 by the single-pipeline decode above.** **No reuse of the indexing frames.** The indexing decode yields grayscale frames at native size on a keyframe/uniform grid with a budget, not the RGB `fps=1,scale=320:320` frames the accuracy was measured on. Feeding them would need recalibration, so precise extraction runs its own FFmpeg pass with the research chain. Cost is one extra decode per file (included in the measurement below). Revisit only with a measured recall check.
     - **Runtime binaries**: `ort` 2.0.0-rc.15 with `load-dynamic` and `api-23` (`api-23` reads outputs left in host-accessible device memory such as the OpenVINO plugin's `OpenVINO_shared_GPU`, which `api-22` rejected; one process-wide `Environment` passed to every session; rc.13 → rc.15 kept the real-model embeddings byte-identical on the same runtime library), pinned by archive and per-file SHA-256 in `vendor/onnxruntime/MANIFEST.toml`, staged by script, bundled next to the server. Windows: ONNX Runtime 1.24.4 DirectML build (NuGet `Microsoft.ML.OnnxRuntime.DirectML`) plus `DirectML.dll` 1.15.4 (`Microsoft.AI.DirectML`). It replaced the Windows ML runtime (`Microsoft.Windows.AI.MachineLearning` 2.5.96, ONNX Runtime 1.28.3) on 2026-12-23: on a Radeon 780M its DirectML took 292.8 s for the GPU check (timed out at 120 s) against 1.7 s on 1.24.4, while CPU embeddings were byte-identical on normal, VCSL and FIVR. Linux: ONNX Runtime 1.32.0 (the measured version) plus the OpenVINO plugin EP 1.8.1. ONNX Runtime telemetry is off. The model is SHA-256 checked before loading.
     - **GPU** (decisions approved 2026-11-19: one Linux archive and one Docker image, both with the OpenVINO plugin, no CPU-only or `-intel` variant; embeddings from different providers may mix within a library since relations use cosine with margins, revisit if the adoption gate shows drift; a provider becomes default-on only after passing the per-device gate FP → recall → speed → resources, see `docs/plan.md` item 5 "장비가 필요한 측정"): only when `gpu_inference` is on, tried in order: plugin EPs on a GPU (OpenVINO on Linux), DirectML on Windows or CUDA if available on Linux, then CPU in the same runtime. `gpu_inference` is opt-in (the old single `hwaccel_enabled` migrates to `hwaccel_decode` only). Before the first GPU session per model the server re-runs itself as a child (`precise::gpu_probe`, `--dupesift-gpu-inference-probe`) that compares all three 16-frame GPU batches and one single-frame run with CPU output (per-frame cosine ≥ 0.99); an exit before the teardown marker, error, mismatch, 120 s timeout or crash keeps inference on the CPU and shows the reason in status (`gpu_inference_fallback_reason`). The check runs on its own thread while files keep analyzing on the CPU (the verdict reaches status and the log as soon as the check ends; sessions switch to the GPU on the next file after a pass), is killed on shutdown, and is retried after 10 minutes only when it reached no verdict (could not start, timed out, stopped). A GPU error during analysis after a pass is kept as the verdict for the process: the GPU sessions are dropped and the batch is redone on the CPU without pausing analysis. Reason: on 2026-12-01 a GeForce GT 640 registered DirectML, failed every batch and crashed the server with 0xC0000005 on the fourth VCSL file. On 2026-12-21 the GT 640 (475.14) created sessions but failed an Add node in the isolated GPU run (exit 4). On 2026-12-23 a Radeon 780M passed the check on the 1.24.4 DirectML build; the end-to-end GPU gain is not measured yet. NVIDIA and AMD Linux builds come later as separate artifacts.
       The GPU pool uses one session. If session creation selects CPU after a successful probe, the pool records the fallback and continues with CPU sessions. CPU session count follows the worker budget, intra-op threads, core count and available memory (`session_plan`). The hardware device selector applies only to FFmpeg. Startup and subsequent settings changes apply both toggles and the decode device. Changing only acceleration settings does not schedule a library rebuild.
     - **Superseded 2026-11-30 (no separate worker; see the single-pipeline section).** **Scheduling**: the worker runs only while the run state is Running, indexing is not paused, no indexing task is pending/running and matching is idle, so it never competes with the default pipeline; sessions = worker budget / 2 (2 intra-op threads each, cap 4), batches of 16 (the S1 configuration).
     - **Exact copies**: a file whose content hash already has a DONE row copies that row (no decode), which is the EXACT skip.
     - **Failures**: decode errors store a FAILED row (not retried until the content changes); runtime/model problems stop the worker for 10 minutes without marking files.
     - **Superseded by IPC 60 `learned_analysis_enabled`.** **Turning it off** cancels the file in progress and keeps stored rows (cleanup UI is stage 6). No UI control in stage 3: enable through `set_settings` (`precise_scan_enabled: true`).
     - **Docker image**: `deploy/docker/Dockerfile` verifies the manifest-pinned Linux ONNX Runtime, model and PCA in a separate asset stage, then installs them next to the server. (Superseded 2026-11-28: the student model is committed under `vendor/models/` and copied from there.) Build-context copies of the model (`vendor/models/files/sscd_disc_mixup.onnx`) and official NuGet ONNX Runtime package (`vendor/onnxruntime/linux-x86_64/<MANIFEST URL basename>`) take precedence when mirrors are unavailable. The package and each extracted file are SHA-256 checked. Ubuntu FFmpeg must expose the `chromaprint` muxer or the image build fails; server startup logs whether the audio route is available.
     - **Superseded 2026-11-28 (student model committed in `vendor/models/`, no Release asset).** **Model upload**: the ONNX file is not on any public host (upstream ships TorchScript). `mirror_url` names a dupesift Release asset that must be uploaded once before `release.yml` can fetch it.
   - **Measured (2026-11-17, Ryzen 12-core, release build, BelowNormal, CPU EP)** on one 298 s VCSL file (`2986e105…mp4`), decode included: 4 sessions x 2 threads 25.8 s wall for 4 concurrent extractions = **6.45 s effective per file**; 1 x 2: 13.6 s; 1 x 8: 8.2 s. This file reused 135/298 samples (45%, S3), well above the 15% library average the 8.9 s research figure assumed, so the numbers are not directly comparable; the four runs decoded the same (cached) file.
4. **Level-1 window ANN (precise mode only)**
   - 8 s pooled windows, PCA to 128-d int8 (PCA matrix versioned with the model). ~270 MB RAM at 30k × 5 min (estimate from E2).
   - Index: start with exact brute-force int8 over windows if the measured time is acceptable (1–2 M vectors). Otherwise use HNSW (crate to choose; MIT/Apache) persisted next to the DB and rebuilt from the table on mismatch.
   - Emits route L candidates with an offset hint into the stage-2 union.
   - Check: level-1 recall equals all-pairs on the official sets (E2 follow-up), query time, RAM.
   - **Implemented (branch `claude/precise-stage4`)**: `dupesift-matcher/src/learned.rs` (window pooling, int8 windows, exact brute-force `WindowIndex`, `Route::Learned` candidates with the best window pair's offset), `precise/level1.rs` (in-memory index synced from `learned_embeddings` by change marker, incremental queries of added/changed files, logged; no relations yet), repo `done_markers`. Decisions (conservative, review before stage 5):
     - **No PCA; 512-d int8 windows.** The research scripts that measured 100% level-1 recall (`max_pooled_window_sim` in `run_e2_gating.py` / `run_final_union_evaluation.py`, removed after their inputs were deleted; `git show d6d6b905:scripts/research/<name>`) compared 512-d float windows; the "128-d PCA int8" in the report was only a RAM projection and its recall was never measured, so a PCA asset would ship an unmeasured change. Pooling is identical to the scripts (mean over 8 samples, hop 4, norm + 1e-7; a file shorter than 8 s is one window), computed from the stored int8 per-second embeddings.
     - **Per-window int8 scale** (max |x| / 127). A fixed 1/127 scale lost up to 0.011 cosine on 512-d unit vectors (test), more than the margin; per-window scaling stays under 0.005. Threshold 0.65 minus a 0.01 quantization margin (extra candidates only cost verification).
     - Exact brute force with the `wide` i16 kernel (stage-4 measurement on 512-d random windows, 30,000 files x 300 s: 522 ms per incremental query, 77.6 s cold over 3,000 files, 1,092 MiB of vectors). Superseded in stage 5 by backends chosen from the window count.
5. **Learned verification and acceptance**
   - Learned per-second cosine through the same alignment with θ fixed on dev (0.65 in E1/E2), plus the temporal-difference veto only on relations pHash did not find, if the follow-up confirms it.
   - Provenance string or version for learned relations and a rematch trigger when the model or θ changes. Relations keep existing trust grades; the evidence records `route=learned` for the UI.
   - Check: the full adoption gate (no new FP on synthetic/VCSL/FIVR, recall up, dev/holdout and worst fold), then VCDB scored once.
   - **Implemented (branch `claude/precise-stage5`, not yet through the adoption gate)**:
     - Verification: `learned_verify.rs` (`LearnedMatcher`: int8 cosine >= `SAMPLE_THRESHOLD` 0.65; partial alignment starting from `partial_clip_params` with `LEARNED_MAX_MISSED_SCENES` 20 matching whole-file tolerance while leaving `partial_clip_params()` unchanged on the pHash path; level-1 offset hint always verified; intro/outro-only alignments rejected as in the research engine; pairs with more than 16 M sample cells vote only within +-120 s of the hint).
     - Veto: temporal differences, θ_diff 0.40, reject when no difference alignment, < 3 matched or < 200 ‰ explained. Applied only to relations pHash did not find, and only when the matched segment is static on both sides by pHash (neighbour distance <= 2 for >= 80% of matched samples). Rows without stored pHashes (pre-v003) count as static, i.e. the research rule. Decision: "both sides" (the targeted FPs, black screens and studio backgrounds, are static on both sides; a camera-shake copy is moving on at least one).
     - Adoption round 2 (synthetic-v2, `docs/research/precise-adoption-eval-2026-11.md` §6): +4 clip recall, +9 FP. All 9 were real shared footage the pHash path skips by rule: 6 black padding (fix: samples whose stored pHash is 0 are uninformative, as on the pHash path; `VERIFY_LAYOUT` `/blank0`) and 3 a 9 s series opening in 20 s clips, too long against the clip for `is_intro_outro` (fix: `learned_opening::is_shared_opening`, after each pass's reconcile every learned-only relation whose clip has its own content next to the segment is checked against the pass index; ≥3 files that continue the segment differently make it a shared opening/closing and the relation is rejected like a veto hit; thresholds 0.80 anchor / 0.65 continuation are starting values; `open3-80-65` in the relation version). The veto did not apply to any of the 9 (static share under 800‰), and its difference check would have rejected the 4 recovered letterbox clips, so it was not tightened.
     - Learned rule refinement (2026-11-24, `agy/precise-rules`, artifact `precise-rules-df29cc09`): three learned-only rules were tightened/aligned without changing pHash results, fingerprints, or DB schema (thresholds selected on synthetic Dev split, confirmed on synthetic Holdout, VCSL, and FIVR; the 9 target partial pairs live in VCSL — 5 `games` + 2 `animation` — and FIVR — 2 `DS` — while Synthetic Dev/Holdout contain 0 target pairs):
       1. Boundary-anchored shared openings (`learned_opening.rs`, `open3-80-65-edge2-v2`): `is_shared_opening` requires the matched segment to touch the clip's informative start (`first <= content_first + 2`) for `Side::After` or informative end (`last + 2 >= content_last`) for `Side::Before` (`OPENING_BOUNDARY_SLACK_SAMPLES = 2`). Legacy v002 rows with `phashes == NULL` cannot locate blank lead-in/out and fall back conservatively to the unrestricted opening rule (`at_start = at_end = true`).
       2. Sparse gap tolerance with anti-inflation guard (`learned_verify.rs`, `miss20-d10-120`): learned alignment uses `LEARNED_MAX_MISSED_SCENES = 20` (matching `WholeFileParams::max_missed_scenes`, leaving pHash `partial_clip_params()` at 12) instead of lowering `SAMPLE_THRESHOLD` (which added `same_background_neg` FPs on Dev even at `0.62`). Whenever gaps in `13..=20` are needed to lift `explained_x1000` over `min_explained_x1000`, the alignment must also hold at least `10 s` of `<= 12`-gap dense support (`LEARNED_BRIDGED_MIN_BASE_DENSE_MS = 10_000`) and at least `120‰` matched-sample density over bridged dense seconds (`LEARNED_BRIDGED_MIN_DENSITY_X1000 = 120`, ≈ 1 match per 8.3 s window), blocking sparse chance anchors (e.g. 3 matches at 0, 21, 44 s).
       3. Hop-wide audio boost search (`audio.rs`, `search32`): widened `BOOST_SEARCH_WORDS` from 16 (±1.97 s) to 32 (±3.94 s) so audio verification covers the full 4 s level-1 window hop (`WINDOW_HOP = 4`).
       - Overfitting / sensitivity ablation (offline exact-parity replay, `aud_search=32`; target pairs are in VCSL and FIVR, not Synthetic Dev/Holdout):
         - Edge slack sweep (`max_missed=20`):
           | Slack | Synth Dev FP (S / F) | Synth Holdout FP (S / F) | VCSL (S / F, FP) | FIVR ND,DS (S / F, FP) |
           | --- | --- | --- | --- | --- |
           | unrestricted | 5 / 9 | 10 / 10 | 140 / 142 of 151, FP 0 | 7/7, 5/34 / 7/7, 7/34, FP 0 |
           | 1 | 5 / 9 | 10 / 10 | 143 / 143 of 151, FP 0 | 7/7, 9/34 / 7/7, 9/34, FP 0 |
           | **2 (chosen)** | **5 / 9** | **10 / 10** | **143 / 143 of 151, FP 0** | **7/7, 9/34 / 7/7, 9/34, FP 0** |
           | 3 | 5 / 9 | 10 / 10 | 143 / 143 of 151, FP 0 | 7/7, 9/34 / 7/7, 9/34, FP 0 |
         - Gap sweep (`edge_slack=2`):
           | `max_missed` | Synth Dev FP (S / F) | Synth Holdout FP (S / F) | VCSL (S [games] / F, FP) | FIVR ND,DS (S / F, FP) |
           | --- | --- | --- | --- | --- |
           | 12 | 5 / 9 | 10 / 10 | 137 [48/53] / 142 of 151, FP 0 | 7/7, 9/34 / 7/7, 9/34, FP 0 |
           | 16 | 5 / 9 | 10 / 10 | 138 [48/53] / 143 of 151, FP 0 | 7/7, 9/34 / 7/7, 9/34, FP 0 |
           | 19 | 5 / 9 | 10 / 10 | 143 [53/53] / 143 of 151, FP 0 | 7/7, 9/34 / 7/7, 9/34, FP 0 |
           | **20 (chosen)** | **5 / 9** | **10 / 10** | **143 [53/53] / 143 of 151, FP 0** | **7/7, 9/34 / 7/7, 9/34, FP 0** |
           | 21 | 5 / 9 | 10 / 10 | 143 [53/53] / 143 of 151, FP 0 | 7/7, 9/34 / 7/7, 9/34, FP 0 |
       - Product full-precise before → after (`precise-rules-df29cc09`, exact backend, 1 session, CPU, 0 pHash group diffs across all 3 DBs):
         - Synthetic v2 (`synth-v2-prules-003`): Dup 689/689, Clip 180/180, FP 27 eval / 19 unique (Dev 12, Holdout 15; `black_screen_neg` 0, `same_background_neg` 23, `series_intro_neg` 3, `partial_clip_pos` 1), grades 883 CONF / 1 NR → unchanged (0 new FP).
         - VCSL (`vcsl-prules-002`): 141/151 (93.38%, `animation` 26/28, `games` 53/53), FP 0, grades 124 CONF / 5 NR → **143/151 (94.70%, `animation` 28/28, `games` 53/53), FP 0, grades 129 CONF / 0 NR** (+2 TP, all 5 `games` `NEEDS_REVIEW` upgraded to `CONFIRMED`).
         - FIVR (`fivr-prules-002`): ND 7/7, DS 7/34 (20.59%), FP 0, grades 28 CONF / 2 NR → **ND 7/7, DS 9/34 (26.47%), FP 0, grades 28 CONF / 2 NR** (+2 DS).
         - VCDB untouched holdout (`vcdb-prules-001`, 528 videos, `-TimeoutMinutes 300`, 13,823 s wall, peak 1.20 GiB; compared against `docs/research/precise-adoption-eval-2026-11.md` §9.7 baseline `final-gate-8555711`): 2,775/5,612 (49.45%, +572 learned over pHash 2,203), FP 0/1,134, grades 2,056 CONF / 239 NR, `shared_openings=74` → **2,854/5,612 (50.86%, +651 learned, +79 TP across 12 query sets, 0 query sets lost; `Partial` 2,384 → 2,463, `Whole` 44, `Near` 347, unlabeled 132 → 137), FP 0/1,134, grades 2,078 CONF / 217 NR (+22 CONF), `shared_openings=22` (-52)**. Largest gains: `dove_evolution_commercial` (+39), `president_obama_takes_oath` (+12), `scent_of_woman_tango` (+11), `infernal_affairs_1` (+4), `t-mac_13_points_in_35_seconds` (+3).
       - Offline SSCD-alone replay before → after (0/8,658 `learned_relations` parity mismatches against product DBs):
         - Synthetic v2: 869/869, FP 15 (Dev 5, Holdout 10) → 869/869, FP 15 (0 new FP).
         - VCSL: 134/151 (`games` 48/53, `animation` 24/28), FP 0 → **143/151 (`games` 53/53, `animation` 28/28), FP 0** (+9 TP).
         - FIVR: ND 7/7, DS 5/34, FP 0 → **ND 7/7, DS 9/34, FP 0** (+4 DS).
     - DB v003: `learned_relations` (per pair: matched, veto_hit, phash_found, grade CONFIRMED/NEEDS_REVIEW, span, version), `learned_verified` (per file and version), `duplicate_groups.origin` (`phash`/`learned`), `learned_embeddings.phashes`. pHash deletes and the partial path's edge listings touch only `origin = 'phash'`.
     - Union at the relation level: learned-only accepted relations (matched, no veto hit, no shared pHash group) become POSSIBLE groups with `origin = 'learned'` (decision: partial-path trust for every learned relation, also whole-file ones, conservative). Pairs in a pHash group never get a learned group; they carry the grade evidence (decision C: CONFIRMED when matched = 1 and veto_hit = 0, else NEEDS_REVIEW; a veto hit counts as the learned path disagreeing). Nothing in pHash groups changes. The review card shows the lowest available pair grade, and the comparison shows the selected pair’s grade. Learned-only evidence uses the stored clip/source alignment and scene counts.
     - Version/rematch: `model_id/<WINDOW_LAYOUT>/proj=<pca id|none>/l1t<threshold>/<VERIFY_LAYOUT>/<OPENING_LAYOUT>/audio=<audio::PROFILE>` (current form: `level1::relation_version`; the stage-5 form ended at `<VERIFY_LAYOUT>`). Rows of another version are dropped at the next pass, which is then cold.
     - Scheduling (superseded 2026-11-30: the pass now runs right after pHash matching via `precise/post_stage.rs`): one pass when extraction has nothing pending (incremental: files with new embeddings, plus pHash pairs without a result, plus a reconcile when pHash groups changed) and during a long extraction after every 500 stored files. Same idle-only conditions and cancel checks as extraction; a cancelled pass marks nothing verified.
     - Bounded: each pass runs inside its own rayon pool sized by the worker budget (level-1 queries and verification), not the global pool.
     - Index memory: built from `learned_embeddings` for the pass and dropped after it (no persisted index file).
     - Backends: exact / IVF (`learned_index::IvfIndex`): deterministic spherical k-means on a strided sample (64 windows per list, 10 iterations, about sqrt(windows) lists in 16..4096, one list below 4,096 windows), each query window scans its 16 nearest lists with the exact int8 kernel and score, so visited pairs keep exact scores and offsets; inserts go to the nearest list and the index retrains when the window count grows 4x or shrinks 4x. Auto choice by window count (`EXACT_MAX_WINDOWS` 74 k ≈ 1,000 five-minute files) is set by the 2026-11-20 scale curve: at the first measured point IVF kept final FP/recall and was outside the exact time range. HNSW and SimHash codes were measured on real-distribution PCA-128 windows and rejected (`docs/rejected-attempts.md`): HNSW found 26/56 of the exact candidates at 1k files and built ~1,000 windows/s; SimHash at Hamming 48/128 shortlisted nearly every file and was 5x slower than exact. Exact itself is limited by its O(N²) all-pairs (10k files 54 ms per query, ≈272 s all-pairs; 100k ≈7.5 h estimate), not by its kernel (i8→i16 widen 1–2% of a query).
     - PCA-128: `vendor/models/sscd_pca128_v2.bin` (agy/stage5-measure `e294661`, fitted on 49,995 windows from 183 open videos disjoint from evaluation; replaced the provisional v1 from `f751c5c`, which was fitted on dev windows that overlap VCSL queries) pinned by SHA-256 in the manifest and `precise/pca.rs`, shipped under `models/` in the release and checked by `verify-release-artifact.ps1`. Missing or rejected file: 512-d windows under a different version.
     - Level-1 values: threshold `LEVEL1_THRESHOLD` 0.64 (the stage-4 value) separate from the verification θ; per-file cap max(200, 1% of files); route cap max(100 k, 50 per file). Sessions: budget / 2 threads, at most cores / 2, at least 1. All overridable through `DUPESIFT_PRECISE_EVAL` (`docs/commands.md`).
     - **Superseded 2026-11-30: decode once is now implemented (single-pipeline `split-noref`, see above).** **Decode once: not implemented.** Antigravity's finding (B) (`agy/stage5-measure` branch, commit `e294661`): the SSCD input needs every frame decoded (no `-skip_frame noref`), RGB and the 1 s grid. The indexing decode skips non-reference frames, outputs grayscale at native size and runs in-process parsers for many files, and changing it would change pHash cost and possibly fingerprint bytes on the default path. Extraction also runs later (idle-only), so reusing indexing frames would need a whole-file RGB buffer (~90 MB per 5 min at 320 x 320). Kept the separate research-equivalent decode; revisit as a combined FFmpeg pass in precise mode only, with a measured cost and an identical-tensor test.
6. **UI: options consolidation** (agreed 2026-11-17; the scan level below was replaced by the IPC 60 `learned_analysis_enabled` toggle, with exact, re-encoded and partial always on)
   - No separate toggles for the learned feature or audio. They belong to a scan level, so only combinations that were measured ship. No up-front cost estimate.
   - "Scan level" is one choice that replaces both presets and kind toggles: fast (exact only) / standard (+ re-encoded) / thorough (+ partial clips) / **precise** (+ learned features). The space-saver preset's only difference moves to the best-copy setting; low-load moves to performance.
   - Precise extraction gets progress and pause/resume. GPU use goes under performance "advanced", merged with the existing hwaccel setting.
   - Remove: the audio checkbox and its "apply to existing" button, audio values in presets (standard, thorough and space-saver currently turn audio on and pay its cost for nothing), the `audio_fingerprint_enabled` setting and IPC field, the extraction and telemetry code (DB column stays, v001 shipped), and the partial-clip distance slider (a measured threshold should not be a user knob).
   - Sections 15 → about 6: library (folders, exclusions, match mode) / scan (level, best copy) / performance (speed; advanced: workers, decode budget, acceleration) / general (language, auto index, start on boot, shutdown) / security (lock, logout) / info (recovery artifacts, diagnostics, licenses). Learned-embedding cleanup sits in info like the recovery artifacts.
   - IPC bump, ignore removed fields in old settings files, update default-value tests, evidence label "found by precise scan", DESIGN.md, 1280×800 / 390×844, `t8-ui-e2e`.
   - Audio removal and the preset consolidation do not depend on precise scan and can go first.
7. **Later: audio route** (E3/E4) plugs in as route A and the asymmetric boost in stage 2's accept rule, with no further restructuring.

## Decisions (2026-11-17)

- Model packaging: **bundled in the release** (+94 MB, works offline). Ship the MIT license and notice with it.
- Existing pHash relations under precise mode: **grade adjustment**. Keep every pHash relation. Mark it "confirmed" when the learned path agrees and "needs review" when it disagrees, and never delete. Stage 5 measures how many FPs and TPs the disagreeing set holds before the grade is shown.
- Runtime: **`ort` (ONNX Runtime)** with execution providers selected at run time: CPU by default, DirectML on Windows (any DX12 GPU), CUDA on Linux, with CPU fallback on any EP failure. Reason: GPU acceleration is required, and the product already has a GPU setting.
  - UI: performance settings expose two independent switches. Hardware decoding (`hwaccel_decode`) controls FFmpeg. GPU inference (`gpu_inference`) selects the execution provider for learned analysis. Both default to off.
  - Packaging: the ONNX Runtime native libraries (MIT) are bundled for Windows and Linux. Add them to third-party notices and the release verification.

## Evaluation rules (user, 2026-11-17)

- Measure with the product binary after implementation. Offline reimplementations (Python, faiss/hnswlib) are diagnostics, not baselines.
- Library size is not fixed. 30k files was only an example. Report curves over sizes (1k, 10k, 30k, 100k, 300k) and choose the index backend automatically by size.
- Judge index backends (exact, HNSW, binary + re-rank/MIH, PCA-128 vs 512-d) by the final relations after verification, in adoption order FP → recall → speed → resources. Candidate recall against exact search is a diagnostic only; losing a candidate that verification would reject anyway does not matter.

## Speed study results ([precise-speed-plan-2026-11.md](../research/precise-speed-plan-2026-11.md) section A)

- Adopted: S1 (4 sessions × 2 threads, ORT_ENABLE_ALL) + S3 (reuse the embedding when the pHash equals the previous sample, about 15%): 13.7 → 8.9 s per 5 min, 30k files about 59 h with an EXACT skip. No change to level-1 recall or to union FP/TP.
- Rejected: S4 two-tier sampling (VCSL level-1 recall −15.9 pp). On hold: S2 256 px input (small recall drift, would need recalibration).
- Not testable here: S5 DirectML/CUDA and VNNI int8 (GT 640, Zen 3 without VNNI). Needs a modern DX12/CUDA GPU device: tracked in plan.md item 5. S6 smaller model stays a research item.

## Stage history

- Stage 1 done: `339240e` (`SampleMatcher`, pHash implementation, outputs unchanged).
- Stage 3 done: `f75dffb..83651a3` (vendored model and ORT 1.32 CPU, DB v002 `learned_embeddings`, IPC 52, extraction worker; about 6.5 s per 5 min file in one measurement). The model is uploaded as the private Release asset `models-sscd-disc-mixup-v1`.
- Stage 2 done with a narrower scope: `141b242` adds `candidate.rs` (Candidate, Route, CandidateUnion with per-route caps). Only whole-file discovery moved. Near (candidate edges carry a distance that is stored when scenes cannot be loaded) and partial (directed query → others search with mirror and offset voting inside alignment) stay in place, because moving them would change outputs. Precise scan therefore unions with pHash at the **relation** level, as the offline evaluation did. The learned route L uses the candidate layer and the `SampleMatcher` verification. Moving near/partial later needs a directed-candidate shape. Speed and identical-output check: Antigravity.

The speed study (S1–S6) rule was: keep a step only if level-1 candidate recall and the union results stay unchanged. Still open from it: S2 (needs recalibration), S5 GPU/VNNI on suitable hardware (`docs/plan.md` item 5), S6 smaller model (accuracy gate again), and whether to keep the embeddings when the mode is turned off.

## Out of scope

- Changing default-mode results (pHash path) beyond the identical-output refactors.
- Replacing pHash; learned features are additive.
