//! Precise scan, stage 5: level-1 candidates, learned verification and relation reconcile, run as one
//! bounded pass.
//!
//! A pass ([`run_pass`]) runs when visual and audio extraction is idle (a large visual batch waits
//! for audio sidecars), under the same idle-only conditions as extraction, on the caller's rayon
//! pool (the worker budget, never the global pool), and stops at the next cancel check.
//!
//! - Version: [`relation_version`] names the model, window layout, projection (PCA id), level-1
//!   threshold and verification rule. Rows of another version are dropped first (the rematch trigger),
//!   which makes the pass cold.
//! - Cold (nothing verified under this version): all-pairs candidates over every file.
//!   Incremental: candidates of the dirty files (new or re-extracted embeddings) only.
//! - The window index lives only for the pass: it is built from `learned_embeddings`, queried and
//!   dropped (no persisted index file; memory is held only while a pass runs).
//! - Every learned route (L) and audio route (A) candidate and every pair of a non-EXACT pHash group
//!   without a result is verified ([`dupesift_matcher::learned_verify::decide_pair`]); results go to
//!   `learned_relations` and
//!   [`LearnedRelationsRepo::reconcile`] turns learned-only relations into learned groups and grades
//!   pHash relations. A cancelled pass marks nothing verified, so the next pass redoes its files.
//! - Shared openings: before group publication, every learned-only relation is checked against the pass
//!   index ([`dupesift_matcher::learned_opening`]); a segment that at least three episodes continue
//!   differently is a series opening or closing and the relation is rejected like a veto hit.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use dupesift_core::types::FileId;
use dupesift_core::{Error, Result};
use dupesift_db::Database;
use dupesift_db::repo::{
    FingerprintSignalsRepo, LearnedEmbeddingsRepo, LearnedRelation, LearnedRelationsRepo,
    PartialEdgeSpan, ReconcileOutcome, SystemMetadataRepo,
};
use dupesift_matcher::audio::{
    AudioEvidence, AudioFingerprint, AudioSidecar, PROFILE as AUDIO_PROFILE, route_candidates,
    route_candidates_touching, strong_alignment,
};
use dupesift_matcher::audio_gate::{EditAudio, edit_audio};
use dupesift_matcher::candidate::{Candidate, CandidateSet, CandidateUnion, Route, RouteCaps};
use dupesift_matcher::learned::{index_version, short_windows, window_vectors};
use dupesift_matcher::learned_index::{Backend, Projection, WindowSearch, new_index};
use dupesift_matcher::learned_opening::{
    OPENING_LAYOUT, OpeningAnchor, is_shared_opening_at, opening_anchor,
};
use dupesift_matcher::learned_verify::{
    AUDIO_BOOST_SAMPLE_THRESHOLD, DIFF_THRESHOLD, LearnedSequence, SAMPLE_THRESHOLD, VERIFY_LAYOUT,
    VerifyFailure, decide_pair_with_thresholds_cancellable,
};
use dupesift_matcher::recurrence;
use rayon::prelude::*;

use super::eval::EvalOverrides;

/// Newly extracted files after which a pass runs even while extraction still has work.
pub const PASS_BATCH_FILES: usize = 500;
/// pHash pairs graded per pass (the rest follow in the next passes).
pub const PHASH_EVIDENCE_PER_PASS: usize = 50_000;
const AUDIO_ROUTE_CAP_MIN: usize = 50_000;
const AUDIO_ROUTE_CAP_PER_FILE: usize = 25;
/// Pairs verified between cancel checks and result writes.
const VERIFY_CHUNK: usize = 256;
/// Relations per shared-opening chunk (whole clips, so a chunk can run past it). Sequences a
/// chunk reads live until it ends: about 400 files, 40 MB at the eval corpus's 100 KB average
/// (estimate).
const OPENING_CHUNK: usize = VERIFY_CHUNK;

/// Version of learned relations: a change re-verifies everything.
#[must_use]
pub fn relation_version(model_id: &str, projection: &Projection, threshold: f32) -> String {
    let audio_gate_version = dupesift_matcher::audio_gate::VERSION;
    format!(
        "{}/l1t{threshold:.3}/{VERIFY_LAYOUT}/{OPENING_LAYOUT}/audio={AUDIO_PROFILE}/ag={audio_gate_version}/pip1/excerpt1/panels2/leader4/changes2",
        index_version(model_id, projection.id())
    )
}

/// What one pass did.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PassOutcome {
    pub version: String,
    pub cold: bool,
    pub backend: Option<Backend>,
    pub indexed_files: usize,
    pub dirty_files: usize,
    pub candidates: usize,
    pub phash_pairs: usize,
    pub verified: usize,
    pub matched: usize,
    pub veto_hits: usize,
    /// Learned-only relations rejected as a shared opening or closing.
    pub shared_openings: usize,
    pub reconcile: ReconcileOutcome,
    pub index_build_ms: u64,
    /// Parts of `index_build_ms`: embedding reads (lock and query), window pooling and projection,
    /// and index inserts (including IVF retrains).
    pub index_read_ms: u64,
    pub index_project_ms: u64,
    pub index_insert_ms: u64,
    pub candidate_search_ms: u64,
    pub verify_db_read_ms: u64,
    pub verify_alignment_ms: u64,
    pub relation_write_ms: u64,
    pub reconcile_ms: u64,
    pub shared_opening_ms: u64,
}

/// Inputs of a pass.
pub struct PassConfig<'a> {
    pub model_id: &'a str,
    pub embedding_dims: usize,
    pub projection: &'a Projection,
    pub overrides: EvalOverrides,
    pub now: fn() -> i64,
}

fn lock(db: &Mutex<Database>) -> std::sync::MutexGuard<'_, Database> {
    db.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Deduplicated, capped route L candidate set (pair order, so the cap does not depend on discovery).
#[cfg(test)]
#[must_use]
fn learned_candidate_set(candidates: Vec<Candidate>, route_cap: usize) -> CandidateSet {
    candidate_set(candidates, Vec::new(), route_cap, 0)
}

fn candidate_set(
    mut candidates: Vec<Candidate>,
    audio: Vec<Candidate>,
    learned_cap: usize,
    audio_cap: usize,
) -> CandidateSet {
    candidates.extend(audio);
    candidates = candidates
        .into_iter()
        .filter_map(Candidate::canonical)
        .collect();
    // Duplicates of a pair within a route keep their best score (and its offset hint), not the
    // first one found.
    candidates.sort_by(|left, right| {
        (left.route, left.a, left.b)
            .cmp(&(right.route, right.a, right.b))
            .then_with(|| {
                right
                    .score
                    .unwrap_or(f32::NEG_INFINITY)
                    .total_cmp(&left.score.unwrap_or(f32::NEG_INFINITY))
            })
    });
    candidates.dedup_by_key(|c| (c.route, c.a, c.b));
    candidates.sort_by(|left, right| {
        left.route
            .cmp(&right.route)
            .then_with(|| {
                right
                    .score
                    .unwrap_or(f32::NEG_INFINITY)
                    .total_cmp(&left.score.unwrap_or(f32::NEG_INFINITY))
            })
            .then_with(|| (left.a, left.b).cmp(&(right.a, right.b)))
    });
    let mut union = CandidateUnion::new(
        RouteCaps::uncapped()
            .with_cap(Route::Learned, learned_cap)
            .with_cap(Route::Audio, audio_cap),
    );
    union.extend(candidates);
    union.finish()
}

fn load_sequence(
    db: &Mutex<Database>,
    model_id: &str,
    file: FileId,
) -> Result<Option<Arc<LearnedSequence>>> {
    let row = LearnedEmbeddingsRepo::new(lock(db).conn()).get(file, model_id)?;
    Ok(row.map(|row| {
        Arc::new(LearnedSequence::from_int8(
            &row.blob,
            row.dims as usize,
            row.scale,
            row.phashes,
        ))
    }))
}

/// Stored sequences of `files` read in one locked batch (decoded outside the lock); a file
/// without a DONE row maps to `None`.
fn load_sequences(
    db: &Mutex<Database>,
    model_id: &str,
    files: &[FileId],
) -> Result<HashMap<FileId, Option<Arc<LearnedSequence>>>> {
    let rows = LearnedEmbeddingsRepo::new(lock(db).conn()).get_by_ids(files, model_id)?;
    let mut out: HashMap<FileId, Option<Arc<LearnedSequence>>> =
        files.iter().map(|&f| (f, None)).collect();
    out.extend(
        rows.into_par_iter()
            .map(|row| {
                let seq = LearnedSequence::from_int8(
                    &row.blob,
                    row.dims as usize,
                    row.scale,
                    row.phashes,
                );
                (row.file_id, Some(Arc::new(seq)))
            })
            .collect::<Vec<_>>(),
    );
    Ok(out)
}

#[derive(Default)]
struct VerifyAudio {
    tracks: HashMap<FileId, AudioFingerprint>,
    silent: HashSet<FileId>,
}

impl VerifyAudio {
    fn both_silent(&self, a: FileId, b: FileId) -> bool {
        self.silent.contains(&a) && self.silent.contains(&b)
    }
}

type VerifyChunkData = (
    HashMap<FileId, LearnedSequence>,
    VerifyAudio,
    HashMap<FileId, f64>,
);

/// Reads the embeddings, audio signals, and aspect ratios needed for one verification chunk in a
/// single locked DB batch, then decodes the BLOBs outside the DB mutex (matching `load_sequences`).
fn load_verify_chunk(
    db: &Mutex<Database>,
    model_id: &str,
    files: &[FileId],
) -> Result<VerifyChunkData> {
    let (embedding_rows, signal_rows, preview_rows) = {
        let guard = lock(db);
        let embeddings = LearnedEmbeddingsRepo::new(guard.conn()).get_by_ids(files, model_id)?;
        let signals = FingerprintSignalsRepo::new(guard.conn()).get_by_ids(files)?;
        let previews =
            dupesift_db::repo::FilesRepo::new(guard.conn()).list_active_previews_by_ids(files)?;
        (embeddings, signals, previews)
    };
    let sequences = embedding_rows
        .into_par_iter()
        .map(|row| {
            (
                row.file_id,
                LearnedSequence::from_int8(&row.blob, row.dims as usize, row.scale, row.phashes),
            )
        })
        .collect();
    let decoded = signal_rows
        .into_par_iter()
        .filter_map(|signal| {
            let fingerprint = signal
                .audio_fingerprint
                .as_deref()
                .and_then(AudioSidecar::decode)?;
            Some((signal.file_id, fingerprint))
        })
        .collect::<Vec<_>>();
    let mut audio = VerifyAudio::default();
    for (id, sidecar) in decoded {
        match sidecar {
            AudioSidecar::Unavailable => {}
            AudioSidecar::Silent => {
                audio.silent.insert(id);
            }
            AudioSidecar::Analyzed(track) => {
                audio.tracks.insert(id, track);
            }
        }
    }
    let ratios = preview_rows
        .into_iter()
        .filter_map(|f| {
            let r = f.resolution?;
            (r.width > 0 && r.height > 0).then(|| (f.id, f64::from(r.width) / f64::from(r.height)))
        })
        .collect();
    Ok((sequences, audio, ratios))
}

fn audio_evidence_from_map(
    audio: &HashMap<FileId, AudioFingerprint>,
    a: FileId,
    b: FileId,
    hint: Option<i64>,
) -> Option<AudioEvidence> {
    let (Some(a_fingerprint), Some(b_fingerprint)) = (audio.get(&a), audio.get(&b)) else {
        return None;
    };
    let hint = hint.or_else(|| {
        route_candidates(&[(a, a_fingerprint.clone()), (b, b_fingerprint.clone())])
            .into_iter()
            .find(|candidate| (candidate.a, candidate.b) == (a, b))
            .and_then(|candidate| candidate.offset_hint_ms)
    });
    strong_alignment(a_fingerprint, b_fingerprint, hint)
}

