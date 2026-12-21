# Fingerprint read-reduction probes (2026-11-20)

## Result

All tested read-reduction options were rejected. FP did not rise in the wider-grid
and segment simulations, but VCSL recall fell by 17-43 of 151 positive pairs,
well beyond run-to-run noise. Keyframe-only sampling was better than the 2026-11-09
20% probe on this re-check, but still qualified only 95/151 VCSL positives and
only 1/20 News positives at the old two pHash matches-within-distance-6 criterion.

No product code changed. The repeatable measurement helper is
`scripts/read_reduction_probe.py`.

## Setup

- Branch: `copilot/read-reduction`; base `main` at `574f386`.
- One baseline index: synthetic v2 manifest (127 files; the manifest has no
  split column, so the whole corpus was used) plus all 45 VCSL files named by
  `ground_truth.json` (172 active files total).
- `dev-env.ps1` produced server/scorer artifact
  `read-reduction-574f386` from the clean base. The eval runner used one worker,
  `balanced`, a BelowNormal Job, and 4 GiB committed-memory limit. Indexing
  completed in 86.8 s with 0 failed files.
- All option DBs are SQLite-backup copies of that same 1 s baseline. Tier-2 and
  partial scene blobs were resampled from the stored 1 s timelines; blobs
  round-tripped byte-identically before masking (197/197 checked).
- Synthetic scoring used `eval_precision`; VCSL scoring used `eval_real`.
  `eval_precision` returned non-zero because the combined scan intentionally
  contained 45 VCSL files absent from the synthetic manifest, but its synthetic
  TP/FP accounting completed and is reported below.
- Heavy work ran serially and BelowNormal. `TEMP`/`TMP` were on D:.

Baseline:

- Synthetic: 27 final FP; Dup 689/689; Clip 176/180.
- VCSL: 0 FP / 315 negatives; 129/151 positives.
- Final Near: 589 TP, 13 FP (97.8% precision).
- Whole: 2 TP, 0 FP. Partial: 836 TP, 14 FP (98.4% precision).

## Decision table

| Option | Synthetic final FP | Synthetic recall | VCSL recall / FP | Read bytes | Verdict |
|---|---:|---:|---:|---:|---|
| 1 s baseline | 27 | Dup 689/689, Clip 176/180 | 129/151, 0/315 | 100% by definition | control |
| Keyframe only (`-skip_frame nokey`) | not a final rematch | coarse pair proxy 95/151 | proxy 95/151, 0/315 | 100% sequential demux for this probe | **rejected** |
| 2 s uniform | 27 | Dup 689/689, Clip 175/180 | 112/151, 0/315 | 100% | **rejected** |
| 5 s uniform | 19 | Dup 689/689, Clip 176/180 | 86/151, 0/315 | 100% | **rejected** |
| 10 x 10 s segments | 27 | Dup 689/689, Clip 176/180 | 103/151, 0/315 | 69.0% estimate | **rejected** |
| 20 x 5 s segments | 27 | Dup 689/689, Clip 176/180 | 111/151, 0/315 | 73.1% estimate | **rejected** |

The 2 s and 5 s scene storage shares were 58.5% and 27.1%, but a sequential
FFmpeg decode still reads the complete input before selecting frames. Their HDD
byte share therefore remains 100%; sample-count reduction alone does not
produce a disk-read reduction.

## Synthetic detail

Counts are final detected pairs / expected pairs. The final-`FP` column is the
per-type contribution reported by `eval_precision`.

