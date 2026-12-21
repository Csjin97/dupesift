# Shared decode P1: paths, parity risks, and measurement

Status: 2026-11-25, design only. This phase does not change product code. The approved parent plan is
`docs/superpowers/plans/2026-11-25-single-pipeline.md`.

## Decision boundary

The desired product change is one file read/decode pass feeding both standard pHash indexing and
learned-frame extraction. The current paths are not just two consumers of the same frame stream:

- standard indexing decodes a native-size grayscale stream with `-skip_frame noref` and
  `-skip_loop_filter all`, then samples a 1 s (or strided 1 s) grid;
- learned extraction decodes normally, applies `fps=1`, then scales to the model input and emits
  RGB24.

Both behaviors must remain byte-identical. In particular, “same timestamp” is not enough: the
standard branch sees reference frames decoded without loop filtering, while the learned branch sees
the frame selected by FFmpeg's `fps` filter from normal full decoding.

The tiny smoke below proves that a single FFmpeg `split` cannot satisfy both existing decoder flags
at once. It does **not** choose a replacement yet.

## Current standard-indexing path

### Entry and retry chain

`crates/dupesift-daemon/src/indexing/decode.rs` calls
`probe_and_decode_sparse_budgets_streaming_planned_with_hwaccel` and consumes frames into:

1. `Tier1Builder`: global/secondary/crop/mirror pHash data;
2. `Tier2Builder`: per-sample pHash and views;
3. Laplacian variance for image quality/sharpness;
4. optional partial-clip fingerprints when the base grid is shareable;
5. the first representative native-gray frame at or after 2,500 ms for thumbnail warming.

The stream callback assigns no synthetic image data. The bytes delivered from the parser are the
bytes hashed, and quality is the arithmetic mean of per-frame Laplacian variances. Content-hash
twins can copy standard indexing results elsewhere, but the first copy still takes this decode
path.

`crates/dupesift-parser/src/decode.rs` first probes the container natively; it invokes ffprobe only
when native parsing cannot provide usable metadata. The streaming standard path then calls
`decode_sparse_strided_with_streaming`.

`crates/dupesift-parser/src/fallback/decode.rs` first attempts one FFmpeg uniform stream. It falls
back to timestamp-window/per-frame gray decodes only when that stream fails before emitting a
sample. Cancellation, timeout, and the “partially emitted” marker are not retried, preventing a
second pass from appending duplicate frames. Hardware uniform decode also retries in software
before any sample escapes. The daemon has one additional pure-FFmpeg/probe retry for a content
failure.

### Exact grid and frames

`UNIFORM_SAMPLE_GRID_MS` is 1,000 ms. For a duration `D` and cap `C`:

```text
full = ceil(D / 1000 ms)
if full <= C:
    targets = 0, 1000, ..., the last value below D
else:
    stride = ceil(full / C)
    targets = 0, stride * 1000, ..., at most C values below D
```

The product default cap is 10,000 frames. `uniform_stream_args` derives its FFmpeg select interval
from the first two target times. `select` is:

```text
isnan(prev_selected_t)+gte(t,prev_selected_t+<interval>)
```

The actual selected PTS is read from `showinfo` only to pair one timestamp line with one raw frame.
The `GrayscaleFrame.timestamp_ms` written to pHash consumers is the **planned target**, not the
actual `showinfo` PTS.

### Exact FFmpeg and pixel path

The current software command line is:

```text
ffmpeg -v info -hide_banner -nostdin
  -skip_frame noref -skip_loop_filter all
  -threads:v 2 -i <file>
  -map 0:v:0 -an
  -vf "select='isnan(prev_selected_t)+gte(t,prev_selected_t+<grid>)',showinfo,
       setparams=color_primaries=unknown:color_trc=unknown,format=gray"
  -filter_threads 1 -threads:v 1
  -fps_mode passthrough
  -f rawvideo -pix_fmt gray -
```

Important properties:

- No scaling or cropping occurs.
- Output dimensions are the source/output dimensions expected by the parser metadata.
- The color path clears primaries and transfer characteristics, preserves the color-matrix tag,
  then lets FFmpeg convert to `gray`.
- `-skip_frame noref` changes which decoded frames reach the filter; it is not equivalent to
  selecting a keyframe, I-frame, or `n=0` frame after a normal decode.
