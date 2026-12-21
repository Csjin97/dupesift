# Precise Level-1 Exact/IVF Scale Curve (2026-11-20)

## Decision

Set `EXACT_MAX_WINDOWS` from 200,000 to **74,000**. The first measured point
(1,000 five-minute files) used 74,000 windows and IVF preserved the exact sampled
end-to-end result: 0 final false positives, 10/10 final positives, and 20/20
candidates. Its build-plus-all-pairs median was 0.8 s versus 3.1 s for exact, and
the ranges did not overlap. The existing IVF configuration is unchanged because
the same FP and recall parity held at every size and no parameter-tuning signal was
observed. A post-review full-candidate rerun confirmed that the IVF set missed
zero exact candidates at 1k and 10k, including zero exact candidates that pass
level-2 verification.

## Conditions and interpretation

- CPU: 12-thread AMD Ryzen 5 5600G. Every benchmark process was launched at
  `BelowNormal`; no other heavy job ran concurrently.
- Memory at run start: 4.96-5.15 GiB available on a 15.79 GiB machine. The 100k
  precheck predicted 1.82 GiB peak for IVF from the 30k curve; observed maxima
  stayed below 2.04 GiB, so the memory stop rule was not triggered.
- Distribution: deterministic `Synthetic` seed, 300 samples/file, 74 PCA-128
  windows/file (the VCDB five-minute distribution used by the 2026-11-19
  Level-1 report). Every tenth file shared 25 or 30 noisy windows with an earlier
  file. Alternating 25-window opening-style shares are Level-1 negatives that the
  product verifier must reject; 30-window copies are final positives.
- Original end-to-end panel: 20 deterministic candidate queries per backend, containing 10
  verifier-positive and 10 verifier-negative pairs. Candidate recall and final
  recall compare IVF with an exact sampled reference. Final FP is counted after
  `learned_verify::decide_pair`, not at the index boundary.
- Post-review full-candidate check: for synthetic 1k and 10k, the benchmark
  retained the complete `all_candidates` vectors, verified every candidate, and
  compared unordered IVF pairs with the exact set. Exact is the oracle; a missed
  exact candidate was also run through the level-2 verifier and counted only as a
  critical miss when it was accepted.
- Level-1 wall = index build + all-pairs candidate generation. For 30k exact and
  both 100k backends, the 600 s run budget skipped full all-pairs; the table marks
  `build + projected all-pairs` values as estimates. The sampled query, verifier,
  build, and peak RSS measurements still ran three times.
- Candidate count is the full cold all-pairs output when it ran, otherwise the
  20-pair sampled panel is shown.

## Three-run summary

Ranges are the minimum and maximum of the three runs. Times include index build.
An `est.` value means the full search was not run within the 600 s budget.

| Files | Backend | Windows | Level-1 wall median (range) | Peak RSS median (range) | Candidates (sampled) | Final FP | Final recall vs exact | Candidate recall |
|---:|---|---:|---:|---:|---:|---:|---:|---:|
| 1,000 | exact | 74,000 | 3.1 s (3.1-3.2) | 15.6 MiB (15.6-23.4) | 100 (20) | 0/10 negatives | 10/10 reference | 20/20 reference |
| 1,000 | IVF | 74,000 | 0.8 s (0.8-0.8) | 27.7 MiB (27.1-28.3) | 100 (20) | 0/10 negatives | 10/10 | 20/20 |
| 10,000 | exact | 740,000 | 283.1 s (282.9-286.9) | 100.5 MiB (100.4-139.7) | 1,000 (20) | 0/10 negatives | 10/10 reference | 20/20 reference |
| 10,000 | IVF | 740,000 | 33.2 s (32.6-33.5) | 181.2 MiB (176.0-181.9) | 1,000 (20) | 0/10 negatives | 10/10 | 20/20 |
| 30,000 | exact | 2,220,000 | est. 2,487.5 s (2,480.5-2,514.6) | 287.1 MiB (287.1-292.8) | not run (20) | 0/10 negatives | 10/10 reference | 20/20 reference |
| 30,000 | IVF | 2,220,000 | 223.7 s (223.3-224.9) | 488.2 MiB (476.2-547.3) | 3,000 (20) | 0/10 negatives | 10/10 | 20/20 |
| 100,000 | exact | 7,400,000 | est. 27,323 s (27,272.8-27,668.9) | 1,119.2 MiB (1,093.5-1,203.4) | not run (20) | 0/10 negatives | 10/10 reference | 20/20 reference |
| 100,000 | IVF | 7,400,000 | est. 2,081.9 s (1,979.9-2,251.2) | 2,032.6 MiB (2,022.2-2,037.6) | not run (20) | 0/10 negatives | 10/10 | 20/20 |

