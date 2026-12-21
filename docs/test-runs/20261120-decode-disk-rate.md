# Mode disk rate on FFmpeg decode reads (2026-11-20)

Before this change, the Balanced cap (256 MiB/s) and the Eco cap (64 MiB/s) charged only the
Rust-side hash reads. FFmpeg reads each file itself, so the uniform fingerprint stream and the precise
frame stream were never limited. Commit 3f6486a charges those reads as frames arrive.

## Conditions

- Windows dev PC. The corpus sits on the D: HDD, and the server ran with worker limit 4.
- **Corpus:** three real VCSL clips re-encoded with MPEG-2 to 320×180 at 60 Mbps, 4,786 MiB in
  total.
  - At this size the files decode at about 670 MiB/s, so reads rather than decode set the pace.
  - At 852×480 the same bitrate decoded at only about 40 MiB/s, below the cap, so that corpus
    could not show the cap.
- **Builds:** main 65383a6 and the branch at 3f6486a. Both ran in place with a fresh run directory
  each time.
- **Interleaving:** Full runs alternated new, old, old, new, old, new. Eco runs alternated old, new,
  old, new, after two earlier pairs.
- **Noise:** the PC was in normal use and the page cache state varied between runs, so single
  runs are noisy. The cap shows in the maximum read rate, not the means.

## Results

| Run | main (no cap on FFmpeg) | 3f6486a |
| --- | ---: | ---: |
| Eco, time to idle | 91.5 / 112.0 / 21.8 / 101.4 s | 101.6 / 118.4 / 88.2 / 91.3 s |
| Eco, fastest whole-corpus rate | **220 MiB/s** (3.4× the cap) | **54 MiB/s** (cap 64) |
| Full, cache-warm runs | 30.5 / 20.3 s | 20.7 / 20.4 s |

- **Eco:** the new build never exceeded the cap, and no run failed on the execution budget.
  - The cap allows at least 75 s for this corpus (4,786 MiB at 64 MiB/s).
  - main ran the corpus once at 220 MiB/s.
- **Full:** times are equal once the cache is warm, as the code path is a no-op without a rate.
  - Two earlier cache-cold runs took 81.4 s (new) and 66.7 s (old).
- **On this PC, Eco is usually limited by other work** (one worker, cooldown and below-normal
  priority). The cap only trims bursts there. It matters most for high-bitrate files on fast reads,
  and on several disks or workers sharing one process-wide budget.
