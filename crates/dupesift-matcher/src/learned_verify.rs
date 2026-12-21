use dupesift_core::types::FileId;
use dupesift_fingerprint::hamming_distance;
use dupesift_fingerprint::tier2::SceneHash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::audio::AudioEvidence;
use crate::learned::dot_i8;
use crate::partial::{
    AnchorParams, ClipAlignment, accept_pair_on_grid, alignments_covered_ms,
    explained_with_covered_x1000, is_intro_outro, is_uninformative_phash, partial_clip_params,
    verify_alignment_with,
};
use crate::similarity::SampleMatcher;

pub const SAMPLE_THRESHOLD: f32 = 0.70;
pub const AUDIO_BOOST_SAMPLE_THRESHOLD: f32 = 0.63;

pub const DIFF_THRESHOLD: f32 = 0.40;

pub const VETO_MIN_VOTES: usize = 3;

pub const VETO_MIN_EXPLAINED_X1000: u32 = 200;

pub const STATIC_MAX_PHASH_DISTANCE: u32 = 2;

pub const STATIC_MIN_SHARE_X1000: u32 = 800;

pub const SAMPLE_INTERVAL_MS: u64 = 1_000;

pub const MAX_DENSE_CELLS: usize = 16_000_000;

pub const HINT_BAND_MS: i64 = 120_000;

pub const LEARNED_MAX_MISSED_SCENES: usize = 20;

pub const LEARNED_BRIDGED_MIN_BASE_DENSE_MS: u64 = 10_000;

pub const LEARNED_BRIDGED_MIN_DENSITY_X1000: u32 = 120;

pub const VERIFY_LAYOUT: &str = "align-partial-v1/theta0.70/miss20-d10-120/diff0.40-v3-e200/static2-800/blank0/recurrence1/speed1/sync1/order2/bidir1/peer2";

const MIN_BUCKET_VOTES: usize = 3;

const VOTE_SPREAD: i64 = 2;
const BUCKET_MS: i64 = 1_000;
static ALIGN_VOTING_COSINE_NS: AtomicU64 = AtomicU64::new(0);
static ALIGN_VOTE_MAP_NS: AtomicU64 = AtomicU64::new(0);
static ALIGN_MATCHED_PAIRS_NS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AlignTiming {
    pub voting_cosine_ns: u64,
    pub vote_map_ns: u64,
    pub matched_pairs_ns: u64,
}

fn add_elapsed(total: &AtomicU64, started: Instant) {
    total.fetch_add(
        u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX),
        Ordering::Relaxed,
    );
}

pub fn reset_align_timing() {
    ALIGN_VOTING_COSINE_NS.store(0, Ordering::Relaxed);
    ALIGN_VOTE_MAP_NS.store(0, Ordering::Relaxed);
    ALIGN_MATCHED_PAIRS_NS.store(0, Ordering::Relaxed);
}