- `-skip_loop_filter all` changes the reference-frame pixel values before the filter.
- Optional hardware decode downloads frames **after** selection (`select`, then
  `hwdownload,format=nv12`, `showinfo`, gray conversion). Exact hardware/software parity remains a
  validation condition, not an assumption.
- stdout is read as exact `width * height` records. A separate thread drains stderr and extracts
  `showinfo` PTS. Cancellation, execution budget, and 120 s no-frame watchdogs kill the child.

The stream has one-frame processing memory in the raw reader plus the downstream callback state.
The representative thumbnail reuses and eventually owns a native-gray copy; it is not another
decode.

### Timestamp fallback

The fallback path uses seek windows/per-timestamp processes and the same
`setparams=...:format=gray` conversion. It exists for compatibility and failure recovery, not as
the normal uniform-stream implementation. A shared pipeline must preserve this fallback result or
deliberately gate the shared path only where equivalent.

## Current precise learned path

### Decode

`crates/dupesift-daemon/src/precise/decode.rs` uses a separate FFmpeg process:

```text
ffmpeg -v error -hide_banner -nostdin -threads:v 2 -i <file>
  -map 0:v:0 -an -sn -dn
  -vf "fps=1,setparams=color_primaries=unknown:color_trc=unknown,scale=<input>:<input>"
  -f rawvideo -pix_fmt rgb24 -
```

The shipped SSCD/default model input is 320 x 320; the manifest can supply another square input
size. `fps=1` runs before color-tag reset and square scaling. The filter stretches to the square;
it does not preserve display aspect ratio. `rgb24` is not an input `format=` filter: final scale and
pixel-format negotiation are left to FFmpeg. No `-skip_frame` or `-skip_loop_filter` option is
present.

The timestamps are implicit in position: emitted frame zero is learned sample zero, one is sample
one, and pacing charges `sample + 1` seconds. Raw output has no timestamp bytes. It is therefore
not safe to replace `fps=1` with a Rust “keep every `n` frames” loop without separately proving the
same rounding/PTS/drop/duplicate behavior.

### Preprocess and reuse

For each 320 x 320 RGB frame (`320 * 320 * 3 = 307,200` bytes):

1. `preprocess::frame_phash_with_size` creates luma using integer BT.601-like weights
   `(77R + 150G + 29B) >> 8` and the product pHash implementation.
2. `SequenceAssembler` compares that pHash with the immediately previous learned sample.
3. Equal adjacent pHash means a frozen/static frame: preprocessing and model inference are skipped,
   and the previous int8 embedding row is copied.
4. Otherwise RGB is normalized as `(x / 255 - mean) / std`, reordered to CHW or NHWC per model
   manifest, batched, inferred, L2-normalized, and quantized to int8 bytes.
5. Every sample's reuse pHash is retained for sequence veto logic.

There is a second, different exact reuse: before FFmpeg starts, an identical content hash can copy
a completed learned embedding row for the same model. This bypasses all frame work for a known
exact twin; it must remain ahead of a shared decoder.

The decoder currently calls preprocessing and, on a full batch, inference directly from the stdout
read loop. FFmpeg and slow model inference therefore backpressure the raw pipe. It uses a 120 s
stall watchdog, a cancellable execution budget, one RGB frame buffer, and a reusable luma buffer.
The inference batch, normalized tensors, slots, and completed result add bounded model-side memory.

### Audio

`precise/audio.rs` and `precise/decode.rs::merged_ffmpeg_args_for_size` already combine the precise
RGB route and Chromaprint in one FFmpeg run when audio is mergeable (positive duration, at most
2 hours):

- `-copyts -start_at_zero` are global input options;
- video remains stdout RGB24;
- audio is mapped separately, mono 11,025 Hz, silence analyzed, and written as raw Chromaprint to
  a per-session temporary file;
- filtered info/progress is collected from stderr for a complete contiguous audio timeline;
- on an FFmpeg exit failure, precise extraction retries frames alone, leaving audio for the
  separate pass.

An audio processing failure is not evidence about video quality, and it must never erase completed
visual output. A missing audio stream can currently fail the merged command and trigger the
frame-only retry, which is an important cost/failure case if audio is attached to the first shared
index pass.

