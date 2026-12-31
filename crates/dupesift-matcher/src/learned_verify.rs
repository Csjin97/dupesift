//! Precise scan, level 2: verification of a file pair with learned per-second embeddings.
//!
//! A sample pair matches when the cosine of the two embeddings is at least [`SAMPLE_THRESHOLD`]
//! ([`LearnedMatcher`], a [`SampleMatcher`]). The pair then goes through the same alignment as the
//! partial-clip path: offset voting (1 s buckets, +-2 bucket tolerance), monotone matching per offset
//! (`verify_alignment_with`), hollow guard, missed-scene guard, explained time and the 10 s guard
//! (`accept_pair_matched` with [`crate::partial::partial_clip_params`]). Intro/outro alignments are
//! rejected, as in the research engine the thresholds were measured with
//! (`run_final_union_evaluation.py::dupesift_align_core`, removed; `git show
//! d6d6b905:scripts/research/run_final_union_evaluation.py`).
//!
//! The temporal-difference veto ([`temporal_veto_fails`]) re-runs the alignment on normalized frame
//! differences with [`DIFF_THRESHOLD`]; callers apply it only to relations the pHash path did not
//! find and only when the matched segment is static on both sides by pHash ([`LearnedMatch::is_static`]),
//! so copies with camera motion (the recovered FIVR ND camera-shake pair) are not vetoed.
//!
//! Samples are placed on a 1 s grid (`timestamp = index * 1000`) and handed to the alignment as
//! [`SceneHash`] values whose `phash` carries `index + 1`; [`LearnedMatcher`] reads the embedding of
//! that index. A sample whose stored pHash is uninformative (black or flat frame) gets `phash = 0` and
//! is skipped like on the pHash path; the research counted every sample, which let shared black padding
//! match. Sequences without stored pHashes keep every sample.

use dupesift_core::types::FileId;
use dupesift_fingerprint::hamming_distance;
use dupesift_fingerprint::tier2::SceneHash;

use crate::audio::AudioEvidence;
use crate::learned::dot_i8;
use crate::partial::{
    AnchorParams, ClipAlignment, accept_pair_on_grid, alignments_covered_ms,
    explained_with_covered_x1000, is_intro_outro, is_uninformative_phash, partial_clip_params,
    verify_alignment_with,
};
use crate::similarity::SampleMatcher;

/// Per-sample cosine at or above which two learned samples match (recalibrated for the distilled
/// student `student_medium256_ep30_v1` in `docs/research/student-swap-eval-2026-11-28.md`).
pub const SAMPLE_THRESHOLD: f32 = 0.70;
pub const AUDIO_BOOST_SAMPLE_THRESHOLD: f32 = 0.63;
/// Cosine threshold of the temporal-difference alignment (E2 follow-up `θ_diff`, unchanged).
pub const DIFF_THRESHOLD: f32 = 0.40;
/// The veto rejects when the difference alignment matches fewer samples than this.
pub const VETO_MIN_VOTES: usize = 3;
/// The veto rejects when the difference alignment explains less than this (per mille).
pub const VETO_MIN_EXPLAINED_X1000: u32 = 200;
/// Neighbouring samples whose pHash differ by at most this many bits are static.
pub const STATIC_MAX_PHASH_DISTANCE: u32 = 2;
/// A matched segment is static when at least this share (per mille) of its samples is static.
pub const STATIC_MIN_SHARE_X1000: u32 = 800;
/// Spacing of learned samples (1 fps).
pub const SAMPLE_INTERVAL_MS: u64 = 1_000;
/// Above this many cells, use the candidate's hint band or stream all votes without a cache.
pub const MAX_DENSE_CELLS: usize = 16_000_000;
/// Half width of the voting band around the offset hint for pairs above [`MAX_DENSE_CELLS`].
pub const HINT_BAND_MS: i64 = 120_000;
/// Maximum consecutive informative clip samples missed inside a dense learned gap. Matches
/// [`crate::whole::WholeFileParams::max_missed_scenes`] (20 s at 1 fps) without altering the pHash
/// `partial_clip_params()` default (12).
pub const LEARNED_MAX_MISSED_SCENES: usize = 20;
/// Minimum base-dense time (ms, using `partial_clip_params().max_missed_scenes() == 12`) required
/// before gaps in `13..=LEARNED_MAX_MISSED_SCENES` may lift an alignment over `min_explained_x1000`.
/// Prevents sparse chance anchors (e.g. 3 matches at 0, 21, 44 s) from inflating explained time.
pub const LEARNED_BRIDGED_MIN_BASE_DENSE_MS: u64 = 10_000;
/// Minimum matched-sample density (per mille of bridged dense seconds, ≈ 1 match per 8.3 s window)
/// required when an alignment relies on gaps beyond `partial_clip_params().max_missed_scenes()`.
pub const LEARNED_BRIDGED_MIN_DENSITY_X1000: u32 = 120;
/// Version of the verification rule; part of the learned relation version.
pub const VERIFY_LAYOUT: &str = "align-partial-v1/theta0.70/miss20-d10-120/diff0.40-v3-e200/static2-800/blank0/recurrence1/speed1/sync1/order2/bidir1/peer3/insert2/short-motion5/run-motion1";

/// Votes a bucket needs before it is verified: an offset with fewer matching sample pairs cannot
/// reach the three matched samples the partial parameters require.
const MIN_BUCKET_VOTES: usize = 3;
/// Vote tolerance in buckets (`MATCH_TOLERANCE_MS` / 1 s), as the research and the partial path.
const VOTE_SPREAD: i64 = 2;
const BUCKET_MS: i64 = 1_000;
/// One file's learned samples: `dims` int8 values per sample, value = int8 * the sample's scale.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LearnedSequence {
    dims: usize,
    values: Vec<i8>,
    scales: Vec<f32>,
    /// pHash of every sample (same frames), when stored; used by the static-segment check.
    phashes: Option<Vec<u64>>,
}

impl LearnedSequence {
    /// A stored sequence: `blob` holds `samples * dims` int8 values with one shared `scale`.
    #[must_use]
    pub fn from_int8(blob: &[u8], dims: usize, scale: f32, phashes: Option<Vec<u64>>) -> Self {
        let count = if dims == 0 { 0 } else { blob.len() / dims };
        let phashes = phashes.filter(|p| p.len() == count);
        Self {
            dims,
            values: blob[..count * dims]
                .iter()
                .map(|b| i8::from_le_bytes([*b]))
                .collect(),
            scales: vec![scale; count],
            phashes,
        }
    }

    /// A sequence of float rows, each quantized with its own scale (`max |x| / 127`).
    #[must_use]
    pub fn from_f32_rows(rows: &[Vec<f32>], dims: usize) -> Self {
        let mut out = Self {
            dims,
            ..Self::default()
        };
        for row in rows {
            let max = row.iter().fold(0f32, |m, x| m.max(x.abs()));
            let scale = if max > 0.0 { max / 127.0 } else { 0.0 };
            out.values.extend(row.iter().map(|x| {
                let q = if scale > 0.0 { x / scale } else { 0.0 };
                #[allow(clippy::cast_possible_truncation)]
                let q = q.round().clamp(-127.0, 127.0) as i8;
                q
            }));
            out.scales.push(scale);
        }
        out
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.scales.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.scales.is_empty()
    }

    #[must_use]
    pub fn dims(&self) -> usize {
        self.dims
    }

    fn row(&self, i: usize) -> &[i8] {
        &self.values[i * self.dims..(i + 1) * self.dims]
    }

    fn row_f32(&self, i: usize) -> Vec<f32> {
        self.row(i)
            .iter()
            .map(|v| f32::from(*v) * self.scales[i])
            .collect()
    }

    /// Cosine estimate of sample `i` here and sample `j` of `other`.
    #[must_use]
    pub fn cosine(&self, i: usize, other: &Self, j: usize) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        let dot = dot_i8(self.row(i), other.row(j)) as f32;
        dot * self.scales[i] * other.scales[j]
    }

    /// Mean of samples `range`, L2-normalized like a level-1 window (before projection). `None` when the
    /// range is empty or out of bounds.
    #[must_use]
    pub fn pooled(&self, range: std::ops::Range<usize>) -> Option<Vec<f32>> {
        if range.is_empty() || range.end > self.len() {
            return None;
        }
        let mut acc = vec![0f32; self.dims];
        for i in range.clone() {
            for (a, x) in acc.iter_mut().zip(self.row_f32(i)) {
                *a += x;
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let n = range.len() as f32;
        let norm = acc.iter().map(|x| (x / n) * (x / n)).sum::<f32>().sqrt() + 1e-7;
        Some(acc.into_iter().map(|x| x / n / norm).collect())
    }

    /// Normalized frame differences `(x[t+1] - x[t]) / (|x[t+1] - x[t]| + 1e-7)` (research `mode="diff"`).
    /// Identical neighbours give a zero row, which never matches.
    #[must_use]
    pub fn differences(&self) -> Self {
        self.differences_at(1)
    }

    pub(crate) fn differences_at(&self, step: usize) -> Self {
        let rows: Vec<Vec<f32>> = (step..self.len())
            .map(|t| {
                let (prev, next) = (self.row_f32(t - step), self.row_f32(t));
                let diff: Vec<f32> = next.iter().zip(&prev).map(|(n, p)| n - p).collect();
                let norm = diff.iter().map(|x| x * x).sum::<f32>().sqrt() + 1e-7;
                diff.into_iter().map(|x| x / norm).collect()
            })
            .collect();
        Self::from_f32_rows(&rows, self.dims)
    }

    /// Whether at least [`STATIC_MIN_SHARE_X1000`] of `positions` (sample indices) hold a frame within
    /// [`STATIC_MAX_PHASH_DISTANCE`] of the previous sample. `None` without stored pHashes.
    #[must_use]
    pub fn static_share_holds(&self, positions: &[usize]) -> Option<bool> {
        let phashes = self.phashes.as_ref()?;
        let usable: Vec<usize> = positions
            .iter()
            .copied()
            .filter(|&p| p >= 1 && p < phashes.len())
            .collect();
        if usable.is_empty() {
            return Some(false);
        }
        let still = usable
            .iter()
            .filter(|&&p| hamming_distance(phashes[p], phashes[p - 1]) <= STATIC_MAX_PHASH_DISTANCE)
            .count();
        Some(still * 1000 >= usable.len() * STATIC_MIN_SHARE_X1000 as usize)
    }

    /// Samples as alignment input: timestamp `i * 1000`, `phash = i + 1` (the matcher's row key), or
    /// 0 (uninformative) for a sample whose stored pHash is uninformative (a black or flat frame), as
    /// the pHash path skips them. Without that rule two different videos padded with the same black
    /// screen matched over the padding (synthetic `black_pad_*` false positives).
    fn grid(&self) -> Vec<SceneHash> {
        (0..self.len())
            .map(|i| SceneHash {
                timestamp_ms: i as u64 * SAMPLE_INTERVAL_MS,
                phash: if self
                    .phashes
                    .as_ref()
                    .is_some_and(|p| is_uninformative_phash(p[i]))
                {
                    0
                } else {
                    i as u64 + 1
                },
            })
            .collect()
    }

    /// Whether per-sample pHashes are stored for this sequence (`false` for legacy v002 rows).
    #[must_use]
    pub fn has_phashes(&self) -> bool {
        self.phashes.is_some()
    }

    pub(crate) fn sample_phashes(&self) -> &[u64] {
        self.phashes.as_deref().unwrap_or_default()
    }

    #[must_use]
    pub(crate) fn is_informative_at(&self, i: usize) -> bool {
        self.phashes
            .as_ref()
            .is_none_or(|p| p.get(i).is_some_and(|&h| !is_uninformative_phash(h)))
    }

    /// First and last informative (non-black/flat) sample indices, or `None` when no informative
    /// sample exists. Without stored pHashes, every sample counts as informative.
    #[must_use]
    pub fn informative_bounds(&self) -> Option<(usize, usize)> {
        if self.is_empty() {
            return None;
        }
        let Some(phashes) = self.phashes.as_ref() else {
            return Some((0, self.len() - 1));
        };
        let first = phashes.iter().position(|&h| !is_uninformative_phash(h))?;
        let last = phashes.iter().rposition(|&h| !is_uninformative_phash(h))?;
        Some((first, last))
    }

    /// A long, unchanged lead-in that dominates a short clip, followed by
    /// at least ten seconds of body (eleven samples at one-second spacing).
    pub(crate) fn static_leader_len(&self) -> Option<usize> {
        if self.len() > 120 {
            return None;
        }
        let hashes = self.phashes.as_ref()?;
        let first = hashes.first()?;
        let n = hashes.iter().take_while(|h| *h == first).count();
        (n >= 30 && n > self.len() / 2 && self.len() - n >= 11).then_some(n)
    }

    fn duration_ms(&self) -> u64 {
        self.len() as u64 * SAMPLE_INTERVAL_MS
    }
}

/// Learned samples match when their cosine reaches `threshold`. The scenes passed to the alignment
/// must come from [`LearnedSequence::grid`] of `clip` and `source`.
#[derive(Debug, Clone, Copy)]
pub struct LearnedMatcher<'a> {
    pub clip: &'a LearnedSequence,
    pub source: &'a LearnedSequence,
    pub threshold: f32,
}