| Metric | Baseline | 2 s | 5 s | 10 x 10 s | 20 x 5 s |
|---|---:|---:|---:|---:|---:|
| Dup (all) | 689/689 | 689/689 | 689/689 | 689/689 | 689/689 |
| reencode | 175/175 | 175/175 | 175/175 | 175/175 | 175/175 |
| resolution | 155/155 | 155/155 | 155/155 | 155/155 | 155/155 |
| crop | 135/135 | 134/135 | 135/135 | 135/135 | 135/135 |
| flip | 115/115 | 115/115 | 115/115 | 115/115 | 115/115 |
| letterbox | 91/95 | 91/95 | 91/95 | 91/95 | 91/95 |
| dub | 35/35 | 35/35 | 35/35 | 35/35 | 35/35 |
| music swap | 15/15 | 15/15 | 15/15 | 15/15 | 15/15 |
| subtitle | 55/55 | 55/55 | 55/55 | 55/55 | 55/55 |
| Clip / partial | 176/180; 70/70 partial type | 175/180; 70/70 | 176/180; 70/70 | 176/180; 70/70 | 176/180; 70/70 |
| Near TP / FP | 589 / 13 | 589 / 13 | 588 / 13 | 589 / 13 | 589 / 13 |
| same-background FP | 23 / 243 | 23 / 243 | 17 / 243 | 23 / 243 | 23 / 243 |
| series-intro FP | 3 / 35 | 3 / 35 | 1 / 35 | 3 / 35 | 3 / 35 |
| black-screen FP | 0 / 81 | 0 / 81 | 0 / 81 | 0 / 81 | 0 / 81 |
| partial-type FP | 1 | 1 | 1 | 1 | 1 |

The 5 s simulation removed eight synthetic FPs, but that improvement did not
offset the VCSL recall loss and is not a reason to relax the FP-first,
then-recall decision order.

## VCSL detail

| Type | Baseline | 2 s | 5 s | 10 x 10 s | 20 x 5 s |
|---|---:|---:|---:|---:|---:|
| TV series | 5/5 | 4/5 | 1/5 | 3/5 | 5/5 |
| animation | 22/28 | 23/28 | 21/28 | 7/28 | 19/28 |
| games | 53/53 | 36/53 | 20/53 | 47/53 | 43/53 |
| music videos | 0/1 | 0/1 | 0/1 | 0/1 | 0/1 |
| News | 5/20 | 5/20 | 3/20 | 5/20 | 5/20 |
| variety show / PiP | 44/44 | 44/44 | 41/44 | 41/44 | 39/44 |
| **total** | **129/151** | **112/151** | **86/151** | **103/151** | **111/151** |

## Keyframe-only re-check

The brief VCSL-only decode used the same 45 files and 151 non-self positive /
315 negative ground-truth pairs. FFmpeg decoded `-skip_frame nokey`; frames were
area-scaled to 32 x 32, then passed through the repository's fixed DCT basis.
A pair qualified after a bipartite set of at least two distinct keyframe
matches with pHash distance at most 6, matching the historical criterion.

| VCSL type | Keyframe pair proxy |
|---|---:|
| TV series | 5/5 |
| animation | 11/28 |
| games | 43/53 |
| music videos | 0/1 |
| News | 1/20 |
| variety show / PiP | 35/44 |
| **total positive** | **95/151 (62.9%)** |
| negatives qualifying | 0/315 (0%) |

This refutes the prior exact 20% number: it was 62.9% here, with a much cleaner
negative control than the old 20% control result. It is nevertheless rejected
because the pair proxy is 34 positives below the 1 s final baseline and loses
19/20 News positives. No wider keyframe decode was run after this VCSL-only
failure; therefore synthetic final FP/recall and a fully rematched final
keyframe FP are intentionally reported as not measured, not as zero.

## Segment byte estimate

`ffprobe` packet sizes were measured on 10 files selected evenly across the
172-file combined baseline (including two long VCSL files, 195.3 s and 335.9 s).
For every segment, bytes are summed from the preceding video keyframe through
the segment end; overlapping packet ranges are counted once. The denominator
is the complete file size. Short synthetic clips can be covered almost
completely because 100 nominal sampled seconds exceed their duration.

| Configuration | Aggregate read / file bytes | Median per file | Range |
|---|---:|---:|---:|
| 10 x 10 s | 68.99% | 83.94% | 19.10%-94.75% |
| 20 x 5 s | 73.06% | 83.94% | 24.40%-94.75% |

This is a packet-model estimate, not an OS block-I/O measurement. Container
index/audio reads and filesystem readahead are not included.

## Scan-level scope

The rematch covers the thorough fingerprint path (Near, Whole, Partial) on
which the user-facing sampling proposal acts. Fast exact-only matching does
not run the temporal fingerprint path and is unchanged. Precise scan adds
features after the base path; because every proposal already failed the base
1 s baseline on VCSL recall, no precise-only rerun could satisfy the candidate
rule.
