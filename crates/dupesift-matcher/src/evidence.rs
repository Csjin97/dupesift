//! Read-only comparison evidence helpers for the `CompareView` time-axis timeline,
//! evidence summary (picture, audio, alignment continuity, static-background caution),
//! and differing-scene selection.
//!
//! This module only summarizes already-stored fingerprints/embeddings/audio sidecars for
//! one pair currently open in the UI and never alters matching decisions.

use std::sync::atomic::AtomicBool;

use dupesift_core::Result;
use dupesift_fingerprint::format::decode_tier2_with_views;

use crate::MatchedScenePair;
use crate::audio::AudioFingerprint;
use crate::audio_gate::{
    AudioPairEval, PHASH_MAX_OFFMIN, ViewScene, evaluate_audio_pair,
    learned_offdiag_is_static_cancellable, views_dist, views_offmin_at_cancellable,
    voted_offset_ms_cancellable,
};
use crate::learned_verify::{
    AUDIO_BOOST_SAMPLE_THRESHOLD, LearnedSequence, SAMPLE_INTERVAL_MS, SAMPLE_THRESHOLD,
};

pub const MAX_EVIDENCE_SEGMENTS: usize = 200;
pub const MAX_DIFFERING_SCENES: usize = 3;

/// Upper bound on pHash scene pairs evaluated by `O(L * R)` evidence helpers
/// (strictly within `audio_gate::MAX_EXHAUSTIVE_WORD_PAIRS`).
const MAX_EVIDENCE_PHASH_PAIRS: usize = 1_000_000;
/// Upper bound on learned-embedding sample pairs evaluated for off-diagonal static caution.
const MAX_EVIDENCE_LEARNED_PAIRS: usize = 16_384;
const DIFFERING_MIN_SEPARATION_MS: u64 = 5_000;
const OFFSET_DRIFT_TOLERANCE_MS: i64 = 4_000;
const PHASH_SEGMENT_MAX_GAP_MS: u64 = 30_000;
const LEARNED_SEGMENT_MAX_GAP_MS: u64 = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchedSegment {
    pub left_start_ms: u64,
    pub left_end_ms: u64,
    pub right_start_ms: u64,
    pub right_end_ms: u64,
    pub matched_scenes: u32,
    pub total_scenes: u32,
    pub intro_outro: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioVerdict {
    Confirmed,
    Mismatch,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContinuityKind {
    Continuous,
    Fragmented,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairVisualEvidence {
    pub segments: Vec<MatchedSegment>,
    pub matched_scenes: u32,
    pub total_scenes: u32,
    pub continuity: ContinuityKind,
    pub max_gap_ms: u64,
    pub static_background_caution: bool,
    pub differing_scenes: Vec<MatchedScenePair>,
    pub offset_ms: Option<i64>,
    pub audio_verdict: AudioVerdict,
    pub audio_similarity_x1000: Option<u32>,
}

#[derive(Debug, Clone, Copy)]
pub struct PhashEvidenceRequest<'a> {
    pub left_blob: &'a [u8],
    pub right_blob: &'a [u8],
    pub left_duration_ms: u64,
    pub right_duration_ms: u64,
    pub anchor: MatchedScenePair,
    pub max_distance: u32,
    pub intro_outro: bool,
    pub veto_hit: bool,
    pub left_audio: Option<&'a AudioFingerprint>,
    pub right_audio: Option<&'a AudioFingerprint>,
}

#[derive(Debug, Clone, Copy)]
pub struct LearnedEvidenceRequest<'a> {
    pub left_seq: &'a LearnedSequence,
    pub right_seq: &'a LearnedSequence,
    pub left_duration_ms: u64,
    pub right_duration_ms: u64,
    pub left_start_ms: u64,
    pub left_end_ms: u64,
    pub right_start_ms: u64,
    pub right_end_ms: u64,
    pub stored_matched_scenes: u32,
    pub stored_clip_scenes: u32,
    pub veto_hit: bool,
    pub left_audio: Option<&'a AudioFingerprint>,
    pub right_audio: Option<&'a AudioFingerprint>,
}

#[inline]
fn scene_ts_u64(scene: &ViewScene) -> u64 {
    u64::try_from(scene.timestamp_ms.max(0)).unwrap_or(0)
}

fn decode_view_scenes_with_timestamps(blob: &[u8]) -> Result<(Vec<ViewScene>, Vec<u64>)> {
    let (fp, crops, mirrors) = decode_tier2_with_views(blob)?;
    let mut all_ts: Vec<u64> = fp.scenes.iter().map(|s| s.timestamp_ms).collect();
    all_ts.sort_unstable();
    let scenes = fp
        .scenes
        .iter()
        .enumerate()
        .filter(|(_, s)| s.phash != 0)
        .map(|(i, s)| {
            let c = crops.get(i).copied().unwrap_or([0, 0]);
            let m = mirrors.get(i).copied().unwrap_or([0, 0, 0]);
            ViewScene {
                timestamp_ms: i64::try_from(s.timestamp_ms).unwrap_or(i64::MAX),
                views: [s.phash, c[0], c[1], m[0], m[1], m[2]],
            }
        })
        .collect();
    Ok((scenes, all_ts))
}

fn scene_end_ms(sorted_ts: &[u64], start_ms: u64, duration_ms: u64) -> u64 {
    let next_idx = sorted_ts.partition_point(|&ts| ts <= start_ms);
    if let Some(&next_ts) = sorted_ts.get(next_idx) {
        next_ts.max(start_ms)
    } else {
        duration_ms.max(start_ms)
    }
}

fn count_in_range(sorted_ts: &[u64], start_ms: u64, end_ms: u64) -> u32 {
    let lo = sorted_ts.partition_point(|&ts| ts < start_ms);
    let hi = if end_ms > start_ms {
        sorted_ts.partition_point(|&ts| ts < end_ms)
    } else {
        sorted_ts.partition_point(|&ts| ts <= end_ms)
    };
    u32::try_from(hi.saturating_sub(lo)).unwrap_or(u32::MAX)
}

/// Groups ordered matched timestamp pairs into contiguous segments without crossing
/// large temporal gaps or offset jumps.
///
/// Each matched scene extends until the next scene start in `left_ts`/`right_ts`
/// (or `left_duration_ms`/`right_duration_ms` for the last scene), so whole-file
/// duplicates cover 100% of the duration, single-scene matches have non-zero length,
/// and consecutive scenes across a long static shot do not fragment.
#[must_use]
pub fn build_segments_from_pairs(
    pairs: &[MatchedScenePair],
    left_ts: &[u64],
    right_ts: &[u64],
    left_duration_ms: u64,
    right_duration_ms: u64,
    max_gap_ms: u64,
    intro_outro: bool,
) -> (Vec<MatchedSegment>, u64) {
    if pairs.is_empty() {
        return (Vec::new(), 0);
    }
    let mut ordered = pairs.to_vec();
    ordered.sort_unstable();
    ordered.dedup();

    let mut segments: Vec<MatchedSegment> = Vec::new();
    let mut observed_max_gap_ms: u64 = 0;

    let mut seg_left_start = ordered[0].left_timestamp_ms;
    let mut seg_left_end = scene_end_ms(left_ts, ordered[0].left_timestamp_ms, left_duration_ms);
    let mut seg_right_start = ordered[0].right_timestamp_ms;
    let mut seg_right_end =
        scene_end_ms(right_ts, ordered[0].right_timestamp_ms, right_duration_ms);
    let mut prev_left_start = ordered[0].left_timestamp_ms;
    let mut prev_right_start = ordered[0].right_timestamp_ms;
    let mut seg_matched: u32 = 1;

    let flush =
        |segments: &mut Vec<MatchedSegment>, ls: u64, le: u64, rs: u64, re: u64, matched: u32| {
            let left_count = count_in_range(left_ts, ls, le);
            let right_count = count_in_range(right_ts, rs, re);
            let base_total = match (left_count, right_count) {
                (0, 0) => matched,
                (0, r) => r,
                (l, 0) => l,
                (l, r) => l.min(r),
            };
            segments.push(MatchedSegment {
                left_start_ms: ls,
                left_end_ms: le,
                right_start_ms: rs,
                right_end_ms: re,
                matched_scenes: matched,
                total_scenes: base_total.max(matched),
                intro_outro,
            });
        };

    for pair in ordered.iter().skip(1) {
        let pair_left_end = scene_end_ms(left_ts, pair.left_timestamp_ms, left_duration_ms);
        let pair_right_end = scene_end_ms(right_ts, pair.right_timestamp_ms, right_duration_ms);
        let left_gap = pair.left_timestamp_ms.saturating_sub(seg_left_end);
        let right_monotone = pair.right_timestamp_ms >= prev_right_start;
        let right_gap = pair.right_timestamp_ms.saturating_sub(seg_right_end);
        let prev_offset = i64::try_from(prev_right_start)
            .unwrap_or(i64::MAX)
            .saturating_sub(i64::try_from(prev_left_start).unwrap_or(i64::MAX));
        let next_offset = i64::try_from(pair.right_timestamp_ms)
            .unwrap_or(i64::MAX)
            .saturating_sub(i64::try_from(pair.left_timestamp_ms).unwrap_or(i64::MAX));
        let offset_ok = next_offset.abs_diff(prev_offset)
            <= u64::try_from(OFFSET_DRIFT_TOLERANCE_MS).unwrap_or(u64::MAX);

        observed_max_gap_ms = observed_max_gap_ms.max(left_gap);

        if right_monotone && left_gap <= max_gap_ms && right_gap <= max_gap_ms && offset_ok {
            seg_left_end = seg_left_end.max(pair_left_end);
            seg_right_end = seg_right_end.max(pair_right_end);
            prev_left_start = pair.left_timestamp_ms;
            prev_right_start = pair.right_timestamp_ms;
            seg_matched = seg_matched.saturating_add(1);
        } else {
            flush(
                &mut segments,
                seg_left_start,
                seg_left_end,
                seg_right_start,
                seg_right_end,
                seg_matched,
            );
            seg_left_start = pair.left_timestamp_ms;
            seg_left_end = pair_left_end;
            seg_right_start = pair.right_timestamp_ms;
            seg_right_end = pair_right_end;
            prev_left_start = pair.left_timestamp_ms;
            prev_right_start = pair.right_timestamp_ms;
            seg_matched = 1;
        }
    }

    flush(
        &mut segments,
        seg_left_start,
        seg_left_end,
        seg_right_start,
        seg_right_end,
        seg_matched,
    );

    if segments.len() > MAX_EVIDENCE_SEGMENTS {
        segments.sort_by(|a, b| {
            b.matched_scenes
                .cmp(&a.matched_scenes)
                .then_with(|| a.left_start_ms.cmp(&b.left_start_ms))
        });
        segments.truncate(MAX_EVIDENCE_SEGMENTS);
        segments.sort_by_key(|s| (s.left_start_ms, s.right_start_ms));
    }

    (segments, observed_max_gap_ms)
}

fn classify_continuity(
    segments: &[MatchedSegment],
    max_gap_ms: u64,
    gap_limit_ms: u64,
) -> ContinuityKind {
    if segments.is_empty() {
        return ContinuityKind::None;
    }
    if segments.len() == 1 && max_gap_ms <= gap_limit_ms {
        ContinuityKind::Continuous
    } else {
        ContinuityKind::Fragmented
    }
}

fn select_separated_pairs(
    mut scored: Vec<(u32, MatchedScenePair)>,
    max_count: usize,
) -> Vec<MatchedScenePair> {
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.left_timestamp_ms.cmp(&b.1.left_timestamp_ms))
            .then_with(|| a.1.right_timestamp_ms.cmp(&b.1.right_timestamp_ms))
    });
    let mut picked: Vec<MatchedScenePair> = Vec::with_capacity(max_count);
    for (score, pair) in scored {
        if score == 0 {
            continue;
        }
        if picked.iter().all(|p| {
            p.left_timestamp_ms.abs_diff(pair.left_timestamp_ms) >= DIFFERING_MIN_SEPARATION_MS
        }) {
            picked.push(pair);
            if picked.len() >= max_count {
                break;
            }
        }
    }
    picked
}

