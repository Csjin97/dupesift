# Precise-scan model swap candidates (2026-11-23)

Goal: cut precise-scan inference cost (plan item 3: lighter model + INT8, LGN, AdaFrame) without adding
FP. Current model: SSCD `sscd_disc_mixup`, ResNet-50, 320x320 RGB, 512-d, ONNX FP32
(`vendor/models/MANIFEST.toml`, `crates/dupesift-daemon/src/precise/model.rs`). Inference is 95% of
visual extraction ([rejected-attempts](../rejected-attempts.md), overlap entry 2026-11-19).
The original note used published speed figures; the measured student lower bound below is explicitly
labelled.

## Already tried in this repo (do not repeat as-is)

| Option | Result | Source |
| --- | --- | --- |
| ORT `quantize_dynamic` QInt8 of SSCD | 20x slower (47 -> 896 ms/frame), cosine to FP32 0.36-0.42 | [e1-e2 §4.2](e1-e2-learned-descriptor-2026-11.md) |
| RDCD EfficientNet-B0 | not adopted: only a training checkpoint, lower uAP_SN | [e1-e2 §4.1](e1-e2-learned-descriptor-2026-11.md) |
| 0.5 fps sampling | recall loss on 10-20 s clips | [e1-e2 §3](e1-e2-learned-descriptor-2026-11.md) |
| Overlap decode/preprocess with inference | <5% Amdahl, reverted | [rejected-attempts](../rejected-attempts.md) |

**Correction to e1-e2 §4.1**: it lists SSCD at ~4.1 GFLOPs/frame (320 px) and EffNet-B0 at 0.39
(256 px). RDCD Table 15 gives SSCD RN-50 **8.265 GFLOPs** and the EffNet-B0 student **0.829 GFLOPs at
288 px** (both at 288 px eval). SSCD at our 320 px is ~10.2 GFLOPs (estimate, (320/288)^2 scaling).

## A. RDCD + CPU-friendly backbones + INT8

### RDCD, verified against the paper (arXiv 2405.17928 v5)

Teacher SSCD RN-50 (512-d). Students train at 224 px, **evaluate at 288 px**. DISC21:

| Student | Dim | uAP | uAP_SN | Weights released |
| --- | --- | --- | --- | --- |
| SSCD RN-50 (teacher) | 512 | — | 72.5 (repo table) | MIT repo, fbaipublicfiles |
| RDCD EffNet-B0 | 64 | 43.9 | 53.5 | Google Drive |
| RDCD EffNet-B0 | 128 | 50.0 | 61.1 | Google Drive |
| RDCD EffNet-B0 | 256 | 52.7 (52.9 in Table 4) | 65.7 | Google Drive |
| RDCD MobileNetV3 | 256 | 53.9 | 65.6 | none |
| RDCD FastViT-T12 | 256 | 56.4 | 67.4 | none |
| SSCD-trained EffNet-B0 (no distil) | 512 | 43.6 | 61.1 | none |

Claim checks: "SSCD teacher distilled to EfficientNet-B0" — matches. "64-128-d descriptors" —
partially: the paper's best numbers are at **256-d**; 64/128-d lose 12.2/4.6 uAP_SN against 256-d.
Code license MIT (https://github.com/juntae9926/rdcd). Weights license not stated separately (Google
Drive files from an MIT repo; confirm with the author before redistribution).
Sources: https://arxiv.org/abs/2405.17928 , https://github.com/juntae9926/rdcd

### Backbones for a student (none has published DISC21 numbers except via RDCD)