## Design options

| Option | Standard bytes | Learned bytes | Expected cost and memory | Failure/cancel and I/O implications |
| --- | --- | --- | --- | --- |
| **A. One decoder + `split` to gray and RGB** | Not attainable with today's exact decoder flags by one ordinary input configuration. Full decode can preserve RGB but changes gray; `noref` can preserve gray but changes RGB. | Exact on the full-decode variant only; the local `fps/scale/RGB` chain can stay verbatim. | One compressed-file read and one decode, but full decoding replaces the cheap noref standard branch; two raw sinks and two filters. Holds at least native gray + 320 RGB records in the output pipeline. A single slow consumer can backpressure the whole graph. | One process means one exit status. Cancel must kill it and drain both pipes. A gray consumer failure, RGB consumer failure, model failure, or optional-audio failure must not commit partial output or accidentally lose the other branch's already-valid result. Windows anonymous-pipe readers must be concurrent; a 4K gray frame is about 8.3 MB versus about 307 KB for RGB. |
| **B. One stream, derive the other in Rust** | A 320 RGB 1 fps stream cannot recreate native gray pHash bytes or current noref frame selection. A native full-resolution YUV stream could retain information, but exact gray requires reproducing FFmpeg's decode skip, color conversion, and dimensions; exact RGB requires FFmpeg-compatible `fps`, scale, and conversion. | Exact only if the selected stream and derivation match FFmpeg byte-for-byte, or if FFmpeg itself emits the RGB branch and another Rust derivation is rejected. | Avoids a second compressed read/process. A full native stream has high per-frame bandwidth; a 4K yuv420p frame is about 12.4 MB. A conversion cache and bounded frame/tensor queues are required. CPU moves into Rust or a swscale binding. | One read failure ends the source. Branch failures can be isolated in Rust, but malformed conversion or a full queue blocks both unless bounded/lossless staging is designed. Cancellation can avoid killing an external child but must release conversion and queue state. |
| **C. Shared demux/read, two decoder contexts** | Most credible exact path: retain the current noref gray decoder and command semantics independently. | Also retain the normal precise decoder and exact `fps`/scale/RGB semantics independently. | One file-demux/packet path, but still roughly two decode/convert workloads. Bounded packet duplication can be substantial for codecs with B-frame reordering. Speed gain is mainly read contention and HDD page reuse, not decode elimination. | Closest to today's failure modes because branches have separate decoder state. A shared packet fan-out must handle unequal speeds, EOF, corrupt packets, hardware retry, and cancellation. One branch stalling must either backpressure both losslessly or be independently aborted; arbitrary packet dropping changes bytes. This is not naturally expressible with two ordinary FFmpeg CLI invocations. It likely needs an in-process/custom demux component or another proven library. |

### FFmpeg split parity blocker (A)

`-skip_frame` and `-skip_loop_filter` are input-decoder options. They cannot be scoped to only the
gray branch after `[0:v:0]split`. The two diagnostic one-process candidates are therefore:

- **`split-full`**: normal full decoder, then current gray and RGB filter branches. Gray is not
  expected to match the noref/no-loop-filter path.
- **`split-noref`**: noref/no-loop-filter decoder, then current gray and RGB filter branches. RGB is
  not expected to match normal precise decode.

Using `split` twice with two decoder inputs would no longer be option A; it would reopen/read the
file twice unless custom packet sharing is introduced.

### Scale and color conversion blocker (B)

Deriving native gray from a 320 RGB learned frame reverses a lossy resize. Deriving 320 RGB from
native gray has already discarded chroma. Deriving from native YUV can preserve information but does
not prove parity: exact output depends on FFmpeg input color metadata, swscale choice, filter
order, rounding, chroma siting, and hardware download format. “Equivalent math” is not an accepted
criterion; raw-frame parity is.

### Shared read requirements (C)

Option C preserves independent pixel semantics, but a process-level implementation must define:

- packet-copy lifetime and bounded queues for video, plus audio if merged;
- which decoder owns packet parse/demux errors;
- independent hardware-to-software retry without restarting/replaying already-emitted frames;
- branch commit rules so pHash can survive an optional model failure and vice versa;
- backpressure policy when RGB inference is much slower than pHash hashing;
- Windows pipe and file-handle inheritance if the decoders remain child processes.