fn collect_phash_differing_scenes(
    left: &[ViewScene],
    right: &[ViewScene],
    offset_ms: i64,
    max_count: usize,
) -> Vec<MatchedScenePair> {
    if left.is_empty() || right.is_empty() || max_count == 0 {
        return Vec::new();
    }
    let mut scored = Vec::with_capacity(left.len());
    for sl in left {
        let target_r = sl.timestamp_ms.saturating_add(offset_ms);
        let idx = right.partition_point(|sr| sr.timestamp_ms < target_r);
        let mut best_right: Option<&ViewScene> = None;
        for cand_idx in [idx.saturating_sub(1), idx] {
            if let Some(sr) = right.get(cand_idx) {
                best_right = match best_right {
                    None => Some(sr),
                    Some(prev)
                        if sr.timestamp_ms.abs_diff(target_r)
                            < prev.timestamp_ms.abs_diff(target_r) =>
                    {
                        Some(sr)
                    }
                    Some(prev) => Some(prev),
                };
            }
        }
        if let Some(sr) = best_right {
            let dist = views_dist(sl, sr);
            scored.push((
                dist,
                MatchedScenePair {
                    left_timestamp_ms: scene_ts_u64(sl),
                    right_timestamp_ms: scene_ts_u64(sr),
                },
            ));
        }
    }
    select_separated_pairs(scored, max_count)
}

