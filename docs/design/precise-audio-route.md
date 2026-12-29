# Audio route A: positive candidate and visual boost

Status: **implemented and adopted as part of the precise scan level** (not an evaluation option).
Passed the 2026-11-18 gate together with the learned path (`docs/research/precise-adoption-eval-2026-11.md`
§9). The steps and gate below are kept as the record. Main design: [precise-scan.md](precise-scan.md).

The current AUD3 sidecar supersedes the historical AUD2 format described below.
Migration v007 clears old audio for extraction under fingerprint profile 9.
Only analyzed tracks supply audio windows. Silence-specific gates require confirmed
silence on both tracks. Missing streams and failed analyses supply no audio evidence.

## Goal

Add an optional, `precise`-only audio route that can recover visual candidates without allowing
audio to accept a relation by itself. Missing/silent audio must never remove an existing pHash or
learned result. The general `c326ff0` veto remains rejected; the one exception is the conditional
static-background gate adopted 2026-12-16 (see the table).

## Why route A

| Candidate | Intended use | Evidence | Expected FP / recall / speed / resource effect | Decision |
| --- | --- | --- | --- | --- |
| **Route A**: audio-discovered candidate plus an asymmetric boost | Find pairs the visual level-1 route missed; let a strong, sustained, aligned audio match relax only the visual sample threshold while preserving alignment, coverage, hollow and intro/outro guards. | JKSUCIS 2026 reports visual 48.2, audio 19.8 and fused 66.0 F1 on VCSL; the [multimodal design and literature notes](../research/multimodal-multilevel-design-2026-11.md) both recommend independent candidate routes plus verification. | FP: unchanged unless a boosted pair passes; recall: may recover short or visually degraded copies; speed: extra candidate generation and verification for only capped candidates; resources: Chromaprint extraction and about 40 B/s stored. | **Recommended first stage** |
| Audio as a veto / visual relation downgrade | Reject or downgrade a Near, Partial or learned relation on audio disagreement. | `codex/audio-veto` `c326ff0` removed 0/27 synthetic FPs, while VCSL 41/126 scores were below 0.55 at the visual offset and dubs/music swaps require disagreement tolerance ([measurement and separability](../research/audio-veto-frame-quality-2026-11.md) sections 8–9). | No FP gain; large recall risk; 14-25% indexing time and 33-47% DB-file growth in the rejected run. | **Reject** |
| Same-background/static-screen suppression | Use audio disagreement or weak dynamic evidence to remove studio/series FPs. | Same-background pairs contain face and gesture motion; the veto still left 27/27 FPs and replaying weaker visual protection loses 120-180 TPs. Audio absent/low confidence must preserve the visual result. | No measured gain; high TP loss when made strong enough. | **Reject for audio** as a general rule. **Superseded 2026-12-16** by the conditional gate (`crates/dupesift-matcher/src/audio_gate.rs`): only pairs whose off-diagonal visual similarity marks a static background are checked, and a pair is rejected only when both files have enough audio and global alignment disagrees. Learned ON real talk corpus FP 96 → 21 with recall unchanged; cost is losing copies of static-camera videos whose speech or music was replaced (`audio_dub` Dup 66 → 54, Clip 60 → 44, accepted by the user). |
| Audio as sole acceptance | Accept a pair on a sustained audio match, even if visual verification fails. | Earlier 26-file audio-offset work recovered 0 pairs; common music beds create plausible but false candidates (vault `dupesift/03-Benchmarks/2026-10-Archive-Audio-Early-Research`; [rejected-attempts](../rejected-attempts.md) 2026-10-30). | Recall unproven; unacceptable FP surface and shared intro/music-bed risk. | **Reject** |
| Audio grade/candidate evidence on ordinary pHash relations | Use audio only to display confidence. | The evaluator and UI have no audio evidence field, and the useful candidate rule needs end-to-end adoption before presentation. | No recall or FP change; adds an IPC/UI shape if exposed. | **Defer** |