Opening the same file from two FFmpeg processes in a page cache is not “one file read” and must not
be reported as option C.

## Audio fit by option

| Option | Can audio ride along? | Condition |
| --- | --- | --- |
| A | Yes, as a third output | Keep the existing precise audio args and prove that `-copyts/-start_at_zero` does not move either the gray branch or RGB branch. A third file/pipe must be drained independently. Missing audio must not force a second visual decode when it is known absent. |
| B | Yes, if the shared source includes audio | Demux audio alongside the chosen video stream. It adds a separate sink and memory only; it does not solve the video parity conflict. |
| C | Yes, from the shared demuxer | Packet fan-out can feed audio directly. This is architecturally cleanest, but audio’s EOF/error semantics must remain independent of visual branch commits. |

Before any audio merge is accepted, compare Chromaprint raw bytes plus its parsed duration/silence
validity, not just visual frames.

## Failure and cancellation contract for P2

Any implementation must keep separate branch ownership:

- standard fingerprint persistence succeeds if the optional learned/model branch fails;
- learned persistence succeeds if a standard-specific filter/thumbnail branch fails, where there is
  still valid learned output;
- cancellation or a fatal shared-source error terminates every child/queue and leaves pending state
  reusable, with no partial fingerprint or embedding row;
- duplicate exact content skip and adjacent-frame embedding reuse happen before/at their current
  points;
- pHash frame count/order, planned timestamps, and bytes are observable independently;
- one output pipe filling cannot deadlock the other or stderr. All three sinks need concurrent
  readers on Windows, and queues must have finite memory caps.

## Measurement script

`scripts/research/measure-shared-decode.ps1` is the P1 command-line probe. For each file and round it:

1. probes dimensions/duration with ffprobe;
2. reproduces the current standard gray command and precise RGB command sequentially;
3. runs both `split-full` and `split-noref` in one process;
4. uses rawvideo encoding plus FFmpeg's `framehash` muxer with SHA-256, so no multi-gigabyte raw
   frame files are retained;
5. compares every ordered frame's byte count and SHA-256 against the current command, and records the
   first mismatch;
6. records wall time and process CPU. On Windows CPU uses `QueryProcessCycleTime` and the base clock
   conversion already required by `docs/performance-maintenance.md`.

Changing only the output muxer from product `rawvideo` stdout to `framehash` permits per-frame
hashes. The codec is explicitly rawvideo and frame payload hashes are compared; this probe does not
test pipe backpressure or downstream pHash/model consumption.

The baseline wall/CPU is the sum of the two current sequential decodes. Candidate order alternates by
round after the baseline. No mode runs in parallel.

Example:

```powershell
pwsh -NoProfile -File scripts\research\measure-shared-decode.ps1 `
  -Files C:\eval\vcsl\a.mp4,C:\eval\vcsl\b.mp4 `
  -OutCsv test-results\shared-decode-p1.csv `
  -Rounds 3
