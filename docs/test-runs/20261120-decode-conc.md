# Uniform-stream FFmpeg decode gate (2026-11-20, adopted in 48403e8)

Gate the default uniform-stream FFmpeg route with `decode_conc`, the same fair permit the chunk
fallback already used.

## Conditions

- Windows dev PC, `Standard` scan, `Full`, worker limit 12, pinned FFmpeg.
- Corpus: 173 real files (VCSL plus `corpus_v2`, about 1.8 GB), indexed in place.
  - 172 files decoded: 154 H.264, 10 H.265 and 5 MPEG-2, from 320×180 to 854×480.
  - The files sit on the D: HDD, but they fit in the 15.8 GB page cache. Repeated runs were
    therefore cache-warm, not disk-bound. This is not an SSD or HDD read measurement.
- Runs alternated A/B/A/B/A/B.
  - A was `main` 78c075d.
  - B acquired the fair decode permit before the uniform stream. All other code and product builds
    were held fixed.
- Concurrency observed:
  - A: the base gate reached 11–12/12 and `decode_conc` was unused. Exact child intervals reached
    12–13 server-wide FFmpeg processes.
  - B: the uniform route held 5–6/6 permits, with 7–8 server-wide children including work outside
    that gate.
- CPU accounting: `QueryProcessCycleTime` on every pinned FFmpeg child. Sampled process CPU was not
  used.

## Results

| metric | A current route | B permit gated | B−A |
| --- | ---: | ---: | ---: |
| fingerprint wall, three runs | 27.84 / 28.31 / 33.61 s | 27.93 / 31.29 / 30.96 s | mean 30.058 − 29.922 = +0.137 s (+0.46%) |
| wall range (max−min) | 5.771 s | 3.363 s | mean delta is inside both spreads |
| FFmpeg child CPU | 192.02 / 195.16 / 195.02 s | 174.94 / 186.71 / 181.25 s | mean 180.97 vs 194.07 s (−6.7%) |
| peak RSS, largest FFmpeg child | 37.10 MiB | 37.14 MiB | unchanged |
| aggregate per-file decode service | mean 272.374 s | mean 321.193 s | +17.9%, from lower launch parallelism |

- In-process profile means:
  - A: 4.242 s fingerprint + 3.231 s quality.
  - B: 4.120 s + 3.205 s.
- FFmpeg was 91.6% of the accounted server+FFmpeg CPU in A.

## Decision

- **Wall time:** equal. The mean difference is inside both spreads.
- **Resources:** B wins, and they decide the result under the adoption order.
  - FFmpeg CPU ranges do not overlap.
  - RSS is unchanged.
  - Peak FFmpeg children fall from 12–13 to 7–8.
- **Implementation:**
  - A fair permit is taken around the uniform stream and released before the timestamp fallback.
  - Permit waits are cancellation-aware.
  - A regression test covers capacity, no spawn while waiting, and cancel.
- **Validation:** golden 144 pass / 1 ignored; t3-parser 315 pass; t3-daemon-lib 584 pass /
  11 ignored; t1-clippy and `cargo fmt --all --check` pass.
