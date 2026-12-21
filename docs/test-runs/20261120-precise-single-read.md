# Precise scan: one read per file (2026-11-20)

This change extracts a file's pending audio sidecar (AUD2 Chromaprint) in the same FFmpeg run as its
1 fps frames. Before it, the audio pass ran after every embedding and read each file a second time.

## Equivalence of the FFmpeg outputs (no build)

The merged command was compared with the two current commands using bundled FFmpeg n9.0. The merged
command was tested both with and without `-copyts -start_at_zero`.

- **Corpus:** 179 files.
  - 46 VCSL files and 127 `corpus_v2` files.
  - 6 edge-case remuxes of one VCSL file:
    - MPEG-TS
    - a +10 s start offset
    - no audio
    - two audio tracks
    - audio delayed by 0.5 s
    - a TS file truncated to 60%
- **Result:** 178 of 178 files were identical in both variants. The comparison covered:
  - the per-frame RGB SHA-256
  - the Chromaprint bytes
  - the silence lines
  - the `ashowinfo` pts and nb_samples
  - `progress=end`
  - the count of `Audio:` lines
- **No-audio file:** the merged command fails, as expected (`matches no streams`). The product then
  extracts the frames alone and leaves the audio to the audio pass.

## End-to-end check: VCSL with precise scan

Both builds ran with fresh DBs on D:, 2 sessions, and the exact backend.

| | main 3519c8d | branch 64d8239 |
| --- | ---: | ---: |
| learned embeddings, identical per file (blob, samples, reused, pHashes) | 46 | 46 / 46 |
| audio sidecars, identical per file | 46 | 46 / 46 |
| `learned_relations` rows | 1035 | 1035 |
| time to observed idle | 662.0 s | 660.9 s |

Wall time is equal on this corpus. The VCSL files are small, low-bitrate files, about 19 MB each,
and they sit in the page cache. The second read the change removes therefore costs almost nothing
here.

## Estimated gain on real libraries

The figures below are estimates built from measured inputs:

- **Disk read:** the D: HDD reads at 220 MB/s, cold and sequential.
- **Audio CPU:** 0.062 s per video minute, measured with the files cache-warm.
- **Embedding time:** 1.78 s per video minute (4 sessions × 2 threads, from the precise speed plan).

| Bitrate | Share of precise wall time removed |
| --- | ---: |
| 5 Mbps | about 8% |
| 10 Mbps | about 16% |
| 25 Mbps | about 32% |
| 50 Mbps | about 48% |

These shares are not yet measured. Confirming them needs cold reads of real files larger than RAM,
for example on the Unraid array.