```

### Tiny smoke (functional only)

One 6-second, 160 x 90 H.264 fixture was run twice at 2026-11-25:

| Mode | Gray parity | RGB parity | Wall | CPU |
| --- | --- | --- | ---: | ---: |
| current separate commands | baseline | baseline | 0.201-0.462 s | 0.113-0.120 s |
| one-process `split-full` | **mismatch at frame 0** | match, 6/6 frames | 0.117-0.295 s | 0.070-0.074 s |
| one-process `split-noref` | match, 6/6 frames | **mismatch at frame 0** | 0.091-0.264 s | 0.071-0.075 s |

This is a command/failure-mode smoke, not a speed result. It used a test fixture rather than a real
encoding corpus and was not repeated enough for adoption.

## Full measurement

The final timing run used the 46 VCSL and 55 FIVR files in the P0 precise DBs plus two 60 s 1280x720
re-encodes of one existing source (`libopenh264`, 4 Mb/s and `libkvazaar` HEVC, 4 Mb/s). It ran three
full, independent rounds per file below normal. The same 103-file set was copied byte-for-byte to:

- **HDD**: D:, Seagate ST1000DM014-2UB10D, SATA;
- **SSD**: C:, TEAM TM8FPK500G, NVMe.

Logs, raw parity files, and result CSVs stayed on D:. Corpus size was 1,056,876,329 bytes. This is a
single-machine, one-process-at-a-time decode probe, not a product throughput run. The runs emitted
13,510 standard gray frames and 14,052 learned RGB frames per baseline pass.

The scripts now record:

- ordered gray/RGB frame hashes and raw byte diffs;
- max absolute byte difference;
- product pHash for each raw gray frame and over the mean 32 x 32 grid;
- source-PTS shift inferred from hashes of full/noref scaled source frames;
- wall, `QueryProcessCycleTime` CPU, peak process working set, and process read/write bytes;
- Chromaprint byte parity;
- SSCD cosine for eight frames in each of four sampled files.

The implementation is in:

- `scripts/research/measure-shared-decode.ps1`;
- `scripts/research/analyze_shared_decode.py`;
- `scripts/research/summarize_shared_decode.py`.

### Accuracy/parity gate

| Candidate | Gray raw frames byte-identical | Gray pHash global / frame sequence | RGB 320 x 320 frames byte-identical | Result |
| --- | ---: | --- | ---: | --- |
| A `split-full` | 0 / 103 files | 103 / 103 global; 13 / 103 sequences | 103 / 103 | **Reject**: standard frame stream changes |
| A `split-noref` | 103 / 103 | 103 / 103 global; 103 / 103 sequences | 0 / 103 | **Reject**: learned stream changes |
| B one RGB stream + FFmpeg gray derived there | 0 / 103 | 103 / 103 global; 16 / 103 sequences | 103 / 103 | **Reject**: pHash sample sequence changes |

`split-full` and `rgb-derived` changed only 572 and 550 of 13,510 per-file gray samples respectively
and retained the global pHash on all 103 files. That is not sufficient: Tier2 stores per-scene
hashes and the changed samples can alter temporal matching. Raw max absolute differences reached
255, and product per-frame pHash did not differ in Hamming bits only because many changed frames
still occupied the same DCT median bucket. Product pHash outputs are therefore reported, but the
fixed byte-parity constraint still fails.

`split-noref` preserved every standard pHash byte input and sequence. It changed every learned
file: all 14,041 RGB samples with paired source mapping differed from current extraction. The
inferred source shift ranged from -0.709 s to +0.367 s, with median-of-file-medians -0.033 s. This
is not a fixed timestamp offset. HD samples had coincident source PTS yet different deblocked/no
loop-filter pixel content, which confirms that “timestamp shift zero” is still not parity.

SSCD on eight frames from one VCSL, one FIVR, and the two HD files produced:

| Sample | Frames | Mean cosine | Min | File median |
| --- | ---: | ---: | ---: | ---: |
| VCSL H.264 | 8 | 0.9187 | 0.8272 | 0.9317 |
| FIVR H.264 | 8 | 0.9601 | 0.8557 | 0.9732 |
| HD H.264 | 8 | 0.9690 | 0.9478 | 0.9589 |
| HD HEVC | 8 | 0.9992 | 0.9974 | 0.9995 |

Aggregate: 32 sampled frames, mean 0.9617, minimum 0.8272. This sample is insufficient to predict
final grades, but it is far below the plan's byte-identical constraint and is a concrete reason to
re-run recall/FP evaluation before considering a relaxed learned variant.

### Timing and resources

Values are sum of per-file means across the full corpus (one logical corpus pass).

| Storage | Candidate | Wall | CPU | Process read | Peak working set | vs baseline wall |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| HDD D: | current two decodes | 213.948 s | 387.036 s | 2,015.87 MiB | 70.14 MiB | baseline |
| HDD D: | `split-full` | 133.859 s | 300.176 s | 1,008.00 MiB | 80.02 MiB | -37.4% |
| HDD D: | `split-noref` | 87.399 s | 170.402 s | 1,007.97 MiB | 80.01 MiB | -59.2% |
| HDD D: | RGB + derived gray | 129.566 s | 274.400 s | 1,007.94 MiB | 71.89 MiB | -39.4% |
| SSD C: | current two decodes | 215.276 s | 392.581 s | 2,016.01 MiB | 70.13 MiB | baseline |
| SSD C: | `split-full` | 136.667 s | 304.035 s | 1,008.05 MiB | 80.04 MiB | -36.5% |
| SSD C: | `split-noref` | 88.710 s | 172.105 s | 1,008.01 MiB | 80.21 MiB | -58.8% |
| SSD C: | RGB + derived gray | 132.594 s | 278.694 s | 1,008.00 MiB | 71.73 MiB | -38.4% |

The compressed corpus is about 1,007.9 MiB, so the process counters show one compressed read for
single-pass candidates and about two for the current two-decoder baseline. Page-cache/storage
differences were about 1-3% and did not change the ranking; this workload was decode/filter-bound
rather than disk-read-bound. Peak values exclude future Rust queues and model tensors.

Frame-count detail explains part of the speed ranking: `split-full` decoded 14,082 gray samples
instead of 13,510 current noref samples; `split-noref` skipped the cost of decoding non-reference
frames and was cheapest. `rgb-derived` has both 14,052 gray/RGB samples, but its gray stream came
from 320 RGB and therefore cannot reproduce the native gray sequence.

### Audio ride-along

Four representative audio-bearing files (VCSL, FIVR, HD H.264, HD HEVC) used the exact current
Chromaprint route in a third output of the split command. All four raw Chromaprint files were
byte-identical to the frames-plus-audio baseline.

Against the matching one-process video-only `split-full` timing row:

| Storage | Wall delta | CPU delta | Peak WS delta | Read bytes delta |
| --- | ---: | ---: | ---: | ---: |
| HDD | +0.220 s | +1.522 s | +4.54 MiB | 0 |
| SSD | -0.464 s | +0.438 s | +5.16 MiB | 0 |

The wall sample is too small/noisy to claim audio is free; the stable findings are byte-identical
Chromaprint, no second compressed read, and about 4.5-5.2 MiB process working-set increase.
Audio therefore can ride along architecturally once a video topology passes parity, provided each
output is drained independently and audio failure remains non-fatal to video.

### Option C

A two-process shell command cannot “share one read”; the baseline row is an exact two-decoder
oracle, not a measurement of option C. A real C prototype needs one demuxer/packet source feeding
two decoder contexts. Such a design should retain:

1. the current noref/no-loop-filter input for the standard path;
2. the current normal full-decode input for the learned path;
3. bounded packet replay/fan-out for unequal decode rates;
4. independent hardware/software retry and commit;
5. one audio packet route;
6. zero raw-frame or timestamp changes.

Its exactness upper bound is the current baseline (103/103 gray and RGB streams). Its speed/read
advantage cannot be measured with the approved FFmpeg CLI-only P1 probe. It removes the duplicate
disk read, but not the duplicate decode/filters, and packet fan-out must be bounded by B-frame/GOP
reordering rather than by whole file size. This is the only option that preserves the documented
pixel semantics without proposing a format/accuracy change.

## Recommendation

Ranked by FP/recall risk first, then speed:

1. **Proceed only with C as a research/P2 prototype, gated by full raw parity.** Build a custom
   demux or proven packet-fan-out boundary, keep two existing decoder configurations, and include
   branch-isolated error/cancel behavior. This is the only option with a credible zero-change
   accuracy path. Its speed benefit is unmeasured; accept only if the measured shared-read advantage
   covers demux/queue complexity.
2. **Reject A from P2 for the fixed constraints.** `split-full` preserves learned frames but changes
   4.23% of noref gray samples; `split-noref` preserves pHash but changes all 14,041 learned
   samples and can lower SSCD cosine to 0.827.
3. **Reject B at the current design.** Deriving native noref gray from 320 RGB has already lost
   resolution/chroma and changed 550 temporal pHash samples. A native YUV variant remains unproven
   and must reproduce FFmpeg noref selection, loop filtering, `fps`, color conversion, and scale
   byte-for-byte.
4. Keep **audio as an independently drainable third output**; do not let its absence/failure force a
   video retry.

No candidate satisfies the approved learned-embedding byte-identical and pHash temporal byte
constraints simultaneously. P1 recommendation is therefore **custom C prototype, not A/B**; if C
cannot show a measurable speed win with 100% parity, retain the two passes.