impl SampleMatcher for LearnedMatcher<'_> {
    #[inline]
    fn is_informative(&self, sample: &SceneHash) -> bool {
        sample.phash != 0
    }

    #[inline]
    fn matches(&self, a: &SceneHash, b: &SceneHash) -> bool {
        let (Some(i), Some(j)) = (
            a.phash.checked_sub(1).and_then(|i| usize::try_from(i).ok()),
            b.phash.checked_sub(1).and_then(|j| usize::try_from(j).ok()),
        ) else {
            return false;
        };
        i < self.clip.len()
            && j < self.source.len()
            && self.clip.cosine(i, self.source, j) >= self.threshold
    }
}

#[derive(Clone, Copy)]
struct VerifyControl<'a> {
    dense_limit: usize,
    cancelled: &'a dyn Fn() -> bool,
}

impl Default for VerifyControl<'_> {
    fn default() -> Self {
        Self {
            dense_limit: MAX_DENSE_CELLS,
            cancelled: &|| false,
        }
    }
}

struct SimilarityTable {
    clip_len: usize,
    source_len: usize,
    values: Vec<u8>,
    bands: Option<Vec<(usize, usize)>>,
}

impl SimilarityTable {
    fn build(
        matcher: &LearnedMatcher<'_>,
        clip_grid: &[SceneHash],
        source_grid: &[SceneHash],
        offset_hint_ms: Option<i64>,
        dense_limit: usize,
    ) -> Self {
        let band = if clip_grid.len().saturating_mul(source_grid.len()) > dense_limit {
            // A missing hint must never prune offsets. Leave the cache empty so
            // voting and subsequent alignment both use the original matcher.
            if offset_hint_ms.is_none() {
                return Self {
                    clip_len: clip_grid.len(),
                    source_len: source_grid.len(),
                    values: Vec::new(),
                    bands: None,
                };
            }
            offset_hint_ms
        } else {
            None
        };
        let width = if band.is_some() {
            usize::try_from(HINT_BAND_MS / BUCKET_MS * 2 + 1).unwrap_or(usize::MAX)
        } else {
            source_grid.len()
        };
        let mut values = vec![0; clip_grid.len().saturating_mul(width)];
        let mut bands = band.map(|_| Vec::with_capacity(clip_grid.len()));
        for (i, clip_sample) in clip_grid.iter().enumerate() {
            let (lo, hi) = source_bounds(i, source_grid.len(), band);
            if let Some(ranges) = bands.as_mut() {
                ranges.push((lo, hi));
            }
            if !matcher.is_informative(clip_sample) {
                continue;
            }
            for j in lo..hi {
                if matcher.is_informative(&source_grid[j])
                    && matcher.matches(clip_sample, &source_grid[j])
                {
                    values[i * width + j - lo] = 1;
                }
            }
        }
        Self {
            clip_len: clip_grid.len(),
            source_len: source_grid.len(),
            values,
            bands,
        }
    }

    fn matches_at(&self, clip: usize, source: usize) -> Option<bool> {
        if self.values.is_empty() || clip >= self.clip_len || source >= self.source_len {
            return None;
        }
        let (start, end) = self
            .bands
            .as_ref()
            .map_or((0, self.source_len), |bands| bands[clip]);
        if source < start || source >= end {
            return None;
        }
        Some(
            source
                .checked_sub(start)
                .and_then(|column| self.values.get(clip * self.width() + column))
                .is_some_and(|&matched| matched != 0),
        )
    }

    fn source_bounds(&self, clip: usize) -> (usize, usize) {
        self.bands
            .as_ref()
            .map_or((0, self.source_len), |bands| bands[clip])
    }

    fn width(&self) -> usize {
        self.values.len() / self.clip_len.max(1)
    }
}

struct CachedMatcher<'a> {
    matcher: &'a LearnedMatcher<'a>,
    table: &'a SimilarityTable,
}

impl CachedMatcher<'_> {
    // Unlike alignment, voting and excerpt checks never extend a hint band.
    fn voted(&self, i: usize, j: usize, clip: &SceneHash, source: &SceneHash) -> bool {
        if self.table.values.is_empty() {
            self.matcher.matches(clip, source)
        } else {
            self.table.matches_at(i, j) == Some(true)
        }
    }
}

impl SampleMatcher for CachedMatcher<'_> {
    fn is_informative(&self, sample: &SceneHash) -> bool {
        sample.phash != 0
    }

    fn matches(&self, a: &SceneHash, b: &SceneHash) -> bool {
        let (Some(i), Some(j)) = (
            a.phash.checked_sub(1).and_then(|i| usize::try_from(i).ok()),
            b.phash.checked_sub(1).and_then(|j| usize::try_from(j).ok()),
        ) else {
            return false;
        };
        self.table
            .matches_at(i, j)
            .unwrap_or_else(|| self.matcher.matches(a, b))
    }
}

/// An overlay can change the pHash and replace the soundtrack while preserving
/// motion in the main picture. Demand unique, mutual nearest changes at the
/// same instant across most of the video. Repeating cycles fail on ties.
#[must_use]
pub fn synchronized_changes(left: &LearnedSequence, right: &LearnedSequence) -> bool {
    if !(36..=120).contains(&left.len()) || left.len() != right.len() || left.dims() != right.dims()
    {
        return false;
    }
    let (a, b) = (left.differences(), right.differences());
    let unique = (0..a.len())
        .filter(|&i| {
            let aligned = a.cosine(i, &b, i);
            aligned >= 0.30
                && (0..a.len()).all(|j| {
                    i == j || (a.cosine(i, &b, j) < aligned && a.cosine(j, &b, i) < aligned)
                })
        })
        .count();
    unique * 5 >= a.len() * 3
}

