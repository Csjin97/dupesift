# Motion verification through 90 samples

Public baseline 511ffd77 (artifact synth-511ffd77) versus 4366ffb7 (motion5-511ffd77). The candidate changes learned relation verification only. The model, fingerprint, DB schema and IPC stay unchanged. The relation cache key advances to short-motion5.

For a longer side of 46–90 samples and shorter side of at least 10, require three motion matches at a common offset (cosine ≥0.30) only when every cross-pair votes (cosine ≥0.70 with nonzero hashes) and none has a frame anchor (Hamming distance ≤2). Stop on the first counterexample to protect localized excerpts. Existing short thresholds stay fixed.

## Pair outcomes

| Set | Negative pairs | FP before → after | TP before → after | New FP | Lost TP |
|---|---:|---:|---:|---:|---:|
| gpu-synth-01 grid | 420 | 84 → 11 | 15 → 15 | 0 | 0 |
| gpu-synth-02 varied | 420 | 11 → 11 | 15 → 15 | 0 | 0 |
| dev-long-01 | 135 | 0 → 0 | 18 → 18 | 0 | 0 |

Precise, three sessions, six workers, full throttle, fresh runs. Each synthetic set ran twice on GPU and once on CPU per build. DEV ran once each on GPU and CPU per build. All modes agreed on pair identities within each set. Stored embedding and frame hash bytes matched between builds for every corresponding run. GPU probes passed. motion5-pairs.csv gives the union of reported pairs from GPU1 with candidate relation flags. A dash means absent. Grid retained both learned-only positives edit08/orig08 and edit11/orig11.

The candidate was frozen before preparing the DEV check. Six distinct groups from pilot DEV v2 contributed a silent source, a 92% center crop rescaled to width 640 and a masked 12 s clip starting at 6 s (black rectangle 126×68 at 12,18). All outputs use width 640, 12 fps, libx264 veryfast, yuv420p. Same-source pairs are positive. motion5-dev.json lists output SHA-256 values. These six sources provide a limited regression check.

## Remaining errors

The two signal CSVs reconstruct baseline GPU1 evidence from stored vectors. Motion peaks are estimates using NumPy requantization of normalized adjacent differences and the maximum count on a single diagonal. Rounding can differ from Rust. Server scores determine outcomes.

* Grid had 81 false pairs involving 90 samples. Eight survive with estimated motion peaks of 3–5. The other three surviving errors involve only short files.
* Varied shapes had nine 12×20 errors with 14–71 votes out of 240, below the existing density requirement of 93. Two longer errors (edit03/orig13 and orig03/orig13) had 557/1080 and 858/1800 votes. Neither satisfies the all-pairs condition. Across all eleven, minimum voting-frame Hamming distance is 20–26 and estimated motion peaks are 0–2. Extending the rejection to sparse votes could lose localized copies. No thresholds were fitted to those errors.

## Cost and limits

Grid verification rose from 70/77/77 to 115/112/118 ms (GPU1/GPU2/CPU). GPU grid first idle was 10.67/10.58 → 10.60/10.59 s. CPU grid was 9.60 → 10.60 s in a single comparison. Varied GPU2 rose from 11.65 to 12.73 s. No speedup claim. motion5-times.csv records individual runs. Profiling sums overlap and should not be added to wall time. Peak commit is for the job.

Matcher tests passed (518 passed, 2 ignored) after the new regression failed on the baseline. Keep this experimental until the development PC compares standard corpora including hard and VCSL at pair level. Those corpora were unavailable in full here.