fn add_elapsed_nanos(total: &AtomicU64, started: Instant) {
    total.fetch_add(
        u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX),
        Ordering::Relaxed,
    );
}

fn nanos_to_ms(nanos: u64) -> u64 {
    nanos / 1_000_000
}

fn verify_pair_preloaded(
    sequences: &HashMap<FileId, LearnedSequence>,
    audio: &VerifyAudio,
    ratios: &HashMap<FileId, f64>,
    version: &str,
    (a, b): (FileId, FileId),
    hint: Option<i64>,
    cancelled: &dyn Fn() -> bool,
) -> Option<(LearnedRelation, Option<VerifyFailure>)> {
    let (sa, sb) = (sequences.get(&a)?, sequences.get(&b)?);
    let mut decision = verify_edit_audio((a, sa), (b, sb), &audio.tracks, ratios, hint, cancelled)?;
    refine_alignment((a, sa), (b, sb), audio, hint, &mut decision);
    Some((learned_relation(a, b, version, &decision), decision.failure))
}

fn verify_edit_audio(
    (a, sa): (FileId, &LearnedSequence),
    (b, sb): (FileId, &LearnedSequence),
    audio: &HashMap<FileId, AudioFingerprint>,
    ratios: &HashMap<FileId, f64>,
    hint: Option<i64>,
    cancelled: &dyn Fn() -> bool,
) -> Option<dupesift_matcher::learned_verify::LearnedDecision> {
    let audio_ev = audio_evidence_from_map(audio, a, b, hint);
    let verify = |audio, sample, boost| {
        decide_pair_with_thresholds_cancellable(
            a,
            sa,
            b,
            sb,
            hint,
            false,
            audio,
            sample,
            boost,
            DIFF_THRESHOLD,
            cancelled,
        )
    };
    let mut decision = verify(
        audio_ev.as_ref(),
        SAMPLE_THRESHOLD,
        AUDIO_BOOST_SAMPLE_THRESHOLD,
    )?;
    // Independently aligned audio blocks can survive both a severe crop and
    // scene permutations. Keep the visual alignment and static veto mandatory.
    if !decision.vetoed {
        match edit_audio(audio.get(&a), audio.get(&b)) {
            EditAudio::Minority
                if decision
                    .matched
                    .as_ref()
                    .is_some_and(|m| m.alignment.coverage_x1000 < 400) =>
            {
                decision.vetoed = true;
            }
            EditAudio::Insufficient => {
                decision.vetoed = decision.matched.as_ref().is_some_and(|hit| {
                    dupesift_matcher::audio_gate::rejects_one_sided_edit(
                        hit,
                        (a, sa, audio.get(&a)),
                        (b, sb, audio.get(&b)),
                    )
                });
                if decision.vetoed {
                    decision.failure = Some(VerifyFailure::ReverseSupport);
                }
            }
            // A common dub can cover unrelated videos. Relax visual evidence
            // only for a substantial aspect change consistent with cropping.
            EditAudio::Widespread
                if decision.matched.is_none()
                    && ratios
                        .get(&a)
                        .zip(ratios.get(&b))
                        .is_some_and(|(&x, &y)| x.max(y) >= 1.10 * x.min(y)) =>
            {
                decision = verify(None, 0.55, 0.55)?;
            }
            _ => {}
        }
    }
    Some(decision)
}

fn refine_alignment(
    (a, sa): (FileId, &LearnedSequence),
    (b, sb): (FileId, &LearnedSequence),
    inputs: &VerifyAudio,
    hint: Option<i64>,
    decision: &mut dupesift_matcher::learned_verify::LearnedDecision,
) {
    let audio = &inputs.tracks;
    if !decision.vetoed
        && let Some(m) = decision.matched.as_ref()
    {
        let (clip_seq, source_seq, audio_clip, audio_source) = if m.clip == a {
            (sa, sb, audio.get(&a), audio.get(&b))
        } else {
            (sb, sa, audio.get(&b), audio.get(&a))
        };
        if dupesift_matcher::audio_gate::rejects_learned_alignment(
            clip_seq,
            source_seq,
            &m.alignment,
            audio_clip,
            audio_source,
            inputs.both_silent(a, b),
        ) {
            decision.vetoed = true;
        }
    }
    if decision.vetoed
        && decision
            .matched
            .as_ref()
            .is_some_and(|m| m.alignment.source_offset == 0 && m.alignment.coverage_x1000 >= 750)
        && dupesift_matcher::learned_verify::synchronized_changes(sa, sb)
    {
        decision.vetoed = false;
    }
    if !decision.accepted()
        && let Some(hit) = recurrence::speed((a, sa), (b, sb))
            .or_else(|| recurrence::layout((a, sa), (b, sb), audio.get(&a)?, audio.get(&b)?))
    {
        decision.matched = Some(hit);
        decision.vetoed = false;
    }
    recurrence::refine_leader((a, sa), (b, sb), decision);
    if decision.matched.is_none() && !decision.vetoed {
        decision.matched = recurrence::changes::verify((a, sa), (b, sb), hint)
            .or_else(|| recurrence::short_insert((a, sa), (b, sb), audio.get(&a)?, audio.get(&b)?));
    }
    if decision.accepted()
        && let Some(hit) = &decision.matched
        && let Some((x, y)) = audio.get(&a).zip(audio.get(&b))
        && dupesift_matcher::audio_gate::rejects_partial_audio(
            x,
            y,
            &hit.alignment,
            Some(if hit.clip == a { (sa, sb) } else { (sb, sa) }),
        )
    {
        decision.vetoed = true;
    }
}

fn recover_inset(
    db: &Mutex<Database>,
    sequences: &HashMap<FileId, LearnedSequence>,
    audio: &HashMap<FileId, AudioFingerprint>,
    row: &mut LearnedRelation,
) -> Result<()> {
    use dupesift_fingerprint::format::decode_motion;
    use dupesift_matcher::recurrence::{inset, panel_candidate, panels};
    if row.matched && !row.veto_hit {
        return Ok(());
    }
    let (a, b) = (row.file_a, row.file_b);
    let (sa, sb) = (&sequences[&a], &sequences[&b]);
    let check_panels = !row.veto_hit && panel_candidate(sa.len(), sb.len());
    let check_inset = (21..=120).contains(&sa.len().min(sb.len()))
        && sa.len().abs_diff(sb.len()) <= 5
        && [-2_000, 2_000].into_iter().any(|hint| {
            audio_evidence_from_map(audio, a, b, Some(hint)).is_some_and(|ev| {
                ev.offset_ms.unsigned_abs() <= 5_200
                    && ev.compared >= 120
                    && ev.similarity_x1000 >= 850
            })
        });
    if !check_panels && !check_inset {
        return Ok(());
    }
    // Only two bounded blobs at a time. Release the DB before comparing motion.
    let (Some(x), Some(y)) = ({
        let guard = lock(db);
        let repo = dupesift_db::repo::FingerprintsRepo::new(guard.conn());
        (repo.get_active_partial(a)?, repo.get_active_partial(b)?)
    }) else {
        return Ok(());
    };
    let (left, right) = (decode_motion(&x)?, decode_motion(&y)?);
    let pip = if check_inset {
        inset((a, sa), (b, sb), &left, &right)
    } else {
        None
    };
    if let Some(hit) = pip.or_else(|| {
        if check_panels {
            panels((a, sa), (b, sb), &left, &right)
        } else {
            None
        }
    }) {
        *row = learned_relation(
            a,
            b,
            &row.version,
            &dupesift_matcher::learned_verify::LearnedDecision {
                matched: Some(hit),
                vetoed: false,
                failure: None,
            },
        );
    }
    Ok(())
}

fn learned_relation(
    a: FileId,
    b: FileId,
    version: &str,
    decision: &dupesift_matcher::learned_verify::LearnedDecision,
) -> LearnedRelation {
    let matched = decision.matched.as_ref();
    LearnedRelation {
        file_a: a,
        file_b: b,
        version: version.to_owned(),
        matched: matched.is_some(),
        veto_hit: decision.vetoed,
        clip_file: matched.map(|m| m.clip),
        score_x1000: matched.map_or(0, |m| {
            i32::try_from(m.alignment.coverage_x1000.min(1000)).unwrap_or(1000)
        }),
        explained_x1000: matched.map_or(0, |m| i32::try_from(m.explained_x1000).unwrap_or(1000)),
        span: matched.map(|m| PartialEdgeSpan {
            clip_start_ms: m.alignment.clip_start_ms,
            clip_end_ms: m.alignment.clip_end_ms,
            source_start_ms: m.alignment.start_ms,
            source_end_ms: m.alignment.end_ms,
            matched_scenes: m.alignment.matched_scenes,
            clip_scenes: m.alignment.clip_scenes,
        }),
    }
}

/// Nanoseconds spent in each part of [`build_index`].
#[derive(Debug, Default, Clone, Copy)]
struct IndexBuildTiming {
    read: u64,
    project: u64,
    insert: u64,
}