// With fewer than ten samples a real excerpt may have only a few transitions.
// Multiple supported shifts require the full motion check even for short clips.
fn competing_offsets(a: &LearnedSequence, b: &LearnedSequence) -> bool {
    let mut votes = [0u8; 17]; // offsets -8..=8 for equal lengths up to nine
    let mut supported = 0;
    for i in 0..a.len() {
        for j in 0..b.len() {
            if a.is_informative_at(i)
                && b.is_informative_at(j)
                && a.cosine(i, b, j) >= SAMPLE_THRESHOLD
            {
                let count = &mut votes[i + b.len() - 1 - j];
                *count += 1;
                if usize::from(*count) == MIN_BUCKET_VOTES {
                    supported += 1;
                    if supported == 2 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

const SHORT_MOTION_LIMIT: usize = 45;
const EXTENDED_MOTION_LIMIT: usize = 2 * SHORT_MOTION_LIMIT;

// A frame anchor can identify a low-motion copy even when its changes disagree.
// Otherwise count visual votes and distinct source samples supporting them.
fn unanchored_votes(source: &LearnedSequence, clip: &LearnedSequence) -> Option<(usize, usize)> {
    let mut votes = 0;
    let mut covered = 0;
    for (i, &p) in source.sample_phashes().iter().enumerate() {
        let before = votes;
        for (j, &q) in clip.sample_phashes().iter().enumerate() {
            if !is_uninformative_phash(p)
                && !is_uninformative_phash(q)
                && source.cosine(i, clip, j) >= SAMPLE_THRESHOLD
            {
                if hamming_distance(p, q) <= STATIC_MAX_PHASH_DISTANCE {
                    return None;
                }
                votes += 1;
            } else if source.len() > SHORT_MOTION_LIMIT {
                // Longer clips must be ambiguous at every sample pairing.
                // Stop on the first counterexample, including blank frames.
                return None;
            }
        }
        covered += usize::from(votes > before);
    }
    Some((votes, covered))
}

// Short talking-head excerpts may have continuously changing hashes but
// unrelated motion. Look for three changes agreeing at one time shift.
fn unrelated_short_motion(a: &LearnedSequence, b: &LearnedSequence, matched: usize) -> bool {
    if !(4..=EXTENDED_MOTION_LIMIT).contains(&a.len())
        || !(4..=EXTENDED_MOTION_LIMIT).contains(&b.len())
        || !a.has_phashes()
        || !b.has_phashes()
        || a.sample_phashes() == b.sample_phashes()
    {
        return false;
    }
    let required = if a.len() != b.len() || a.len() > SHORT_MOTION_LIMIT {
        // A real excerpt can repeat within a small part of the source.
        // Require ambiguity across most of the source as well as enough
        // visual votes to seed alignment at the average shift.
        let (clip, source) = if a.len() < b.len() { (a, b) } else { (b, a) };
        if clip.len() < 10 {
            return false;
        }
        let Some((votes, covered)) = unanchored_votes(source, clip) else {
            return false;
        };
        let shifts = a.len() + b.len() - 1;
        if covered * 2 <= source.len() || votes < shifts * MIN_BUCKET_VOTES {
            return false;
        }
        MIN_BUCKET_VOTES
    } else if a.len() < 10 && !competing_offsets(a, b) {
        // At most half the clip and only the minimum three matches: a shared
        // background can explain all three. Preserve a near-identical frame
        // anchor, otherwise require the two transitions of a three-frame copy.
        if matched != MIN_BUCKET_VOTES || matched * 2 > a.len() {
            return false;
        }
        if unanchored_votes(a, b).is_none() {
            return false;
        }
        MIN_BUCKET_VOTES - 1
    } else {
        MIN_BUCKET_VOTES
    };
    let (x, y) = (a.differences(), b.differences());
    let mut votes = [0u8; 2 * EXTENDED_MOTION_LIMIT];
    for i in 0..x.len() {
        for j in 0..y.len() {
            if x.cosine(i, &y, j) >= 0.30 {
                let count = &mut votes[i + y.len() - j];
                *count += 1;
                if usize::from(*count) >= required {
                    return false;
                }
            }
        }
    }
    true
}

/// An accepted learned alignment of a pair.
#[derive(Debug, Clone, PartialEq)]
pub struct LearnedMatch {
    /// The shorter file (the partial path's clip); `alignment.source` is the other one.
    pub clip: FileId,
    pub alignment: ClipAlignment,
    pub explained_x1000: u32,
    /// Matched clip sample indices (union over the accepted offsets).
    pub clip_positions: Vec<usize>,
    /// Matched source sample indices, in the same order.
    pub source_positions: Vec<usize>,
}

impl LearnedMatch {
    /// Whether the matched segment is static by pHash on both sides. Missing pHashes count as static
    /// (the research rule, which vetoed without a static condition).
    #[must_use]
    pub fn is_static(&self, clip: &LearnedSequence, source: &LearnedSequence) -> bool {
        clip.static_share_holds(&self.clip_positions)
            .unwrap_or(true)
            && source
                .static_share_holds(&self.source_positions)
                .unwrap_or(true)
    }
}

/// Result of the alignment on one pair of sequences.
#[derive(Debug, Clone, PartialEq)]
struct Aligned {
    alignment: ClipAlignment,
    explained_x1000: u32,
    pairs: Vec<(usize, usize)>,
}

/// Runs the partial-path alignment for `clip` against `source` with sample threshold `threshold`.
/// Offset votes (1 s buckets, +-[`VOTE_SPREAD`]) over every informative sample pair that matches, or
/// over a band around the hint for very long pairs.
fn source_bounds(index: usize, source_len: usize, band: Option<i64>) -> (usize, usize) {
    let Some(hint) = band else {
        return (0, source_len);
    };
    let center = i64::try_from(index).unwrap_or(i64::MAX) + hint.div_euclid(BUCKET_MS);
    let radius = HINT_BAND_MS / BUCKET_MS;
    (
        usize::try_from((center - radius).max(0)).unwrap_or(0),
        usize::try_from((center + radius + 1).max(0))
            .unwrap_or(0)
            .min(source_len),
    )
}

fn offset_votes(
    matcher: &CachedMatcher<'_>,
    clip_grid: &[SceneHash],
    source_grid: &[SceneHash],
    cancelled: &dyn Fn() -> bool,
) -> Option<(i64, Vec<usize>)> {
    let table = matcher.table;
    let min_bucket = -(i64::try_from(table.clip_len).unwrap_or(i64::MAX) - 1) - VOTE_SPREAD;
    let max_bucket = i64::try_from(table.source_len).unwrap_or(i64::MAX) - 1 + VOTE_SPREAD;
    let count = usize::try_from(max_bucket - min_bucket + 1).unwrap_or(usize::MAX);
    let mut votes = vec![0; count];
    for (i, clip_sample) in clip_grid.iter().enumerate() {
        if table.values.is_empty() && cancelled() {
            return None;
        }
        if clip_sample.phash == 0 {
            continue;
        }
        let (lo, hi) = table.source_bounds(i);
        for (j, sample) in source_grid.iter().enumerate().take(hi).skip(lo) {
            if matcher.voted(i, j, clip_sample, sample) {
                let center = i64::try_from(j).unwrap_or(i64::MAX) - i64::try_from(i).unwrap_or(0);
                for bucket in center - VOTE_SPREAD..=center + VOTE_SPREAD {
                    let index = usize::try_from(bucket - min_bucket).unwrap_or(usize::MAX);
                    votes[index] += 1;
                }
            }
        }
    }
    Some((min_bucket, votes))
}

/// Dense time (ms) over sorted, unique matched clip positions counting only adjacent gaps that skip
/// at most `max_missed` informative clip samples.
fn dense_ms_over_positions(
    clip: &[SceneHash],
    matched_positions: &[usize],
    max_missed: usize,
) -> u64 {
    let mut dense = 0u64;
    for pair in matched_positions.windows(2) {
        let missed = clip[pair[0] + 1..pair[1]]
            .iter()
            .filter(|s| !is_uninformative_phash(s.phash))
            .count();
        if missed <= max_missed {
            dense += clip[pair[1]]
                .timestamp_ms
                .saturating_sub(clip[pair[0]].timestamp_ms);
        }
    }
    dense
}

// A continuous excerpt can be small relative to both videos. Keep just
// the supported diagonal, never unrelated matches at other offsets.
fn moving_excerpt(
    matcher: &CachedMatcher<'_>,
    grid: &[SceneHash],
    source_grid: &[SceneHash],
    verified: &[(i64, ClipAlignment)],
    params: AnchorParams,
) -> Option<Aligned> {
    let visual = matcher.matcher;
    if visual.threshold < SAMPLE_THRESHOLD {
        return None;
    }
    let spacing = crate::partial::mean_sample_spacing_ms(grid);
    let solid: Vec<_> = verified
        .iter()
        .filter(|(_, a)| !crate::partial::is_hollow(a, spacing))
        .map(|&(_, a)| a)
        .collect();
    let covered = alignments_covered_ms(&solid);
    if covered < LEARNED_BRIDGED_MIN_BASE_DENSE_MS
        || explained_with_covered_x1000(grid, covered) >= params.min_explained_x1000()
    {
        return None;
    }
    let mut changes = None;
    let mut best = None;
    for &(offset, hit) in verified {
        if hit.matched_scenes < 11 || crate::partial::is_hollow(&hit, spacing) {
            continue;
        }
        let shift = offset / BUCKET_MS;
        let clip_base = usize::try_from(-shift).unwrap_or_default();
        let source_base = usize::try_from(shift).unwrap_or_default();
        let len = (grid.len() - clip_base).min(visual.source.len() - source_base);
        let mut start = 0;
        for end in 0..=len {
            if end < len
                && matcher.voted(
                    clip_base + end,
                    source_base + end,
                    &grid[clip_base + end],
                    &source_grid[source_base + end],
                )
            {
                continue;
            }
            let n = end - start;
            let (a, b) = (clip_base + start, source_base + start);
            start = end + 1;
            // Eleven samples span the existing ten-second minimum.
            if n < 11 || best.is_some_and(|(count, _, _)| count >= n) {
                continue;
            }
            let (clip_changes, source_changes) = changes.get_or_insert_with(|| {
                (
                    visual.clip.differences_at(3),
                    visual.source.differences_at(3),
                )
            });
            let votes = (0..n - 3)
                .filter(|&k| clip_changes.cosine(a + k, source_changes, b + k) >= DIFF_THRESHOLD)
                .count();
            if votes * 2 > n - 3 {
                best = Some((n, a, b));
            }
        }
    }
    let (n, a, b) = best?;
    let first = grid[a].timestamp_ms;
    let last = grid[a + n - 1].timestamp_ms;
    let start = u64::try_from(b).ok()? * SAMPLE_INTERVAL_MS;
    Some(Aligned {
        alignment: ClipAlignment {
            source: solid.first()?.source,
            source_offset: i64::try_from(start).ok()? - i64::try_from(first).ok()?,
            matched_scenes: n,
            clip_scenes: grid.len(),
            coverage_x1000: u32::try_from(n * 1000 / grid.len()).ok()?,
            start_ms: start,
            end_ms: start + (last - first),
            clip_start_ms: first,
            clip_end_ms: last,
            clip_max_gap_ms: SAMPLE_INTERVAL_MS,
            clip_dense_ms: last - first,
        },
        explained_x1000: explained_with_covered_x1000(grid, last - first),
        pairs: (0..n).map(|k| (a + k, b + k)).collect(),
    })
}

#[allow(clippy::too_many_lines)]
fn align(
    clip: &LearnedSequence,
    source_id: FileId,
    source: &LearnedSequence,
    threshold: f32,
    offset_hint_ms: Option<i64>,
    params: AnchorParams,
    control: VerifyControl<'_>,
) -> Result<Aligned, VerifyFailure> {
    if clip.is_empty() || source.is_empty() || clip.dims() != source.dims() {
        return Err(VerifyFailure::InvalidInput);
    }
    let matcher = LearnedMatcher {
        clip,
        source,
        threshold,
    };
    let clip_grid = clip.grid();
    let source_grid = source.grid();
    let similarity = SimilarityTable::build(
        &matcher,
        &clip_grid,
        &source_grid,
        offset_hint_ms,
        control.dense_limit,
    );
    let cached_matcher = CachedMatcher {
        matcher: &matcher,
        table: &similarity,
    };
    let (min_bucket, mut votes) =
        offset_votes(&cached_matcher, &clip_grid, &source_grid, control.cancelled)
            .ok_or(VerifyFailure::Cancelled)?;
    let forced_hint = offset_hint_ms.map(|hint| hint.div_euclid(BUCKET_MS));
    if let Some(bucket) = forced_hint {
        // The level-1 offset is always tried (it costs one pass over the clip).
        if let Ok(index) = usize::try_from(bucket - min_bucket)
            && index < votes.len()
        {
            votes[index] = votes[index].max(MIN_BUCKET_VOTES);
        }
    }

    let mut verified: Vec<(i64, ClipAlignment)> = Vec::new();
    // A forced hint also reaches verification, even outside the voting range.
    let mut attempted = forced_hint.is_some();
    for (index, &count) in votes.iter().enumerate() {
        if count < MIN_BUCKET_VOTES {
            continue;
        }
        attempted = true;
        if similarity.values.is_empty() && (control.cancelled)() {
            return Err(VerifyFailure::Cancelled);
        }
        let bucket = min_bucket + i64::try_from(index).unwrap_or(i64::MAX);
        let offset = bucket * BUCKET_MS;
        if let Some(alignment) = verify_alignment_with(
            &clip_grid,
            source_id,
            &source_grid,
            offset,
            params,
            &cached_matcher,
            |_, _| {},
        ) {
            verified.push((offset, alignment));
        }
    }
    let votes_min = min_bucket;
    let votes_max = votes_min + i64::try_from(votes.len() - 1).unwrap_or(i64::MAX);
    if let Some(bucket) = forced_hint.filter(|&bucket| bucket < votes_min || bucket > votes_max)
        && let Some(alignment) = verify_alignment_with(
            &clip_grid,
            source_id,
            &source_grid,
            bucket * BUCKET_MS,
            params,
            &cached_matcher,
            |_, _| {},
        )
    {
        verified.push((bucket * BUCKET_MS, alignment));
    }
    if verified.is_empty() {
        return Err(if attempted {
            VerifyFailure::Alignment
        } else {
            VerifyFailure::NoBucket
        });
    }
    let matched_pairs = |offset: i64| -> Vec<(usize, usize)> {
        let mut pairs = Vec::new();
        if similarity.values.is_empty() && (control.cancelled)() {
            return pairs;
        }
        verify_alignment_with(
            &clip_grid,
            source_id,
            &source_grid,
            offset,
            params,
            &cached_matcher,
            |p, j| pairs.push((p, j)),
        );
        pairs
    };
    let Some(accepted) = accept_pair_on_grid(&clip_grid, &verified, params, true, |offset| {
        matched_pairs(offset).into_iter().map(|(p, _)| p).collect()
    }) else {
        if similarity.values.is_empty() && (control.cancelled)() {
            return Err(VerifyFailure::Cancelled);
        }
        return moving_excerpt(&cached_matcher, &clip_grid, &source_grid, &verified, params)
            .ok_or(VerifyFailure::Acceptance);
    };
    let best = accepted.alignment;

    // Union of the matched sample pairs of the solid offsets (the same set acceptance used).
    let spacing = crate::partial::mean_sample_spacing_ms(&clip_grid);
    let solid: Vec<&(i64, ClipAlignment)> = verified
        .iter()
        .filter(|(_, a)| !crate::partial::is_hollow(a, spacing))
        .collect();
    // Lexicographic sort + dedup by clip position kept the smallest source
    // position. Retain it directly so repeated offsets cannot fill a matrix.
    let mut earliest = vec![usize::MAX; clip_grid.len()];
    for &(offset, _) in &solid {
        for (i, j) in matched_pairs(*offset) {
            earliest[i] = earliest[i].min(j);
        }
    }
    let pairs: Vec<_> = earliest
        .into_iter()
        .enumerate()
        .filter(|&(_, j)| j != usize::MAX)
        .collect();
    let solid_alignments: Vec<ClipAlignment> = solid.iter().map(|(_, a)| *a).collect();
    let base_max_missed = partial_clip_params().max_missed_scenes();
    if params.min_explained_x1000() > 0 && params.max_missed_scenes() > base_max_missed {
        let clip_positions: Vec<usize> = pairs.iter().map(|&(p, _)| p).collect();
        let base_dense = dense_ms_over_positions(&clip_grid, &clip_positions, base_max_missed);
        let base_covered = alignments_covered_ms(&solid_alignments).min(base_dense);
        if explained_with_covered_x1000(&clip_grid, base_covered) < params.min_explained_x1000() {
            let bridged_dense =
                dense_ms_over_positions(&clip_grid, &clip_positions, params.max_missed_scenes());
            let matched_count = u64::try_from(clip_positions.len()).unwrap_or(u64::MAX);
            let density_ok = bridged_dense > 0
                && matched_count.saturating_mul(1_000_000)
                    >= bridged_dense.saturating_mul(u64::from(LEARNED_BRIDGED_MIN_DENSITY_X1000));
            if base_dense < LEARNED_BRIDGED_MIN_BASE_DENSE_MS || !density_ok {
                return Err(VerifyFailure::Acceptance);
            }
        }
    }
    let explained_x1000 =
        explained_with_covered_x1000(&clip_grid, alignments_covered_ms(&solid_alignments));
    Ok(Aligned {
        alignment: best,
        explained_x1000,
        pairs,
    })
}

/// Verifies a pair with learned samples. `offset_hint_ms` is `b`'s time minus `a`'s time (route L).
/// Returns the accepted match, or `None` (rejected, including intro/outro-only alignments).
#[cfg(test)]
#[must_use]
pub fn verify_learned_pair(
    a: FileId,
    a_seq: &LearnedSequence,
    b: FileId,
    b_seq: &LearnedSequence,
    offset_hint_ms: Option<i64>,
) -> Option<LearnedMatch> {
    verify_learned_pair_at_threshold(
        a,
        a_seq,
        b,
        b_seq,
        offset_hint_ms,
        SAMPLE_THRESHOLD,
        VerifyControl::default(),
    )
    .ok()
}

// Alignment counts matching query positions, so a repeated background on
// the query side can inflate support. Prefer the more varied visual trace
// on equal sample counts, independent of file discovery order.
pub(crate) fn clip_first(a: &LearnedSequence, b: &LearnedSequence) -> bool {
    let variation = |s: &LearnedSequence| {
        s.sample_phashes()
            .windows(2)
            .filter(|w| hamming_distance(w[0], w[1]) > STATIC_MAX_PHASH_DISTANCE)
            .count()
    };
    a.len()
        .cmp(&b.len())
        .then_with(|| variation(b).cmp(&variation(a)))
        .then_with(|| a.sample_phashes().cmp(b.sample_phashes()))
        .then_with(|| a.values.cmp(&b.values))
        .is_le()
}

fn verify_learned_pair_at_threshold(
    a: FileId,
    a_seq: &LearnedSequence,
    b: FileId,
    b_seq: &LearnedSequence,
    offset_hint_ms: Option<i64>,
    threshold: f32,
    control: VerifyControl<'_>,
) -> Result<LearnedMatch, VerifyFailure> {
    let a_is_clip = clip_first(a_seq, b_seq);
    let (clip, clip_seq, source, source_seq, hint) = if a_is_clip {
        (a, a_seq, b, b_seq, offset_hint_ms)
    } else {
        (b, b_seq, a, a_seq, offset_hint_ms.map(i64::wrapping_neg))
    };
    verify_directed(clip, clip_seq, source, source_seq, hint, threshold, control)
}

/// A weak alignment against a recurring background can explain many query
/// samples using just a few source frames. Verify the other direction too.
#[must_use]
pub(crate) fn reverse_support(
    hit: &LearnedMatch,
    clip: &LearnedSequence,
    source: &LearnedSequence,
) -> bool {
    verify_directed(
        hit.alignment.source,
        source,
        hit.clip,
        clip,
        Some(hit.alignment.source_offset.saturating_neg()),
        SAMPLE_THRESHOLD,
        VerifyControl::default(),
    )
    .is_ok()
}

fn verify_directed(
    clip: FileId,
    clip_seq: &LearnedSequence,
    source: FileId,
    source_seq: &LearnedSequence,
    hint: Option<i64>,
    threshold: f32,
    control: VerifyControl<'_>,
) -> Result<LearnedMatch, VerifyFailure> {
    let aligned = align(
        clip_seq,
        source,
        source_seq,
        threshold,
        hint,
        partial_clip_params().with_max_missed_scenes(LEARNED_MAX_MISSED_SCENES),
        control,
    )?;
    // Learned rejection keeps the single-alignment share of the raw duration on purpose: measuring it
    // as acceptance does (`aligned.explained_x1000`) let a 16 s overlap of a 73 s clip through (22%,
    // below the 40% clip contract) for +1 normal-corpus false positive (rejected-attempts).
    let clip_dur_ms = clip_seq.duration_ms();
    if crate::partial::weak_prefix(&aligned.alignment, clip_dur_ms, source_seq.duration_ms()) {
        return Err(VerifyFailure::WeakPrefix);
    }
    let clip_span_ms = aligned
        .alignment
        .clip_end_ms
        .saturating_sub(aligned.alignment.clip_start_ms);
    let single_share_x1000 = u32::try_from(
        clip_span_ms
            .saturating_mul(1000)
            .checked_div(clip_dur_ms)
            .unwrap_or(u64::MAX),
    )
    .unwrap_or(u32::MAX);
    if is_intro_outro(
        &aligned.alignment,
        single_share_x1000,
        Some(clip_dur_ms),
        Some(source_seq.duration_ms()),
    ) {
        return Err(VerifyFailure::IntroOutro);
    }
    // Sparse matches between long peers can stitch unrelated shots together
    // across the missed-sample allowance. Require one ordered excerpt with
    // ten distinct samples in twelve seconds on both timelines.
    let shorter = clip_seq.len().min(source_seq.len());
    if shorter >= 90
        && shorter * 5 >= clip_seq.len().max(source_seq.len()) * 4
        && aligned.pairs.len() * 3 < shorter
        && !aligned.pairs.windows(10).any(|w| {
            w[9].0 - w[0].0 < 12
                && w[9].1.abs_diff(w[0].1) < 12
                && w.windows(2).all(|p| p[0].0 < p[1].0 && p[0].1 < p[1].1)
        })
    {
        return Err(VerifyFailure::Ordered);
    }
    let (clip_positions, mut source_positions): (Vec<usize>, Vec<usize>) =
        aligned.pairs.into_iter().unzip();
    source_positions.sort_unstable();
    source_positions.dedup();
    Ok(LearnedMatch {
        clip,
        alignment: aligned.alignment,
        explained_x1000: aligned.explained_x1000,
        clip_positions,
        source_positions,
    })
}

/// The temporal-difference check of the veto at an explicit cosine threshold `diff_threshold`.
#[must_use]
pub fn temporal_veto_fails_at_threshold(
    clip_seq: &LearnedSequence,
    source_seq: &LearnedSequence,
    offset_hint_ms: Option<i64>,
    diff_threshold: f32,
) -> bool {
    if clip_seq.len() < 2 || source_seq.len() < 2 {
        return true;
    }
    let (dc, ds) = (clip_seq.differences(), source_seq.differences());
    match align(
        &dc,
        FileId(0),
        &ds,
        diff_threshold,
        offset_hint_ms,
        partial_clip_params().with_min_explained(VETO_MIN_EXPLAINED_X1000),
        VerifyControl::default(),
    ) {
        Err(_) => true,
        Ok(aligned) => {
            aligned.alignment.matched_scenes < VETO_MIN_VOTES
                || aligned.explained_x1000 < VETO_MIN_EXPLAINED_X1000
        }
    }
}

/// The temporal-difference check of the veto: true when the difference sequences do NOT align
/// (no accepted alignment, fewer than [`VETO_MIN_VOTES`] matched samples, or less than
/// [`VETO_MIN_EXPLAINED_X1000`] explained), i.e. the veto would reject the relation.
#[must_use]
pub fn temporal_veto_fails(
    clip_seq: &LearnedSequence,
    source_seq: &LearnedSequence,
    offset_hint_ms: Option<i64>,
) -> bool {
    temporal_veto_fails_at_threshold(clip_seq, source_seq, offset_hint_ms, DIFF_THRESHOLD)
}

/// Diagnostic for the last attempted threshold, before any downstream recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum VerifyFailure {
    InvalidInput,
    Cancelled,
    NoBucket,
    Alignment,
    Acceptance,
    WeakPrefix,
    IntroOutro,
    Ordered,
    ShortMotion,
    DiffVeto,
    ReverseSupport,
}

/// Final learned decision for a pair.
#[derive(Debug, Clone, PartialEq)]
pub struct LearnedDecision {
    /// The raw learned path accepted the pair (before the veto).
    pub matched: Option<LearnedMatch>,
    /// The veto rejected the relation (only possible for learned-only relations).
    pub vetoed: bool,
    /// Only for pass diagnostics. Later refinements may override the decision.
    pub failure: Option<VerifyFailure>,
}

impl LearnedDecision {
    /// The learned path keeps the relation.
    #[must_use]
    pub fn accepted(&self) -> bool {
        self.matched.is_some() && !self.vetoed
    }
}

/// Verifies a pair at explicit similarity thresholds (`sample_threshold`, `audio_boost_threshold`,
/// `diff_threshold`) and applies the veto when `phash_found` is false and the matched segment is
/// static. Used by [`decide_pair`] (with product defaults) and threshold recalibration tools.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn decide_pair_with_thresholds(
    a: FileId,
    a_seq: &LearnedSequence,
    b: FileId,
    b_seq: &LearnedSequence,
    offset_hint_ms: Option<i64>,
    phash_found: bool,
    audio: Option<&AudioEvidence>,
    sample_threshold: f32,
    audio_boost_threshold: f32,
    diff_threshold: f32,
) -> LearnedDecision {
    decide_pair_with_thresholds_cancellable(
        a,
        a_seq,
        b,
        b_seq,
        offset_hint_ms,
        phash_found,
        audio,
        sample_threshold,
        audio_boost_threshold,
        diff_threshold,
        &|| false,
    )
    .expect("unconditional verification cannot be cancelled")
}

/// Like [`decide_pair_with_thresholds`], returning None on cancellation.
/// A cancelled scan must not be persisted as a negative decision.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn decide_pair_with_thresholds_cancellable(
    a: FileId,
    a_seq: &LearnedSequence,
    b: FileId,
    b_seq: &LearnedSequence,
    offset_hint_ms: Option<i64>,
    phash_found: bool,
    audio: Option<&AudioEvidence>,
    sample_threshold: f32,
    audio_boost_threshold: f32,
    diff_threshold: f32,
    cancelled: &dyn Fn() -> bool,
) -> Option<LearnedDecision> {
    let stopped = std::cell::Cell::new(false);
    let stop = || {
        stopped.set(stopped.get() || cancelled());
        stopped.get()
    };
    let control = VerifyControl {
        cancelled: &stop,
        ..VerifyControl::default()
    };
    let visual = verify_learned_pair_at_threshold(
        a,
        a_seq,
        b,
        b_seq,
        offset_hint_ms,
        sample_threshold,
        control,
    );
    if stopped.get() {
        return None;
    }
    let matched = visual.or_else(|failure| {
        audio.ok_or(failure).and_then(|evidence| {
            verify_learned_pair_at_threshold(
                a,
                a_seq,
                b,
                b_seq,
                Some(evidence.offset_ms),
                audio_boost_threshold,
                control,
            )
        })
    });
    let matched = match matched {
        Ok(hit) => hit,
        Err(VerifyFailure::Cancelled) => return None,
        Err(failure) => {
            return Some(LearnedDecision {
                matched: None,
                vetoed: false,
                failure: Some(failure),
            });
        }
    };
    let (clip_seq, source_seq) = if matched.clip == a {
        (a_seq, b_seq)
    } else {
        (b_seq, a_seq)
    };
    let failure = if phash_found {
        None
    } else if unrelated_short_motion(clip_seq, source_seq, matched.alignment.matched_scenes) {
        Some(VerifyFailure::ShortMotion)
    } else if matched.is_static(clip_seq, source_seq)
        && temporal_veto_fails_at_threshold(
            clip_seq,
            source_seq,
            Some(matched.alignment.source_offset),
            diff_threshold,
        )
    {
        Some(VerifyFailure::DiffVeto)
    } else {
        None
    };
    Some(LearnedDecision {
        matched: Some(matched),
        vetoed: failure.is_some(),
        failure,
    })
}

/// Verifies a pair and applies the veto when `phash_found` is false and the matched segment is static.
#[must_use]
pub fn decide_pair(
    a: FileId,
    a_seq: &LearnedSequence,
    b: FileId,
    b_seq: &LearnedSequence,
    offset_hint_ms: Option<i64>,
    phash_found: bool,
    audio: Option<&AudioEvidence>,
) -> LearnedDecision {
    decide_pair_with_thresholds(
        a,
        a_seq,
        b,
        b_seq,
        offset_hint_ms,
        phash_found,
        audio,
        SAMPLE_THRESHOLD,
        AUDIO_BOOST_SAMPLE_THRESHOLD,
        DIFF_THRESHOLD,
    )
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
mod tests {
    use super::*;

    const D: usize = 64;

    /// Deterministic unit vectors (xorshift).
    fn unit_rows(seed: u64, count: usize) -> Vec<Vec<f32>> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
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
            .map(|x| ((x * 127.0).round().clamp(-127.0, 127.0) as i8).to_le_bytes()[0])
            .collect()
    }

    fn seq(rows: &[Vec<f32>], phashes: Option<Vec<u64>>) -> LearnedSequence {
        LearnedSequence::from_int8(&blob(rows), D, 1.0 / 127.0, phashes)
    }

    /// `rows` mixed with independent noise of weight `noise` (cosine to the original ~ 1/sqrt(1+n^2)).
    fn noisy(rows: &[Vec<f32>], seed: u64, noise: f32) -> Vec<Vec<f32>> {
        rows.iter()
            .zip(unit_rows(seed, rows.len()))
            .map(|(r, n)| {
                let v: Vec<f32> = r.iter().zip(&n).map(|(a, b)| a + noise * b).collect();
                let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                v.into_iter().map(|x| x / norm).collect()
            })
            .collect()
    }

    #[test]
    fn matcher_uses_the_cosine_threshold() {
        let rows = unit_rows(1, 4);
        let a = seq(&rows, None);
        let b = seq(&noisy(&rows, 9, 0.5), None); // cosine ~0.89
        let c = seq(&noisy(&rows, 9, 2.0), None); // cosine ~0.45
        let grid = a.grid();
        let m = LearnedMatcher {
            clip: &a,
            source: &b,
            threshold: SAMPLE_THRESHOLD,
        };
        assert!(m.matches(&grid[0], &grid[0]));
        assert!(!m.matches(&grid[0], &grid[1]), "unrelated samples");
        let m = LearnedMatcher {
            clip: &a,
            source: &c,
            threshold: SAMPLE_THRESHOLD,
        };
        assert!(!m.matches(&grid[2], &grid[2]));
        // Cosine estimate tracks the float value.
        let reference: f32 = rows[3].iter().zip(&rows[3]).map(|(x, y)| x * y).sum();
        assert!((a.cosine(3, &a, 3) - reference).abs() < 0.01);
    }

    #[test]
    fn equal_lengths_use_the_same_visual_query_after_id_reassignment() {
        let rows = unit_rows(90, 40);
        let steady = seq(&rows, Some(vec![0xaaaa; 40]));
        let changing = seq(&rows, Some((1..=40).map(|i| 0xff << (i % 2 * 8)).collect()));
        for (left, right) in [(1, 2), (2, 1)] {
            let hit = verify_learned_pair(FileId(left), &steady, FileId(right), &changing, None)
                .expect("same video");
            assert_eq!(hit.clip, FileId(right));
            assert!(reverse_support(&hit, &changing, &steady));
            assert!(!reverse_support(
                &hit,
                &changing,
                &seq(&unit_rows(91, 40), None)
            ));
        }
    }

    #[test]
    fn embedded_clip_is_found_at_its_offset_with_the_hint_or_without() {
        let source_rows = unit_rows(2, 120);
        // A 40 s clip of source seconds 50..90, re-encoded (noise), with 5 s of other content in front.
        let mut clip_rows = unit_rows(3, 5);
        clip_rows.extend(noisy(&source_rows[50..90], 4, 0.4));
        let clip = seq(&clip_rows, None);
        let source = seq(&source_rows, None);
        for hint in [None, Some(45_000)] {
            let m =
                verify_learned_pair(FileId(7), &source, FileId(3), &clip, hint.map(|h: i64| -h))
                    .expect("clip accepted");
            assert_eq!(m.clip, FileId(3), "the shorter file is the clip");
            assert_eq!(m.alignment.source, FileId(7));
            assert_eq!(m.alignment.source_offset, 45_000);
            assert!(m.alignment.matched_scenes >= 38, "{:?}", m.alignment);
            // 39 s of 44 s (5 s of other content in front).
            assert!(m.explained_x1000 >= 850, "{}", m.explained_x1000);
            assert_eq!(m.clip_positions.len(), m.source_positions.len());
            assert_eq!(m.source_positions[0], m.clip_positions[0] + 45);
        }
    }

    #[test]
    fn unrelated_and_too_short_pairs_are_rejected() {
        let a = seq(&unit_rows(5, 60), None);
        let b = seq(&unit_rows(6, 60), None);
        assert!(verify_learned_pair(FileId(1), &a, FileId(2), &b, Some(0)).is_none());
        // 4 shared seconds in a 60 s clip: below the 10 s guard and explained time.
        let mut rows = unit_rows(6, 60);
        rows[20..24].clone_from_slice(&unit_rows(5, 60)[20..24]);
        let c = seq(&rows, None);
        assert!(verify_learned_pair(FileId(1), &a, FileId(3), &c, None).is_none());
    }

    #[test]
    fn interior_motion_can_identify_a_short_part_of_two_long_videos() {
        let original = unit_rows(310, 80);
        let hashes = |n| Some((1..=n).map(|i: u64| i.wrapping_mul(0x9E37_79B9)).collect());
        let a = seq(&original, hashes(80));
        for count in [10, 11, 16] {
            let mut edit = unit_rows(311, 100);
            edit[45..45 + count].clone_from_slice(&original[32..32 + count]);
            let b = seq(&edit, hashes(100));
            let decision = decide_pair(FileId(1), &a, FileId(2), &b, None, false, None);
            assert_eq!(decision.accepted(), count >= 11, "{count}");
            if let Some(hit) = decision.matched {
                assert_eq!(hit.alignment.source_offset, 13_000);
                assert!(hit.explained_x1000 < 380);
            }
        }
    }

    #[test]
    fn shared_set_with_independent_motion_does_not_replace_explained_time() {
        let scene = |seed, start| {
            let mut rows = unit_rows(seed, 80);
            let set = unit_rows(98, 1);
            for row in &mut rows[start..start + 18] {
                for (v, common) in row.iter_mut().zip(&set[0]) {
                    *v = *v * 0.4 + common * 0.916_515;
                }
            }
            seq(&rows, None)
        };
        let a = scene(97, 32);
        let b = scene(99, 40);
        assert!((0..18).all(|k| a.cosine(32 + k, &b, 40 + k) >= SAMPLE_THRESHOLD));
        assert!(verify_learned_pair(FileId(1), &a, FileId(2), &b, None).is_none());
    }

    #[test]
    fn shared_intro_only_is_rejected() {
        // Two 90 s episodes sharing the first 20 s (intro), different afterwards.
        let intro = unit_rows(8, 20);
        let mut a_rows = intro.clone();
        a_rows.extend(unit_rows(9, 70));
        let mut b_rows = intro;
        b_rows.extend(unit_rows(10, 70));
        let (a, b) = (seq(&a_rows, None), seq(&b_rows, None));
        assert!(verify_learned_pair(FileId(1), &a, FileId(2), &b, Some(0)).is_none());
    }

    /// 28 s of black (pHash 0, the same embedding on both sides) then different content: the
    /// synthetic `black_pad_*` false positives. Black samples carry no content, as on the pHash path.
    fn black_padded(black: &[Vec<f32>], content_seed: u64) -> (Vec<Vec<f32>>, Vec<u64>) {
        let mut rows = black.to_vec();
        rows.extend(unit_rows(content_seed, 12));
        let mut phashes = vec![0u64; black.len()];
        phashes.extend((0..12u64).map(|i| (content_seed << 32) | (i * 0x0101_0101 + 1)));
        (rows, phashes)
    }

    #[test]
    fn shared_black_padding_alone_is_not_a_match() {
        let black = vec![unit_rows(11, 1).remove(0); 28];
        let (a_rows, a_ph) = black_padded(&black, 12);
        let (b_rows, b_ph) = black_padded(&black, 13);
        let (a, b) = (seq(&a_rows, Some(a_ph.clone())), seq(&b_rows, Some(b_ph)));
        assert!(verify_learned_pair(FileId(1), &a, FileId(2), &b, Some(0)).is_none());

        // The content after the padding, cut out as its own clip, still matches.
        let c = seq(&noisy(&a_rows[28..], 14, 0.2), Some(a_ph[28..].to_vec()));
        assert!(verify_learned_pair(FileId(1), &a, FileId(3), &c, Some(28_000)).is_some());
    }

    /// A 40 s static scene: every second shows nearly the same frame (identical pHash) with tiny
    /// embedding jitter, and different jitter in the other file (black screen / same studio).
    fn static_pair(seed: u64) -> (Vec<Vec<f32>>, Vec<Vec<f32>>) {
        let frame = unit_rows(seed, 1).remove(0);
        let a: Vec<Vec<f32>> = noisy(&vec![frame.clone(); 40], seed + 1, 0.15);
        let b: Vec<Vec<f32>> = noisy(&vec![frame; 40], seed + 2, 0.15);
        (a, b)
    }

    #[test]
    fn strong_audio_can_relax_only_the_visual_sample_threshold() {
        let a_rows = vec![
            {
                let mut row = vec![0.0; D];
                row[0] = 1.0;
                row
            };
            20
        ];
        let b_rows = vec![
            {
                let mut row = vec![0.0; D];
                row[0] = 0.66;
                row[1] = (1.0_f32 - 0.66 * 0.66).sqrt();
                row
            };
            20
        ];
        let a = seq(&a_rows, None);
        let b = seq(&b_rows, None);
        assert!(
            verify_learned_pair(FileId(1), &a, FileId(2), &b, Some(0)).is_none(),
            "the strict visual path must retain its threshold"
        );
        let evidence = AudioEvidence {
            offset_ms: 0,
            compared: 40,
            similarity_x1000: 900,
        };
        assert!(
            decide_pair(FileId(1), &a, FileId(2), &b, Some(0), true, Some(&evidence)).accepted(),
            "strong audio may enable a lower visual cosine without accepting audio alone"
        );
    }

    #[test]
    fn veto_rejects_a_static_learned_only_relation_but_not_a_phash_one() {
        let (a_rows, b_rows) = static_pair(20);
        let phashes = Some(vec![0xABCD_u64; 40]);
        let a = seq(&a_rows, phashes.clone());
        let b = seq(&b_rows, phashes);
        let learned_only = decide_pair(FileId(1), &a, FileId(2), &b, Some(0), false, None);
        assert!(learned_only.matched.is_some(), "raw cosine matches");
        assert!(learned_only.vetoed, "static, no motion agreement");
        assert_eq!(learned_only.failure, Some(VerifyFailure::DiffVeto));
        assert!(!learned_only.accepted());
        let with_phash = decide_pair(FileId(1), &a, FileId(2), &b, Some(0), true, None);
        assert!(!with_phash.vetoed, "never vetoes a relation pHash found");
        assert_eq!(with_phash.failure, None);
        assert!(with_phash.accepted());
    }

    #[test]
    fn short_shared_background_does_not_prove_a_copy() {
        // Shared scene on axis zero, independent foreground on disjoint axes.
        let scene = |base: usize, visible: [usize; 3], weight: f32| {
            let mut rows = vec![vec![0.0; D]; 6];
            for (i, row) in rows.iter_mut().enumerate() {
                row[0] = if visible.contains(&i) { weight } else { 0.70 };
                row[base + i] = (1.0 - row[0] * row[0]).sqrt();
            }
            let bank = if base == 1 { 0 } else { 32 };
            let hashes = (0..6).map(|i| 0xff << (bank + 4 * i)).collect();
            seq(&rows, Some(hashes))
        };
        let mut accepted = Vec::new();
        for (case, visible, weight) in [
            ("mixed", [0, 2, 5], 0.86),
            ("single", [0, 2, 4], 0.86),
            ("adjacent", [1, 3, 5], 0.95),
        ] {
            let a = scene(1, [0, 2, 4], weight);
            let b = scene(9, visible, weight);
            let decision = decide_pair(FileId(1), &a, FileId(2), &b, Some(0), false, None);
            let hit = decision.matched.as_ref().expect(case);
            assert_eq!(hit.alignment.matched_scenes, 3, "{case}");
            if decision.accepted() {
                accepted.push(case);
            }
        }
        assert!(accepted.is_empty(), "{accepted:?}");
    }

    #[test]
    fn short_partial_keeps_a_frame_anchor_or_two_masked_transitions() {
        let rows = unit_rows(33, 6);
        let hashes = vec![
            0xff,
            0xff00,
            0x00ff_0000,
            0xff00_0000,
            0x00ff_0000_0000,
            0xff00_0000_0000,
        ];
        let a = seq(&rows, Some(hashes.clone()));
        for masked in [false, true] {
            let mut other = unit_rows(34, 6);
            let mut other_hashes = vec![0xffff; 6];
            if masked {
                other[2..5].clone_from_slice(&noisy(&rows[1..4], 35, 0.3));
            } else {
                // Two separated copied frames plus a third after an insertion.
                for (i, j) in [(0, 0), (2, 3), (4, 5)] {
                    other[j].clone_from(&rows[i]);
                    other_hashes[j] = hashes[i];
                }
            }
            let b = seq(&other, Some(other_hashes));
            let decision = decide_pair(FileId(1), &a, FileId(2), &b, Some(0), false, None);
            assert!(decision.accepted(), "masked={masked}: {decision:?}");
        }
    }

    #[test]
    fn a_single_short_offset_does_not_need_three_matching_changes() {
        let a = unit_rows(21, 6);
        let mut b = unit_rows(22, 6);
        b[1..4].clone_from_slice(&a[1..4]);
        let hashes: Vec<_> = (1..=6u64)
            .map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15))
            .collect();
        let a = seq(&a, Some(hashes.clone()));
        let b = seq(&b, Some(hashes.into_iter().rev().collect()));
        assert!(!competing_offsets(&a, &b));
        assert!(!unrelated_short_motion(&a, &b, 3));
    }

    #[test]
    fn short_insert_needs_explained_time_not_just_three_frames() {
        let rows = unit_rows(91, 12);
        let a = seq(&rows, None);
        for n in [4, 5, 6] {
            let mut background = unit_rows(92, 12);
            background[2..2 + n].clone_from_slice(&rows[3..3 + n]);
            let b = seq(&background, None);
            // The 12 samples span 11 intervals; only 5/11 meets the 380 per mille bar.
            assert_eq!(
                verify_learned_pair(FileId(1), &a, FileId(2), &b, Some(-1000)).is_some(),
                n == 6
            );
        }
    }

    #[test]
    fn short_repeated_background_needs_matching_changes() {
        let (left, right) = static_pair(30);
        let hashes: Vec<_> = (1..=6u64)
            .map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15))
            .collect();
        let shifted: Vec<_> = hashes.iter().rev().copied().collect();
        let a = seq(&left[..6], Some(hashes));
        let b = seq(&right[..6], Some(shifted.clone()));
        let copy = seq(&left[..6], Some(shifted));
        for (x, y) in [(&a, &b), (&b, &a)] {
            let decision = decide_pair(FileId(1), x, FileId(2), y, Some(0), false, None);
            assert!(decision.matched.is_some());
            assert!(decision.vetoed);
        }
        assert!(decide_pair(FileId(1), &a, FileId(2), &copy, Some(0), false, None).accepted());
        assert!(decide_pair(FileId(1), &a, FileId(2), &b, Some(0), true, None).accepted());
    }

    #[test]
    fn longer_ambiguous_pairs_need_motion_but_keep_copies_and_localized_matches() {
        let (left, right) = static_pair(30);
        let rows = |v: &[Vec<f32>], n| v.iter().cycle().take(n).cloned().collect::<Vec<_>>();
        let hashes: Vec<_> = (1..=91u64)
            .map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15))
            .collect();
        let other: Vec<_> = hashes.iter().map(|h| !h).collect();
        let clip = seq(&left[..12], Some(hashes[..12].to_vec()));
        for n in [46, 90] {
            let unrelated = seq(&rows(&right, n), Some(other[..n].to_vec()));
            let full = seq(&rows(&left, n), Some(hashes[..n].to_vec()));
            for (a, b) in [
                (&clip, &unrelated),
                (&unrelated, &clip),
                (&full, &unrelated),
            ] {
                let result = decide_pair(FileId(1), a, FileId(2), b, None, false, None);
                assert_eq!(result.failure, Some(VerifyFailure::ShortMotion));
                assert!(decide_pair(FileId(1), a, FileId(2), b, None, true, None).accepted());
            }
            let moving_copy = seq(&rows(&left, n), Some(other[..n].to_vec()));
            let anchored = seq(&rows(&right, n), Some(hashes[..n].to_vec()));
            let mut local = unit_rows(70, n);
            local[5..17].clone_from_slice(&right[..12]);
            let localized = seq(&local, Some(other[..n].to_vec()));
            for source in [&moving_copy, &anchored, &localized] {
                assert!(
                    decide_pair(FileId(1), &clip, FileId(2), source, None, false, None).accepted()
                );
            }
        }
        let longer = seq(&rows(&right, 91), Some(other));
        assert!(!unrelated_short_motion(&clip, &longer, 12));
    }

    #[test]
    fn ambiguous_excerpt_needs_motion_or_a_frame_anchor() {
        let (left, right) = static_pair(30);
        let hashes: Vec<_> = (1..=40u64)
            .map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15))
            .collect();
        let clip = seq(&left[4..20], Some(hashes[4..20].to_vec()));
        let other: Vec<_> = hashes.iter().map(|h| !h).collect();
        let unrelated = seq(&right, Some(other.clone()));
        let copy = seq(&left, Some(other));
        let jitter = seq(&right, Some(hashes));
        for (a, b) in [(&clip, &unrelated), (&unrelated, &clip)] {
            let result = decide_pair(FileId(1), a, FileId(2), b, None, false, None);
            assert!(result.matched.is_some());
            assert_eq!(result.failure, Some(VerifyFailure::ShortMotion));
        }
        for source in [&copy, &jitter] {
            let result = decide_pair(FileId(1), &clip, FileId(2), source, None, false, None);
            assert!(result.accepted());
        }
        // Repeated content localized to an excerpt can generate many votes
        // without making the rest of the source ambiguous.
        let mut localized = unit_rows(70, 40);
        localized[4..20].clone_from_slice(&right[4..20]);
        let excerpt = seq(&localized, Some(vec![0xABCD; 40]));
        assert!(!unrelated_short_motion(&clip, &excerpt, 16));
        // Only one scene changes. The matching frames are too sparse to
        // support the average shift, so missing motion must not veto it.
        let mut sparse = unit_rows(80, 40);
        let stills = unit_rows(90, 2);
        sparse[4..12].fill(stills[0].clone());
        sparse[12..20].fill(stills[1].clone());
        let clip = seq(&sparse[4..20], Some(vec![0x1234; 16]));
        let source = seq(&sparse, Some(vec![0xABCD; 40]));
        assert!(!unrelated_short_motion(&clip, &source, 16));
    }

    #[test]
    fn unrelated_motion_on_the_same_short_background_needs_support() {
        let (a_rows, b_rows) = static_pair(30);
        let moving: Vec<u64> = (0..40u64)
            .map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15))
            .collect();
        let a = seq(&a_rows, Some(moving.clone()));
        let b = seq(&b_rows, Some(moving.into_iter().rev().collect()));
        assert!(!decide_pair(FileId(1), &a, FileId(2), &b, Some(0), false, None).accepted());
    }

    #[test]
    fn veto_spares_a_moving_segment_whose_differences_disagree() {
        // Camera-shake copy: same content, but the per-second motion differs (independent jitter on
        // each side), so the difference alignment fails; pHash changes every second (not static).
        let (a_rows, b_rows) = static_pair(30);
        let moving: Vec<u64> = (0..40u64)
            .map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15))
            .collect();
        let a = seq(&a_rows, Some(moving.clone()));
        let b = seq(&b_rows, Some(moving));
        assert!(temporal_veto_fails(&a, &b, Some(0)));
        let decision = decide_pair(FileId(1), &a, FileId(2), &b, Some(0), false, None);
        assert!(
            !decision.vetoed,
            "motion on the matched segment: veto not applied"
        );
        assert!(decision.accepted());
    }

    #[test]
    fn veto_keeps_a_static_copy_whose_motion_agrees() {
        // The same moving sequence on both sides (a true copy): differences align, no veto even
        // when pHash says static.
        let rows = unit_rows(40, 40);
        let copy = noisy(&rows, 41, 0.1);
        let still = Some(vec![7u64; 40]);
        let a = seq(&rows, still.clone());
        let b = seq(&copy, still);
        assert!(!temporal_veto_fails(&a, &b, Some(0)));
        assert!(decide_pair(FileId(1), &a, FileId(2), &b, None, false, None).accepted());
    }

    #[test]
    fn static_share_counts_neighbour_distance() {
        let mut phashes = vec![0u64; 10];
        for (i, p) in phashes.iter_mut().enumerate().skip(5) {
            *p = (i as u64) << 20 | 0xFFFF; // far from each neighbour
        }
        let s = seq(&unit_rows(50, 10), Some(phashes));
        assert_eq!(s.static_share_holds(&[1, 2, 3, 4]), Some(true));
        assert_eq!(s.static_share_holds(&[5, 6, 7, 8, 9]), Some(false));
        // 4 of 5 static = 800 per mille: holds.
        assert_eq!(s.static_share_holds(&[1, 2, 3, 4, 6]), Some(true));
        assert_eq!(seq(&unit_rows(50, 10), None).static_share_holds(&[1]), None);
        // pHashes of the wrong length are dropped.
        assert_eq!(
            seq(&unit_rows(50, 10), Some(vec![1])).static_share_holds(&[1]),
            None
        );
    }

    #[test]
    fn synchronized_changes_ignore_overlay_but_not_a_loop_or_reordering() {
        let rows = unit_rows(38, 60);
        let base = seq(&rows, None);
        let mut overlay = noisy(&rows, 39, 0.45);
        assert!(synchronized_changes(&base, &seq(&overlay, None)));
        overlay.reverse();
        assert!(!synchronized_changes(&base, &seq(&overlay, None)));
        let looped = seq(
            &rows
                .iter()
                .take(4)
                .cycle()
                .take(60)
                .cloned()
                .collect::<Vec<_>>(),
            None,
        );
        assert!(!synchronized_changes(&looped, &looped));
        let still = seq(&vec![rows[0].clone(); 60], None);
        assert!(!synchronized_changes(&still, &still));
    }

    #[test]
    fn differences_are_unit_rows_and_zero_for_repeated_samples() {
        let mut rows = unit_rows(60, 4);
        rows[2] = rows[1].clone();
        let d = seq(&rows, None).differences();
        assert_eq!(d.len(), 3);
        assert!((d.cosine(0, &d, 0) - 1.0).abs() < 0.02);
        assert!(
            d.cosine(1, &d, 1).abs() < 1e-6,
            "repeated sample gives a zero row"
        );
    }

    #[test]
    fn veto_accepts_difference_alignment_below_380_per_mille() {
        // A moving sequence of 40 samples (40 s). Samples 0..10 (25% = 250 ‰) match between a and b,
        // while 10..40 are independent noise.
        // Under the default partial_clip_params (min_explained = 380), this 250 ‰ alignment would be
        // rejected, incorrectly causing the veto to trigger.
        // With with_min_explained(VETO_MIN_EXPLAINED_X1000 = 200), it must succeed (veto does not fail).
        let common = unit_rows(100, 11);
        let diff_a = unit_rows(101, 30);
        let diff_b = unit_rows(102, 30);
        let mut a_rows = common.clone();
        a_rows.extend(diff_a);
        let mut b_rows = common;
        b_rows.extend(diff_b);
        let a = seq(&a_rows, None);
        let b = seq(&b_rows, None);
        assert!(
            !temporal_veto_fails(&a, &b, Some(0)),
            "250 per mille difference alignment >= 200 per mille veto threshold must not fail the veto"
        );
    }

    #[test]
    fn streamed_alignment_matches_dense_including_offsets_and_pairs() {
        let rows = unit_rows(18, 96);
        let clip = seq(&rows[14..78], None);
        let source = seq(&rows, None);
        let other = seq(&unit_rows(19, 96), None);
        let repeated = seq(&vec![rows[0].clone(); 64], None);
        let compare = |a: &LearnedSequence, b: &LearnedSequence| {
            let run = |dense_limit| {
                align(
                    a,
                    FileId(2),
                    b,
                    SAMPLE_THRESHOLD,
                    None,
                    partial_clip_params(),
                    VerifyControl {
                        dense_limit,
                        cancelled: &|| false,
                    },
                )
            };
            let dense = run(MAX_DENSE_CELLS);
            assert_eq!(run(0), dense);
            dense
        };
        assert_eq!(
            compare(&clip, &source).unwrap().alignment.source_offset,
            14_000
        );
        assert_eq!(compare(&clip, &other).unwrap_err(), VerifyFailure::NoBucket);
        let _ = compare(&repeated, &repeated);
    }

    #[test]
    fn long_hintless_votes_reserve_no_matrix_and_cancel_mid_scan() {
        let seq = LearnedSequence::from_int8(&vec![127; 36_000], 1, 1.0 / 127.0, None);
        let grid = seq.grid();
        let matcher = LearnedMatcher {
            clip: &seq,
            source: &seq,
            threshold: SAMPLE_THRESHOLD,
        };
        let table = SimilarityTable::build(&matcher, &grid, &grid, None, MAX_DENSE_CELLS);
        assert_eq!(table.values.capacity(), 0);
        assert!(table.bands.is_none());
        let checks = std::cell::Cell::new(0);
        let decision = decide_pair_with_thresholds_cancellable(
            FileId(1),
            &seq,
            FileId(2),
            &seq,
            None,
            false,
            None,
            SAMPLE_THRESHOLD,
            AUDIO_BOOST_SAMPLE_THRESHOLD,
            DIFF_THRESHOLD,
            &|| {
                checks.set(checks.get() + 1);
                checks.get() >= 3
            },
        );
        assert!(decision.is_none());
        assert!(checks.get() >= 3);
    }

    #[test]
    fn streaming_votes_when_offset_hint_is_none_above_max_dense_cells() {
        // Create sequences whose cell count exceeds MAX_DENSE_CELLS (4001 x 4001 = 16,008,001 > 16M).
        // Place matching segments at offset 200 s (200,000 ms), which is outside HINT_BAND_MS (120 s).
        let match_len = 20;
        let matched = unit_rows(200, match_len);
        let dummy = vec![0.0f32; D];

        let mut clip_rows = matched.clone();
        clip_rows.extend(vec![dummy.clone(); 4001 - match_len]);

        let offset_s = 200;
        let mut source_rows = vec![dummy.clone(); offset_s];
        source_rows.extend(matched);
        source_rows.extend(vec![dummy; 4001 - offset_s - match_len]);

        let clip = seq(&clip_rows, None);
        let source = seq(&source_rows, None);
        assert!(clip.len() * source.len() > MAX_DENSE_CELLS);

        // Without a hint, voting must still search all cells and find the offset at 200 s.
        let matched_no_hint = align(
            &clip,
            FileId(2),
            &source,
            SAMPLE_THRESHOLD,
            None,
            partial_clip_params().with_min_explained(0),
            VerifyControl::default(),
        );
        assert!(
            matched_no_hint.is_ok(),
            "dense voting without hint must discover alignment at 200 s"
        );

        // With an offset hint of 0 s, band voting is limited to [-120 s, +120 s], so 200 s is pruned.
        let matched_hint_0 = align(
            &clip,
            FileId(2),
            &source,
            SAMPLE_THRESHOLD,
            Some(0),
            partial_clip_params().with_min_explained(0),
            VerifyControl::default(),
        );
        assert!(
            matches!(matched_hint_0, Err(VerifyFailure::Alignment)),
            "band voting with hint 0 s must not reach 200 s"
        );
    }

    #[test]
    fn band_edge_verification_matches_uncached_reference() {
        let clip_rows = unit_rows(700, 4001);
        let mut source_rows = unit_rows(701, 4001);
        source_rows[120..130].clone_from_slice(&clip_rows[..10]);
        source_rows[131..141].clone_from_slice(&clip_rows[10..20]);
        let clip = seq(&clip_rows, None);
        let source = seq(&source_rows, None);
        assert!(clip.len() * source.len() > MAX_DENSE_CELLS);

        let matcher = LearnedMatcher {
            clip: &clip,
            source: &source,
            threshold: SAMPLE_THRESHOLD,
        };
        let clip_grid = clip.grid();
        let source_grid = source.grid();
        let table =
            SimilarityTable::build(&matcher, &clip_grid, &source_grid, Some(0), MAX_DENSE_CELLS);
        assert!(
            table.matches_at(10, 131).is_none(),
            "offset +121 must lie outside the cached voting band"
        );
        let cached = CachedMatcher {
            matcher: &matcher,
            table: &table,
        };
        let params = partial_clip_params().with_min_explained(0);
        let mut reference_pairs = Vec::new();
        let mut cached_pairs = Vec::new();
        let reference = verify_alignment_with(
            &clip_grid,
            FileId(2),
            &source_grid,
            122 * BUCKET_MS,
            params,
            &matcher,
            |p, j| reference_pairs.push((p, j)),
        );
        let got = verify_alignment_with(
            &clip_grid,
            FileId(2),
            &source_grid,
            122 * BUCKET_MS,
            params,
            &cached,
            |p, j| cached_pairs.push((p, j)),
        );
        assert_eq!(got, reference);
        assert_eq!(cached_pairs, reference_pairs);
        assert_eq!(
            reference
                .expect("band-edge matches must verify")
                .matched_scenes,
            20
        );
    }

    #[test]
    fn source_positions_are_deduplicated_and_sorted() {
        let rows = unit_rows(300, 20);
        let a = seq(&rows, None);
        let b = seq(&rows, None);
        let m = verify_learned_pair(FileId(1), &a, FileId(2), &b, Some(0)).unwrap();
        let mut sorted = m.source_positions.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            m.source_positions, sorted,
            "source positions must be unique and sorted"
        );
    }

    #[test]
    fn scattered_shots_in_peer_compilations_need_a_continuous_excerpt() {
        let base = unit_rows(402, 120);
        let mut rows = unit_rows(403, 120);
        for t in (0..120).step_by(20) {
            rows[t..t + 5].clone_from_slice(&base[t..t + 5]);
        }
        let source = seq(&base, None);
        let matched = |r: &[Vec<f32>]| {
            verify_learned_pair(FileId(1), &seq(r, None), FileId(2), &source, Some(0))
        };
        assert!(matched(&rows).is_none());
        rows[..12].clone_from_slice(&base[..12]);
        assert!(matched(&rows).is_some());
    }

    #[test]
    fn sparse_learned_match_tolerates_up_to_20_missed_seconds() {
        // 95 s clip and 120 s source sharing content across 0..75 s, where matching seconds have a
        // 19-second gap (19 missed seconds: above partial_clip_params's 12, within 20).
        let base = unit_rows(400, 120);
        let mut clip_rows = unit_rows(401, 95);
        for t in [0, 2, 4, 6, 8, 10, 30, 32, 34, 54, 56, 58, 75] {
            clip_rows[t] = base[t + 5].clone();
        }
        let clip = seq(&clip_rows, None);
        let source = seq(&base, None);
        let m = verify_learned_pair(FileId(1), &clip, FileId(2), &source, Some(5_000))
            .expect("sparse learned copy with 19s gaps must be accepted");
        assert!(m.explained_x1000 >= 380, "explained={}", m.explained_x1000);
    }

    #[test]
    fn sparse_anchors_cannot_inflate_explained_time_via_20_sample_gaps() {
        // Negative control 1: two unrelated 45 s dynamic files sharing only 3 chance matches at
        // 0, 21, 44 s (0 s dense at gap<=12; 21/44 = 477‰ if the single 20-missed gap is credited).
        let source_rows = unit_rows(500, 45);
        let mut clip_rows = unit_rows(501, 45);
        for t in [0, 21, 44] {
            clip_rows[t] = source_rows[t].clone();
        }
        let phashes_a: Vec<u64> = (1..=45u64)
            .map(|i| i.wrapping_mul(0x1111_1111_1111_1111))
            .collect();
        let phashes_b: Vec<u64> = (1..=45u64)
            .map(|i| i.wrapping_mul(0x2222_2222_2222_2222))
            .collect();
        let clip = seq(&clip_rows, Some(phashes_a));
        let source = seq(&source_rows, Some(phashes_b));
        assert!(
            verify_learned_pair(FileId(1), &clip, FileId(2), &source, Some(0)).is_none(),
            "3 sparse chance anchors at 0, 21, 44 s must not pass via 20-sample gap bridging"
        );

        // Negative control 2: 6 sparse chance anchors 21 s apart (0, 21, 42, 63, 84, 105 s) in
        // 120 s dynamic files: 0 s dense at gap<=12 and only 57‰ match density.
        let source_long = unit_rows(510, 120);
        let mut clip_long = unit_rows(511, 120);
        for t in [0, 21, 42, 63, 84, 105] {
            clip_long[t] = source_long[t].clone();
        }
        let clip_l = seq(&clip_long, None);
        let source_l = seq(&source_long, None);
        assert!(
            verify_learned_pair(FileId(1), &clip_l, FileId(2), &source_l, Some(0)).is_none(),
            "sparse anchor chain 21 s apart must not pass via gap bridging"
        );
    }

    #[test]
    fn learned_gap_boundary_accepts_19_and_20_and_rejects_21_missed_samples() {
        // 100 s clip (total=99 s, 380‰ threshold = 37.62 s) with two 10 s base-dense clusters
        // [0..=10] and [10+gap+1..=10+gap+11] (dense12 = 20 s = 202‰ < 380‰, span >= 41 s so
        // max_gap * 2 <= span and hollow guard passes). Bridging 19 or 20 missed samples raises
        // dense time to 40-41 s (>= 404‰) with 22 matched samples; 21 missed samples stays at 202‰.
        let make_pair = |missed_gap: usize| {
            let source_rows = unit_rows(600 + missed_gap as u64, 120);
            let mut clip_rows = unit_rows(700 + missed_gap as u64, 100);
            clip_rows[..=10].clone_from_slice(&source_rows[5..=15]);
            let second_start = 10 + missed_gap + 1;
            clip_rows[second_start..=second_start + 10]
                .clone_from_slice(&source_rows[second_start + 5..=second_start + 15]);
            (seq(&clip_rows, None), seq(&source_rows, None))
        };

        let (c19, s19) = make_pair(19);
        assert!(
            verify_learned_pair(FileId(1), &c19, FileId(2), &s19, Some(5_000)).is_some(),
            "19 missed samples with >=10s base-dense support must be accepted"
        );
        let (c20, s20) = make_pair(20);
        assert!(
            verify_learned_pair(FileId(1), &c20, FileId(2), &s20, Some(5_000)).is_some(),
            "20 missed samples with >=10s base-dense support must be accepted"
        );
        let (c21, s21) = make_pair(21);
        assert!(
            verify_learned_pair(FileId(1), &c21, FileId(2), &s21, Some(5_000)).is_none(),
            "21 missed samples exceeds LEARNED_MAX_MISSED_SCENES=20 and must be rejected"
        );
    }
}