Chromaprint is the initial E4 feature because FFmpeg already ships an LGPL-2.1-or-later muxer and the
previous branch has a bounded AUD2 extractor. It is not evidence that Chromaprint is the best speech
feature: a Rust band-energy difference hash or a license-audited audio embedding remains a later E4
experiment if route A misses the speech-heavy holdout. NeuralFP-derived implementations with
AGPL/research-only licensing are not candidates for the MIT bundle without a separate license audit.

Relevant primary/research links:

- Chromaprint: <https://github.com/acoustid/chromaprint> (LGPL-2.1-or-later)
- FFmpeg Chromaprint muxer source: <https://github.com/FFmpeg/FFmpeg/blob/master/libavformat/chromaprint.c>
- JKSUCIS 2026: <https://doi.org/10.1007/s44443-026-00578-w>
- Hu et al., IEEE Access 2026: <https://doi.org/10.1109/ACCESS.2026.3707321>
- SSCD copy-detection descriptor: <https://arxiv.org/abs/2206.03090>
- VSC22 dual-level winner: <https://arxiv.org/abs/2305.12361>
- Bilibili production analogue: <https://besthub.dev/articles/design-and-optimization-of-bilibili-s-large-scale-video-duplicate-detection-system-4682fe60cc72>

## Product boundary and versions

- **Learned analysis**: only `learned_analysis_enabled` (IPC 60 replaced `ScanLevel::Precise`) extracts,
  indexes and verifies audio. With it off, pHash I/O and byte output are unchanged.
- **DB**: reuse `fingerprint_signals.audio_fingerprint`, its existing BLOB column and trigger. Add only
  repository query/update methods. **No migration and no DB version bump.**
- **IPC**: no field or shape change. Progress remains represented by the precise worker's existing
  counters. **No IPC version bump.**
- **Fingerprint**: AUD2 is a sidecar in `fingerprint_signals`, not `DPSF`. **No `FORMAT_VERSION`
  bump.** The row changes matching revision through the existing trigger.
- **Precise relation version**: append the audio profile/rule identifier to
  `level1::relation_version`. A profile/rule change invalidates learned relation rows and
  re-verifies them, without rebuilding visual or learned embeddings.
- **Dependencies/license**: no new crate is required. Reuse the bundled FFmpeg Chromaprint muxer;
  preserve the LGPL notices already required for the bundle.

## Route and accept rule

### Extraction

1. Extract one full-file AUD2 fingerprint with FFmpeg's `chromaprint` raw muxer at 11,025 Hz mono.
   Store only bounded timestamped 32-bit words and a validity bit per word.
2. A missing stream is a valid unavailable result (empty AUD2), not repeated work. Silence words are
   encoded but marked invalid. Cancellation leaves the row `NULL`; malformed/truncated output is not
   published.
3. Check the file's size/mtime before publishing. Exact-copy reuse may copy the blob only when the
   source file identity is unchanged.
4. Current (since the 2026-11-30 single pipeline): audio is extracted in the indexing `split-noref`
   decode (`indexing/split_decode.rs`); files still missing audio are processed by
   `precise/post_stage.rs` with exponential retry. Missing audio contributes to precise pending work so
   an eval cannot become idle before route A is ready. (Original design: a separate idle-only worker.)

### Route A candidate index

1. Decode AUD2 rows for the active precise files.
2. Use deterministic, bounded LSH projections over valid sub-fingerprints to emit
   `(file_a, file_b, offset_hint_ms, score, Route::Audio)`.
3. Require a short offset-consistent run and cap candidates independently of
   `Route::Learned`. Repeated/common keys and high document frequency are capped or ignored rather
   than enumerating all pairs.
4. Deduplicate by `CandidateUnion`; the first candidate's hint must not erase a better Audio hint,
   and pHash routes remain uncapped.
5. Candidate generation has no acceptance authority and never reads the audio of pHash-only
   relations that did not enter precise verification.