| Backbone | License (repo, checked via GitHub API / LICENSE) | Note |
| --- | --- | --- |
| EfficientNet-B0 (timm) | Apache-2.0 (https://github.com/huggingface/pytorch-image-models) | RDCD default; simple ONNX export |
| MobileNetV4 (timm) | Apache-2.0 (timm) | not in RDCD; MobileNetV3 is (65.6 @256) |
| RepViT | Apache-2.0 (https://github.com/THU-MIG/RepViT) | needs reparam before export |
| EfficientViT (MIT Han lab) | Apache-2.0 (https://github.com/mit-han-lab/efficientvit) | not in RDCD |
| FastViT | **Apple custom license** (https://github.com/apple/ml-fastvit/blob/main/LICENSE) | best RDCD student but license is not MIT/Apache: avoid for redistribution unless legal review |

Input 192-224 px: RDCD only reports eval at 288 px; 192-224 px accuracy is unmeasured (to be measured).

### INT8 (static / QAT, U8S8, per-channel, reduce_range)

- ORT docs: dynamic quantization for RNN/transformers, **static for CNNs**; on AVX2/AVX-512 **without
  VNNI**, U8S8 can saturate -> use `reduce_range` (7-bit weights) or U8U8; per-channel helps wide weight
  ranges and on non-VNNI generally needs reduce_range.
  https://onnxruntime.ai/docs/performance/model-optimizations/quantization.html
- This explains the earlier failure: dynamic (`ConvInteger`, slow path) with no reduce_range (saturation
  -> cosine 0.4).
- Untested here: static QDQ, per-channel, reduce_range, GeM/L2 tail kept FP32, calibration on ~500
  frames from the PCA-fit set; QAT only if static loses accuracy. OpenVINO EP is already the Linux plugin
  (gpu-runtime-options); XNNPACK EP is not in our pinned packages (would be a new dependency). Speedup
  on this non-VNNI Ryzen: estimate 1.0-1.5x; VNNI/AMX: estimate 2-3x.

## B. LGN — verified

"Efficient Logic Gate Networks for Video Copy Detection", K. Fojcik, arXiv 2604.21694 (ACIIDS 2026).
https://arxiv.org/abs/2604.21694 , https://arxiv.org/html/2604.21694v1

- Method: differentiable logic gate networks (cites Petersen et al. and LILogic Net; the library, e.g.
  `difflogic`, is **not named**). Inputs 8x8 or 32x32 frames binarised at 4 thresholds; fragments of 15
  frames (~30 s). Descriptor 0.25-0.5 kB.
- Results (Table 6): accuracy 0.985-0.986, uAP ~0.997, on a **private 500-trailer YouTube set**
  (3,000 near-dup + 3,000 non-similar pairs; compression, blur, noise, resize, dropout, rotation).
  No DISC21, VCSL or VCDB results.
- Claim check: "11k+ samples/s on CPU" — **does not match**: 11,007-11,520 samples/s were measured on
  an **NVIDIA RTX 2080 Ti**, excluding data loading. "Boolean gate descriptors from small binary frames" —
  matches.
- Code / weights: **none released**; only the arXiv paper license.
- Fit as stage-1 filter: weak. Its attacks are global photometric/geometric ones, which our pHash route
  already handles; precise exists for overlays, PiP, crops and news tickers, which the paper does not
  test. A 30 s fragment unit conflicts with 10-20 s clips. Training on our own data would be required.
  Not shortlisted; revisit only if code appears and it is evaluated on a segment-level set (VCSL).

## C. AdaFrame — verified, different domain

"AdaFrame: Hierarchical Multimodal Deduplication with Adaptive Information Budgeting for
Cost-Efficient Video Advertisement Analysis", Tonmoy et al., arXiv 2610.19127 (13 Oct 2026).
https://arxiv.org/abs/2610.19127

- Cascade pHash -> **LPIPS** -> **CLIP** semantic clustering, per-video budget from SVD of embeddings.
- Claim check: 48% fewer frames and 75% lower inference cost — match, but the cost is **VLM** inference
  for ad topic/sentiment classification (Pitt Ads, 500 videos), not descriptor extraction. The "light
  filter" is LPIPS (itself a CNN). No code.
- Applicability to precise (1 fps, 8 s windows, 4 s hop):
  - Dropping frames breaks the per-second alignment (offset voting, explained time) and the 8 s window
    mean; a skipped second needs a reused embedding, not a gap.
  - Valid variant: **embedding reuse for near-identical consecutive frames** gated by our existing
    per-frame pHash (distance ≤ small d): copy the previous SSCD embedding instead of running inference.
    No LPIPS/CLIP stage (they cost inference themselves). Saving equals the share of static seconds
    (slides, talking heads, black screens) — unknown on our corpora; measure the skip rate from stored
    pHash first (Amdahl: skip if < 5%).
  - Risk: reused embeddings in static backgrounds are exactly the same_background / black_screen FP
    area; the diff veto uses per-second differences and must see real values. Gate FP first.

## Recommended shortlist (max 3)

1. **pHash-gated embedding reuse (from C)**: no model change, `model_id` unchanged in spirit but the
   relation version must change. Step 0 is a zero-cost measurement: fraction of seconds whose pHash is
   within d of the previous second on synthetic v2 / VCSL / FIVR, from stored fingerprints.
2. **Static INT8 SSCD (A, INT8 part)**: QDQ, U8S8 per-channel + reduce_range, FP32 tail, calibrated.
   Offline gate: cosine to FP32 ≥ 0.99 mean on 1k frames, then the full eval. Measure on this CPU and a
   VNNI machine.
3. **RDCD EffNet-B0-256 (A)**: export the released Google Drive checkpoint to ONNX at 288 and 224 px as
   the ceiling estimate (~10x fewer FLOPs, paper). If FP/recall hold, train our own MIT-clean student
   (Apache-2.0 backbone: EffNet-B0, MobileNetV4 or RepViT; not FastViT) to get redistributable weights.
   LGN (B) is excluded: no code, GPU-only throughput, no segment-level evaluation.

## Eval protocol (same as precise adoption gates)

Order: **FP -> recall -> speed -> resources**; earlier stage decides. Same binary, corpus and machine;
1 worker, throttle full, `sessions=1`, fixed `intra_threads`, BELOW_NORMAL, one heavy job on the PC.

0. Offline gate (no product run): 1k frames from the PCA-fit set (disjoint from eval). Candidate vs
   SSCD cosine for INT8/resize (≥ 0.99 mean, ≥ 0.97 min); `precise_bench` ms/frame on 3 VCSL/FIVR files
   (median of 5). For reuse (1): skip rate per set.
1. Per candidate: new `MODEL_ID` + manifest entry (SHA-256); new PCA-128 fit on the same 183-video
   disjoint set (new `pca_id`), so `relation_version` changes and all relations re-verify. For a new
   architecture re-fit θ (0.65), level-1 threshold (0.64) and diff veto (0.40) on dev data only via
   `DUPESIFT_PRECISE_EVAL=threshold=...`, then freeze.
2. Runs: A = SSCD at the current commit, B = candidate, both `-Precise -PreciseBackend auto`:
   - synthetic v2: `scripts/eval-index.ps1 -Precise ...` on `vendor/eval-corpus/synthetic-v2`
   - VCSL, FIVR: `scripts/eval-real-index.ps1 -Precise ...` (verify mode was removed on 2026-11-25).
3. Accept only if total FP B ≤ A on every set (synthetic per category incl. `black_screen_neg`,
   `same_background_neg`; VCSL 0/315, FIVR 0/12); then Dup/Clip recall and VCSL/FIVR true pairs B ≥ A
   (VCSL 141, FIVR DS/ND per precise-scan.md); then time-to-idle and ms/frame; then RSS and model size.
   Differences within run-to-run noise count as equal.
4. Numbers and commits go in the commit message; failures go to `docs/rejected-attempts.md`.

## RDCD checkpoint provenance and student speed ceiling (2026-11-24)

The official RDCD EfficientNet-B0 Google Drive entries are not loadable model checkpoints. The
128-d and 256-d URLs below each contain 2,050,000-row prediction tensors
(`instance_id`, `split`, `image_num`, `embeddings`), not parameters. No alternate weight appears in
the repository, its release/tag/branch history, its fork, GitHub code search, or the open issue. The
only defensible attribution is **source-blocked**, rather than substituting unofficial weights.

- 128 d:
  https://drive.google.com/file/d/1u5T50kFOzaLlS-Q9stWLWw0E8WS7BYnO/view?usp=drive_link
  — SHA-256 `BA3182049ABB57D6D7A0C7A92DC005571E3F6520D6CF71EBF9810CFA2E7E0F9A`
- 256 d:
  https://drive.google.com/file/d/1LAWfP8d3_voxvmHrTRdCGIkN49fCAp-6/view?usp=drive_link
  — SHA-256 `FEAC7ADB6E1E3A8C2A36A2A21C0DBC271F1CE524A8D60F576679A90E12E71499`

The RDCD repository code is MIT, but neither Drive file carries a separate weight license. No RDCD
accuracy or latency claim is inferred from these predictions. As a replacement ceiling measurement,
`scripts/measure-student-backbones.py` exported five Apache-2.0 timm ImageNet-pretrained backbones with
GeM(p=3), an untrained 128/256-d linear projection (seed `20261124`), and L2 normalization. This is an
**undistilled lower bound**, not an RDCD approximation. RepViT was reparameterized with timm's `fuse`
before export. Pinned Python tooling is `torch==2.15.0+cpu`, `torchvision==0.29.2+cpu`,
`timm==1.0.22`, `onnx==1.19.1`, and `huggingface_hub==2.4.0`; timm/huggingface-hub are tooling-only
dependencies.

Latency used vendored ORT 1.28.3, CPU EP, graph optimization `All`, two intra threads (the product
default), batch 16, three warmups and 20 measured runs on an AMD Ryzen 5 5600G (12 logical, AVX2,
no AVX-512, no VNNI). SSCD FP32 at 320 px was `85.76 ms/frame` median. The VCSL pair protocol is
frame-level, not the product's 8 s window verification: 77 different-video positives each use the
midpoint of the first labelled segment box in both videos; 40 different-video negatives use three
frames at 25/50/75% of each duration and take the maximum of the 3x3 cosine matrix. There are no
same-video pairs. Requested seconds are decoded by the full product 1-fps filter and then output-seeked,
not by fast input seeking. The score uses one normalized descriptor per sampled frame; this is an
untrained lower-bound ranking diagnostic, not a precise-scan candidate route or recall result.
At product SSCD threshold 0.64, SSCD had ROC-AUC `0.8143`, TPR `0.7273`, FPR `0.0`. The local FIVR
holdout split has zero downloaded labeled pairs, so FIVR AUC/TPR is **not evaluable** and dev data is
not substituted.

The suspicious pre-validation Conv-Medium AUC `0.953` was invalid for this comparison. The old path
used fast input seeking and did not put `fps=1` in the pair-frame filter, so a requested fractional
timestamp was not sampled from the product's 1-fps timeline. With product-ordered 1-fps decoding and
the same Rust preprocessing scale/offset arithmetic, Conv-Medium's best AUC is `0.830`.

Before the AUC rerun, a backup of
`<Orca 작업공간>/claude-eval/data/eval/vcsl-pfull-003/dupesift.db` was queried for 20
frames of VCSL `043bee7a71f347f18e8576bb1a01c86b` at seconds 0-19. Script int8 output was byte-exact
to the DB for all 20/20 frames (`dims=512`, scale `1/127`). PCA-128 is normally applied to 8 s pooled
windows, so applying it directly to the two frame vectors is only an equivalence diagnostic; after the
same PCA and dynamic int8 quantizer, mean/min frame cosine was `0.998943/0.998649`.

| Frame | 512-d stored int8 cosine | same input after PCA-128 int8 | differing bytes |
| ---: | ---: | ---: | ---: |
| 0 | 1.000000 | 0.999208 | 0 |
| 1 | 1.000000 | 0.998978 | 0 |
| 2 | 1.000000 | 0.998663 | 0 |
| 3 | 1.000000 | 0.998649 | 0 |
| 4 | 1.000000 | 0.998982 | 0 |
| 5 | 1.000000 | 0.999035 | 0 |
| 6 | 1.000000 | 0.998998 | 0 |
| 7 | 1.000000 | 0.998791 | 0 |
| 8 | 1.000000 | 0.999006 | 0 |
| 9 | 1.000000 | 0.998799 | 0 |
| 10 | 1.000000 | 0.999062 | 0 |
| 11 | 1.000000 | 0.998929 | 0 |
| 12 | 1.000000 | 0.998926 | 0 |
| 13 | 1.000000 | 0.999068 | 0 |
| 14 | 1.000000 | 0.999046 | 0 |
| 15 | 1.000000 | 0.999026 | 0 |
| 16 | 1.000000 | 0.999131 | 0 |
| 17 | 1.000000 | 0.999011 | 0 |
| 18 | 1.000000 | 0.998891 | 0 |
| 19 | 1.000000 | 0.998666 | 0 |

| Backbone / dims | Median ms at 224/256/288 | Speedup vs SSCD | ROC-AUC | TPR at SSCD 0 FPR |
| --- | --- | --- | --- | --- |
| EfficientNet-B0 / 128 | 10.64 / 14.62 / 20.24 | 8.06x / 5.86x / 4.24x | 0.779 / 0.790 / 0.788 | 0.701 / 0.727 / 0.727 |
| EfficientNet-B0 / 256 | 10.71 / 14.51 / 19.76 | 8.01x / 5.91x / 4.34x | 0.802 / 0.792 / 0.780 | 0.740 / 0.740 / 0.740 |
| MobileNetV4 Conv-Small / 128 | 1.98 / 3.10 / 3.48 | 43.42x / 27.68x / 24.65x | 0.787 / 0.805 / 0.813 | 0.714 / 0.727 / 0.727 |
| MobileNetV4 Conv-Small / 256 | 2.18 / 2.79 / 3.77 | 39.38x / 30.70x / 22.75x | 0.744 / 0.766 / 0.759 | 0.727 / 0.740 / 0.740 |
| MobileNetV4 Conv-Medium / 128 | 8.93 / 12.13 / 15.06 | 9.60x / 7.07x / 5.69x | 0.830 / 0.821 / 0.810 | 0.740 / 0.740 / 0.727 |
| MobileNetV4 Conv-Medium / 256 | 9.09 / 12.38 / 15.70 | 9.44x / 6.93x / 5.46x | 0.800 / 0.798 / 0.752 | 0.740 / 0.740 / 0.740 |
| RepViT-M0.9 / 128 | 11.38 / 15.10 / 19.27 | 7.54x / 5.68x / 4.45x | 0.712 / 0.806 / 0.793 | 0.519 / 0.662 / 0.701 |
| RepViT-M0.9 / 256 | 11.26 / 15.01 / 19.26 | 7.62x / 5.71x / 4.45x | 0.716 / 0.811 / 0.787 | 0.558 / 0.701 / 0.688 |
| RepViT-M1.1 / 128 | 17.36 / 23.09 / 30.05 | 4.94x / 3.71x / 2.85x | 0.767 / 0.770 / 0.753 | 0.610 / 0.701 / 0.597 |
| RepViT-M1.1 / 256 | 17.38 / 22.90 / 28.54 | 4.94x / 3.75x / 3.01x | 0.800 / 0.781 / 0.751 | 0.727 / 0.714 / 0.623 |

For the synthetic negative check, every unordered pair within the manifest rows of each item type was
scored with the same 25/50/75% 3x3 maximum rule: 153 `same_background_neg` pairs (9 share the same
source; the other 144 pair different talk sources) and 36 `black_screen_neg` pairs (all different
sources). SSCD's same-background score was median `0.125` (p5/p95 `0.036/0.930`), with `15/153 =
9.8%` above 0.64; its black-frame score was `1.000` at p5/median/p95 and `36/36 = 100%` above 0.64.
Thus raw thresholding already has a known black-frame hubness failure; the product relies on later
temporal/static veto logic, which this descriptor-only check does not claim to replace.

| Model / dims | Same-background score at 224 | 256 | 288 |
| --- | --- | --- | --- |
| EfficientNet-B0 / 128 | 0.729 [0.627,0.977] / FPR 91.5% | 0.746 [0.640,0.980] / 94.8% | 0.760 [0.647,0.980] / 96.1% |
| EfficientNet-B0 / 256 | 0.698 [0.601,0.977] / 79.1% | 0.724 [0.629,0.979] / 90.2% | 0.747 [0.628,0.982] / 92.2% |
| MobileNetV4 Conv-Small / 128 | 0.555 [0.436,0.938] / 30.1% | 0.571 [0.413,0.942] / 33.3% | 0.569 [0.415,0.934] / 31.4% |
| MobileNetV4 Conv-Small / 256 | 0.582 [0.454,0.943] / 33.3% | 0.592 [0.483,0.944] / 35.3% | 0.605 [0.450,0.935] / 35.9% |
| MobileNetV4 Conv-Medium / 128 | 0.492 [0.284,0.946] / 26.8% | 0.513 [0.302,0.949] / 23.5% | 0.509 [0.348,0.953] / 22.2% |
| MobileNetV4 Conv-Medium / 256 | 0.542 [0.370,0.945] / 28.8% | 0.560 [0.348,0.950] / 30.1% | 0.556 [0.381,0.949] / 28.1% |
| RepViT-M0.9 / 128 | 0.956 [0.916,0.991] / FPR 100% | 0.960 [0.929,0.993] / 100% | 0.957 [0.929,0.994] / 100% |
| RepViT-M0.9 / 256 | 0.951 [0.913,0.989] / FPR 100% | 0.956 [0.927,0.992] / 100% | 0.953 [0.922,0.994] / 100% |
| RepViT-M1.1 / 128 | 0.946 [0.901,0.992] / FPR 100% | 0.952 [0.903,0.991] / 100% | 0.963 [0.888,0.988] / 100% |
| RepViT-M1.1 / 256 | 0.945 [0.899,0.992] / FPR 100% | 0.954 [0.901,0.991] / 100% | 0.963 [0.896,0.987] / 100% |

Cells are median `[p5,p95]` and FPR at the SSCD 0.64 threshold. For every student and every size/dim
above, the 36 black-screen pair scores were `1.000` at p5/median/p95 (within FP32 roundoff) and FPR
was 100%.

All timm weights used here declare Apache-2.0:

| Backbone weight | SHA-256 |
| --- | --- |
| `timm/efficientnet_b0.ra_in1k` | `D569899762EA9B1384EE07F4AF64805CF8CAA1C55F9253EBB1080DC40E87A2CD` |
| `timm/mobilenetv4_conv_small.e2400_r224_in1k` | `7A7102EC18F62BBFB555B6FE829BBB5AF749516B84174926C29FFDFDFC03AEC4` |
| `timm/mobilenetv4_conv_medium.e500_r256_in1k` | `35CA23DC46C0075D9ACDCAB06D30E5395C4D97E422D8CB5E5E627823AEB7C1FA` |
| `timm/repvit_m0_9.dist_300e_in1k` | `89440FD4DA9CADFFBF80C36B7AEF1C3E4AEFA133348E3D93F348112F8EFF75F9` |
| `timm/repvit_m1_1.dist_300e_in1k` | `0C1A155CEF8FEBDA765B17E27A6A8D5C201281BF8247700F9AA311CBAA5F47FB` |