/// Collects segments, continuity, audio summary, static-background caution, and differing
/// scenes from two pHash (`tier2` or `partial`) blobs without modifying any matching decision.
pub fn collect_phash_visual_evidence(
    req: &PhashEvidenceRequest<'_>,
    cancel: &AtomicBool,
) -> Result<PairVisualEvidence> {
    crate::check_evidence_cancel(cancel)?;
    let (left, left_all_ts) = decode_view_scenes_with_timestamps(req.left_blob)?;
    crate::check_evidence_cancel(cancel)?;
    let (right, right_all_ts) = decode_view_scenes_with_timestamps(req.right_blob)?;
    crate::check_evidence_cancel(cancel)?;

    let anchor_offset = i64::try_from(req.anchor.right_timestamp_ms)
        .unwrap_or(i64::MAX)
        .saturating_sub(i64::try_from(req.anchor.left_timestamp_ms).unwrap_or(i64::MAX));
    let offset_ms = voted_offset_ms_cancellable(
        &left,
        &right,
        req.max_distance,
        MAX_EVIDENCE_PHASH_PAIRS,
        cancel,
    )?
    .unwrap_or(anchor_offset);

    let mut pairs = Vec::new();
    let mut r_start = 0usize;
    for (row, sl) in left.iter().enumerate() {
        if row % 16 == 0 {
            crate::check_evidence_cancel(cancel)?;
        }
        let center = sl.timestamp_ms.saturating_add(offset_ms);
        let lo = center.saturating_sub(2_000);
        let hi = center.saturating_add(2_000);
        r_start += right[r_start..].partition_point(|sr| sr.timestamp_ms < lo);
        let mut best_match: Option<(u32, u64)> = None;
        let mut probe = r_start;
        while probe < right.len() && right[probe].timestamp_ms <= hi {
            let d = views_dist(sl, &right[probe]);
            if d <= req.max_distance && best_match.is_none_or(|(bd, _)| d < bd) {
                best_match = Some((d, scene_ts_u64(&right[probe])));
            }
            probe += 1;
        }
        if let Some((_, r_ts)) = best_match {
            pairs.push(MatchedScenePair {
                left_timestamp_ms: scene_ts_u64(sl),
                right_timestamp_ms: r_ts,
            });
        }
    }
    if pairs.is_empty() {
        pairs.push(req.anchor);
    }

    let (segments, max_gap_ms) = build_segments_from_pairs(
        &pairs,
        &left_all_ts,
        &right_all_ts,
        req.left_duration_ms,
        req.right_duration_ms,
        PHASH_SEGMENT_MAX_GAP_MS,
        req.intro_outro,
    );

    let (audio_verdict, audio_similarity_x1000) =
        summarize_pair_audio_cancellable(req.left_audio, req.right_audio, Some(offset_ms), cancel)?;

    let matched_scenes = u32::try_from(pairs.len()).unwrap_or(u32::MAX);
    let total_scenes = u32::try_from(left.len().min(right.len()))
        .unwrap_or(u32::MAX)
        .max(matched_scenes);
    let continuity = classify_continuity(&segments, max_gap_ms, PHASH_SEGMENT_MAX_GAP_MS);
    let static_visual = req.veto_hit
        || views_offmin_at_cancellable(&left, &right, offset_ms, MAX_EVIDENCE_PHASH_PAIRS, cancel)?
            .is_some_and(|offmin| offmin <= PHASH_MAX_OFFMIN);
    // Align with `audio_gate`: a confirmed audio track clears the static-background caution.
    let static_background_caution = static_visual && audio_verdict != AudioVerdict::Confirmed;
    let differing_scenes = if static_background_caution {
        collect_phash_differing_scenes(&left, &right, offset_ms, MAX_DIFFERING_SCENES)
    } else {
        Vec::new()
    };

    Ok(PairVisualEvidence {
        segments,
        matched_scenes,
        total_scenes,
        continuity,
        max_gap_ms,
        static_background_caution,
        differing_scenes,
        offset_ms: Some(offset_ms),
        audio_verdict,
        audio_similarity_x1000,
    })
}