Current route (v2, `dc84e6bb`, `audio::PROFILE` `chromaprint-aud2-route-v2/...`): the index takes the valid
words at every 32nd word position, queries use every valid word (phase independent), keys are 24-bit windows of each word
starting at each of its 4 bytes (one namespace per band), keys with more than 256 postings are dropped,
offsets vote in 500 ms buckets and a bucket needs at least 3 votes. The route cap is
max(50,000, 25 per file) (`precise/level1.rs`). Route v1 used 8-bit keys: past about 72 h of library
audio every bucket exceeded the posting cap and the route returned nothing. Constants live in
`crates/dupesift-matcher/src/audio.rs`; a profile change re-verifies learned relations through
`level1::relation_version`.

### Stage-2 asymmetric boost

1. Run the existing `verify_learned_pair` unchanged first. If it passes, audio has no influence.
2. For a candidate with a **strong positive** audio match near its offset, retry the same visual
   alignment with a lower learned sample threshold.
3. Keep `partial_clip_params`: minimum matched samples, explained-time/maximum-missed-scene,
   temporal monotonicity, hollow alignment and intro/outro rules. Audio mismatch, absence, silence or
   ambiguity never changes the strict result.
4. The boosted result must still contain visual evidence; audio alone is not a relation. Dubbed and
   music-swapped copies therefore keep the strict visual path, and same-background pairs do not
   become rejected merely because their speech differs.
5. A boosted learned-only relation still passes shared-opening rejection and the normal relation
   reconcile. No `grade`, trust-level or UI shape is added in this stage.

## Implementation steps

1. Add failing `dupesift-matcher` tests for AUD2 round-trip/corruption, silence validity, deterministic
   offset candidate generation, common-key caps and canonical offset flipping; add `Route::Audio`
   candidate-union coverage.
2. Add failing daemon/DB tests for precise-only audio extraction, unavailable/no-audio completion,
   source-change atomicity, cancellation/resume and exact-copy reuse.
3. Implement bounded Chromaprint extraction in `dupesift-daemon/src/precise/audio.rs`; use
   `FingerprintSignalsRepo` update/query methods for the existing BLOB column.
4. Make precise progress and worker pending selection include missing audio. Keep the visual
   embedding and audio publication independently retryable: a successful SSCD extraction must not
   be lost if audio fails, and vice versa.
5. Implement Audio candidate keys in `dupesift-matcher/src/audio.rs`; add `Route::Audio` and merge
   candidates in `dupesift-daemon/src/precise/level1.rs` with a route-specific cap.
6. Add an optional audio-boost evidence parameter to learned verification and relation-version
   construction. The strict path remains the first branch and is bit-for-bit the current behavior.
7. Run `t0-fmt`, `t1-clippy`, `t1-db`, `t2-matcher`, and `t3-daemon-lib` serially through
   `scripts/dev-env.ps1`; add precise extraction integration to the existing FFmpeg-aware daemon
   stage.
8. Do **not** adopt the thresholds or claim recall from unit tests. Keep route A in precise mode for
   evaluation only until the corpus gate below passes.

## Adoption gate (no measurements in this implementation task)

Use the product binary and the same `dev-env` corpus/artifact IDs for A/B. Compare in this order:

1. **False positives**: no new pair by category, especially same_background, series_intro and
   black/static screens; list every added/removed pair and the route/hint/audio evidence.
2. **Recall**: report Dup/Clip overall plus `dub_pos`, `music_swap_pos`, 5-second/FIVR ND and VCSL
   categories. Strict visual acceptance must remain unchanged for mismatched/missing audio.
3. **Timing**: cold audio extraction, candidate build/query, visual verification and total precise
   pass; per-file and split totals.
4. **Resources**: DB/BLOB bytes, candidate-index peak, server job peak committed memory and process
   private memory.

Report dev/holdout and the worst fold for the synthetic corpus. Run VCSL/FIVR once after dev/holdout
passes, and keep VCDB for the one final external gate. Any new FP fails adoption even if recall
rises; a recall-neutral gate does not justify shipping audio cost.