### Full-candidate review rerun

| Files | Mode | Exact candidates | IVF candidates | IVF candidate recall | Missed exact candidates | Missed exact candidates passing verification | Exact final FP/recall | IVF final FP/recall |
|---:|---|---:|---:|---:|---:|---:|---:|---:|
| 1,000 | synthetic | 100 | 100 | 100/100 | 0 | 0 | 0/50, 50/50 | 0/50, 50/50 |
| 10,000 | synthetic | 1,000 | 1,000 | 1,000/1,000 | 0 | 0 | 0/500, 500/500 | 0/500, 500/500 |

## Interpretation

The adoption order is satisfied at every completed or sampled point: final FP is
equal (zero), final recall versus exact is equal (10/10), and IVF is faster with
non-overlapping observed ranges at 1k and 10k. The larger points preserve sampled
parity and extend the speed conclusion by measurement-derived all-pairs
projections. IVF uses more resident memory (about 1.8x exact at 10k/30k), which is
the expected resource tradeoff and did not approach the 100k stop limit.

The review's stricter rule is also satisfied: IVF missed no exact candidate and
no exact candidate that passes verification at either 1k or 10k. The retained
threshold is therefore supported by measured final-result parity, not by speed
alone. Level-1 is only about 1.1% of the previously measured 30k cold precise
pass, so a nonzero verified miss would not have been acceptable as a speed
tradeoff.

The requested real-window rerun (A) was not performed because the 2026-11-17
HNSW experiment's `DUPESIFT_BENCH_REAL_WINDOWS` source file no longer exists on
D:. Git history records the input format and the vendored PCA path
(`vendor/models/sscd_pca128_v2.bin`), but the generated raw 512-dimensional
little-endian f32 file was not tracked or present in the checked worktrees. No
real-window claim is made from synthetic data.

The IVF list/nprobe defaults were not tuned: `sqrt(windows)` lists, `sample/list
= 64`, 10 k-means iterations, and `nprobe = 16` retained the required final
outcomes.

## Commands

The benchmark binary was built once with all cache and temporary locations in the
D: repository:

```powershell
$env:TEMP = "<worktree>\.tmp"   # 작업 드라이브(D) 아래, C: 임시 폴더 금지
$env:TMP = $env:TEMP
cargo build --release -p dupesift-matcher --example learned_window_bench
```

Each line was run three times, in separate processes at `BelowNormal`, with
PowerShell sampling `Process.WorkingSet64` every 25-50 ms for peak RSS:

```powershell
.\target\release\examples\learned_window_bench.exe 1000 exact 300 600 3072
.\target\release\examples\learned_window_bench.exe 1000 ivf 300 600 3072
.\target\release\examples\learned_window_bench.exe 10000 exact 300 600 3072
.\target\release\examples\learned_window_bench.exe 10000 ivf 300 600 3072
.\target\release\examples\learned_window_bench.exe 30000 exact 300 600 3072
.\target\release\examples\learned_window_bench.exe 30000 ivf 300 600 3072
.\target\release\examples\learned_window_bench.exe 100000 exact 300 600 3072
.\target\release\examples\learned_window_bench.exe 100000 ivf 300 600 3072
```

Post-review full-candidate reruns used one process per size so both backends were
compared in the same corpus and process:

```powershell
.\target\release\examples\learned_window_bench.exe 1000 exact,ivf 300 600 3072
.\target\release\examples\learned_window_bench.exe 10000 exact,ivf 300 600 3072
```