fn collect_learned_differing_scenes(
    left_seq: &LearnedSequence,
    right_seq: &LearnedSequence,
    offset_sec: i64,
    max_count: usize,
) -> Vec<MatchedScenePair> {
    let mut scored = Vec::new();
    for i in 0..left_seq.len() {
        if !left_seq.is_informative_at(i) {
            continue;
        }
        let Ok(j) = usize::try_from(
            i64::try_from(i)
                .unwrap_or(i64::MAX)
                .saturating_add(offset_sec),
        ) else {
            continue;
        };
        if j >= right_seq.len() || !right_seq.is_informative_at(j) {
            continue;
        }
        let cos = left_seq.cosine(i, right_seq, j).clamp(-1.0, 1.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let dist_x1000 = ((1.0 - cos) * 1000.0).round().clamp(0.0, 2000.0) as u32;
        scored.push((
            dist_x1000,
            MatchedScenePair {
                left_timestamp_ms: u64::try_from(i)
                    .unwrap_or(u64::MAX)
                    .saturating_mul(SAMPLE_INTERVAL_MS),
                right_timestamp_ms: u64::try_from(j)
                    .unwrap_or(u64::MAX)
                    .saturating_mul(SAMPLE_INTERVAL_MS),
            },
        ));
    }
    select_separated_pairs(scored, max_count)
}

fn collect_learned_pairs_at(
    left_seq: &LearnedSequence,
    right_seq: &LearnedSequence,
    offset_sec: i64,
    threshold: f32,
    cancel: &AtomicBool,
) -> Result<(Vec<MatchedScenePair>, Vec<usize>, Vec<usize>)> {
    let mut pairs = Vec::new();
    let mut left_pos = Vec::new();
    let mut right_pos = Vec::new();
    for i in 0..left_seq.len() {
        if i % 64 == 0 {
            crate::check_evidence_cancel(cancel)?;
        }
        if !left_seq.is_informative_at(i) {
            continue;
        }
        let target_j = i64::try_from(i)
            .unwrap_or(i64::MAX)
            .saturating_add(offset_sec);
        let mut best: Option<(f32, usize)> = None;
        for delta in -2..=2_i64 {
            let Ok(j) = usize::try_from(target_j.saturating_add(delta)) else {
                continue;
            };
            if j >= right_seq.len() || !right_seq.is_informative_at(j) {
                continue;
            }
            let cos = left_seq.cosine(i, right_seq, j);
            if cos >= threshold && best.is_none_or(|(bcos, _)| cos > bcos) {
                best = Some((cos, j));
            }
        }
        if let Some((_, j)) = best {
            left_pos.push(i);
            right_pos.push(j);
            pairs.push(MatchedScenePair {
                left_timestamp_ms: u64::try_from(i)
                    .unwrap_or(u64::MAX)
                    .saturating_mul(SAMPLE_INTERVAL_MS),
                right_timestamp_ms: u64::try_from(j)
                    .unwrap_or(u64::MAX)
                    .saturating_mul(SAMPLE_INTERVAL_MS),
            });
        }
    }
    Ok((pairs, left_pos, right_pos))
}

fn learned_grid_timestamps(seq: &LearnedSequence) -> Vec<u64> {
    (0..seq.len())
        .map(|i| {
            u64::try_from(i)
                .unwrap_or(u64::MAX)
                .saturating_mul(SAMPLE_INTERVAL_MS)
        })
        .collect()
}

fn learned_effective_duration_ms(seq: &LearnedSequence, duration_ms: u64) -> u64 {
    if duration_ms > 0 {
        duration_ms
    } else {
        u64::try_from(seq.len())
            .unwrap_or(u64::MAX)
            .saturating_mul(SAMPLE_INTERVAL_MS)
    }
}

fn build_learned_segments(
    req: &LearnedEvidenceRequest<'_>,
    pairs: &[MatchedScenePair],
) -> (Vec<MatchedSegment>, u64) {
    if pairs.is_empty() {
        return (
            vec![MatchedSegment {
                left_start_ms: req.left_start_ms,
                left_end_ms: req.left_end_ms.max(req.left_start_ms),
                right_start_ms: req.right_start_ms,
                right_end_ms: req.right_end_ms.max(req.right_start_ms),
                matched_scenes: req.stored_matched_scenes.max(1),
                total_scenes: req.stored_clip_scenes.max(req.stored_matched_scenes.max(1)),
                intro_outro: false,
            }],
            0,
        );
    }
    let left_grid_ts = learned_grid_timestamps(req.left_seq);
    let right_grid_ts = learned_grid_timestamps(req.right_seq);
    build_segments_from_pairs(
        pairs,
        &left_grid_ts,
        &right_grid_ts,
        learned_effective_duration_ms(req.left_seq, req.left_duration_ms),
        learned_effective_duration_ms(req.right_seq, req.right_duration_ms),
        LEARNED_SEGMENT_MAX_GAP_MS,
        false,
    )
}

/// Collects segments, continuity, audio summary, static-background caution, and differing
/// scenes from two learned embedding sequences along a known alignment span.
pub fn collect_learned_visual_evidence(
    req: &LearnedEvidenceRequest<'_>,
    cancel: &AtomicBool,
) -> Result<PairVisualEvidence> {
    crate::check_evidence_cancel(cancel)?;
    let offset_ms = i64::try_from(req.right_start_ms)
        .unwrap_or(i64::MAX)
        .saturating_sub(i64::try_from(req.left_start_ms).unwrap_or(i64::MAX));
    let offset_sec = offset_ms.div_euclid(1_000);

    let (mut pairs, mut left_pos, mut right_pos) = collect_learned_pairs_at(
        req.left_seq,
        req.right_seq,
        offset_sec,
        SAMPLE_THRESHOLD,
        cancel,
    )?;
    if pairs.len() < 3 {
        let (boosted_pairs, boosted_left, boosted_right) = collect_learned_pairs_at(
            req.left_seq,
            req.right_seq,
            offset_sec,
            AUDIO_BOOST_SAMPLE_THRESHOLD,
            cancel,
        )?;
        if boosted_pairs.len() > pairs.len() {
            pairs = boosted_pairs;
            left_pos = boosted_left;
            right_pos = boosted_right;
        }
    }

    let (segments, max_gap_ms) = build_learned_segments(req, &pairs);
    let (audio_verdict, audio_similarity_x1000) =
        summarize_pair_audio_cancellable(req.left_audio, req.right_audio, Some(offset_ms), cancel)?;

    let static_by_phash = req.left_seq.static_share_holds(&left_pos) == Some(true)
        && req.right_seq.static_share_holds(&right_pos) == Some(true);
    let static_by_offdiag = !static_by_phash
        && !req.veto_hit
        && learned_offdiag_is_static_cancellable(
            req.left_seq,
            req.right_seq,
            offset_ms,
            MAX_EVIDENCE_LEARNED_PAIRS,
            cancel,
        )?;
    let static_visual = req.veto_hit || static_by_phash || static_by_offdiag;
    // Align with `audio_gate`: a confirmed audio track clears the static-background caution.
    let static_background_caution = static_visual && audio_verdict != AudioVerdict::Confirmed;

    let differing_scenes = if static_background_caution {
        collect_learned_differing_scenes(
            req.left_seq,
            req.right_seq,
            offset_sec,
            MAX_DIFFERING_SCENES,
        )
    } else {
        Vec::new()
    };

    let informative_left = (0..req.left_seq.len())
        .filter(|&i| req.left_seq.is_informative_at(i))
        .count();
    let informative_right = (0..req.right_seq.len())
        .filter(|&i| req.right_seq.is_informative_at(i))
        .count();
    let matched_scenes = if pairs.is_empty() {
        req.stored_matched_scenes
    } else {
        u32::try_from(pairs.len()).unwrap_or(u32::MAX)
    };
    let total_scenes = req
        .stored_clip_scenes
        .max(u32::try_from(informative_left.min(informative_right)).unwrap_or(u32::MAX))
        .max(matched_scenes);
    let continuity = classify_continuity(&segments, max_gap_ms, LEARNED_SEGMENT_MAX_GAP_MS);

    Ok(PairVisualEvidence {
        segments,
        matched_scenes,
        total_scenes,
        continuity,
        max_gap_ms,
        static_background_caution,
        differing_scenes,
        offset_ms: Some(offset_ms),
        audio_verdict,
        audio_similarity_x1000,
    })
}

/// Cancellable read-only audio match summary backed directly by `audio_gate::evaluate_audio_pair`.
pub fn summarize_pair_audio_cancellable(
    left: Option<&AudioFingerprint>,
    right: Option<&AudioFingerprint>,
    offset_ms: Option<i64>,
    cancel: &AtomicBool,
) -> Result<(AudioVerdict, Option<u32>)> {
    let eval = evaluate_audio_pair(left, right, offset_ms, Some(cancel))?;
    Ok(match eval {
        AudioPairEval::Confirmed { similarity_x1000 } => {
            (AudioVerdict::Confirmed, Some(similarity_x1000))
        }
        AudioPairEval::Mismatch { similarity_x1000 } => {
            (AudioVerdict::Mismatch, Some(similarity_x1000))
        }
        AudioPairEval::Unavailable => (AudioVerdict::Unavailable, None),
    })
}

/// Read-only audio match summary for the `CompareView` evidence panel.
#[must_use]
pub fn summarize_pair_audio(
    left: Option<&AudioFingerprint>,
    right: Option<&AudioFingerprint>,
    offset_ms: Option<i64>,
) -> (AudioVerdict, Option<u32>) {
    match evaluate_audio_pair(left, right, offset_ms, None) {
        Ok(AudioPairEval::Confirmed { similarity_x1000 }) => {
            (AudioVerdict::Confirmed, Some(similarity_x1000))
        }
        Ok(AudioPairEval::Mismatch { similarity_x1000 }) => {
            (AudioVerdict::Mismatch, Some(similarity_x1000))
        }
        Ok(AudioPairEval::Unavailable) | Err(_) => (AudioVerdict::Unavailable, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dupesift_core::Error;
    use dupesift_fingerprint::format::encode_tier2_with_views;
    use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};

    fn make_tier2_blob(scenes: &[(u64, u64)]) -> Vec<u8> {
        let fp = Tier2Fingerprint {
            scenes: scenes
                .iter()
                .map(|&(timestamp_ms, phash)| SceneHash {
                    timestamp_ms,
                    phash,
                })
                .collect(),
        };
        let crops = vec![[0u64, 0u64]; scenes.len()];
        let mirrors = vec![[0u64, 0u64, 0u64]; scenes.len()];
        encode_tier2_with_views(&fp, &crops, &mirrors)
            .expect("encode tier2")
            .0
    }

    fn make_audio(seed: u32, count: usize) -> AudioFingerprint {
        let mut state = u64::from(seed) | 1;
        let words: Vec<u32> = (0..count)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                u32::try_from(state & u64::from(u32::MAX)).unwrap()
            })
            .collect();
        AudioFingerprint {
            duration_ms: u64::try_from(count).unwrap_or(0) * 124,
            valid: vec![true; count],
            words,
        }
    }

    fn distinct_hashes(n: usize) -> Vec<u64> {
        let mut state: u64 = 0x1234_5678_9ABC_DEF1;
        (0..n)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state | 1
            })
            .collect()
    }

    #[test]
    fn build_segments_whole_file_duplicate_achieves_full_duration_coverage() {
        let left_ts = vec![0, 10_000, 20_000];
        let right_ts = vec![0, 10_000, 20_000];
        let pairs: Vec<MatchedScenePair> = left_ts
            .iter()
            .zip(&right_ts)
            .map(|(&l, &r)| MatchedScenePair {
                left_timestamp_ms: l,
                right_timestamp_ms: r,
            })
            .collect();

        let (segments, max_gap) =
            build_segments_from_pairs(&pairs, &left_ts, &right_ts, 30_000, 30_000, 30_000, false);
        assert_eq!(segments.len(), 1);
        assert_eq!(max_gap, 0);
        assert_eq!(segments[0].left_start_ms, 0);
        assert_eq!(segments[0].left_end_ms, 30_000);
        assert_eq!(segments[0].right_start_ms, 0);
        assert_eq!(segments[0].right_end_ms, 30_000);
        assert_eq!(segments[0].matched_scenes, 3);
        assert_eq!(segments[0].total_scenes, 3);
        assert_eq!(
            classify_continuity(&segments, max_gap, 30_000),
            ContinuityKind::Continuous
        );
    }

    #[test]
    fn build_segments_single_scene_match_has_nonzero_length() {
        let left_ts = vec![0];
        let right_ts = vec![5_000, 20_000];
        let pairs = vec![MatchedScenePair {
            left_timestamp_ms: 0,
            right_timestamp_ms: 5_000,
        }];

        let (segments, max_gap) =
            build_segments_from_pairs(&pairs, &left_ts, &right_ts, 15_000, 30_000, 30_000, false);
        assert_eq!(segments.len(), 1);
        assert_eq!(max_gap, 0);
        assert_eq!(segments[0].left_start_ms, 0);
        assert_eq!(segments[0].left_end_ms, 15_000);
        assert_eq!(segments[0].right_start_ms, 5_000);
        assert_eq!(segments[0].right_end_ms, 20_000);
    }

    #[test]
    fn build_segments_consecutive_scenes_across_long_static_shot_stay_continuous() {
        // Scene 0 runs 0..60s (a 60s static shot), scene 1 runs 60..65s, scene 2 runs 65..70s.
        let left_ts = vec![0, 60_000, 65_000];
        let right_ts = vec![0, 60_000, 65_000];
        let pairs: Vec<MatchedScenePair> = left_ts
            .iter()
            .zip(&right_ts)
            .map(|(&l, &r)| MatchedScenePair {
                left_timestamp_ms: l,
                right_timestamp_ms: r,
            })
            .collect();

        let (segments, max_gap) =
            build_segments_from_pairs(&pairs, &left_ts, &right_ts, 70_000, 70_000, 30_000, false);
        assert_eq!(segments.len(), 1);
        assert_eq!(max_gap, 0);
        assert_eq!(segments[0].left_start_ms, 0);
        assert_eq!(segments[0].left_end_ms, 70_000);
        assert_eq!(
            classify_continuity(&segments, max_gap, 30_000),
            ContinuityKind::Continuous
        );
    }

    #[test]
    fn build_segments_splits_on_large_gap_and_offset_jump() {
        let pairs = vec![
            MatchedScenePair {
                left_timestamp_ms: 1_000,
                right_timestamp_ms: 6_000,
            },
            MatchedScenePair {
                left_timestamp_ms: 3_000,
                right_timestamp_ms: 8_000,
            },
            MatchedScenePair {
                left_timestamp_ms: 5_000,
                right_timestamp_ms: 10_000,
            },
            // Unmatched scenes at 20s and 40s -> 35s gap after scene 5s ends at 20s
            MatchedScenePair {
                left_timestamp_ms: 55_000,
                right_timestamp_ms: 60_000,
            },
            MatchedScenePair {
                left_timestamp_ms: 57_000,
                right_timestamp_ms: 62_000,
            },
        ];
        let left_ts = vec![1_000, 3_000, 5_000, 20_000, 40_000, 55_000, 57_000];
        let right_ts = vec![6_000, 8_000, 10_000, 25_000, 45_000, 60_000, 62_000];

        let (segments, max_gap) =
            build_segments_from_pairs(&pairs, &left_ts, &right_ts, 60_000, 65_000, 30_000, false);
        assert_eq!(segments.len(), 2);
        assert_eq!(max_gap, 35_000);
        assert_eq!(segments[0].left_start_ms, 1_000);
        assert_eq!(segments[0].left_end_ms, 20_000);
        assert_eq!(segments[0].matched_scenes, 3);
        assert_eq!(segments[0].total_scenes, 3);
        assert_eq!(segments[1].left_start_ms, 55_000);
        assert_eq!(segments[1].left_end_ms, 60_000);
        assert_eq!(segments[1].matched_scenes, 2);
        assert_eq!(segments[1].total_scenes, 2);
        assert_eq!(
            classify_continuity(&segments, max_gap, 30_000),
            ContinuityKind::Fragmented
        );
    }

    #[test]
    fn summarize_pair_audio_distinguishes_confirmed_mismatch_and_unavailable() {
        let a = make_audio(11, 48);
        let b_same = a.clone();
        let b_diff = AudioFingerprint {
            duration_ms: a.duration_ms,
            valid: a.valid.clone(),
            words: a.words.iter().map(|w| !w).collect(),
        };
        let short = AudioFingerprint {
            duration_ms: 1_240,
            valid: vec![true; 10],
            words: vec![1; 10],
        };

        let (v_ok, sim_ok) = summarize_pair_audio(Some(&a), Some(&b_same), Some(0));
        assert_eq!(v_ok, AudioVerdict::Confirmed);
        assert_eq!(sim_ok, Some(1000));

        let (v_bad, sim_bad) = summarize_pair_audio(Some(&a), Some(&b_diff), Some(0));
        assert_eq!(v_bad, AudioVerdict::Mismatch);
        assert!(sim_bad.unwrap_or(1000) < 750);

        assert_eq!(
            summarize_pair_audio(Some(&a), Some(&short), Some(0)),
            (AudioVerdict::Unavailable, None)
        );
        assert_eq!(
            summarize_pair_audio(None, Some(&a), Some(0)),
            (AudioVerdict::Unavailable, None)
        );
    }

    #[test]
    fn phash_static_caution_clears_when_audio_confirms_and_triggers_on_mismatch_or_unavailable() {
        // Static scenes: every scene has nearly identical pHash so off-diagonal min distance <= 10.
        let left_scenes: Vec<(u64, u64)> = (0..8)
            .map(|i| (i * 5_000, 0xAAAA_AAAA_AAAA_AAAA ^ (i & 1)))
            .collect();
        let mut right_scenes = left_scenes.clone();
        // Make a couple of aligned timestamps visually different so differing_scenes picks them.
        right_scenes[2].1 = 0x5555_5555_5555_5555;
        right_scenes[5].1 = 0x5555_5555_5555_FFFF;
        let left_blob = make_tier2_blob(&left_scenes);
        let right_blob = make_tier2_blob(&right_scenes);
        let anchor = MatchedScenePair {
            left_timestamp_ms: 0,
            right_timestamp_ms: 0,
        };
        let audio_a = make_audio(42, 60);
        let audio_diff = make_audio(99, 60);
        let cancel = AtomicBool::new(false);

        // Confirmed audio -> static_background_caution MUST be false even for a static lecture.
        let confirmed = collect_phash_visual_evidence(
            &PhashEvidenceRequest {
                left_blob: &left_blob,
                right_blob: &right_blob,
                left_duration_ms: 40_000,
                right_duration_ms: 40_000,
                anchor,
                max_distance: 10,
                intro_outro: false,
                veto_hit: false,
                left_audio: Some(&audio_a),
                right_audio: Some(&audio_a),
            },
            &cancel,
        )
        .expect("confirmed evidence");
        assert_eq!(confirmed.audio_verdict, AudioVerdict::Confirmed);
        assert!(!confirmed.static_background_caution);
        assert!(confirmed.differing_scenes.is_empty());

        // Mismatched audio -> static_background_caution MUST be true with differing scenes.
        let mismatch = collect_phash_visual_evidence(
            &PhashEvidenceRequest {
                left_blob: &left_blob,
                right_blob: &right_blob,
                left_duration_ms: 40_000,
                right_duration_ms: 40_000,
                anchor,
                max_distance: 10,
                intro_outro: false,
                veto_hit: false,
                left_audio: Some(&audio_a),
                right_audio: Some(&audio_diff),
            },
            &cancel,
        )
        .expect("mismatch evidence");
        assert_eq!(mismatch.audio_verdict, AudioVerdict::Mismatch);
        assert!(mismatch.static_background_caution);
        assert!(!mismatch.differing_scenes.is_empty());

        // Unavailable audio -> static_background_caution MUST stay true.
        let silent = collect_phash_visual_evidence(
            &PhashEvidenceRequest {
                left_blob: &left_blob,
                right_blob: &right_blob,
                left_duration_ms: 40_000,
                right_duration_ms: 40_000,
                anchor,
                max_distance: 10,
                intro_outro: false,
                veto_hit: false,
                left_audio: None,
                right_audio: None,
            },
            &cancel,
        )
        .expect("silent evidence");
        assert_eq!(silent.audio_verdict, AudioVerdict::Unavailable);
        assert!(silent.static_background_caution);
        assert!(!silent.differing_scenes.is_empty());
    }

    #[test]
    fn learned_evidence_builds_full_duration_segments_and_respects_audio_caution_gate() {
        // Static repeating embedding sequence (25s) with one diverging scene at t=12s.
        let mut left_rows = vec![vec![1.0_f32, 0.0]; 25];
        let mut right_rows = vec![vec![1.0_f32, 0.0]; 25];
        left_rows[12] = vec![1.0, 0.0];
        right_rows[12] = vec![0.0, 1.0];
        let left_seq = LearnedSequence::from_f32_rows(&left_rows, 2);
        let right_seq = LearnedSequence::from_f32_rows(&right_rows, 2);
        let audio_a = make_audio(7, 60);
        let audio_b = make_audio(77, 60);
        let cancel = AtomicBool::new(false);

        // Mismatch audio -> static caution true + differing scene at 12_000ms + full 0..25_000ms coverage.
        let mismatch = collect_learned_visual_evidence(
            &LearnedEvidenceRequest {
                left_seq: &left_seq,
                right_seq: &right_seq,
                left_duration_ms: 25_000,
                right_duration_ms: 25_000,
                left_start_ms: 0,
                left_end_ms: 24_000,
                right_start_ms: 0,
                right_end_ms: 24_000,
                stored_matched_scenes: 24,
                stored_clip_scenes: 25,
                veto_hit: false,
                left_audio: Some(&audio_a),
                right_audio: Some(&audio_b),
            },
            &cancel,
        )
        .expect("learned mismatch");
        assert_eq!(mismatch.audio_verdict, AudioVerdict::Mismatch);
        assert!(mismatch.static_background_caution);
        assert_eq!(mismatch.segments.len(), 1);
        assert_eq!(mismatch.segments[0].left_start_ms, 0);
        assert_eq!(mismatch.segments[0].left_end_ms, 25_000);
        assert!(
            mismatch
                .differing_scenes
                .iter()
                .any(|s| s.left_timestamp_ms == 12_000)
        );

        // Confirmed audio -> suppresses static_background_caution and clears differing scenes.
        let confirmed = collect_learned_visual_evidence(
            &LearnedEvidenceRequest {
                left_seq: &left_seq,
                right_seq: &right_seq,
                left_duration_ms: 25_000,
                right_duration_ms: 25_000,
                left_start_ms: 0,
                left_end_ms: 24_000,
                right_start_ms: 0,
                right_end_ms: 24_000,
                stored_matched_scenes: 24,
                stored_clip_scenes: 25,
                veto_hit: false,
                left_audio: Some(&audio_a),
                right_audio: Some(&audio_a),
            },
            &cancel,
        )
        .expect("learned confirmed");
        assert_eq!(confirmed.audio_verdict, AudioVerdict::Confirmed);
        assert!(!confirmed.static_background_caution);
        assert!(confirmed.differing_scenes.is_empty());
    }

    #[test]
    fn evidence_helpers_abort_immediately_when_cancelled() {
        let hashes = distinct_hashes(6);
        let scenes: Vec<(u64, u64)> = hashes
            .iter()
            .enumerate()
            .map(|(i, &h)| (u64::try_from(i).unwrap() * 3_000, h))
            .collect();
        let blob = make_tier2_blob(&scenes);
        let seq = LearnedSequence::from_f32_rows(&vec![vec![1.0_f32, 0.0]; 10], 2);
        let audio = make_audio(5, 48);
        let cancel = AtomicBool::new(true);

        let phash_err = collect_phash_visual_evidence(
            &PhashEvidenceRequest {
                left_blob: &blob,
                right_blob: &blob,
                left_duration_ms: 20_000,
                right_duration_ms: 20_000,
                anchor: MatchedScenePair {
                    left_timestamp_ms: 0,
                    right_timestamp_ms: 0,
                },
                max_distance: 10,
                intro_outro: false,
                veto_hit: false,
                left_audio: Some(&audio),
                right_audio: Some(&audio),
            },
            &cancel,
        );
        assert!(matches!(phash_err, Err(Error::Cancelled)));

        let learned_err = collect_learned_visual_evidence(
            &LearnedEvidenceRequest {
                left_seq: &seq,
                right_seq: &seq,
                left_duration_ms: 10_000,
                right_duration_ms: 10_000,
                left_start_ms: 0,
                left_end_ms: 9_000,
                right_start_ms: 0,
                right_end_ms: 9_000,
                stored_matched_scenes: 10,
                stored_clip_scenes: 10,
                veto_hit: false,
                left_audio: Some(&audio),
                right_audio: Some(&audio),
            },
            &cancel,
        );
        assert!(matches!(learned_err, Err(Error::Cancelled)));

        let audio_err =
            summarize_pair_audio_cancellable(Some(&audio), Some(&audio), Some(0), &cancel);
        assert!(matches!(audio_err, Err(Error::Cancelled)));
    }

    #[test]
    fn select_differing_scenes_respects_separation_and_orders_largest_difference_first() {
        let left = vec![
            ViewScene {
                timestamp_ms: 0,
                views: [0x0000_0000_0000_0001, 0, 0, 0, 0, 0],
            },
            ViewScene {
                timestamp_ms: 2_000,
                views: [0x0000_0000_0000_0001, 0, 0, 0, 0, 0],
            },
            ViewScene {
                timestamp_ms: 10_000,
                views: [0x0000_0000_0000_0001, 0, 0, 0, 0, 0],
            },
            ViewScene {
                timestamp_ms: 20_000,
                views: [0x0000_0000_0000_0001, 0, 0, 0, 0, 0],
            },
        ];
        let right = vec![
            ViewScene {
                timestamp_ms: 0,
                views: [0xFFFF_FFFF_FFFF_FFFE, 0, 0, 0, 0, 0],
            }, // 64-bit diff
            ViewScene {
                timestamp_ms: 2_000,
                views: [0xFFFF_FFFF_FFFF_FFFE, 0, 0, 0, 0, 0],
            }, // too close to 0ms
            ViewScene {
                timestamp_ms: 10_000,
                views: [0x0000_0000_00FF_FFFF, 0, 0, 0, 0, 0],
            }, // 23-bit diff
            ViewScene {
                timestamp_ms: 20_000,
                views: [0x0000_FFFF_FFFF_FFFF, 0, 0, 0, 0, 0],
            }, // 47-bit diff
        ];
        let picked = collect_phash_differing_scenes(&left, &right, 0, MAX_DIFFERING_SCENES);
        assert_eq!(picked.len(), 3);
        assert_eq!(picked[0].left_timestamp_ms, 0);
        assert_eq!(picked[1].left_timestamp_ms, 20_000);
        assert_eq!(picked[2].left_timestamp_ms, 10_000);
    }
}