fn elapsed_nanos(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

struct PassIndexes {
    primary: Box<dyn WindowSearch>,
    short: Box<dyn WindowSearch>,
}

/// Builds the pass index over every DONE row, inserting in file-id order.
fn build_index(
    db: &Arc<Mutex<Database>>,
    cfg: &PassConfig<'_>,
    files: &[(FileId, i64)],
    cancelled: &(dyn Fn() -> bool + Sync),
    timing: &mut IndexBuildTiming,
    tracks: &mut Vec<(FileId, Vec<f32>)>,
) -> Result<PassIndexes> {
    let dims = cfg.projection.out_dims(cfg.embedding_dims);
    // Windows per file are known from the sample counts: pick the backend before loading.
    let windows = LearnedEmbeddingsRepo::new(lock(db).conn()).window_count(cfg.model_id)?;
    let mut index = new_index(cfg.overrides.backend(windows), dims);
    // At most eight short windows per primary window (11 samples).
    let mut short = new_index(cfg.overrides.backend(windows.saturating_mul(8)), dims);
    // `files` is in file-id order and each chunk comes back in file-id order, so insertion order is
    // unchanged; one query per chunk (vectors only, no pHashes) instead of one lock and query per file.
    for chunk in files.chunks(250) {
        if cancelled() {
            return Err(Error::Cancelled);
        }
        let ids: Vec<FileId> = chunk.iter().map(|&(file, _)| file).collect();
        let read_started = Instant::now();
        let rows = {
            let guard = lock(db);
            LearnedEmbeddingsRepo::new(guard.conn()).get_vectors_by_ids(&ids, cfg.model_id)?
        };
        timing.read += elapsed_nanos(read_started);
        // Each file's windows depend only on its own row, so they are projected in parallel; the
        // collect keeps row (file-id) order and the inserts stay sequential, so the index is the
        // same for any thread count.
        let project_started = Instant::now();
        let projected: Vec<_> = rows
            .par_iter()
            .filter_map(|row| {
                if row.dims as usize != cfg.embedding_dims {
                    tracing::warn!(
                        file_id = row.file_id.0,
                        dims = row.dims,
                        expected = cfg.embedding_dims,
                        "learned embedding has unexpected dims; skipped"
                    );
                    return None;
                }
                Some((
                    row.file_id,
                    window_vectors(&row.blob, cfg.embedding_dims, row.scale, cfg.projection),
                    short_windows(&row.blob, cfg.embedding_dims, row.scale, cfg.projection),
                    recurrence::changes::energy(&row.blob, cfg.embedding_dims, row.scale),
                ))
            })
            .collect();
        timing.project += elapsed_nanos(project_started);
        let insert_started = Instant::now();
        for (file, windows, brief, energy) in projected {
            index.insert(file, &windows);
            if !brief.is_empty() {
                short.insert(file, &brief);
            }
            tracks.push((file, energy));
        }
        timing.insert += elapsed_nanos(insert_started);
    }
    Ok(PassIndexes {
        primary: index,
        short,
    })
}

// A short anchor can recur in unrelated videos even when two files share
// a continuous majority of their content through the final sample.
fn dominant_suffix(span: &PartialEdgeSpan, source_samples: usize) -> bool {
    let count = span.matched_scenes;
    let ends_at = |first: u64, last: u64, samples: usize| {
        first >= 8_000
            && last.checked_add(1_000)
                == u64::try_from(samples)
                    .ok()
                    .and_then(|n| n.checked_mul(1_000))
            && last.checked_sub(first)
                == u64::try_from(count - 1)
                    .ok()
                    .and_then(|n| n.checked_mul(1_000))
    };
    count >= 32
        && count.saturating_mul(3) >= span.clip_scenes.saturating_mul(2)
        && count > source_samples / 2
        && ends_at(span.clip_start_ms, span.clip_end_ms, span.clip_scenes)
        && ends_at(span.source_start_ms, span.source_end_ms, source_samples)
}

/// Judges the relations of `chunk` (grouped by clip) with [`is_shared_opening_at`]. The clips are
/// read in one batch; other files are read on first use and kept for the rest of the chunk only,
/// which bounds memory to what one chunk touches. Returns the pairs to reject, in pair order.
fn judge_opening_chunk(
    db: &Mutex<Database>,
    cfg: &PassConfig<'_>,
    index: &dyn WindowSearch,
    chunk: &[(FileId, Vec<&LearnedRelation>)],
) -> Result<Vec<(FileId, FileId)>> {
    let clips: Vec<FileId> = chunk.iter().map(|(clip, _)| *clip).collect();
    let memo = Mutex::new(load_sequences(db, cfg.model_id, &clips)?);
    let read_error = std::sync::OnceLock::new();
    // Hit files are read on first use, not in a second batch: a batch read stalls every worker,
    // while single reads overlap other workers' index searches (batch: 6 threads 4.0-4.3 s
    // against 3.4-3.5 s, 11,224-file bench).
    let load = |f: FileId| -> Option<Arc<LearnedSequence>> {
        if let Some(seq) = memo.lock().unwrap_or_else(PoisonError::into_inner).get(&f) {
            return seq.clone();
        }
        let seq = load_sequence(db, cfg.model_id, f)
            .map_err(|err| {
                let _ = read_error.set(err);
            })
            .ok()?;
        memo.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(f, seq.clone());
        seq
    };
    let relations: Vec<&LearnedRelation> = chunk
        .iter()
        .flat_map(|(_, rels)| rels.iter().copied())
        .collect();
    // The judgement depends only on the clip and its anchor (the index and `load` are fixed for the
    // pass), and an opening is exactly the case where one clip matches many files over the same
    // segment, so each distinct (clip, anchor) runs the index search once.
    let keys: Vec<Option<(FileId, OpeningAnchor)>> = relations
        .par_iter()
        .map(|r| {
            let (clip, span) = (r.clip_file?, r.span.as_ref()?);
            let seq = load(clip)?;
            let first = usize::try_from(span.clip_start_ms / 1_000).ok()?;
            let last = usize::try_from(span.clip_end_ms / 1_000).ok()?;
            Some((clip, opening_anchor(&seq, first, last)?))
        })
        .collect();
    let mut distinct: Vec<(FileId, OpeningAnchor)> = keys.iter().flatten().copied().collect();
    distinct.sort_unstable();
    distinct.dedup();
    let shared: HashSet<(FileId, OpeningAnchor)> = distinct
        .par_iter()
        .copied()
        .filter(|&(clip, anchor)| {
            load(clip)
                .is_some_and(|seq| is_shared_opening_at(index, cfg.projection, &seq, anchor, &load))
        })
        .collect();
    tracing::debug!(
        relations = relations.len(),
        anchors = distinct.len(),
        shared = shared.len(),
        "shared-opening chunk judged"
    );
    let mut openings: Vec<(FileId, FileId)> = relations
        .iter()
        .zip(&keys)
        .filter(|(r, key)| {
            let Some((clip, anchor)) = **key else {
                return false;
            };
            if !shared.contains(&(clip, anchor)) {
                return false;
            }
            let source = if clip == r.file_a { r.file_b } else { r.file_a };
            !r.span.as_ref().is_some_and(|span| {
                span.matched_scenes >= 32
                    && load(source).is_some_and(|seq| dominant_suffix(span, seq.len()))
            })
        })
        .map(|(r, _)| (r.file_a, r.file_b))
        .collect();
    if let Some(err) = read_error.into_inner() {
        return Err(err);
    }
    openings.sort_unstable();
    Ok(openings)
}

// One hop through a shared match proposes a pair, never proves one. Skip hubs
// rather than running a quadratic join on a popular intro or a large copy set.
fn panel_neighbors(
    edges: impl IntoIterator<Item = (FileId, FileId)>,
    dirty: &[FileId],
) -> std::collections::BTreeSet<(FileId, FileId)> {
    const MAX_PEERS: usize = 16;
    let dirty: HashSet<_> = dirty.iter().copied().collect();
    let mut peers: BTreeMap<FileId, Vec<FileId>> = BTreeMap::new();
    for (a, b) in edges {
        for (pivot, file) in [(a, b), (b, a)] {
            let group = peers.entry(pivot).or_default();
            if group.len() <= MAX_PEERS {
                group.push(file);
            }
        }
    }
    let mut out = std::collections::BTreeSet::new();
    for (pivot, group) in peers {
        if group.len() > MAX_PEERS {
            continue;
        }
        for (index, &a) in group.iter().enumerate() {
            for &b in &group[index + 1..] {
                if dirty.contains(&pivot) || dirty.contains(&a) || dirty.contains(&b) {
                    out.insert((a.min(b), a.max(b)));
                }
            }
        }
    }
    out
}

fn recover_panel_neighbors(
    db: &Mutex<Database>,
    model: &str,
    version: &str,
    relations: &[LearnedRelation],
    dirty: &[FileId],
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(usize, Vec<LearnedRelation>)> {
    use dupesift_fingerprint::format::decode_motion;
    use dupesift_matcher::recurrence::{neighbor_panels, panel_candidate};
    let edges = relations.iter().filter_map(|r| {
        let n = r.span.as_ref()?.clip_scenes;
        panel_candidate(n, n).then_some((r.file_a, r.file_b))
    });
    let mut pairs = Vec::new();
    for (a, b) in panel_neighbors(edges, dirty) {
        if cancelled() {
            return Err(Error::Cancelled);
        }
        // Preserve negative results and vetoes. Accepted pairs are already sorted.
        if relations
            .binary_search_by_key(&(a, b), |r| (r.file_a, r.file_b))
            .is_err()
            && LearnedRelationsRepo::new(lock(db).conn())
                .get(a, b)?
                .is_none()
        {
            pairs.push((a, b));
        }
    }
    let mut found = Vec::new();
    let mut checked = 0;
    for chunk in pairs.chunks(VERIFY_CHUNK) {
        if cancelled() {
            return Err(Error::Cancelled);
        }
        let mut files: Vec<_> = chunk.iter().flat_map(|&(a, b)| [a, b]).collect();
        files.sort_unstable();
        files.dedup();
        let seq = load_sequences(db, model, &files)?;
        let rows = chunk
            .par_iter()
            .map(|&(a, b)| -> Result<Option<LearnedRelation>> {
                if cancelled() {
                    return Err(Error::Cancelled);
                }
                let (Some(x), Some(y)) = (&seq[&a], &seq[&b]) else {
                    return Ok(None);
                };
                if !panel_candidate(x.len(), y.len()) {
                    return Ok(None);
                }
                let (Some(left), Some(right)) = ({
                    let guard = lock(db);
                    let repo = dupesift_db::repo::FingerprintsRepo::new(guard.conn());
                    (repo.get_active_partial(a)?, repo.get_active_partial(b)?)
                }) else {
                    return Ok(None);
                };
                let hit = neighbor_panels(
                    (a, x),
                    (b, y),
                    &decode_motion(&left)?,
                    &decode_motion(&right)?,
                );
                Ok(hit.map(|m| {
                    learned_relation(
                        a,
                        b,
                        version,
                        &dupesift_matcher::learned_verify::LearnedDecision {
                            matched: Some(m),
                            vetoed: false,
                            failure: None,
                        },
                    )
                }))
            })
            .collect::<Result<Vec<_>>>()?;
        checked += chunk.len();
        found.extend(rows.into_iter().flatten());
    }
    Ok((checked, found))
}

/// Finds learned-only relations whose matched segment is a shared series opening or closing
/// ([`dupesift_matcher::learned_opening::is_shared_opening`]). Every such relation is judged in each pass that built the index (it holds
/// the whole library), not only the dirty files' ones, so a third episode added later also catches
/// the relation of the first two. Returns the pairs rejected.
fn shared_openings(
    db: &Arc<Mutex<Database>>,
    cfg: &PassConfig<'_>,
    relations: &[LearnedRelation],
    index: &dyn WindowSearch,
) -> Result<Vec<(FileId, FileId)>> {
    // Relations of one clip are judged in the same chunk so the clip is read once (35,000
    // relations of an 11,224-file library had 7,545 clips), and a chunk shares what it reads.
    // Reading every sequence alone under the connection mutex had serialized the parallel judging.
    let mut by_clip: BTreeMap<FileId, Vec<&LearnedRelation>> = BTreeMap::new();
    for r in relations {
        if let (Some(clip), Some(_)) = (r.clip_file, r.span.as_ref()) {
            by_clip.entry(clip).or_default().push(r);
        }
    }
    let mut openings: Vec<(FileId, FileId)> = Vec::new();
    let mut chunk: Vec<(FileId, Vec<&LearnedRelation>)> = Vec::new();
    let mut chunk_relations = 0usize;
    for (clip, rels) in by_clip {
        chunk_relations += rels.len();
        chunk.push((clip, rels));
        if chunk_relations >= OPENING_CHUNK {
            openings.extend(judge_opening_chunk(db, cfg, index, &chunk)?);
            chunk.clear();
            chunk_relations = 0;
        }
    }
    if !chunk.is_empty() {
        openings.extend(judge_opening_chunk(db, cfg, index, &chunk)?);
    }
    Ok(openings)
}

/// The error of a pass cancelled during verification. When rows were already stored, the grade
/// evidence and learned groups are reconciled first so no row keeps an empty grade; nothing is marked
/// verified. A reconcile failure is logged and the next pass reconciles again.
fn cancel_after_upserts(db: &Arc<Mutex<Database>>, upserted_any: bool) -> Error {
    if upserted_any {
        let guard = lock(db);
        if let Err(error) = LearnedRelationsRepo::new(guard.conn()).reconcile_evidence() {
            tracing::warn!(%error, "precise scan reconcile after a cancelled pass failed");
        }
    }
    Error::Cancelled
}

fn reconcile_counting_bump(
    conn: &rusqlite::Connection,
    now: i64,
    self_bumps: &mut u64,
) -> Result<ReconcileOutcome> {
    let meta = SystemMetadataRepo::new(conn);
    let before = meta.groups_revision()?;
    let outcome = LearnedRelationsRepo::new(conn).reconcile(now)?;
    let after = meta.groups_revision()?;
    *self_bumps = self_bumps.saturating_add(after.saturating_sub(before));
    Ok(outcome)
}

/// One pass. `Ok(None)` when there was nothing to verify (the reconcile still ran when
/// `reconcile_anyway`). `Err(Cancelled)` leaves the dirty files dirty.
pub fn run_pass(
    db: &Arc<Mutex<Database>>,
    cfg: &PassConfig<'_>,
    reconcile_anyway: bool,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Option<PassOutcome>> {
    run_pass_with_revision_bumps(db, cfg, reconcile_anyway, cancelled)
        .map(|(outcome, _bumps)| outcome)
}

const ROUTING_HISTORY: &str = "learned_routing_history";

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct RoutingHistory {
    files: usize,
    hot: std::collections::BTreeSet<(u16, u16)>,
}

/// Runs one pass and also reports how many `groups_revision` increments its own `reconcile` calls
/// performed, so callers tracking `groups_revision` do not re-trigger on their own reconcile bump.
#[allow(clippy::too_many_lines)]
pub(super) fn run_pass_with_revision_bumps(
    db: &Arc<Mutex<Database>>,
    cfg: &PassConfig<'_>,
    reconcile_anyway: bool,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(Option<PassOutcome>, u64)> {
    let mut self_bumps = 0u64;
    let threshold = cfg.overrides.level1_params(0).threshold;
    let version = relation_version(cfg.model_id, cfg.projection, threshold);
    let (markers, dirty, cold, removed, mut history) = {
        let guard = lock(db);
        let repo = LearnedRelationsRepo::new(guard.conn());
        let removed = repo.delete_other_versions(&version)?;
        let dirty = repo.dirty_files(cfg.model_id, &version)?;
        let markers: Vec<(FileId, i64)> = LearnedEmbeddingsRepo::new(guard.conn())
            .done_markers(cfg.model_id)?
            .into_iter()
            .map(|m| (m.file_id, m.created_at))
            .collect();
        let cold = !repo.any_verified(&version)?;
        let history: RoutingHistory = SystemMetadataRepo::new(guard.conn())
            .get(ROUTING_HISTORY)?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        (markers, dirty, cold, removed, history)
    };
    // New files cannot remove a witness. Count only unchanged files so a
    // replacement or a simultaneous addition cannot mask a departure.
    let lost_witness = markers.len().saturating_sub(dirty.len()) < history.files;
    let rebuild_index = !dirty.is_empty() || lost_witness;
    if removed > 0 {
        tracing::info!(removed, %version, "precise scan relation version changed; re-verifying");
    }
    let pending_phash = {
        let guard = lock(db);
        LearnedRelationsRepo::new(guard.conn())
            .phash_pairs_without_result(cfg.model_id, 1)?
            .len()
    };
    if !rebuild_index && pending_phash == 0 && removed == 0 {
        if reconcile_anyway {
            let guard = lock(db);
            reconcile_counting_bump(guard.conn(), (cfg.now)(), &mut self_bumps)?;
        }
        return Ok((None, self_bumps));
    }

    let mut outcome = PassOutcome {
        version: version.clone(),
        cold,
        dirty_files: dirty.len(),
        ..PassOutcome::default()
    };
    let mut candidates = CandidateSet::default();
    let dirty_set = dirty
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    // Kept until the end of the pass for the shared-opening check.
    let mut pass_index: Option<Box<dyn WindowSearch>> = None;
    let pass_started = Instant::now();
    if rebuild_index {
        let index_started = Instant::now();
        let mut timing = IndexBuildTiming::default();
        let mut tracks = Vec::new();
        let PassIndexes {
            primary: index,
            short,
        } = build_index(db, cfg, &markers, cancelled, &mut timing, &mut tracks)?;
        outcome.index_build_ms =
            u64::try_from(index_started.elapsed().as_millis()).unwrap_or(u64::MAX);
        outcome.index_read_ms = nanos_to_ms(timing.read);
        outcome.index_project_ms = nanos_to_ms(timing.project);
        outcome.index_insert_ms = nanos_to_ms(timing.insert);
        let params = cfg.overrides.level1_params(index.file_count());
        outcome.backend = Some(index.backend());
        outcome.indexed_files = index.file_count();
        let candidate_started = Instant::now();
        let search = |index: &dyn WindowSearch| -> Vec<Candidate> {
            if cold {
                index.all_candidates(&params, cancelled)
            } else {
                dirty
                    .par_iter()
                    .flat_map_iter(|&f| {
                        if cancelled() {
                            Vec::new()
                        } else {
                            index.candidates_for(f, &params)
                        }
                    })
                    .collect()
            }
        };
        let mut learned = search(index.as_ref());
        // Fill unused route capacity without replacing primary scores or
        // passing one-second window positions as four-second offset hints.
        learned.extend(search(short.as_ref()).into_iter().map(|mut hit| {
            hit.offset_hint_ms = None;
            hit.score = None;
            hit
        }));
        drop(short);
        if cancelled() {
            return Err(Error::Cancelled);
        }
        pass_index = Some(index);
        let mut audio_files = {
            let guard = lock(db);
            FingerprintSignalsRepo::new(guard.conn())
                .get_by_ids(&markers.iter().map(|(file, _)| *file).collect::<Vec<_>>())?
        }
        .into_iter()
        .filter_map(|signal| {
            let fingerprint = signal
                .audio_fingerprint
                .as_deref()
                .and_then(AudioFingerprint::decode)?;
            Some((signal.file_id, fingerprint))
        })
        .collect::<Vec<_>>();
        audio_files.sort_by_key(|(file, _)| *file);
        let (changes, hot) =
            recurrence::changes::candidates_with_history(&tracks, &dirty_set, &history.hot);
        learned.extend(changes);
        history = RoutingHistory {
            files: markers.len(),
            hot,
        };
        drop(tracks);
        // Incremental passes vote only the pairs of the dirty files (same candidates as filtering
        // the whole-library route).
        let audio = if cold {
            route_candidates(&audio_files)
        } else {
            route_candidates_touching(&audio_files, &dirty_set)
        };
        candidates = candidate_set(
            learned,
            audio,
            params.route_cap,
            outcome
                .indexed_files
                .saturating_mul(AUDIO_ROUTE_CAP_PER_FILE)
                .max(AUDIO_ROUTE_CAP_MIN),
        );
        outcome.candidate_search_ms =
            u64::try_from(candidate_started.elapsed().as_millis()).unwrap_or(u64::MAX);
        // One write transaction for every dirty file instead of one autocommit per file.
        let mut guard = lock(db);
        guard.transaction(|conn| {
            let repo = LearnedRelationsRepo::new(conn);
            for &f in &dirty {
                repo.delete_for_file(f)?;
            }
            Ok(())
        })?;
    }
    outcome.candidates = candidates.len();
    let phash_pairs = {
        let guard = lock(db);
        LearnedRelationsRepo::new(guard.conn())
            .phash_pairs_without_result(cfg.model_id, PHASH_EVIDENCE_PER_PASS)?
    };
    outcome.phash_pairs = phash_pairs.len();
    let mut work: BTreeMap<(FileId, FileId), Option<i64>> = candidates
        .pairs()
        .iter()
        .map(|&p| (p, candidates.offset_hint_ms(p)))
        .collect();
    for pair in phash_pairs {
        work.entry(pair).or_insert(None);
    }
    if lost_witness && !cold {
        for pair in LearnedRelationsRepo::new(lock(db).conn()).vetoed_matches(&version)? {
            work.entry(pair).or_insert(None);
        }
    }
    // Count unrouted pairs without enumerating the Cartesian product. Incremental
    // searches only consider pairs touching a dirty file. Exclude clean retries.
    let clean = if cold {
        0
    } else {
        markers.len().saturating_sub(dirty_set.len())
    };
    let pairs = |n: usize| n as u64 * n.saturating_sub(1) as u64 / 2;
    let routed = work
        .keys()
        .filter(|(a, b)| cold || dirty_set.contains(a) || dirty_set.contains(b))
        .count();
    let no_candidate = (pairs(markers.len()) - pairs(clean)).saturating_sub(routed as u64);
    let mut failures = BTreeMap::<VerifyFailure, usize>::new();
    let work: Vec<((FileId, FileId), Option<i64>)> = work.into_iter().collect();
    let mut upserted_any = false;
    let verify_db_read_nanos = AtomicU64::new(0);
    let verify_alignment_nanos = AtomicU64::new(0);
    for chunk in work.chunks(VERIFY_CHUNK) {
        if cancelled() {
            return Err(cancel_after_upserts(db, upserted_any));
        }
        let files: Vec<FileId> = chunk.iter().flat_map(|&((a, b), _)| [a, b]).collect();
        let read_started = Instant::now();
        let (sequences, audio, ratios) = load_verify_chunk(db, cfg.model_id, &files)?;
        add_elapsed_nanos(&verify_db_read_nanos, read_started);
        // Latch even a transient cancellation across all workers. A missing
        // sequence also returns None, so flattening alone cannot signal a stop.
        let interrupted = std::sync::atomic::AtomicBool::new(false);
        let stop = || {
            if interrupted.load(Ordering::Relaxed) || cancelled() {
                interrupted.store(true, Ordering::Relaxed);
                return true;
            }
            false
        };
        let (mut rows, reasons): (Vec<LearnedRelation>, Vec<_>) = chunk
            .par_iter()
            .map(|&(pair, hint)| {
                let started = Instant::now();
                let row = verify_pair_preloaded(
                    &sequences, &audio, &ratios, &version, pair, hint, &stop,
                )?;
                add_elapsed_nanos(&verify_alignment_nanos, started);
                Some(row)
            })
            .flatten()
            .unzip();
        if interrupted.load(Ordering::Relaxed) {
            return Err(cancel_after_upserts(db, upserted_any));
        }
        for reason in reasons.into_iter().flatten() {
            *failures.entry(reason).or_default() += 1;
        }
        for row in &mut rows {
            if cancelled() {
                return Err(cancel_after_upserts(db, upserted_any));
            }
            recover_inset(db, &sequences, &audio.tracks, row)?;
        }
        // The same backdrop can also dominate the learned embedding. Only
        // read visual evidence for otherwise accepted silent pairs in this chunk.
        let mut silent = Vec::new();
        let mut short = Vec::new();
        for row in &rows {
            let pair = [row.file_a, row.file_b];
            if row.matched && !row.veto_hit && audio.both_silent(row.file_a, row.file_b) {
                if pair
                    .iter()
                    .all(|id| (21..=60).contains(&sequences[id].len()))
                {
                    silent.extend(pair);
                } else if pair.iter().all(|id| sequences[id].len() <= 20) {
                    short.extend(pair);
                }
            }
        }
        if !silent.is_empty() || !short.is_empty() {
            silent.sort_unstable();
            silent.dedup();
            let mut panels = dupesift_matcher::audio_gate::SilentPanels::load(&lock(db), &silent)?;
            panels.load_short(&lock(db), &short)?;
            for row in &mut rows {
                if row.matched && panels.rejects(row.file_a, row.file_b) {
                    row.veto_hit = true;
                }
            }
        }
        let mut guard = lock(db);
        let now = (cfg.now)();
        let write_started = Instant::now();
        guard.transaction(|conn| {
            let repo = LearnedRelationsRepo::new(conn);
            for row in &rows {
                repo.upsert(row, now)?;
            }
            Ok(())
        })?;
        outcome.relation_write_ms +=
            u64::try_from(write_started.elapsed().as_millis()).unwrap_or(u64::MAX);
        upserted_any = true;
        outcome.verified += rows.len();
        outcome.matched += rows.iter().filter(|r| r.matched).count();
        outcome.veto_hits += rows.iter().filter(|r| r.veto_hit).count();
    }
    if cancelled() {
        return Err(cancel_after_upserts(db, upserted_any));
    }
    // Opening judgement needs current pHash evidence. Publish groups only
    // in the transaction that applies its vetoes and marks files verified.
    let created: BTreeMap<FileId, i64> = markers.into_iter().collect();
    let now = (cfg.now)();
    let reconcile_started = Instant::now();
    if pass_index.is_some() {
        lock(db).transaction(|conn| {
            let meta = SystemMetadataRepo::new(conn);
            let before = meta.groups_revision()?;
            LearnedRelationsRepo::new(conn).reconcile_evidence()?;
            self_bumps += meta.groups_revision()?.saturating_sub(before);
            Ok(())
        })?;
    }
    outcome.reconcile_ms =
        u64::try_from(reconcile_started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut recovered = Vec::new();
    let mut openings = Vec::new();
    if let Some(index) = pass_index.as_deref() {
        let mut relations =
            LearnedRelationsRepo::new(lock(db).conn()).learned_only_accepted(&version)?;
        let started = Instant::now();
        let (checked, added) =
            recover_panel_neighbors(db, cfg.model_id, &version, &relations, &dirty, cancelled)?;
        add_elapsed_nanos(&verify_alignment_nanos, started);
        outcome.candidates += checked;
        outcome.verified += checked;
        outcome.matched += added.len();
        tracing::debug!(
            checked,
            added = added.len(),
            elapsed_ms = started.elapsed().as_millis(),
            "panel neighbour verification"
        );
        let prior = relations.len();
        relations.extend(added);
        let opening_started = Instant::now();
        openings = shared_openings(db, cfg, &relations, index)?;
        outcome.shared_openings = openings.len();
        recovered = relations.split_off(prior);
        outcome.shared_opening_ms =
            u64::try_from(opening_started.elapsed().as_millis()).unwrap_or(u64::MAX);
    }
    if cancelled() {
        return Err(Error::Cancelled);
    }
    let mut guard = lock(db);
    let reconcile_started = Instant::now();
    outcome.reconcile = guard.transaction(|conn| {
        let repo = LearnedRelationsRepo::new(conn);
        for row in &recovered {
            repo.upsert(row, now)?;
        }
        for &(a, b) in &openings {
            repo.reject(a, b)?;
        }
        if rebuild_index {
            let encoded =
                serde_json::to_string(&history).map_err(|e| Error::Serialization(e.to_string()))?;
            SystemMetadataRepo::new(conn).set(ROUTING_HISTORY, &encoded)?;
        }
        for f in &dirty {
            if let Some(&at) = created.get(f) {
                repo.mark_verified(*f, &version, at)?;
            }
        }
        reconcile_counting_bump(conn, now, &mut self_bumps)
    })?;
    outcome.reconcile_ms +=
        u64::try_from(reconcile_started.elapsed().as_millis()).unwrap_or(u64::MAX);
    outcome.verify_db_read_ms = nanos_to_ms(verify_db_read_nanos.load(Ordering::Relaxed));
    outcome.verify_alignment_ms = nanos_to_ms(verify_alignment_nanos.load(Ordering::Relaxed));
    let count = |reason| failures.get(&reason).copied().unwrap_or_default();
    tracing::info!(
        work_pairs = work.len(),
        no_candidate,
        no_bucket = count(VerifyFailure::NoBucket),
        alignment_failed = count(VerifyFailure::Alignment),
        acceptance_failed = count(VerifyFailure::Acceptance),
        reverse_failed = count(VerifyFailure::ReverseSupport),
        weak_prefix = count(VerifyFailure::WeakPrefix),
        intro_outro = count(VerifyFailure::IntroOutro),
        ordered_failed = count(VerifyFailure::Ordered),
        diff_veto = count(VerifyFailure::DiffVeto),
        short_motion = count(VerifyFailure::ShortMotion),
        invalid_input = count(VerifyFailure::InvalidInput),
        "level1 primary verification failures before recovery"
    );
    tracing::debug!(
        total_ms = u64::try_from(pass_started.elapsed().as_millis()).unwrap_or(u64::MAX),
        index_build_ms = outcome.index_build_ms,
        index_read_ms = outcome.index_read_ms,
        index_project_ms = outcome.index_project_ms,
        index_insert_ms = outcome.index_insert_ms,
        candidate_search_ms = outcome.candidate_search_ms,
        verify_db_read_ms = outcome.verify_db_read_ms,
        verify_alignment_ms = outcome.verify_alignment_ms,
        relation_write_ms = outcome.relation_write_ms,
        reconcile_ms = outcome.reconcile_ms,
        shared_opening_ms = outcome.shared_opening_ms,
        "precise pass timing breakdown"
    );
    // `precise_last_pass_finished_at` is recorded by the post stage after the pass returns (with the
    // live value it also sets in ThrottleControl), so the pass does not write it a second time.
    Ok((Some(outcome), self_bumps))
}

#[cfg(test)]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use dupesift_db::repo::{
        DuplicateGroupsRepo, Fingerprint, FingerprintsRepo, LearnedEmbedding, SourceVersion,
        TrustLevel,
    };
    use rusqlite::params;

    use super::*;
    use crate::precise::model::{EMBEDDING_DIMS, MODEL_ID};

    const D: usize = EMBEDDING_DIMS;

    #[test]
    fn short_internal_copy_requires_local_audio_and_motion() {
        let (a, b) = (FileId(1), FileId(2));
        let mut left = rows(101, 12);
        let mut right = rows(102, 12);
        right[2..6].clone_from_slice(&left[3..7]);
        let mut x = AudioFingerprint {
            duration_ms: 12000,
            words: (0u32..76).map(|i| i.wrapping_mul(0x9E37_79B9)).collect(),
            valid: vec![true; 76],
        };
        let mut y = x.clone();
        y.words.iter_mut().for_each(|w| *w = !*w);
        let check = |l: &[Vec<f32>], r: &[Vec<f32>], u: &AudioFingerprint, v: &AudioFingerprint| {
            let sequences = HashMap::from([
                (a, LearnedSequence::from_f32_rows(l, D)),
                (b, LearnedSequence::from_f32_rows(r, D)),
            ]);
            let audio = VerifyAudio {
                tracks: HashMap::from([(a, u.clone()), (b, v.clone())]),
                ..VerifyAudio::default()
            };
            verify_pair_preloaded(
                &sequences,
                &audio,
                &HashMap::new(),
                "test",
                (a, b),
                None,
                &|| false,
            )
            .unwrap()
            .0
        };
        assert!(!check(&left, &right, &x, &y).matched);
        y.words[16..28].copy_from_slice(&x.words[24..36]);
        let found = check(&left, &right, &x, &y);
        assert!(found.matched && !found.veto_hit);
        let span = found.span.unwrap();
        assert_eq!(
            (
                span.clip_start_ms.min(span.source_start_ms),
                span.clip_start_ms.max(span.source_start_ms)
            ),
            (2000, 3000)
        );
        assert!(check(&right, &left, &y, &x).matched);
        let mut truncated = y.clone();
        truncated.words.truncate(20);
        assert!(!check(&left, &right, &x, &truncated).matched);
        x.valid.fill(false);
        assert!(!check(&left, &right, &x, &y).matched);
        x.valid.fill(true);
        let still = left[3].clone();
        left[3..7].fill(still.clone());
        right[2..6].fill(still);
        assert!(!check(&left, &right, &x, &y).matched);
    }

    #[test]
    fn widespread_audio_rescues_weak_visual_copies_but_not_audio_alone() {
        let a = FileId(1);
        let b = FileId(2);
        let words: Vec<u32> = (0_u32..456).map(|i| i.wrapping_mul(0x9E37_79B9)).collect();
        let track = AudioFingerprint {
            duration_ms: dupesift_matcher::audio::word_ms(455) + 124,
            valid: vec![true; words.len()],
            words,
        };
        let audio = VerifyAudio {
            tracks: HashMap::from([(a, track.clone()), (b, track)]),
            ..VerifyAudio::default()
        };
        let samples = |cosine: f32| {
            let rows = vec![vec![cosine, (1.0 - cosine * cosine).sqrt()]; 60];
            LearnedSequence::from_f32_rows(&rows, 2)
        };
        let check = |similarity, tracks: &VerifyAudio| {
            let sequences = HashMap::from([(a, samples(1.0)), (b, samples(similarity))]);
            let ratios = HashMap::from([(a, 16.0 / 9.0), (b, 352.0 / 250.0)]);
            let same = HashMap::from([(a, 16.0 / 9.0), (b, 16.0 / 9.0)]);
            assert!(
                !verify_pair_preloaded(&sequences, tracks, &same, "test", (a, b), None, &|| false,)
                    .unwrap()
                    .0
                    .matched
            );
            verify_pair_preloaded(&sequences, tracks, &ratios, "test", (a, b), None, &|| false)
                .unwrap()
                .0
                .matched
        };
        assert!(!check(0.59, &VerifyAudio::default()));
        assert!(check(0.59, &audio));
        assert!(!check(0.1, &audio));
    }

    fn now() -> i64 {
        100
    }

    /// Per-second unit rows of `scene` (deterministic).
    fn rows(scene: u64, count: usize) -> Vec<Vec<f32>> {
        let mut state = scene.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..count)
            .map(|_| {
                let row: Vec<f32> = (0..D)
                    .map(|_| {
                        state ^= state << 13;
                        state ^= state >> 7;
                        state ^= state << 17;
                        (state >> 40) as f32 / (1u64 << 23) as f32 - 1.0
                    })
                    .collect();
                let norm = row.iter().map(|x| x * x).sum::<f32>().sqrt();
                row.into_iter().map(|x| x / norm).collect()
            })
            .collect()
    }

    fn blob(rows: &[Vec<f32>]) -> Vec<u8> {
        rows.iter()
            .flatten()
            .map(|x| ((x * 127.0).round().clamp(-127.0, 127.0) as i8) as u8)
            .collect()
    }

    fn add_file(
        conn: &rusqlite::Connection,
        name: &str,
        samples: &[Vec<f32>],
        created: i64,
    ) -> FileId {
        let hash = name.bytes().fold(vec![0u8; 32], |mut h, b| {
            h[usize::from(b) % 32] ^= b;
            h
        });
        conn.execute(
            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,content_hash,duration_ms) \
             VALUES(?1,?1,100,1,1,1,?2,60000)",
            params![name, hash],
        )
        .unwrap();
        let file_id = FileId(conn.last_insert_rowid());
        FingerprintsRepo::new(conn)
            .upsert(&Fingerprint {
                file_id,
                tier1_global: vec![1],
                tier2_temporal: None,
                format_version: 1,
                created_at: 1,
            })
            .unwrap();
        store(conn, file_id, samples, created);
        file_id
    }

    fn store(conn: &rusqlite::Connection, file_id: FileId, samples: &[Vec<f32>], created: i64) {
        let hash: Vec<u8> = conn
            .query_row(
                "SELECT content_hash FROM files WHERE id = ?1",
                [file_id.0],
                |r| r.get(0),
            )
            .unwrap();
        // Moving content: every sample has a distinct pHash.
        let phashes: Vec<u64> = (0..samples.len() as u64)
            .map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15))
            .collect();
        assert!(
            LearnedEmbeddingsRepo::new(conn)
                .store_done(
                    &LearnedEmbedding {
                        file_id,
                        model_id: MODEL_ID.into(),
                        content_hash: Some(hash),
                        sample_count: samples.len() as u32,
                        dims: D as u32,
                        scale: 1.0 / 127.0,
                        blob: blob(samples),
                        reused: 0,
                        phashes: Some(phashes),
                    },
                    SourceVersion {
                        size_bytes: 100,
                        mtime_ns: 1,
                    },
                    created,
                )
                .unwrap()
        );
    }

    fn add_audio_boost_pair(conn: &rusqlite::Connection, audio: Option<&[u8]>) -> (FileId, FileId) {
        let a_rows = vec![
            {
                let mut row = vec![0.0; D];
                row[0] = 1.0;
                row
            };
            40
        ];
        let b_rows = vec![
            {
                let mut row = vec![0.0; D];
                row[0] = 0.638;
                row[1] = (1.0_f32 - 0.638 * 0.638).sqrt();
                row
            };
            40
        ];
        let a = add_file(conn, "/s/audio-grade-a.mp4", &a_rows, 10);
        let b = add_file(conn, "/s/audio-grade-b.mp4", &b_rows, 10);
        let groups = DuplicateGroupsRepo::new(conn);
        let group = groups.create(TrustLevel::Possible, 1).unwrap();
        groups.add_member(group, a).unwrap();
        groups.add_member(group, b).unwrap();
        for file in [a, b] {
            FingerprintSignalsRepo::new(conn)
                .upsert(&dupesift_db::repo::FingerprintSignals {
                    file_id: file,
                    edge_hash: 0,
                    center_crop_phash: 0,
                    audio_fingerprint: audio.map(ToOwned::to_owned),
                })
                .unwrap();
        }
        (a, b)
    }

    fn cfg(projection: &Projection, overrides: EvalOverrides) -> PassConfig<'_> {
        PassConfig {
            model_id: MODEL_ID,
            embedding_dims: EMBEDDING_DIMS,
            projection,
            overrides,
            now,
        }
    }

    fn learned_groups(conn: &rusqlite::Connection) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM duplicate_groups WHERE origin = 'learned'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// a: 60 s; b: a noisy copy of a's seconds 10..50; c: unrelated.
    fn library(conn: &rusqlite::Connection) -> (FileId, FileId, FileId) {
        let a_rows = rows(1, 60);
        let b_rows: Vec<Vec<f32>> = a_rows[10..50]
            .iter()
            .zip(rows(7, 40))
            .map(|(r, n)| {
                let v: Vec<f32> = r.iter().zip(&n).map(|(x, y)| x + 0.3 * y).collect();
                let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                v.into_iter().map(|x| x / norm).collect()
            })
            .collect();
        let a = add_file(conn, "/s/a.mp4", &a_rows, 10);
        let b = add_file(conn, "/s/b.mp4", &b_rows, 10);
        let c = add_file(conn, "/s/c.mp4", &rows(3, 60), 10);
        (a, b, c)
    }

    /// A 30 s episode: a 16 s series opening shared by every episode, then 14 s of its own.
    fn opening_episode(conn: &rusqlite::Connection, n: u64) -> FileId {
        let mut samples = rows(50, 16);
        samples.extend(rows(60 + n, 14));
        add_file(conn, &format!("/s/ep{n}.mp4"), &samples, 10)
    }

    #[test]
    fn interior_four_second_copy_reaches_verification_cold_and_incremental() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let config = cfg(&Projection::Identity, EvalOverrides::default());
        let a = rows(71, 12);
        let mut b = rows(72, 12);
        b[2..6].clone_from_slice(&a[3..7]);
        let first = add_file(lock(&db).conn(), "/short/source.mp4", &a, 10);
        let second = add_file(lock(&db).conn(), "/short/edit.mp4", &b, 10);
        run_pass(&db, &config, false, &|| false).unwrap().unwrap();
        let checked = |id| {
            LearnedRelationsRepo::new(lock(&db).conn())
                .get(first, id)
                .unwrap()
                .is_some()
        };
        assert!(checked(second));
        let third = add_file(lock(&db).conn(), "/short/later.mp4", &b, 20);
        run_pass(&db, &config, false, &|| false).unwrap().unwrap();
        assert!(checked(third));
    }

    #[test]
    fn panel_neighbors_limit_hubs_and_only_expand_affected_triplets() {
        let [a, b, c, d] = [1, 2, 3, 4].map(FileId);
        let edges = [(a, b), (c, b), (d, c)];
        assert_eq!(panel_neighbors(edges, &[a]), [(a, c)].into());
        assert_eq!(panel_neighbors(edges, &[b]), [(a, c), (b, d)].into());
        assert!(panel_neighbors(edges, &[FileId(9)]).is_empty());
        assert!(panel_neighbors((2..=18).map(|i| (a, FileId(i))), &[a]).is_empty());
    }

    #[test]
    fn silent_panel_recovery_preserves_veto_and_recovers_unmatched_pairs() {
        use dupesift_fingerprint::{
            format,
            inset::MotionBuilder,
            tier2::{SceneHash, Tier2Fingerprint},
        };
        let db = Mutex::new(dupesift_db::open_in_memory().unwrap());
        let mut sequences = HashMap::new();
        let mut ids = Vec::new();
        for side in [96usize, 48] {
            let rows = vec![vec![1.0; D]; 40];
            let guard = lock(&db);
            let id = add_file(guard.conn(), &format!("/s/silent-{side}.mp4"), &rows, 10);
            sequences.insert(id, LearnedSequence::from_f32_rows(&rows, D));
            ids.push(id);
            let mut builder = MotionBuilder::default();
            for t in 0..40usize {
                let mut pixels = [0u8; 96 * 96];
                let cell = t * 7 % 16;
                for y in 0..side / 4 {
                    let p = (cell / 4 * (side / 4) + y) * 96 + cell % 4 * (side / 4);
                    pixels[p..p + side / 4].fill(200);
                }
                builder.push(u64::try_from(t).unwrap() * 1000, 96, 96, &pixels);
            }
            let fp = Tier2Fingerprint {
                scenes: vec![SceneHash {
                    timestamp_ms: 0,
                    phash: 123,
                }],
            };
            let base =
                format::encode_tier2_with_views(&fp, &[Default::default()], &[Default::default()])
                    .unwrap()
                    .0;
            FingerprintsRepo::new(guard.conn())
                .set_partial(id, &builder.append(base))
                .unwrap();
        }
        let mut row = learned_relation(
            ids[0],
            ids[1],
            "test",
            &dupesift_matcher::learned_verify::LearnedDecision {
                matched: None,
                vetoed: true,
                failure: None,
            },
        );
        let audio = HashMap::new();
        recover_inset(&db, &sequences, &audio, &mut row).unwrap();
        assert!(row.veto_hit);
        row.veto_hit = false;
        recover_inset(&db, &sequences, &audio, &mut row).unwrap();
        assert!(row.matched);
        assert_eq!(row.span.as_ref().unwrap().matched_scenes, 39);

        let links = [ids[0], ids[1]].map(|file_a| LearnedRelation {
            file_a,
            file_b: FileId(99),
            ..row.clone()
        });
        let recover =
            |stop: bool| recover_panel_neighbors(&db, MODEL_ID, "test", &links, &ids, &|| stop);
        assert!(matches!(recover(true), Err(Error::Cancelled)));
        assert_eq!(recover(false).unwrap(), (1, vec![row.clone()]));
        row.veto_hit = true;
        LearnedRelationsRepo::new(lock(&db).conn())
            .upsert(&row, 20)
            .unwrap();
        assert_eq!(recover(false).unwrap(), (0, Vec::new()));
    }

    #[test]
    fn inset_candidate_recovers_after_cancel_and_bad_blob_then_stays_clean() {
        use dupesift_fingerprint::{
            format,
            inset::MotionBuilder,
            tier2::{SceneHash, Tier2Fingerprint},
        };
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let projection = Projection::Identity;
        let config = cfg(&projection, EvalOverrides::default());
        let guard = lock(&db);
        let conn = guard.conn();
        let files = [0, 1].map(|i| {
            let mut row = vec![0.0; D];
            row[i] = 1.0;
            add_file(conn, &format!("/s/pane-{i}.mp4"), &vec![row; 40], 10)
        });
        let audio = AudioFingerprint {
            duration_ms: dupesift_matcher::audio::word_ms(319) + 124,
            valid: vec![true; 320],
            words: (0_u32..320).map(|i| i.wrapping_mul(0x9E37_79B9)).collect(),
        }
        .encode();
        let mut valid = Vec::new();
        for (index, file) in files.into_iter().enumerate() {
            conn.execute("INSERT INTO fingerprint_signals(file_id,edge_hash,center_crop_phash,audio_fingerprint) VALUES(?1,0,0,?2)",params![file.0,audio]).unwrap();
            let mut builder = MotionBuilder::default();
            for t in 0..40u64 {
                let mut pixels = [0u8; 96 * 96];
                let (side, origin, delay) = if index == 0 { (96, 0, 0) } else { (32, 61, 5) };
                let mut seed = t.saturating_sub(delay) + 1;
                for cell in 0..64 {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    for y in 0..side / 8 {
                        let start = (origin + cell / 8 * (side / 8) + y) * 96
                            + origin
                            + cell % 8 * (side / 8);
                        pixels[start..start + side / 8].fill(seed.to_le_bytes()[7]);
                    }
                }
                builder.push(t * 1000, 96, 96, &pixels);
            }
            let fp = Tier2Fingerprint {
                scenes: vec![SceneHash {
                    timestamp_ms: 0,
                    phash: 123,
                }],
            };
            let base =
                format::encode_tier2_with_views(&fp, &[Default::default()], &[Default::default()])
                    .unwrap()
                    .0;
            let blob = builder.append(base);
            assert!(blob.len() <= dupesift_fingerprint::tier2::TIER2_BUDGET_BYTES);
            FingerprintsRepo::new(conn)
                .set_partial(file, &blob)
                .unwrap();
            valid = blob;
        }
        FingerprintsRepo::new(conn)
            .set_partial(files[1], &valid[..valid.len() - 1])
            .unwrap();
        drop(guard);
        assert!(matches!(
            run_pass(&db, &config, false, &|| true),
            Err(Error::Cancelled)
        ));
        assert!(run_pass(&db, &config, false, &|| false).is_err());
        FingerprintsRepo::new(lock(&db).conn())
            .set_partial(files[1], &valid)
            .unwrap();
        let out = run_pass(&db, &config, false, &|| false).unwrap().unwrap();
        assert_eq!(out.matched, 1);
        assert!(run_pass(&db, &config, false, &|| false).unwrap().is_none());
    }

    #[test]
    fn audio_route_recovers_a_pair_below_the_strict_visual_threshold() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let a_rows = vec![
            {
                let mut row = vec![0.0; D];
                row[0] = 1.0;
                row
            };
            40
        ];
        let b_rows = vec![
            {
                let mut row = vec![0.0; D];
                row[0] = 0.638;
                row[1] = (1.0_f32 - 0.638 * 0.638).sqrt();
                row
            };
            40
        ];
        let conn = lock(&db);
        let a = add_file(conn.conn(), "/s/audio-a.mp4", &a_rows, 10);
        let b = add_file(conn.conn(), "/s/audio-b.mp4", &b_rows, 10);
        let words: Vec<u32> = (0_u32..96).map(|i| i.wrapping_mul(0x9E37_79B9)).collect();
        let audio = AudioFingerprint {
            duration_ms: dupesift_matcher::audio::word_ms(95) + 124,
            valid: vec![true; words.len()],
            words,
        }
        .encode();
        for file in [a, b] {
            conn.conn()
                .execute(
                    "INSERT INTO fingerprint_signals(file_id,edge_hash,center_crop_phash,audio_fingerprint) \
                     VALUES(?1,0,0,?2)",
                    params![file.0, audio],
                )
                .unwrap();
        }
        drop(conn);

        let projection = Projection::Identity;
        let out = run_pass(
            &db,
            &cfg(&projection, EvalOverrides::default()),
            false,
            &|| false,
        )
        .unwrap()
        .unwrap();
        assert!(out.candidates > 0, "audio route must propose the pair");
        assert_eq!(
            out.matched, 1,
            "audio boost must still verify visual evidence"
        );
        assert_eq!(out.reconcile.learned_groups, 1);
    }

    #[test]
    fn audio_boost_grades_phash_pair_confirmed() {
        let words: Vec<u32> = (0_u32..96).map(|i| i.wrapping_mul(0x9E37_79B9)).collect();
        let audio = AudioFingerprint {
            duration_ms: dupesift_matcher::audio::word_ms(95) + 124,
            valid: vec![true; words.len()],
            words,
        }
        .encode();
        let projection = Projection::Identity;

        let full = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let (full_a, full_b) = {
            let guard = full.lock().unwrap();
            add_audio_boost_pair(guard.conn(), Some(&audio))
        };
        run_pass(
            &full,
            &cfg(&projection, EvalOverrides::default()),
            false,
            &|| false,
        )
        .unwrap()
        .unwrap();
        let full_grade = LearnedRelationsRepo::new(lock(&full).conn())
            .evidence(full_a, full_b)
            .unwrap();
        assert_eq!(
            full_grade,
            Some((true, Some("CONFIRMED".into()))),
            "audio must boost the pHash pair grade"
        );
    }

    #[test]
    fn dense_shared_body_through_both_ends_survives_a_recurring_anchor() {
        let mut span = PartialEdgeSpan {
            matched_scenes: 42,
            clip_scenes: 60,
            clip_start_ms: 18_000,
            clip_end_ms: 59_000,
            source_start_ms: 30_000,
            source_end_ms: 71_000,
        };
        assert!(dominant_suffix(&span, 72));
        assert!(!dominant_suffix(&span, 90));
        span.matched_scenes = 41;
        assert!(!dominant_suffix(&span, 72));
    }

    #[test]
    fn cancelled_opening_pass_never_publishes_unjudged_groups() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let cfg = cfg(&Projection::Identity, EvalOverrides::default());
        for n in 1..=3 {
            opening_episode(lock(&db).conn(), n);
        }
        let cancel = || {
            lock(&db)
                .conn()
                .query_row("SELECT EXISTS(SELECT 1 FROM learned_relations)", [], |r| {
                    r.get::<_, bool>(0)
                })
                .unwrap()
        };
        assert!(matches!(
            run_pass(&db, &cfg, false, &cancel),
            Err(Error::Cancelled)
        ));
        assert_eq!(learned_groups(lock(&db).conn()), 0);
        assert_eq!(
            run_pass(&db, &cfg, false, &|| false)
                .unwrap()
                .unwrap()
                .shared_openings,
            3
        );
    }

    #[test]
    fn opening_hit_read_error_aborts_judgement() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let cfg = cfg(&Projection::Identity, EvalOverrides::default());
        let [a, b, c] = [1, 2, 3].map(|n| opening_episode(lock(&db).conn(), n));
        let PassIndexes { primary: index, .. } = build_index(
            &db,
            &cfg,
            &[(a, 10), (b, 10), (c, 10)],
            &|| false,
            &mut IndexBuildTiming::default(),
            &mut Vec::new(),
        )
        .unwrap();
        let cancel = || {
            lock(&db)
                .conn()
                .query_row("SELECT EXISTS(SELECT 1 FROM learned_relations)", [], |r| {
                    r.get::<_, bool>(0)
                })
                .unwrap()
        };
        assert!(matches!(
            run_pass(&db, &cfg, false, &cancel),
            Err(Error::Cancelled)
        ));
        let row = LearnedRelationsRepo::new(lock(&db).conn())
            .get(a, b)
            .unwrap()
            .unwrap();
        // Inject a conversion failure only in the on-demand hit read.
        let guard = lock(&db);
        guard
            .conn()
            .pragma_update(None, "ignore_check_constraints", true)
            .unwrap();
        guard
            .conn()
            .execute(
                "UPDATE learned_embeddings SET sample_count=4294967296 WHERE file_id=?1",
                [c.0],
            )
            .unwrap();
        guard
            .conn()
            .pragma_update(None, "ignore_check_constraints", false)
            .unwrap();
        drop(guard);
        assert!(shared_openings(&db, &cfg, &[row], index.as_ref()).is_err());
    }

    #[test]
    fn shared_opening_is_rejected_once_a_third_episode_shows_it() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let projection = Projection::Identity;
        let cfg = cfg(&projection, EvalOverrides::default());
        // Two episodes: the shared opening alone cannot be told from a partial copy, so it stays.
        for n in [1, 2] {
            opening_episode(lock(&db).conn(), n);
        }
        let out = run_pass(&db, &cfg, false, &|| false).unwrap().unwrap();
        assert_eq!((out.matched, out.shared_openings), (1, 0));
        assert_eq!(learned_groups(lock(&db).conn()), 1);

        // A third episode with the same opening: the incremental pass judges the old pair too.
        opening_episode(lock(&db).conn(), 3);
        let out = run_pass(&db, &cfg, false, &|| false).unwrap().unwrap();
        assert!(!out.cold);
        assert_eq!(out.shared_openings, 3, "{out:?}");
        assert_eq!(learned_groups(lock(&db).conn()), 0);
        assert_eq!(out.reconcile.learned_groups, 0);
    }

    #[test]
    fn opening_veto_expires_when_third_episode_leaves() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let cfg = cfg(&Projection::Identity, EvalOverrides::default());
        let pass = || {
            run_pass(&db, &cfg, true, &|| false).unwrap();
        };
        let pairs = || {
            let guard = lock(&db);
            let mut stmt = guard
                .conn()
                .prepare("SELECT file_a,file_b FROM similarity_edges ORDER BY file_a,file_b")
                .unwrap();
            stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        for n in 1..=2 {
            opening_episode(lock(&db).conn(), n);
        }
        pass();
        let fresh = pairs();
        assert_eq!(fresh.len(), 1);
        let third = opening_episode(lock(&db).conn(), 3);
        pass();
        assert!(pairs().is_empty());
        lock(&db)
            .conn()
            .execute("DELETE FROM learned_embeddings WHERE file_id=?1", [third.0])
            .unwrap();
        pass();
        assert_eq!(pairs(), fresh);
    }

    #[test]
    fn replacing_last_hot_window_recovers_clean_pair() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let cfg = cfg(&Projection::Identity, EvalOverrides::default());
        let samples = |axis: usize| {
            let mut angle = 0_f32;
            [
                0_f32, 0.1, 0.7, 0.2, 0.3, 0.9, 0.4, 0.8, 0.2, 0.1, 0.5, 0.6, 0.1, 0.2, 0.4, 0.1,
                0.5,
            ]
            .into_iter()
            .map(|energy| {
                angle += (1. - energy / 2.).acos();
                let mut row = vec![0.; D];
                row[axis] = angle.cos();
                row[axis + 1] = angle.sin();
                row
            })
            .collect::<Vec<_>>()
        };
        let ids: Vec<_> = (0..17)
            .map(|n| {
                add_file(
                    lock(&db).conn(),
                    &format!("/s/{n}.mp4"),
                    &samples(if n == 1 { 2 } else { 0 }),
                    10,
                )
            })
            .collect();
        let found = || {
            LearnedRelationsRepo::new(lock(&db).conn())
                .get(ids[0], ids[1])
                .unwrap()
                .is_some()
        };
        run_pass(&db, &cfg, false, &|| false).unwrap();
        assert!(!found());
        store(lock(&db).conn(), ids[16], &rows(73, 17), 20);
        run_pass(&db, &cfg, false, &|| false).unwrap();
        let incremental = found();
        lock(&db)
            .conn()
            .execute("DELETE FROM learned_verified", [])
            .unwrap();
        run_pass(&db, &cfg, false, &|| false).unwrap();
        assert!(found());
        assert_eq!(incremental, found());
    }

    #[test]
    fn cold_pass_finds_verifies_and_groups_a_learned_only_relation() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let (a, b, c) = library(lock(&db).conn());
        for backend in ["exact", "ivf"] {
            // Each backend from a clean state gives the same relation.
            lock(&db)
                .conn()
                .execute("DELETE FROM learned_verified", [])
                .unwrap();
            let overrides = EvalOverrides::parse(&format!("backend={backend}"));
            let projection = Projection::Identity;
            let out = run_pass(&db, &cfg(&projection, overrides), false, &|| false)
                .unwrap()
                .expect("work to do");
            assert!(out.cold, "{backend}");
            assert_eq!(out.backend.map(Backend::name), Some(backend));
            assert_eq!((out.indexed_files, out.dirty_files), (3, 3));
            assert_eq!(out.candidates, 1, "{backend}");
            assert_eq!((out.verified, out.matched, out.veto_hits), (1, 1, 0));
            assert_eq!(out.reconcile.learned_groups, 1);
            let guard = lock(&db);
            assert_eq!(learned_groups(guard.conn()), 1);
            let rel = LearnedRelationsRepo::new(guard.conn())
                .get(a, b)
                .unwrap()
                .unwrap();
            assert!(rel.matched);
            assert_eq!(rel.clip_file, Some(b));
            assert!(
                LearnedRelationsRepo::new(guard.conn())
                    .get(a, c)
                    .unwrap()
                    .is_none()
            );
        }
        // Nothing dirty: no pass.
        let projection = Projection::Identity;
        let overrides = EvalOverrides::parse("backend=exact");
        assert!(
            run_pass(&db, &cfg(&projection, overrides), true, &|| false)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn incremental_pass_queries_only_new_files_and_grades_phash_pairs() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let (a, _b, c) = library(lock(&db).conn());
        let projection = Projection::Identity;
        let overrides = EvalOverrides::default();
        run_pass(&db, &cfg(&projection, overrides), false, &|| false)
            .unwrap()
            .unwrap();

        // A new copy of c, and a pHash group (a, c) the learned path disagrees with.
        let d = add_file(lock(&db).conn(), "/s/d.mp4", &rows(3, 60), 20);
        {
            let guard = lock(&db);
            let groups = DuplicateGroupsRepo::new(guard.conn());
            let g = groups.create(TrustLevel::Possible, 1).unwrap();
            groups.add_member(g, a).unwrap();
            groups.add_member(g, c).unwrap();
        }
        let out = run_pass(&db, &cfg(&projection, overrides), false, &|| false)
            .unwrap()
            .unwrap();
        assert!(!out.cold);
        assert_eq!(out.dirty_files, 1);
        assert_eq!(out.candidates, 1, "only d's candidate (c, d)");
        assert_eq!(out.phash_pairs, 1);
        assert_eq!(out.reconcile.needs_review, 1);
        let guard = lock(&db);
        let repo = LearnedRelationsRepo::new(guard.conn());
        assert!(repo.get(c, d).unwrap().unwrap().matched);
        assert_eq!(
            repo.evidence(a, c).unwrap(),
            Some((true, Some("NEEDS_REVIEW".into())))
        );
        assert_eq!(learned_groups(guard.conn()), 2);
    }

    #[test]
    fn version_change_reverifies_everything() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        library(lock(&db).conn());
        let identity = Projection::Identity;
        run_pass(
            &db,
            &cfg(&identity, EvalOverrides::default()),
            false,
            &|| false,
        )
        .unwrap()
        .unwrap();
        // A different level-1 threshold is a different relation version: cold again.
        let out = run_pass(
            &db,
            &cfg(&identity, EvalOverrides::parse("threshold=0.6")),
            false,
            &|| false,
        )
        .unwrap()
        .unwrap();
        assert!(out.cold);
        assert_eq!(out.dirty_files, 3);
        // A different projection too.
        let comps: Vec<f32> = (0..D * 128)
            .map(|i| if i % (D + 1) == 0 { 1.0 } else { 0.0 })
            .collect();
        let pca = Projection::Pca(Arc::new(dupesift_matcher::learned_index::Pca::new(
            "synthetic_pca",
            vec![0.0; D],
            comps,
            D,
            128,
        )));
        assert_ne!(
            relation_version(MODEL_ID, &pca, 0.6),
            relation_version(MODEL_ID, &identity, 0.6)
        );
        let out = run_pass(
            &db,
            &cfg(&pca, EvalOverrides::parse("threshold=0.6")),
            false,
            &|| false,
        )
        .unwrap()
        .unwrap();
        assert!(out.cold);
        assert!(out.version.contains("synthetic_pca"));
    }

    #[test]
    fn cancelled_pass_marks_nothing_and_the_next_pass_resumes() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        library(lock(&db).conn());
        let projection = Projection::Identity;
        let checks = AtomicUsize::new(0);
        let cancel_after_build = || checks.fetch_add(1, Ordering::Relaxed) > 4;
        let err = run_pass(
            &db,
            &cfg(&projection, EvalOverrides::default()),
            false,
            &cancel_after_build,
        )
        .unwrap_err();
        assert!(matches!(err, Error::Cancelled));
        {
            let guard = lock(&db);
            let version = relation_version(
                MODEL_ID,
                &projection,
                dupesift_matcher::learned::LEVEL1_THRESHOLD,
            );
            assert_eq!(
                LearnedRelationsRepo::new(guard.conn())
                    .dirty_files(MODEL_ID, &version)
                    .unwrap()
                    .len(),
                3
            );
        }
        let out = run_pass(
            &db,
            &cfg(&projection, EvalOverrides::default()),
            false,
            &|| false,
        )
        .unwrap()
        .unwrap();
        assert!(out.cold);
        assert_eq!(out.matched, 1);
    }

    #[test]
    fn cancelled_pass_after_upsert_reconciles_without_marking_verified() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let (a, b, _c) = library(lock(&db).conn());
        {
            let guard = lock(&db);
            let groups = DuplicateGroupsRepo::new(guard.conn());
            let g = groups.create(TrustLevel::Possible, 1).unwrap();
            groups.add_member(g, a).unwrap();
            groups.add_member(g, b).unwrap();
        }
        let projection = Projection::Identity;
        let cancelled = {
            let guard = Arc::clone(&db);
            move || {
                let guard = lock(&guard);
                let count: i64 = guard
                    .conn()
                    .query_row("SELECT COUNT(*) FROM learned_relations", [], |r| r.get(0))
                    .unwrap_or(0);
                count > 0
            }
        };
        let err = run_pass(
            &db,
            &cfg(&projection, EvalOverrides::default()),
            false,
            &cancelled,
        )
        .unwrap_err();
        assert!(matches!(err, Error::Cancelled));

        let guard = lock(&db);
        let version = relation_version(
            MODEL_ID,
            &projection,
            dupesift_matcher::learned::LEVEL1_THRESHOLD,
        );
        let repo = LearnedRelationsRepo::new(guard.conn());
        assert_eq!(
            repo.evidence(a, b).unwrap(),
            Some((true, Some("CONFIRMED".into())))
        );
        assert_eq!(repo.dirty_files(MODEL_ID, &version).unwrap().len(), 3);
    }

    #[test]
    fn pass_runs_on_the_callers_bounded_pool() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        library(lock(&db).conn());
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        let seen = Mutex::new(std::collections::BTreeSet::new());
        let projection = Projection::Identity;
        let cancelled = || {
            seen.lock().unwrap().insert(rayon::current_thread_index());
            false
        };
        pool.install(|| {
            run_pass(
                &db,
                &cfg(&projection, EvalOverrides::default()),
                false,
                &cancelled,
            )
        })
        .unwrap()
        .unwrap();
        let seen = seen.into_inner().unwrap();
        assert!(seen.iter().all(|i| i.is_some_and(|i| i < 2)), "{seen:?}");
    }

    #[test]
    fn pass_index_does_not_depend_on_the_thread_count() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let files: Vec<FileId> = (0..40_u64)
            .map(|n| {
                let samples = rows(100 + n, 9 + (n as usize * 7) % 50);
                add_file(lock(&db).conn(), &format!("/s/t{n}.mp4"), &samples, 10)
            })
            .collect();
        let mut state = 0x1234_5678_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 40) as f32 / (1u64 << 23) as f32 - 1.0
        };
        let mean: Vec<f32> = (0..D).map(|_| next() * 0.01).collect();
        let comps: Vec<f32> = (0..D * 128).map(|_| next()).collect();
        let pca = Projection::Pca(Arc::new(dupesift_matcher::learned_index::Pca::new(
            "thread_pca",
            mean,
            comps,
            D,
            128,
        )));
        let markers: Vec<(FileId, i64)> = files.iter().map(|&f| (f, 10)).collect();
        for backend in ["exact", "ivf"] {
            let cfg = cfg(&pca, EvalOverrides::parse(&format!("backend={backend}")));
            // Reference: one file at a time, projected and inserted in file-id order.
            let mut reference = new_index(cfg.overrides.backend(0), 128);
            for &f in &files {
                let row = LearnedEmbeddingsRepo::new(lock(&db).conn())
                    .get_vectors_by_ids(&[f], MODEL_ID)
                    .unwrap()
                    .remove(0);
                reference.insert(f, &window_vectors(&row.blob, D, row.scale, &pca));
            }
            for threads in [1, 4] {
                let pool = rayon::ThreadPoolBuilder::new()
                    .num_threads(threads)
                    .build()
                    .unwrap();
                let PassIndexes { primary: index, .. } = pool
                    .install(|| {
                        build_index(
                            &db,
                            &cfg,
                            &markers,
                            &|| false,
                            &mut IndexBuildTiming::default(),
                            &mut Vec::new(),
                        )
                    })
                    .unwrap();
                assert_eq!(index.backend(), reference.backend());
                assert_eq!(index.files(), reference.files(), "{backend} x{threads}");
                let params = cfg.overrides.level1_params(index.file_count());
                for &f in &files {
                    assert_eq!(index.windows_of(f), reference.windows_of(f), "{f:?}");
                    assert_eq!(
                        index.candidates_for(f, &params),
                        reference.candidates_for(f, &params)
                    );
                }
            }
        }
    }

    #[test]
    fn duplicate_candidates_count_once_and_respect_the_cap() {
        let c = |a: i64, b: i64, score: f32| Candidate {
            a: FileId(a),
            b: FileId(b),
            offset_hint_ms: Some(4_000),
            route: Route::Learned,
            score: Some(score),
        };
        let set = learned_candidate_set(vec![c(2, 1, 0.8), c(1, 2, 0.8), c(3, 4, 0.7)], 10);
        assert_eq!(set.len(), 2);
        assert_eq!(set.offset_hint_ms((FileId(1), FileId(2))), Some(-4_000));
        // A duplicate keeps the better score and its hint, whichever came first.
        let hinted = |a: i64, b: i64, score: f32, hint: i64| Candidate {
            offset_hint_ms: Some(hint),
            ..c(a, b, score)
        };
        let set = learned_candidate_set(
            vec![hinted(1, 2, 0.70, 1_000), hinted(1, 2, 0.95, 7_000)],
            10,
        );
        assert_eq!(set.offset_hint_ms((FileId(1), FileId(2))), Some(7_000));
        let capped = learned_candidate_set(vec![c(1, 2, 0.1), c(3, 4, 0.9)], 1);
        assert_eq!(
            capped.pairs().iter().copied().collect::<Vec<_>>(),
            vec![(FileId(3), FileId(4))]
        );
    }

    #[test]
    fn same_pair_distinguishes_unavailable_silent_and_measured_audio() {
        let db = Mutex::new(dupesift_db::open_in_memory().unwrap());
        let (a, b) = add_audio_boost_pair(lock(&db).conn(), None);
        let visual = LearnedSequence::from_int8(&[1; 120], 1, 1., Some(vec![1; 120]));
        let hit = dupesift_matcher::partial::ClipAlignment {
            source: b,
            source_offset: 0,
            matched_scenes: 12,
            clip_scenes: 120,
            coverage_x1000: 100,
            start_ms: 0,
            end_ms: 60_000,
            clip_start_ms: 0,
            clip_end_ms: 60_000,
            clip_max_gap_ms: 10_000,
            clip_dense_ms: 60_000,
        };
        let check = |left: Option<Vec<u8>>, right: Option<Vec<u8>>| {
            for (id, blob) in [(a, left), (b, right)] {
                lock(&db)
                    .conn()
                    .execute(
                        "UPDATE fingerprint_signals SET audio_fingerprint=?1 WHERE file_id=?2",
                        params![blob, id.0],
                    )
                    .unwrap();
            }
            let (_, inputs, _) = load_verify_chunk(&db, MODEL_ID, &[a, b]).unwrap();
            let veto = dupesift_matcher::audio_gate::rejects_learned_alignment(
                &visual,
                &visual,
                &hit,
                inputs.tracks.get(&a),
                inputs.tracks.get(&b),
                inputs.both_silent(a, b),
            );
            let evidence = audio_evidence_from_map(&inputs.tracks, a, b, Some(0));
            (veto, evidence.is_some())
        };
        let missing = Some(AudioSidecar::Unavailable.encode());
        let silent = Some(AudioSidecar::Silent.encode());
        let normal = Some(
            AudioFingerprint {
                duration_ms: dupesift_matcher::audio::word_ms(95) + 124,
                valid: vec![true; 96],
                words: (0_u32..96).map(|i| i.wrapping_mul(0x9E37_79B9)).collect(),
            }
            .encode(),
        );
        assert_eq!(check(None, None), (false, false));
        assert_eq!(check(missing.clone(), missing.clone()), (false, false));
        assert_eq!(check(silent.clone(), missing.clone()), (false, false));
        assert_eq!(check(missing, normal.clone()), (false, false));
        assert_eq!(check(silent.clone(), silent), (true, false));
        assert_eq!(check(normal.clone(), normal), (false, true));
    }

    #[test]
    fn load_verify_chunk_decodes_outside_lock_with_identical_results() {
        let db = Mutex::new(dupesift_db::open_in_memory().unwrap());
        let (f1, f2, f3) = {
            let guard = lock(&db);
            let conn = guard.conn();
            let f1 = add_file(conn, "/synth/a.mp4", &rows(1, 20), 10);
            let f2 = add_file(conn, "/synth/b.mp4", &rows(2, 20), 10);
            let f3 = add_file(conn, "/synth/c.mp4", &rows(3, 20), 10);
            conn.execute(
                "UPDATE files SET width_px = 1920, height_px = 1080 WHERE id = ?1",
                [f1.0],
            )
            .unwrap();
            conn.execute(
                "UPDATE files SET width_px = 0, height_px = 720 WHERE id = ?1",
                [f2.0],
            )
            .unwrap();
            let valid_audio = AudioFingerprint {
                duration_ms: 3_000,
                words: vec![0x1122_3344, 0x5566_7788, 0x99AA_BBCC],
                valid: vec![true, true, true],
            };
            FingerprintSignalsRepo::new(conn)
                .upsert(&dupesift_db::repo::FingerprintSignals {
                    file_id: f1,
                    edge_hash: 1,
                    center_crop_phash: 2,
                    audio_fingerprint: Some(valid_audio.encode()),
                })
                .unwrap();
            FingerprintSignalsRepo::new(conn)
                .upsert(&dupesift_db::repo::FingerprintSignals {
                    file_id: f2,
                    edge_hash: 3,
                    center_crop_phash: 4,
                    audio_fingerprint: Some(vec![0xFF, 0x00]), // malformed -> ignored
                })
                .unwrap();
            (f1, f2, f3)
        };
        let requested = [f1, f2, f1, f3];
        let (sequences, audio, ratios) = load_verify_chunk(&db, MODEL_ID, &requested).unwrap();

        // Compare against sequential decode directly from the DB.
        let guard = lock(&db);
        let expected_seqs: HashMap<FileId, LearnedSequence> =
            LearnedEmbeddingsRepo::new(guard.conn())
                .get_by_ids(&requested, MODEL_ID)
                .unwrap()
                .into_iter()
                .map(|row| {
                    (
                        row.file_id,
                        LearnedSequence::from_int8(
                            &row.blob,
                            row.dims as usize,
                            row.scale,
                            row.phashes,
                        ),
                    )
                })
                .collect();
        assert_eq!(sequences.len(), expected_seqs.len());
        for (id, want) in &expected_seqs {
            let got = &sequences[id];
            assert_eq!(got.len(), want.len());
            assert_eq!(got.dims(), want.dims());
            assert_eq!(got.has_phashes(), want.has_phashes());
            assert_eq!(got.informative_bounds(), want.informative_bounds());
            for i in 0..want.len() {
                assert_eq!(
                    got.cosine(i, got, i).to_bits(),
                    got.cosine(i, want, i).to_bits()
                );
            }
        }
        assert!(audio.silent.is_empty());
        let audio = audio.tracks;
        assert_eq!(audio.len(), 1);
        assert_eq!(
            audio[&f1].words,
            vec![0x1122_3344, 0x5566_7788, 0x99AA_BBCC]
        );
        assert!(!audio.contains_key(&f2));
        assert!(!audio.contains_key(&f3));
        assert_eq!(ratios.len(), 1);
        assert_eq!(ratios[&f1].to_bits(), (1920.0_f64 / 1080.0).to_bits());
    }
}