#[must_use]
pub fn align_timing() -> AlignTiming {
    AlignTiming {
        voting_cosine_ns: ALIGN_VOTING_COSINE_NS.load(Ordering::Relaxed),
        vote_map_ns: ALIGN_VOTE_MAP_NS.load(Ordering::Relaxed),
        matched_pairs_ns: ALIGN_MATCHED_PAIRS_NS.load(Ordering::Relaxed),
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LearnedSequence {
    dims: usize,
    values: Vec<i8>,
    scales: Vec<f32>,

    phashes: Option<Vec<u64>>,
}

impl LearnedSequence {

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

    #[must_use]
    pub fn cosine(&self, i: usize, other: &Self, j: usize) -> f32 {
        #[allow(clippy::cast_precision_loss)]
        let dot = dot_i8(self.row(i), other.row(j)) as f32;
        dot * self.scales[i] * other.scales[j]
    }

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

    #[must_use]
    pub fn differences(&self) -> Self {
        let rows: Vec<Vec<f32>> = (1..self.len())
            .map(|t| {
                let (prev, next) = (self.row_f32(t - 1), self.row_f32(t));
                let diff: Vec<f32> = next.iter().zip(&prev).map(|(n, p)| n - p).collect();
                let norm = diff.iter().map(|x| x * x).sum::<f32>().sqrt() + 1e-7;
                diff.into_iter().map(|x| x / norm).collect()
            })
            .collect();
        Self::from_f32_rows(&rows, self.dims)
    }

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

    fn duration_ms(&self) -> u64 {
        self.len() as u64 * SAMPLE_INTERVAL_MS
    }
}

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
    ) -> Self {
        let band = if clip_grid.len().saturating_mul(source_grid.len()) > MAX_DENSE_CELLS {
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
        if clip >= self.clip_len || source >= self.source_len {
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

fn unrelated_short_motion(a: &LearnedSequence, b: &LearnedSequence) -> bool {
    if !(10..=45).contains(&a.len())
        || a.len() != b.len()
        || !a.has_phashes()
        || !b.has_phashes()
        || a.sample_phashes() == b.sample_phashes()
    {
        return false;
    }
    let (x, y) = (a.differences(), b.differences());
    let mut votes = [0u8; 90];
    for i in 0..x.len() {
        for j in 0..y.len() {
            if x.cosine(i, &y, j) >= 0.30 {
                let count = &mut votes[i + y.len() - j];
                *count += 1;
                if *count >= 3 {
                    return false;
                }
            }
        }
    }
    true
}

#[derive(Debug, Clone, PartialEq)]
pub struct LearnedMatch {

    pub clip: FileId,
    pub alignment: ClipAlignment,
    pub explained_x1000: u32,

    pub clip_positions: Vec<usize>,

    pub source_positions: Vec<usize>,
}

impl LearnedMatch {

    #[must_use]
    pub fn is_static(&self, clip: &LearnedSequence, source: &LearnedSequence) -> bool {
        clip.static_share_holds(&self.clip_positions)
            .unwrap_or(true)
            && source
                .static_share_holds(&self.source_positions)
                .unwrap_or(true)
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Aligned {
    alignment: ClipAlignment,
    explained_x1000: u32,
    pairs: Vec<(usize, usize)>,
}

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

fn offset_votes(table: &SimilarityTable, clip_grid: &[SceneHash]) -> (i64, Vec<usize>) {
    let min_bucket = -(i64::try_from(table.clip_len).unwrap_or(i64::MAX) - 1) - VOTE_SPREAD;
    let max_bucket = i64::try_from(table.source_len).unwrap_or(i64::MAX) - 1 + VOTE_SPREAD;
    let count = usize::try_from(max_bucket - min_bucket + 1).unwrap_or(usize::MAX);
    let mut votes = vec![0; count];
    let vote_started = Instant::now();
    for (i, clip_sample) in clip_grid.iter().enumerate() {
        if clip_sample.phash == 0 {
            continue;
        }
        let (lo, hi) = table.source_bounds(i);
        for j in lo..hi {
            if table.matches_at(i, j).is_some_and(|matched| matched) {
                let center = i64::try_from(j).unwrap_or(i64::MAX) - i64::try_from(i).unwrap_or(0);
                for bucket in center - VOTE_SPREAD..=center + VOTE_SPREAD {
                    let index = usize::try_from(bucket - min_bucket).unwrap_or(usize::MAX);
                    votes[index] += 1;
                }
            }
        }
    }
    add_elapsed(&ALIGN_VOTE_MAP_NS, vote_started);
    (min_bucket, votes)
}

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

#[allow(clippy::too_many_lines)]
fn align(
    clip: &LearnedSequence,
    source_id: FileId,
    source: &LearnedSequence,
    threshold: f32,
    offset_hint_ms: Option<i64>,
    params: AnchorParams,
) -> Option<Aligned> {
    if clip.is_empty() || source.is_empty() || clip.dims() != source.dims() {
        return None;
    }
    let matcher = LearnedMatcher {
        clip,
        source,
        threshold,
    };
    let clip_grid = clip.grid();
    let source_grid = source.grid();
    let cosine_started = Instant::now();
    let similarity = SimilarityTable::build(&matcher, &clip_grid, &source_grid, offset_hint_ms);
    add_elapsed(&ALIGN_VOTING_COSINE_NS, cosine_started);
    let cached_matcher = CachedMatcher {
        matcher: &matcher,
        table: &similarity,
    };
    let (min_bucket, mut votes) = offset_votes(&similarity, &clip_grid);
    let forced_hint = offset_hint_ms.map(|hint| hint.div_euclid(BUCKET_MS));
    if let Some(bucket) = forced_hint {

        if let Ok(index) = usize::try_from(bucket - min_bucket)
            && index < votes.len()
        {
            votes[index] = votes[index].max(MIN_BUCKET_VOTES);
        }
    }

    let mut verified: Vec<(i64, ClipAlignment)> = Vec::new();
    for (index, &count) in votes.iter().enumerate() {
        if count < MIN_BUCKET_VOTES {
            continue;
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
        return None;
    }
    let matched_pairs = |offset: i64| -> Vec<(usize, usize)> {
        let started = Instant::now();
        let mut pairs = Vec::new();
        verify_alignment_with(
            &clip_grid,
            source_id,
            &source_grid,
            offset,
            params,
            &cached_matcher,
            |p, j| pairs.push((p, j)),
        );
        add_elapsed(&ALIGN_MATCHED_PAIRS_NS, started);
        pairs
    };
    let best = accept_pair_on_grid(&clip_grid, &verified, params, true, |offset| {
        matched_pairs(offset).into_iter().map(|(p, _)| p).collect()
    })?
    .alignment;

    let spacing = crate::partial::mean_sample_spacing_ms(&clip_grid);
    let solid: Vec<&(i64, ClipAlignment)> = verified
        .iter()
        .filter(|(_, a)| !crate::partial::is_hollow(a, spacing))
        .collect();
    let mut pairs: Vec<(usize, usize)> =
        solid.iter().flat_map(|(o, _)| matched_pairs(*o)).collect();
    pairs.sort_unstable();
    pairs.dedup_by_key(|p| p.0);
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
                return None;
            }
        }
    }
    let explained_x1000 =
        explained_with_covered_x1000(&clip_grid, alignments_covered_ms(&solid_alignments));
    Some(Aligned {
        alignment: best,
        explained_x1000,
        pairs,
    })
}

#[cfg(test)]
#[must_use]
pub fn verify_learned_pair(
    a: FileId,
    a_seq: &LearnedSequence,
    b: FileId,
    b_seq: &LearnedSequence,
    offset_hint_ms: Option<i64>,
) -> Option<LearnedMatch> {
    verify_learned_pair_at_threshold(a, a_seq, b, b_seq, offset_hint_ms, SAMPLE_THRESHOLD)
}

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
) -> Option<LearnedMatch> {
    let a_is_clip = clip_first(a_seq, b_seq);
    let (clip, clip_seq, source, source_seq, hint) = if a_is_clip {
        (a, a_seq, b, b_seq, offset_hint_ms)
    } else {
        (b, b_seq, a, a_seq, offset_hint_ms.map(i64::wrapping_neg))
    };
    verify_directed(clip, clip_seq, source, source_seq, hint, threshold)
}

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
    )
    .is_some()
}

fn verify_directed(
    clip: FileId,
    clip_seq: &LearnedSequence,
    source: FileId,
    source_seq: &LearnedSequence,
    hint: Option<i64>,
    threshold: f32,
) -> Option<LearnedMatch> {
    let aligned = align(
        clip_seq,
        source,
        source_seq,
        threshold,
        hint,
        partial_clip_params().with_max_missed_scenes(LEARNED_MAX_MISSED_SCENES),
    )?;

    let clip_dur_ms = clip_seq.duration_ms();
    if crate::partial::weak_prefix(&aligned.alignment, clip_dur_ms, source_seq.duration_ms()) {
        return None;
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
        return None;
    }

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
        return None;
    }
    let (clip_positions, mut source_positions): (Vec<usize>, Vec<usize>) =
        aligned.pairs.into_iter().unzip();
    source_positions.sort_unstable();
    source_positions.dedup();
    Some(LearnedMatch {
        clip,
        alignment: aligned.alignment,
        explained_x1000: aligned.explained_x1000,
        clip_positions,
        source_positions,
    })
}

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
    ) {
        None => true,
        Some(aligned) => {
            aligned.alignment.matched_scenes < VETO_MIN_VOTES
                || aligned.explained_x1000 < VETO_MIN_EXPLAINED_X1000
        }
    }
}

