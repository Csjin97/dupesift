# Precise Level-1 Exact/IVF Scale Curve on Real Windows (2026-12-21)

## Decision

Keep `EXACT_MAX_WINDOWS` at **74,000**. On real window sequences the IVF index gives
the same copy candidates and verified copies as exact at every measured size. Its
candidate recall against exact is 99.8-99.91% where full all-pairs ran. Real files
average about 35 windows (synthetic used 74), so the threshold now corresponds to
about 2,100 files. Below that, exact all-pairs stays under about 2 s, so moving the
threshold would save at most about 1-2 s of Level-1 time per pass. That is far
below the 5% Amdahl floor for a cold scan.

## Conditions

- Bench: `crates/dupesift-matcher/examples/learned_window_bench.rs` real-window
  mode (`a5b2107b`). It resamples, with replacement, 221 learned window sequences
  (1 s embeddings, PCA-128, model `student_medium256_ep30_v1`) taken from four
  read-only eval DBs (VCSL, FIVR, ivfclean, footage60 runs of footage1 `3a44f106`).
  Copies are inserted window runs. Only Level-1 PCA windows get noise.
- Arguments: `exact,ivf`, 300 samples, 600 s budget, 3,072 MiB cap. 12 rayon
  threads. The process ran at `BelowNormal` with no other heavy job running.
- CPU: AMD Ryzen 5 5600G (12 threads), 15.8 GiB RAM. One run per size.
- Runner: `D:\dupesift-distill\tmp\run-l1curve.ps1` (outside the repo). It polls
  peak working set every 40 ms and kills the bench above 3 GiB. 100k ran only
  after a guard predicted the peak from the 30k run (1,547 MiB predicted, 4.6 GiB
  free).

## Results

| Files | Windows | Backend | Build | Query/file | Full all-pairs | Candidate recall vs exact | Copy candidates | Verified copies | Peak RSS |
|---:|---:|---|---:|---:|---:|---:|---:|---:|---:|
| 1,000 | 35,427 | exact | - | - | 0.7 s | reference | 50/50 | 50/50 | 62.9 MiB (both) |
| 1,000 | 35,427 | IVF | - | - | 0.2 s | 144,968/145,283 (99.8%) | 50/50 | 50/50 | |
| 10,000 | 353,745 | exact | 0.1 s | 20.7 ms | 76.1 s | reference | 325/500 | 325/500 | 381.7 MiB |
| 10,000 | 353,745 | IVF | 0.9 s | 6.6 ms | 18.0 s | 1,941,624/1,943,408 (99.91%) | 325/500 | 325/500 | |
| 30,000 | 1,062,159 | exact | 0.4 s | 60.5 ms | est. 907 s | reference (sampled) | 4/10 sampled | 4/10 | 246.6 MiB |
| 30,000 | 1,062,159 | IVF | 3.2 s | 14.9 ms | est. 224 s | 5,998/5,998 sampled | 4/10 sampled | 4/10 | |
| 100,000 | 3,561,383 | exact | 1.3 s | 227.4 ms | est. 11,372 s | reference (sampled) | 4/10 sampled | 4/10 | 899.3 MiB |
| 100,000 | 3,561,383 | IVF | 16.5 s | 53.1 ms | est. 2,657 s | 19,998/19,998 sampled | 4/10 sampled | 4/10 | |

The 1k row comes from the bench author's smoke run on the same build. Rows from 30k
up skipped full all-pairs under the candidate cap. Their all-pairs times are the
bench's own estimates, and their copy columns come from the 10-pair sampled panel.
Peak RSS covers the whole process (both backends).
IVF all-pairs is 4.2x faster than exact at 10k, and its estimates are about 4x
faster at 30k and 100k.

## Caveat: copy recall drops at scale for both backends

From 10k up, exact and IVF both find only about 65% of the inserted copies (40% on
the 10-pair sample). The bench builds every file from only 221 real sequences, so
each sequence appears about 45 times at 10k and about 450 times at 100k. Those
near-identical resamples (`unlabelled-reuse` 855 at 10k, 6,728 at 100k) compete
with the inserted copy for each query's top candidates. The drop is therefore most
likely an artifact of the resampling (estimate). It is not an IVF loss, because
exact loses exactly the same copies.

Whether a real 20-30k file library hits a Level-1 top-k crowding limit needs a
library of that size. That check is in `docs/plan.md` item 6.