#[must_use]
pub fn temporal_veto_fails(
    clip_seq: &LearnedSequence,
    source_seq: &LearnedSequence,
    offset_hint_ms: Option<i64>,
) -> bool {
    temporal_veto_fails_at_threshold(clip_seq, source_seq, offset_hint_ms, DIFF_THRESHOLD)
}

#[derive(Debug, Clone, PartialEq)]
pub struct LearnedDecision {

    pub matched: Option<LearnedMatch>,

    pub vetoed: bool,
}

impl LearnedDecision {

    #[must_use]
    pub fn accepted(&self) -> bool {
        self.matched.is_some() && !self.vetoed
    }
}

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
    let matched =
        verify_learned_pair_at_threshold(a, a_seq, b, b_seq, offset_hint_ms, sample_threshold)
            .or_else(|| {
                audio.and_then(|evidence| {
                    verify_learned_pair_at_threshold(
                        a,
                        a_seq,
                        b,
                        b_seq,
                        Some(evidence.offset_ms),
                        audio_boost_threshold,
                    )
                })
            });
    let Some(matched) = matched else {
        return LearnedDecision {
            matched: None,
            vetoed: false,
        };
    };
    let (clip_seq, source_seq) = if matched.clip == a {
        (a_seq, b_seq)
    } else {
        (b_seq, a_seq)
    };
    let vetoed = !phash_found
        && (unrelated_short_motion(clip_seq, source_seq)
            || matched.is_static(clip_seq, source_seq)
                && temporal_veto_fails_at_threshold(
                    clip_seq,
                    source_seq,
                    Some(matched.alignment.source_offset),
                    diff_threshold,
                ));
    LearnedDecision {
        matched: Some(matched),
        vetoed,
    }
}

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
        let b = seq(&noisy(&rows, 9, 0.5), None);
        let c = seq(&noisy(&rows, 9, 2.0), None);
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

        let mut rows = unit_rows(6, 60);
        rows[20..24].clone_from_slice(&unit_rows(5, 60)[20..24]);
        let c = seq(&rows, None);
        assert!(verify_learned_pair(FileId(1), &a, FileId(3), &c, None).is_none());
    }

    #[test]
    fn shared_intro_only_is_rejected() {

        let intro = unit_rows(8, 20);
        let mut a_rows = intro.clone();
        a_rows.extend(unit_rows(9, 70));
        let mut b_rows = intro;
        b_rows.extend(unit_rows(10, 70));
        let (a, b) = (seq(&a_rows, None), seq(&b_rows, None));
        assert!(verify_learned_pair(FileId(1), &a, FileId(2), &b, Some(0)).is_none());
    }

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

        let c = seq(&noisy(&a_rows[28..], 14, 0.2), Some(a_ph[28..].to_vec()));
        assert!(verify_learned_pair(FileId(1), &a, FileId(3), &c, Some(28_000)).is_some());
    }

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
        assert!(!learned_only.accepted());
        let with_phash = decide_pair(FileId(1), &a, FileId(2), &b, Some(0), true, None);
        assert!(!with_phash.vetoed, "never vetoes a relation pHash found");
        assert!(with_phash.accepted());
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
            *p = (i as u64) << 20 | 0xFFFF;
        }
        let s = seq(&unit_rows(50, 10), Some(phashes));
        assert_eq!(s.static_share_holds(&[1, 2, 3, 4]), Some(true));
        assert_eq!(s.static_share_holds(&[5, 6, 7, 8, 9]), Some(false));

        assert_eq!(s.static_share_holds(&[1, 2, 3, 4, 6]), Some(true));
        assert_eq!(seq(&unit_rows(50, 10), None).static_share_holds(&[1]), None);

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
    fn dense_voting_runs_when_offset_hint_is_none_above_max_dense_cells() {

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

        let matched_no_hint = align(
            &clip,
            FileId(2),
            &source,
            SAMPLE_THRESHOLD,
            None,
            partial_clip_params().with_min_explained(0),
        );
        assert!(
            matched_no_hint.is_some(),
            "dense voting without hint must discover alignment at 200 s"
        );

        let matched_hint_0 = align(
            &clip,
            FileId(2),
            &source,
            SAMPLE_THRESHOLD,
            Some(0),
            partial_clip_params().with_min_explained(0),
        );
        assert!(
            matched_hint_0.is_none(),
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
        let table = SimilarityTable::build(&matcher, &clip_grid, &source_grid, Some(0));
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
