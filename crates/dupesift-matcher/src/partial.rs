#[cfg(any(test, feature = "test-support"))]
use std::collections::BTreeSet;
use std::collections::{BTreeMap, HashMap};

use dupesift_core::types::FileId;
use dupesift_core::{Error, Result};
#[cfg(any(test, feature = "test-support"))]
use dupesift_db::Database;
#[cfg(any(test, feature = "test-support"))]
use dupesift_db::repo::FingerprintsRepo;
use dupesift_db::repo::{
    DuplicateGroupsRepo, FilesRepo, PartialEdgeSpan, SimilarityEdge, SimilarityEdgesRepo,
    TrustLevel,
};
#[cfg(any(test, feature = "test-support"))]
use dupesift_fingerprint::format;
#[cfg(test)]
use dupesift_fingerprint::hamming_distance;
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
use rayon::prelude::*;

use crate::similarity::{PhashMatcher, SampleMatcher};

pub mod durable;
#[doc(hidden)]
pub mod lsh;
pub(crate) mod mih;
pub mod opening;

const PHASH_BITS: u32 = 64;

/// 시차 하나를 검증하는 데 필요한 표 수. 표는 실제 거리가 `max_distance` 안인 장면 쌍만 던지므로(우연히
/// 겹친 장면은 세지 않음) 한 표도 실제 일치다. 색인은 장면 하나 건너 하나씩이라 3장면 일치는 표가
/// 1개일 수 있다.
const VERIFY_MIN_VOTES: usize = 1;

/// 후보 색인(posting)에 넣는 장면 간격. 질의와 정렬 검증은 모든 장면을 쓰고, 색인만 장면 하나
/// 건너 하나씩 넣어 posting 수를 절반으로 줄인다(1초 격자 표본은 이웃 장면이 촘촘하다).
pub(crate) const POSTING_STRIDE: usize = 2;

#[allow(clippy::cast_possible_wrap)]
pub(crate) const VOTE_BUCKET_MS: i64 = dupesift_core::SPARSE_GRID_INTERVAL_MS as i64;

const MATCH_TOLERANCE_MS: i64 = 2 * VOTE_BUCKET_MS;

fn offset_bucket(offset_ms: i64) -> i64 {
    offset_ms.div_euclid(VOTE_BUCKET_MS)
}

pub(crate) fn spanned_buckets(offset_ms: i64) -> std::ops::RangeInclusive<i64> {
    offset_bucket(offset_ms - MATCH_TOLERANCE_MS)..=offset_bucket(offset_ms + MATCH_TOLERANCE_MS)
}

pub const DEFAULT_SHARD_SOURCES: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnchorParams {
    bands: u32,
    max_distance: u32,
    min_coverage_x1000: u32,
    min_scenes: usize,
    min_matched: usize,
    /// 한 쌍의 검증된 정렬들이 클립 시간축을 설명해야 하는 최소 비율(‰). 0이면 검사하지 않는다.
    min_explained_x1000: u32,
    /// A gap between neighbouring matches does not count as explained clip time when more than this many
    /// informative clip scenes inside it failed to match. `usize::MAX` disables the guard.
    max_missed_scenes: usize,
}

impl AnchorParams {
    /// The per-sample similarity these parameters verify with.
    #[inline]
    #[must_use]
    pub fn sample_matcher(self) -> PhashMatcher {
        PhashMatcher {
            max_distance: self.max_distance,
        }
    }

    pub const DEFAULT_BANDS: u32 = 8;
    pub const DEFAULT_MAX_DISTANCE: u32 = 6;
    pub const DEFAULT_MIN_COVERAGE_X1000: u32 = 600;
    pub const DEFAULT_MIN_SCENES: usize = 3;
    pub const DEFAULT_MIN_MATCHED: usize = usize::MAX;

    pub fn new(
        bands: u32,
        max_distance: u32,
        min_coverage_x1000: u32,
        min_scenes: usize,
    ) -> Result<Self> {
        if bands == 0 || bands > PHASH_BITS || !PHASH_BITS.is_multiple_of(bands) {
            return Err(Error::Unsupported(format!(
                "anchor band count {bands} must be a divisor of {PHASH_BITS} (1, 2, 4, 8, 16, 32, 64)"
            )));
        }
        if max_distance > PHASH_BITS {
            return Err(Error::Unsupported(format!(
                "anchor max_distance {max_distance} cannot exceed {PHASH_BITS} bits"
            )));
        }
        if min_coverage_x1000 > 1000 {
            return Err(Error::Unsupported(format!(
                "anchor min_coverage_x1000 {min_coverage_x1000} cannot exceed 1000"
            )));
        }
        Ok(Self {
            bands,
            max_distance,
            min_coverage_x1000,
            min_scenes,
            min_matched: Self::DEFAULT_MIN_MATCHED,
            min_explained_x1000: 0,
            max_missed_scenes: usize::MAX,
        })
    }

    #[must_use]
    pub fn with_max_missed_scenes(mut self, max_missed_scenes: usize) -> Self {
        self.max_missed_scenes = max_missed_scenes;
        self
    }

    #[must_use]
    pub fn max_missed_scenes(&self) -> usize {
        self.max_missed_scenes
    }

    #[must_use]
    pub fn with_min_explained(mut self, min_explained_x1000: u32) -> Self {
        self.min_explained_x1000 = min_explained_x1000.min(1000);
        self
    }

    #[must_use]
    pub fn min_explained_x1000(&self) -> u32 {
        self.min_explained_x1000
    }

    #[must_use]
    pub fn with_min_matched(mut self, min_matched: usize) -> Self {
        self.min_matched = min_matched;
        self
    }

    #[must_use]
    pub fn min_matched(&self) -> usize {
        self.min_matched
    }

    #[must_use]
    pub fn bands(&self) -> u32 {
        self.bands
    }

    #[must_use]
    pub fn max_distance(&self) -> u32 {
        self.max_distance
    }

    #[must_use]
    pub fn min_coverage_x1000(&self) -> u32 {
        self.min_coverage_x1000
    }

    #[must_use]
    pub fn min_scenes(&self) -> usize {
        self.min_scenes
    }

    #[must_use]
    pub fn band_bits(&self) -> u32 {
        PHASH_BITS / self.bands
    }

    #[must_use]
    fn required_matches(&self, clip_len: usize) -> usize {
        let by_coverage = (clip_len * self.min_coverage_x1000 as usize).div_ceil(1000);
        by_coverage.max(2)
    }

    pub(crate) fn for_each_band(&self, phash: u64, f: impl FnMut(u8, u64)) {
        crate::for_each_lsh_band(self.bands, self.band_bits(), phash, f);
    }
}

impl Default for AnchorParams {
    fn default() -> Self {
        Self {
            bands: Self::DEFAULT_BANDS,
            max_distance: Self::DEFAULT_MAX_DISTANCE,
            min_coverage_x1000: Self::DEFAULT_MIN_COVERAGE_X1000,
            min_scenes: Self::DEFAULT_MIN_SCENES,
            min_matched: Self::DEFAULT_MIN_MATCHED,
            min_explained_x1000: 0,
            max_missed_scenes: usize::MAX,
        }
    }
}

#[must_use]
pub fn partial_clip_params() -> AnchorParams {
    partial_clip_params_with(dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE)
}

/// 거리 상한만 설정값으로 바꾼 제품 부분 클립 파라미터. 범위를 벗어난 값은 경계로 맞춘다.
#[must_use]
pub fn partial_clip_params_with(max_distance: u32) -> AnchorParams {
    let range = dupesift_core::PARTIAL_MAX_DISTANCE_RANGE;
    let max_distance = max_distance.clamp(*range.start(), *range.end());
    AnchorParams::new(AnchorParams::DEFAULT_BANDS, max_distance, 1000, 3)
        .expect("valid partial-clip params")
        .with_min_matched(3)
        // 짧은 공통 인트로·일부 장면만 겹치는 쌍은 scene 3개가 맞아도 부분 클립이 아니다.
        // Explained time is the union of matched scenes across a pair's alignments
        // (`accept_pair_matched`). Before that, neighbouring offsets added the same matches several times,
        // and the old bars (515 ‰, 5 missed) were tuned on that inflated time. Recalibrated on the union
        // (v5 eval DB copies, product rematch; docs/research/partial-union-recal-antigravity.md):
        // 380 ‰ with 12 missed keeps every corpus at 0 false positives (`corpus_scattered` 8 -> 0),
        // normal Clip 1151 -> 1150, hard 555 = 555, VCSL 118 -> 120, FIVR DS 1 -> 5. Neighbours: 15 missed
        // adds a normal false positive, 10 missed or 400 ‰ lose 2-6 normal clips.
        .with_min_explained(380)
        // Explained time stops at gaps where more than this many informative clip scenes in a row failed
        // to match, so a few scattered coincidental matches cannot explain a long clip.
        .with_max_missed_scenes(12)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Posting {
    pub(crate) file_id: FileId,
    pub(crate) scene_index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipAlignment {
    pub source: FileId,
    pub source_offset: i64,
    pub matched_scenes: usize,
    pub clip_scenes: usize,
    pub coverage_x1000: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub clip_start_ms: u64,
    pub clip_end_ms: u64,
    /// 이웃한 두 일치 장면 사이의 가장 긴 간격(클립 시간축). `clip_start_ms..clip_end_ms`는 첫·끝 일치만
    /// 보므로 인트로와 아웃로만 같은 두 영상도 전체가 일치한 것처럼 보인다. [`is_hollow`]가 이 값으로
    /// 가운데가 빈 정렬을 걸러낸다.
    pub clip_max_gap_ms: u64,
    /// Sum of gaps between neighbouring matches that skip at most `AnchorParams::max_missed_scenes`
    /// informative clip scenes (the full first-to-last span when the guard is off). Scattered coincidental
    /// matches add nothing; a sparse clip whose every scene matches keeps its whole span.
    pub clip_dense_ms: u64,
}

/// 정렬의 가운데가 비었는지(처음과 끝만 일치). 허용 간격은 그 파일의 표본 간격 3개분과 일치 범위의
/// 3/5 중 큰 값이다(합성 코퍼스: 1/4은 부분 클립 정답 584 → 444쌍, 3/5는 566쌍이고
/// 인트로·아웃로만 같은 회차의 빈 구간은 범위의 약 71%라 걸린다). 고정값을 쓰면 키프레임 간격이 긴 파일의 성긴 일치가 끊기고(정답 손실), 짧은
/// 고정값은 길이가 다른 영상에 맞지 않는다. 비율로 보면 성긴 일치는 남고 큰 빈 구간만 걸린다.
#[must_use]
pub fn is_hollow(alignment: &ClipAlignment, sample_spacing_ms: u64) -> bool {
    let span = alignment
        .clip_end_ms
        .saturating_sub(alignment.clip_start_ms);
    let allowed =
        (3 * sample_spacing_ms.max(dupesift_core::SPARSE_GRID_INTERVAL_MS)).max(span * 3 / 5);
    alignment.clip_max_gap_ms > allowed
}

/// 정보 있는 장면의 평균 표본 간격.
#[must_use]
pub fn mean_sample_spacing_ms(scenes: &[SceneHash]) -> u64 {
    let mut informative = scenes
        .iter()
        .filter(|s| s.phash != 0)
        .map(|s| s.timestamp_ms);
    let Some(first) = informative.next() else {
        return 0;
    };
    let (count, last) = informative.fold((0u64, first), |(n, _), ts| (n + 1, ts));
    if count == 0 {
        0
    } else {
        (last - first) / count
    }
}

const INTRO_OUTRO_SPAN_PCT_X1000: u64 = 370;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpanPosition {
    Head,
    Mid,
    Tail,
}

fn span_position(mid_ms: u64, dur_ms: u64) -> SpanPosition {
    if dur_ms == 0 {
        return SpanPosition::Mid;
    }
    let third = dur_ms / 3;
    if mid_ms <= third {
        SpanPosition::Head
    } else if mid_ms >= dur_ms - third {
        SpanPosition::Tail
    } else {
        SpanPosition::Mid
    }
}

/// Whether a pair matches only a short head or tail of both files (a shared intro or outro).
///
/// `explained_x1000` is the share of the clip the pair's alignments explain, measured as acceptance
/// measures it (union of the pair's solid alignments over the clip's content span, filler removed:
/// `PartialMatch::explained_x1000`). Judging the clip side by the single best alignment over the raw
/// duration instead tagged real copies: a 60 s colour-bar lead-in before 20 s of copied content, or one
/// segment of a three-segment highlight, looked "short" although acceptance had found the clip fully
/// explained, and the UI hid them. Measured consistently, a pair accepted at
/// `min_explained_x1000` above the span bar is never tagged.
#[must_use]
pub fn is_intro_outro(
    alignment: &ClipAlignment,
    explained_x1000: u32,
    clip_dur_ms: Option<u64>,
    source_dur_ms: Option<u64>,
) -> bool {
    if alignment.clip_scenes == 0 {
        return false;
    }
    let (Some(clip_dur_ms), Some(source_dur_ms)) = (clip_dur_ms, source_dur_ms) else {
        return false;
    };
    if clip_dur_ms == 0 || source_dur_ms == 0 {
        return false;
    }

    let clip_span = alignment
        .clip_end_ms
        .saturating_sub(alignment.clip_start_ms);
    let source_span = alignment.end_ms.saturating_sub(alignment.start_ms);
    let source_span_ratio_x1000 = source_span.saturating_mul(1000) / source_dur_ms;
    let short_both = u64::from(explained_x1000) <= INTRO_OUTRO_SPAN_PCT_X1000
        && source_span_ratio_x1000 <= INTRO_OUTRO_SPAN_PCT_X1000;

    let clip_mid = alignment.clip_start_ms + clip_span / 2;
    let source_mid = alignment.start_ms + source_span / 2;
    let clip_pos = span_position(clip_mid, clip_dur_ms);
    let source_pos = span_position(source_mid, source_dur_ms);
    let localized_both = clip_pos != SpanPosition::Mid && source_pos != SpanPosition::Mid;

    short_both && localized_both
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipMatch {
    pub clip: FileId,
    pub alignment: ClipAlignment,
    /// Share of the clip the pair's alignments explain, as acceptance measured it (`is_intro_outro`).
    pub explained_x1000: u32,
}

/// One accepted pair from a search: its representative alignment and the share of the clip the pair's
/// alignments explain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartialMatch {
    pub alignment: ClipAlignment,
    pub explained_x1000: u32,
}

#[derive(Debug, Clone)]
pub struct AnchorIndex {
    params: AnchorParams,
    buckets: BTreeMap<(u8, u64), Vec<Posting>>,
    sources: BTreeMap<FileId, Vec<SceneHash>>,
}

impl AnchorIndex {
    #[must_use]
    pub fn build<I>(corpus: I, params: AnchorParams) -> Self
    where
        I: IntoIterator<Item = (FileId, Tier2Fingerprint)>,
    {
        let mut index = Self {
            params,
            buckets: BTreeMap::new(),
            sources: BTreeMap::new(),
        };
        for (file_id, fp) in corpus {
            if index.sources.contains_key(&file_id) {
                index.retract(file_id);
            }
            for (scene_index, scene) in fp.scenes.iter().enumerate() {
                if scene.phash == 0 || scene_index % POSTING_STRIDE != 0 {
                    continue;
                }
                let posting = Posting {
                    file_id,
                    scene_index,
                };
                params.for_each_band(scene.phash, |band, value| {
                    index
                        .buckets
                        .entry((band, value))
                        .or_default()
                        .push(posting);
                });
            }
            index.sources.insert(file_id, fp.scenes);
        }
        index
    }

    fn retract(&mut self, file_id: FileId) {
        if let Some(scenes) = self.sources.get(&file_id) {
            for scene in scenes {
                if scene.phash == 0 {
                    continue;
                }
                self.params.for_each_band(scene.phash, |band, value| {
                    if let Some(list) = self.buckets.get_mut(&(band, value)) {
                        list.retain(|p| p.file_id != file_id);
                    }
                });
            }
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.sources.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    #[must_use]
    pub fn params(&self) -> AnchorParams {
        self.params
    }

    fn candidates(&self, phash: u64) -> Vec<Posting> {
        // A flat Vec + sort_unstable + dedup instead of a BTreeSet: same
        // sorted-unique output, but without a tree-node allocation per
        // candidate (see LshIndex::candidates in near.rs).
        let mut candidates = Vec::with_capacity(32);
        self.params.for_each_band(phash, |band, value| {
            if let Some(list) = self.buckets.get(&(band, value)) {
                candidates.extend(list.iter().copied());
            }
        });
        candidates.sort_unstable();
        candidates.dedup();
        candidates
    }

    #[must_use]
    pub fn search(&self, clip: &[SceneHash], exclude: Option<FileId>) -> Vec<ClipAlignment> {
        let mut examined = 0;
        let mut near_miss = NearMissCounts::default();
        self.search_inner(clip, exclude, &mut examined, &mut near_miss)
            .into_iter()
            .map(|m| m.alignment)
            .collect()
    }

    fn search_inner(
        &self,
        clip: &[SceneHash],
        exclude: Option<FileId>,
        examined: &mut usize,
        near_miss: &mut NearMissCounts,
    ) -> Vec<PartialMatch> {
        if clip.len() < self.params.min_scenes {
            return Vec::new();
        }

        let mut votes: HashMap<(FileId, i64), usize> = HashMap::new();
        for scene in clip {
            if scene.phash == 0 {
                continue;
            }
            let clip_ts = ms_to_i64(scene.timestamp_ms);
            for posting in self.candidates(scene.phash) {
                if Some(posting.file_id) == exclude {
                    continue;
                }
                let Some(src_scene) = self
                    .sources
                    .get(&posting.file_id)
                    .and_then(|scenes| scenes.get(posting.scene_index))
                else {
                    continue;
                };
                // 띠 하나가 같은 장면 중 실제 거리가 먼 것은 검증에서도 맞지 않으므로 투표하지 않는다.
                if !self.params.sample_matcher().matches(scene, src_scene) {
                    continue;
                }
                let offset_ms = ms_to_i64(src_scene.timestamp_ms) - clip_ts;
                for bucket in spanned_buckets(offset_ms) {
                    *votes.entry((posting.file_id, bucket)).or_default() += 1;
                }
            }
        }

        // HashMap 반복 순서는 프로세스마다 랜덤이라, count 동점인 두 vote가
        // 완전히 동일한 (matched_scenes, source_offset) 정렬을 만들어내면
        // is_better()로도 못 가르는 진짜 동점이 생긴다 — 그 경우 "먼저 처리된
        // 쪽이 남는다"는 규칙이 반복 순서에 좌우되지 않도록 키로 먼저 정렬한다.
        let mut sorted_votes: Vec<(&(FileId, i64), &usize)> = votes.iter().collect();
        sorted_votes.sort_unstable_by_key(|&(&key, _)| key);

        let mut per_source: HashMap<FileId, Vec<(i64, ClipAlignment)>> = HashMap::new();
        for (&(source, bucket), &count) in sorted_votes {
            if count < VERIFY_MIN_VOTES {
                near_miss.single_vote += 1;
                continue;
            }
            let Some(scenes) = self.sources.get(&source) else {
                continue;
            };
            if scenes.len() < clip.len()
                || (scenes.len() == clip.len() && exclude.is_some_and(|id| id > source))
            {
                continue;
            }
            *examined += 1;
            let offset = bucket * VOTE_BUCKET_MS;
            match self.verify(clip, source, scenes, offset) {
                Some(alignment) => per_source
                    .entry(source)
                    .or_default()
                    .push((offset, alignment)),
                None => near_miss.below_coverage += 1,
            }
        }
        let mut matches: Vec<_> = per_source
            .values()
            .filter_map(|alignments| {
                let scenes = alignments
                    .first()
                    .and_then(|(_, a)| self.sources.get(&a.source))
                    .map_or(&[][..], Vec::as_slice);
                let accepted = accept_pair_matched(clip, scenes, alignments, self.params);
                if accepted.is_none() {
                    near_miss.below_coverage += 1;
                }
                accepted
            })
            .collect();
        matches.sort_unstable_by_key(|m: &PartialMatch| m.alignment.source);
        matches
    }

    fn verify(
        &self,
        clip: &[SceneHash],
        source: FileId,
        scenes: &[SceneHash],
        offset: i64,
    ) -> Option<ClipAlignment> {
        verify_alignment(clip, source, scenes, offset, self.params)
    }
}

#[inline]
#[must_use]
pub fn is_uninformative_phash(h: u64) -> bool {
    h == 0
}

#[must_use]
pub fn verify_alignment(
    clip: &[SceneHash],
    source: FileId,
    scenes: &[SceneHash],
    offset: i64,
    params: AnchorParams,
) -> Option<ClipAlignment> {
    verify_alignment_with(
        clip,
        source,
        scenes,
        offset,
        params,
        &params.sample_matcher(),
        |_, _| {},
    )
}

/// Clip scene positions an alignment at `offset` matches: the same matching as `verify_alignment`.
pub(crate) fn matched_positions(
    clip: &[SceneHash],
    scenes: &[SceneHash],
    offset: i64,
    params: AnchorParams,
) -> Vec<usize> {
    let mut positions = Vec::new();
    verify_alignment_with(
        clip,
        FileId(0),
        scenes,
        offset,
        params,
        &params.sample_matcher(),
        |p, _| {
            positions.push(p);
        },
    );
    positions
}

/// Read-only matched scene timestamp pair for a single alignment offset; returns pairs only when
/// `verify_alignment_with` accepts the alignment.
pub(crate) fn matched_scene_pairs_for_alignment(
    clip: &[SceneHash],
    scenes: &[SceneHash],
    offset: i64,
    params: AnchorParams,
) -> Option<(ClipAlignment, Vec<(u64, u64)>)> {
    let mut pairs = Vec::new();
    let alignment = verify_alignment_with(
        clip,
        FileId(0),
        scenes,
        offset,
        params,
        &params.sample_matcher(),
        |clip_pos, src_pos| {
            pairs.push((clip[clip_pos].timestamp_ms, scenes[src_pos].timestamp_ms));
        },
    )?;
    Some((alignment, pairs))
}

#[cfg(test)]
fn matched_partial_view_pair(
    clip_scenes: &[SceneHash],
    source_id: FileId,
    source_scenes: &[SceneHash],
    clip_is_left: bool,
    params: AnchorParams,
) -> Option<crate::MatchedScenePair> {
    if clip_scenes.len() < params.min_scenes() || source_scenes.is_empty() {
        return None;
    }
    let max_distance = params.max_distance();
    let mut candidate_buckets = BTreeSet::new();
    for (ci, clip_scene) in clip_scenes.iter().enumerate() {
        if is_uninformative_phash(clip_scene.phash) {
            continue;
        }
        let clip_ts = ms_to_i64(clip_scene.timestamp_ms);
        for (si, src_scene) in source_scenes.iter().enumerate() {
            if is_uninformative_phash(src_scene.phash) {
                continue;
            }
            if !ci.is_multiple_of(POSTING_STRIDE) && !si.is_multiple_of(POSTING_STRIDE) {
                continue;
            }
            if (clip_scene.phash ^ src_scene.phash).count_ones() <= max_distance {
                let offset_ms = ms_to_i64(src_scene.timestamp_ms) - clip_ts;
                for bucket in spanned_buckets(offset_ms) {
                    candidate_buckets.insert(bucket);
                }
            }
        }
    }
    if candidate_buckets.is_empty() {
        return None;
    }
    let mut verified: Vec<(i64, ClipAlignment)> = Vec::new();
    for bucket in candidate_buckets {
        let offset = bucket * VOTE_BUCKET_MS;
        if let Some(alignment) =
            verify_alignment(clip_scenes, source_id, source_scenes, offset, params)
        {
            verified.push((offset, alignment));
        }
    }
    let best = accept_pair_matched(clip_scenes, source_scenes, &verified, params)?.alignment;
    let spacing = mean_sample_spacing_ms(clip_scenes);
    let (best_offset, _) = verified
        .iter()
        .copied()
        .find(|(_, a)| !is_hollow(a, spacing) && *a == best)?;
    let (_, pairs) =
        matched_scene_pairs_for_alignment(clip_scenes, source_scenes, best_offset, params)?;
    let oriented = pairs
        .into_iter()
        .map(|(clip_ts, src_ts)| {
            if clip_is_left {
                crate::MatchedScenePair {
                    left_timestamp_ms: clip_ts,
                    right_timestamp_ms: src_ts,
                }
            } else {
                crate::MatchedScenePair {
                    left_timestamp_ms: src_ts,
                    right_timestamp_ms: clip_ts,
                }
            }
        })
        .collect();
    crate::select_earliest_scene_pair(oriented)
}

/// Read-only lookup of one verified partial-clip scene pair from raw scene sequences.
#[cfg(test)]
#[must_use]
fn matched_partial_scenes(
    left_id: FileId,
    left_scenes: &[SceneHash],
    right_id: FileId,
    right_scenes: &[SceneHash],
    params: AnchorParams,
) -> Option<crate::MatchedScenePair> {
    if left_id == right_id {
        return None;
    }
    let clip_is_left = left_scenes.len() < right_scenes.len()
        || (left_scenes.len() == right_scenes.len() && left_id < right_id);
    if clip_is_left {
        matched_partial_view_pair(left_scenes, right_id, right_scenes, true, params)
    } else {
        matched_partial_view_pair(right_scenes, left_id, left_scenes, false, params)
    }
}

/// Read-only lookup of one verified partial-clip scene pair from Tier-2 / partial blobs (including
/// crop and mirror views). Reuses existing verification without altering any matching decision.
#[cfg(test)]
pub fn matched_partial_scene_pair(
    left_id: FileId,
    left_blob: &[u8],
    right_id: FileId,
    right_blob: &[u8],
    params: AnchorParams,
) -> Result<Option<crate::MatchedScenePair>> {
    matched_partial_scene_pair_cancellable(
        left_id,
        left_blob,
        right_id,
        right_blob,
        params,
        &std::sync::atomic::AtomicBool::new(false),
    )
}

pub fn matched_partial_scene_pair_cancellable(
    left_id: FileId,
    left_blob: &[u8],
    right_id: FileId,
    right_blob: &[u8],
    params: AnchorParams,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Option<crate::MatchedScenePair>> {
    crate::check_evidence_cancel(cancel)?;
    if left_id == right_id {
        return Ok(None);
    }
    durable::matched_scene_pair(left_id, left_blob, right_id, right_blob, params, cancel)
}
pub(crate) fn verify_alignment_with(
    clip: &[SceneHash],
    source: FileId,
    scenes: &[SceneHash],
    offset: i64,
    params: AnchorParams,
    similarity: &impl SampleMatcher,
    // Called with (clip scene position, matched source scene position).
    mut on_match: impl FnMut(usize, usize),
) -> Option<ClipAlignment> {
    if clip.is_empty() {
        return None;
    }
    let mut matched = 0usize;
    let mut start_ms: Option<u64> = None;
    let mut end_ms = 0u64;
    let mut clip_start_ms: Option<u64> = None;
    let mut clip_end_ms = 0u64;
    let mut clip_max_gap_ms = 0u64;
    let mut clip_dense_ms = 0u64;
    let mut missed = 0usize;
    let mut src_ptr = 0usize;

    // 이 정렬이 통과하려면 맞은 장면이 둘 중 작은 기준 이상이어야 한다. 남은 장면이 모두 맞아도 모자라면 끝까지
    // 볼 필요가 없다(결과는 같은 None, 다른 시차·관계는 따로 검증된다).
    let needed = params.required_matches(clip.len()).min(params.min_matched);
    for (position, clip_scene) in clip.iter().enumerate() {
        if matched + (clip.len() - position) < needed {
            return None;
        }
        if !similarity.is_informative(clip_scene) {
            continue;
        }
        let center = ms_to_i64(clip_scene.timestamp_ms) + offset;
        let lo = center - MATCH_TOLERANCE_MS;
        let hi = center + MATCH_TOLERANCE_MS;
        // Scenes are in time order: binary-search the first one at or after `lo` instead of
        // walking from the source start (an offset deep into a long source made that linear).
        src_ptr += scenes[src_ptr..].partition_point(|s| ms_to_i64(s.timestamp_ms) < lo);
        let mut probe = src_ptr;
        missed += 1;
        while probe < scenes.len() && ms_to_i64(scenes[probe].timestamp_ms) <= hi {
            let src_scene = &scenes[probe];
            if similarity.is_informative(src_scene) && similarity.matches(clip_scene, src_scene) {
                // This scene matched: it is not one of the misses counted above.
                missed -= 1;
                matched += 1;
                on_match(position, probe);
                start_ms.get_or_insert(src_scene.timestamp_ms);
                end_ms = src_scene.timestamp_ms;
                let ts = clip_scene.timestamp_ms;
                if clip_start_ms.is_some() {
                    let gap = ts.saturating_sub(clip_end_ms);
                    clip_max_gap_ms = clip_max_gap_ms.max(gap);
                    if missed <= params.max_missed_scenes {
                        clip_dense_ms += gap;
                    }
                }
                missed = 0;
                clip_start_ms.get_or_insert(ts);
                clip_end_ms = ts;
                src_ptr = probe + 1;
                break;
            }
            probe += 1;
        }
    }
    if matched < params.required_matches(clip.len()) && matched < params.min_matched {
        return None;
    }

    let coverage_x1000 = u32::try_from(matched * 1000 / clip.len()).unwrap_or(1000);
    let start = start_ms.unwrap_or(0);
    let clip_start = clip_start_ms.unwrap_or(0);
    let source_offset = ms_to_i64(start) - ms_to_i64(clip_start);
    Some(ClipAlignment {
        source,
        source_offset,
        matched_scenes: matched,
        clip_scenes: clip.len(),
        coverage_x1000,
        start_ms: start,
        end_ms,
        clip_start_ms: clip_start,
        clip_end_ms,
        clip_max_gap_ms,
        clip_dense_ms,
    })
}

/// 한 쌍에서 검증된 정렬들의 클립 시간 구간 합집합이 클립 길이에서 차지하는 비율(‰).
/// 여러 offset을 합치므로 원본의 떨어진 구간을 이어 붙인 하이라이트도 전체로 인정된다.
/// 클립 앞쪽에서 이 시간 넘게 바뀌지 않는 장면은 채움(색 막대·정지 화면)으로 본다.
const LEADING_FILLER_SCENE_MS: u64 = 15_000;

/// 설명 비율의 분모가 되는 클립 시간 구간(첫·끝 장면 시각). 앞쪽의 채움(검은 화면·오래 그대로인
/// 장면)과 끝쪽의 검은 화면은 본편이 아니므로 뺀다. 빼지 않으면 앞에 1분짜리 색 막대가 붙은 20초 본편은
/// 본편이 다 맞아도 25%만 설명돼 50% 기준에 걸린다(합성 코퍼스 `black_pad`·`bars_pad`).
fn content_span(clip: &[SceneHash]) -> Option<(&SceneHash, &SceneHash)> {
    let mut start = 0;
    while start + 1 < clip.len() {
        let scene = &clip[start];
        let lasts_ms = clip[start + 1]
            .timestamp_ms
            .saturating_sub(scene.timestamp_ms);
        if scene.phash != 0 && lasts_ms <= LEADING_FILLER_SCENE_MS {
            break;
        }
        start += 1;
    }
    let mut end = clip.len().checked_sub(1)?;
    while end > start && clip[end].phash == 0 {
        end -= 1;
    }
    Some((&clip[start], &clip[end]))
}

/// 한 쌍에서 검증된 정렬들의 클립 시간 구간 합집합 길이(ms).
pub(crate) fn alignments_covered_ms(alignments: &[ClipAlignment]) -> u64 {
    let mut spans: Vec<(u64, u64)> = alignments
        .iter()
        .map(|a| (a.clip_start_ms, a.clip_end_ms))
        .collect();
    spans.sort_unstable();
    let mut covered = 0u64;
    let mut current: Option<(u64, u64)> = None;
    for (start, end) in spans {
        current = match current {
            Some((cs, ce)) if start <= ce => Some((cs, ce.max(end))),
            Some((cs, ce)) => {
                covered += ce - cs;
                Some((start, end))
            }
            None => Some((start, end)),
        };
    }
    if let Some((cs, ce)) = current {
        covered += ce - cs;
    }
    covered
}

pub(crate) fn explained_with_covered_x1000(clip: &[SceneHash], covered: u64) -> u32 {
    let Some((first, last)) = content_span(clip) else {
        return 0;
    };
    let total = last.timestamp_ms.saturating_sub(first.timestamp_ms);
    if total == 0 {
        return 1000;
    }
    u32::try_from(covered.saturating_mul(1000) / total)
        .unwrap_or(1000)
        .min(1000)
}

/// Share of `clip` that `alignments` explain, as acceptance measures it (span union over the content
/// span, without the dense-time cap).
#[must_use]
pub fn explained_x1000(clip: &[SceneHash], alignments: &[ClipAlignment]) -> u32 {
    explained_with_covered_x1000(clip, alignments_covered_ms(alignments))
}

/// 한 쌍의 정렬 후보 중 대표 정렬을 고르고, 클립을 충분히 설명하지 못하면 버린다.
/// `alignments`는 결정적인 순서로 들어와야 한다(동점 처리가 기존 `is_better` 순회와 같다).
/// A brief prefix cut out of a longer recording can pick up unrelated votes
/// elsewhere in the interview. Keep equal-length edits and genuine short clips.
pub(crate) fn weak_prefix(a: &ClipAlignment, clip_ms: u64, source_ms: u64) -> bool {
    clip_ms >= 30_000
        && source_ms >= clip_ms.saturating_add(10_000)
        && a.clip_start_ms <= 2_000
        && a.clip_end_ms.saturating_sub(a.clip_start_ms) < 10_000
        && a.coverage_x1000 < 334
        && a.start_ms >= 10_000
        && source_ms.saturating_sub(a.end_ms) >= 10_000
}

/// `accept_pair` with each alignment's matched clip scenes (product paths: re-verify against the source).
/// Several alignments explain the union of the scenes they match, each scene once: offsets within the
/// match tolerance verify the same scenes, and adding their dense time let one 38 s intro/eyecatch/outro
/// alignment between two episodes, counted 11 times, explain the whole 127 s (`corpus_scattered`: 8
/// false partial pairs). The explained bar and missed-scene guard are tuned for the union
/// (`partial_clip_params`).
///
/// `verified` pairs each alignment with its offset. Recheck positions when
/// merging several offsets or verifying a shorter source in reverse.
pub(crate) fn accept_pair_matched(
    clip: &[SceneHash],
    source: &[SceneHash],
    verified: &[(i64, ClipAlignment)],
    params: AnchorParams,
) -> Option<PartialMatch> {
    let direct = accept_pair_on_grid(clip, verified, params, false, |offset| {
        matched_positions(clip, source, offset, params)
    });
    if direct.is_some() || clip.len() != source.len() {
        return direct.filter(|hit| {
            params.min_explained_x1000() == 0
                || !weak_prefix(
                    &hit.alignment,
                    clip.last().map_or(0, |s| s.timestamp_ms),
                    source.last().map_or(0, |s| s.timestamp_ms),
                )
        });
    }
    // Equal scene counts need not cover equal time. Keep the stored
    // orientation, but allow a synchronous excerpt that covers the entire
    // shorter trace and passes verification in the reverse direction too.
    let (first, last) = content_span(source)?;
    let span = last.timestamp_ms.saturating_sub(first.timestamp_ms);
    let (start, end) = content_span(clip)?;
    if span < 10_000 || span >= end.timestamp_ms.saturating_sub(start.timestamp_ms) {
        return None;
    }
    let &(offset, alignment) = verified.iter().find(|(_, a)| {
        a.start_ms == first.timestamp_ms
            && a.end_ms == last.timestamp_ms
            && a.clip_start_ms == a.start_ms
            && a.clip_end_ms == a.end_ms
            && a.clip_dense_ms >= span
    })?;
    let reverse = verify_alignment(source, alignment.source, clip, -offset, params)?;
    accept_pair_inner(source, &[reverse], params, |_| reverse.clip_dense_ms)?;
    Some(PartialMatch {
        alignment,
        explained_x1000: 1000,
    })
}

pub(crate) fn accept_pair_on_grid(
    clip: &[SceneHash],
    verified: &[(i64, ClipAlignment)],
    params: AnchorParams,
    regular_grid: bool,
    matched: impl Fn(i64) -> Vec<usize>,
) -> Option<PartialMatch> {
    let spacing = mean_sample_spacing_ms(clip);
    let solid_offsets: Vec<i64> = verified
        .iter()
        .filter(|(_, a)| !is_hollow(a, spacing))
        .map(|&(offset, _)| offset)
        .collect();
    let alignments: Vec<ClipAlignment> = verified.iter().map(|&(_, a)| a).collect();
    let accepted = accept_pair_inner(clip, &alignments, params, |solid| {
        if solid.len() < 2 {
            return solid.iter().map(|a| a.clip_dense_ms).sum();
        }
        // A repeated scene may support every offset. Keep only one flag per clip position.
        let mut seen = vec![false; clip.len()];
        for &offset in &solid_offsets {
            for i in matched(offset) {
                seen[i] = true;
            }
        }
        let union: Vec<_> = seen
            .into_iter()
            .enumerate()
            .filter_map(|(i, hit)| hit.then_some(i))
            .collect();
        dense_over_matches(clip, &union, params.max_missed_scenes)
    })?;
    // A union of scattered votes at unrelated offsets can explain an entire
    // montage without any locally coherent excerpt. Require one short run
    // on a single diagonal, only for long and sparsely supported matches.
    let best = accepted.alignment;
    if params.min_explained_x1000() > 0
        && best.clip_scenes >= 40
        && best.matched_scenes.saturating_mul(4) < best.clip_scenes
        && best.clip_end_ms.saturating_sub(best.clip_start_ms) >= 60_000
        // Irregular keyframes can spread one excerpt over neighbouring
        // buckets. Only challenge montages spanning distant offsets there.
        && (regular_grid
            || solid_offsets
                .iter()
                .min()
                .zip(solid_offsets.iter().max())
                .is_some_and(|(&lo, &hi)| hi.abs_diff(lo) > 30_000))
        && !solid_offsets
            .iter()
            .any(|&offset| matched(offset).windows(6).any(|w| w[5] - w[0] <= 10))
    {
        return None;
    }
    Some(accepted)
}

/// Dense time over matched clip positions (sorted, unique): gaps between neighbouring matches that skip at
/// most `max_missed` informative clip scenes, as `verify_alignment` counts one alignment.
fn dense_over_matches(clip: &[SceneHash], matched: &[usize], max_missed: usize) -> u64 {
    let mut dense = 0;
    for pair in matched.windows(2) {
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

/// Test-only: alignments without their matched scenes add their dense time (exact for one alignment).
#[cfg(test)]
pub(crate) fn accept_pair(
    clip: &[SceneHash],
    alignments: &[ClipAlignment],
    params: AnchorParams,
) -> Option<ClipAlignment> {
    accept_pair_inner(clip, alignments, params, |solid| {
        solid.iter().map(|a| a.clip_dense_ms).sum()
    })
    .map(|m| m.alignment)
}

fn accept_pair_inner(
    clip: &[SceneHash],
    alignments: &[ClipAlignment],
    params: AnchorParams,
    dense_of: impl FnOnce(&[ClipAlignment]) -> u64,
) -> Option<PartialMatch> {
    // 가운데가 빈 정렬(인트로·아웃로만 일치)은 설명한 구간으로 세지 않는다.
    let spacing = mean_sample_spacing_ms(clip);
    let solid: Vec<ClipAlignment> = alignments
        .iter()
        .copied()
        .filter(|a| !is_hollow(a, spacing))
        .collect();
    let best = solid
        .iter()
        .copied()
        .reduce(|best, cand| if is_better(&cand, &best) { cand } else { best })?;

    // Alignments explain at most their dense time; with the guard off this equals their span, so the span
    // union stays the binding value.
    let dense = dense_of(&solid);
    let covered = alignments_covered_ms(&solid).min(dense);

    if params.min_explained_x1000 > 0 {
        // #32 컷 경계 보간 & 최소 겹침 시간(10초) 가드:
        // 정렬들이 덮는 총 시간(covered)이 10초 미만이고, 클립 영상 유효 길이가 12초 이상인 긴 영상인데
        // 유효 구간의 75% 미만만 겹치는 부분 일치는 정답 계약(10초 이상)에 미달하므로 기각한다.
        // (단, 10초 미만의 매우 짧은 원본 클립은 total >= 12_000 가드로 보존).
        if covered < 10_000
            && let Some((first, last)) = content_span(clip)
        {
            let total = last.timestamp_ms.saturating_sub(first.timestamp_ms);
            if total >= 12_000 && covered * 1000 < total * 750 {
                return None;
            }
        }
    }

    let explained_x1000 = explained_with_covered_x1000(clip, covered);
    (explained_x1000 >= params.min_explained_x1000).then_some(PartialMatch {
        alignment: best,
        explained_x1000,
    })
}

/// 장면 pHash를 가운데 영역 view 해시로 바꾼 장면 목록(정보 없는 장면은 그대로 0). 크롭 관계 비교에서
/// 한쪽의 이 목록을 다른 쪽의 전체 장면과 맞춘다.
pub(crate) fn view_scenes(
    scenes: &[SceneHash],
    crops: &[dupesift_fingerprint::CropHashes],
    view: usize,
) -> Vec<SceneHash> {
    scenes
        .iter()
        .zip(crops)
        .map(|(scene, crop)| SceneHash {
            timestamp_ms: scene.timestamp_ms,
            phash: if scene.phash == 0 { 0 } else { crop[view] },
        })
        .collect()
}

pub(crate) fn ms_to_i64(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX)
}

fn is_better(candidate: &ClipAlignment, incumbent: &ClipAlignment) -> bool {
    candidate
        .matched_scenes
        .cmp(&incumbent.matched_scenes)
        .then_with(|| {
            incumbent
                .source_offset
                .abs()
                .cmp(&candidate.source_offset.abs())
        })
        .then_with(|| incumbent.source_offset.cmp(&candidate.source_offset))
        == std::cmp::Ordering::Greater
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct NearMissCounts {
    below_coverage: usize,
    single_vote: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartialClipPlan {
    pub matches: Vec<ClipMatch>,
    pub candidate_offsets_examined: usize,
    pub skipped_short: usize,
    pub dropped_below_coverage: usize,
    pub dropped_single_vote: usize,
}

#[must_use]
pub fn plan_partial_clips<I>(corpus: I, params: AnchorParams) -> PartialClipPlan
where
    I: IntoIterator<Item = (FileId, Tier2Fingerprint)>,
{
    let index = AnchorIndex::build(corpus, params);

    // Each clip's search only reads the shared, already-built `index` and
    // writes to its own local accumulators, so per-clip searches are
    // embarrassingly parallel. The final sort below already makes the merge
    // order-independent, so there's no determinism cost to searching clips
    // out of order across threads.
    let entries: Vec<(FileId, &[SceneHash])> = index
        .sources
        .iter()
        .map(|(&id, scenes)| (id, scenes.as_slice()))
        .collect();

    let per_clip: Vec<(Vec<ClipMatch>, usize, usize, NearMissCounts)> = entries
        .par_iter()
        .map(|&(clip_id, scenes)| {
            if scenes.len() < params.min_scenes {
                return (Vec::new(), 0, 1, NearMissCounts::default());
            }
            let mut examined = 0usize;
            let mut near_miss = NearMissCounts::default();
            let alignments =
                index.search_inner(scenes, Some(clip_id), &mut examined, &mut near_miss);
            let matches = alignments
                .into_iter()
                .map(|m| ClipMatch {
                    clip: clip_id,
                    alignment: m.alignment,
                    explained_x1000: m.explained_x1000,
                })
                .collect();
            (matches, examined, 0, near_miss)
        })
        .collect();

    let mut matches: Vec<ClipMatch> = Vec::new();
    let mut candidate_offsets_examined = 0usize;
    let mut skipped_short = 0usize;
    let mut near_miss = NearMissCounts::default();
    for (m, examined, skipped, nm) in per_clip {
        matches.extend(m);
        candidate_offsets_examined += examined;
        skipped_short += skipped;
        near_miss.below_coverage += nm.below_coverage;
        near_miss.single_vote += nm.single_vote;
    }

    matches.sort_by(|x, y| {
        x.clip
            .cmp(&y.clip)
            .then_with(|| x.alignment.source.cmp(&y.alignment.source))
    });
    PartialClipPlan {
        matches,
        candidate_offsets_examined,
        skipped_short,
        dropped_below_coverage: near_miss.below_coverage,
        dropped_single_vote: near_miss.single_vote,
    }
}

#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn plan_partial_clips_scoped(
    corpus: &[(FileId, Tier2Fingerprint)],
    params: AnchorParams,
    _shard_sources: usize,
) -> PartialClipPlan {
    // Sharding used to rebuild a fresh AnchorIndex per shard and rescan the
    // *entire* corpus against each one (O(N^2/shard_sources) search_inner
    // calls), trying to bound the posting-index's peak size. That trade-off
    // doesn't pay for itself here: the only caller already holds every
    // Tier2Fingerprint in `corpus` resident in memory before this function is
    // even entered, so the index built over the whole corpus at once is no
    // heavier than the per-shard version — it just isn't rebuilt from scratch
    // N/shard_sources times. `_shard_sources` is kept for API/call-site
    // compatibility only. A genuinely memory-bounded large-corpus path
    // belongs in durable.rs's DB-paged `cold_build_paged`, not here.
    plan_partial_clips(corpus.iter().cloned(), params)
}

#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn plan_partial_clips_incremental(
    corpus: &[(FileId, Tier2Fingerprint)],
    prev_matches: &[ClipMatch],
    changed: &BTreeSet<FileId>,
    params: AnchorParams,
    shard_sources: usize,
) -> PartialClipPlan {
    let shard_sources = shard_sources.max(1);
    let present: BTreeSet<FileId> = corpus.iter().map(|(id, _)| *id).collect();

    let skipped_short = corpus
        .iter()
        .filter(|(_, fp)| fp.scenes.len() < params.min_scenes)
        .count();

    let mut matches: Vec<ClipMatch> = Vec::new();
    let mut candidate_offsets_examined = 0usize;
    let mut near_miss = NearMissCounts::default();

    for m in prev_matches {
        let both_present = present.contains(&m.clip) && present.contains(&m.alignment.source);
        let unchanged = !changed.contains(&m.clip) && !changed.contains(&m.alignment.source);
        if both_present && unchanged {
            matches.push(*m);
        }
    }

    let has_changed_clip = corpus
        .iter()
        .any(|(id, fp)| changed.contains(id) && fp.scenes.len() >= params.min_scenes);
    if has_changed_clip {
        for shard in corpus.chunks(shard_sources) {
            let index = AnchorIndex::build(shard.iter().cloned(), params);
            for (clip_id, fp) in corpus {
                if !changed.contains(clip_id) || fp.scenes.len() < params.min_scenes {
                    continue;
                }
                let alignments = index.search_inner(
                    &fp.scenes,
                    Some(*clip_id),
                    &mut candidate_offsets_examined,
                    &mut near_miss,
                );
                for m in alignments {
                    matches.push(ClipMatch {
                        clip: *clip_id,
                        alignment: m.alignment,
                        explained_x1000: m.explained_x1000,
                    });
                }
            }
        }
    }

    let changed_sources: Vec<(FileId, Tier2Fingerprint)> = corpus
        .iter()
        .filter(|(id, _)| changed.contains(id))
        .cloned()
        .collect();
    for shard in changed_sources.chunks(shard_sources) {
        let index = AnchorIndex::build(shard.iter().cloned(), params);
        for (clip_id, fp) in corpus {
            if changed.contains(clip_id) || fp.scenes.len() < params.min_scenes {
                continue;
            }
            let alignments = index.search_inner(
                &fp.scenes,
                Some(*clip_id),
                &mut candidate_offsets_examined,
                &mut near_miss,
            );
            for m in alignments {
                matches.push(ClipMatch {
                    clip: *clip_id,
                    alignment: m.alignment,
                    explained_x1000: m.explained_x1000,
                });
            }
        }
    }

    matches.sort_by(|x, y| {
        x.clip
            .cmp(&y.clip)
            .then_with(|| x.alignment.source.cmp(&y.alignment.source))
    });
    PartialClipPlan {
        matches,
        candidate_offsets_examined,
        skipped_short,
        dropped_below_coverage: near_miss.below_coverage,
        dropped_single_vote: near_miss.single_vote,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PartialRebuildOutcome {
    pub groups_cleared: usize,
    pub groups_created: usize,
    pub members_added: usize,
    pub edges_added: usize,
    pub skipped_short: usize,
    pub dropped_below_coverage: usize,
    pub dropped_single_vote: usize,
    pub tagged_intro_outro: usize,
}

pub(crate) fn load_active_durations(files: &FilesRepo<'_>) -> Result<BTreeMap<FileId, u64>> {
    Ok(files
        .list_active()?
        .into_iter()
        .filter_map(|f| f.duration.map(|d| (f.id, d.as_millis())))
        .collect())
}

#[cfg(any(test, feature = "test-support"))]
pub fn rebuild_partial_clip_groups(
    db: &mut Database,
    params: AnchorParams,
    now_unix_s: i64,
) -> Result<PartialRebuildOutcome> {
    db.transaction(|conn| {
        let groups = DuplicateGroupsRepo::new(conn);
        let fingerprints = FingerprintsRepo::new(conn);
        let edges_repo = SimilarityEdgesRepo::new(conn);
        let files = FilesRepo::new(conn);

        let groups_cleared = groups.delete_by_trust(TrustLevel::Possible)?;

        let mut corpus: Vec<(FileId, Tier2Fingerprint)> = Vec::new();
        for (file_id, blob) in fingerprints.list_active_tier2()? {
            corpus.push((file_id, format::decode_tier2(&blob)?));
        }

        let mut plan = plan_partial_clips_scoped(&corpus, params, DEFAULT_SHARD_SOURCES);
        let durations = load_active_durations(&files)?;
        let shared_opening = mask_plan_openings(&mut plan, &durations, &corpus, params);
        write_partial_plan(
            &groups,
            &edges_repo,
            &plan,
            now_unix_s,
            groups_cleared,
            &durations,
            &shared_opening,
        )
    })
}

#[cfg(any(test, feature = "test-support"))]
pub fn rebuild_partial_clip_groups_incremental(
    db: &mut Database,
    params: AnchorParams,
    now_unix_s: i64,
    changed: &BTreeSet<FileId>,
) -> Result<PartialRebuildOutcome> {
    db.transaction(|conn| {
        let groups = DuplicateGroupsRepo::new(conn);
        let fingerprints = FingerprintsRepo::new(conn);
        let edges_repo = SimilarityEdgesRepo::new(conn);
        let files = FilesRepo::new(conn);

        let mut corpus: Vec<(FileId, Tier2Fingerprint)> = Vec::new();
        for (file_id, blob) in fingerprints.list_active_tier2()? {
            corpus.push((file_id, format::decode_tier2(&blob)?));
        }
        let scene_count: BTreeMap<FileId, usize> = corpus
            .iter()
            .map(|(id, fp)| (*id, fp.scenes.len()))
            .collect();

        let prev_matches: Vec<ClipMatch> = edges_repo
            .list_by_trust(TrustLevel::Possible)?
            .iter()
            .map(|e| reconstruct_prev_match(e, &scene_count))
            .collect();

        let groups_cleared = groups.delete_by_trust(TrustLevel::Possible)?;
        let mut plan = plan_partial_clips_incremental(
            &corpus,
            &prev_matches,
            changed,
            params,
            DEFAULT_SHARD_SOURCES,
        );
        let durations = load_active_durations(&files)?;
        let shared_opening = mask_plan_openings(&mut plan, &durations, &corpus, params);
        write_partial_plan(
            &groups,
            &edges_repo,
            &plan,
            now_unix_s,
            groups_cleared,
            &durations,
            &shared_opening,
        )
    })
}

pub(crate) fn reconstruct_prev_match(
    edge: &SimilarityEdge,
    scene_count: &BTreeMap<FileId, usize>,
) -> ClipMatch {
    let (a, b) = (edge.file_a, edge.file_b);
    let (clip, source) = match (scene_count.get(&a), scene_count.get(&b)) {
        (Some(ca), Some(cb)) if cb < ca => (b, a),
        _ => (a, b),
    };
    let span = edge.partial_span;
    ClipMatch {
        clip,
        alignment: ClipAlignment {
            source,
            // Same definition as a fresh alignment (source time minus clip time), so offset checks such as
            // the audio gate test the stored diagonal after a restart.
            source_offset: span.map_or(0, |s| {
                ms_to_i64(s.source_start_ms) - ms_to_i64(s.clip_start_ms)
            }),
            matched_scenes: span.map_or(0, |s| s.matched_scenes),
            clip_scenes: span.map_or(0, |s| s.clip_scenes),
            coverage_x1000: u32::try_from(edge.score_x1000.clamp(0, 1000)).unwrap_or(0),
            start_ms: span.map_or(0, |s| s.source_start_ms),
            end_ms: span.map_or(0, |s| s.source_end_ms),
            clip_start_ms: span.map_or(0, |s| s.clip_start_ms),
            clip_end_ms: span.map_or(0, |s| s.clip_end_ms),
            // 저장된 결과에는 간격 정보가 없다. 다시 판정하지 않으므로 빈 구간 없음으로 둔다.
            clip_max_gap_ms: 0,
            clip_dense_ms: span.map_or(0, |s| s.clip_end_ms.saturating_sub(s.clip_start_ms)),
        },
        // The stored edge keeps the tag, not the explained share: carry the decision (0 re-tags the
        // stored span exactly as before, full explained never tags).
        explained_x1000: if edge.intro_outro { 0 } else { 1000 },
    }
}

/// Each file's scenes, for the shared-opening continuation check.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn corpus_scenes(
    corpus: &[(FileId, Tier2Fingerprint)],
) -> HashMap<FileId, &[SceneHash]> {
    corpus
        .iter()
        .map(|(id, fp)| (*id, fp.scenes.as_slice()))
        .collect()
}

/// Matches `m`'s pair again with `masks` blanked out of both files, through the in-memory search
/// (`plan_partial_clips`). A file without scenes keeps the original match.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn rematch_masked(
    m: &ClipMatch,
    masks: &opening::OpeningMasks,
    scenes: &HashMap<FileId, &[SceneHash]>,
    params: AnchorParams,
) -> Option<ClipMatch> {
    let source_id = m.alignment.source;
    let (Some(clip), Some(source)) = (scenes.get(&m.clip), scenes.get(&source_id)) else {
        return Some(*m);
    };
    let blank = |id: FileId, s: &[SceneHash]| {
        masks
            .get(&id)
            .map_or_else(|| s.to_vec(), |spans| opening::masked_scenes(s, spans))
    };
    let clip = blank(m.clip, clip);
    let source = Tier2Fingerprint {
        scenes: blank(source_id, source),
    };
    let index = AnchorIndex::build([(source_id, source)], params);
    let mut examined = 0;
    let mut near_miss = NearMissCounts::default();
    index
        .search_inner(&clip, Some(m.clip), &mut examined, &mut near_miss)
        .into_iter()
        .find(|p| p.alignment.source == source_id)
        .map(|p| ClipMatch {
            clip: m.clip,
            alignment: p.alignment,
            explained_x1000: p.explained_x1000,
        })
}

/// [`opening::mask_shared_openings`] over `plan`'s matches with the in-memory re-match; returns the
/// pairs left tagged.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn mask_plan_openings(
    plan: &mut PartialClipPlan,
    durations: &BTreeMap<FileId, u64>,
    corpus: &[(FileId, Tier2Fingerprint)],
    params: AnchorParams,
) -> std::collections::HashSet<(FileId, FileId)> {
    let scenes = corpus_scenes(corpus);
    let (matches, tagged) = opening::mask_shared_openings(
        &plan.matches,
        durations,
        |f| scenes.get(&f).copied(),
        |m, masks| rematch_masked(m, masks, &scenes, params),
    );
    plan.matches = matches;
    tagged
}

/// The intro/outro tag a partial edge gets: a library-level shared opening (`shared_opening`, the
/// pairs [`opening::mask_shared_openings`] left tagged) or the pairwise position rule.
pub(crate) fn partial_edge_tagged(
    m: &ClipMatch,
    durations: &BTreeMap<FileId, u64>,
    shared_opening: &std::collections::HashSet<(FileId, FileId)>,
) -> bool {
    shared_opening.contains(&(m.clip, m.alignment.source))
        || is_intro_outro(
            &m.alignment,
            m.explained_x1000,
            durations.get(&m.clip).copied(),
            durations.get(&m.alignment.source).copied(),
        )
}

pub(crate) fn write_partial_plan(
    groups: &DuplicateGroupsRepo<'_>,
    edges_repo: &SimilarityEdgesRepo<'_>,
    plan: &PartialClipPlan,
    now_unix_s: i64,
    groups_cleared: usize,
    durations: &BTreeMap<FileId, u64>,
    shared_opening: &std::collections::HashSet<(FileId, FileId)>,
) -> Result<PartialRebuildOutcome> {
    let mut outcome = PartialRebuildOutcome {
        groups_cleared,
        skipped_short: plan.skipped_short,
        dropped_below_coverage: plan.dropped_below_coverage,
        dropped_single_vote: plan.dropped_single_vote,
        ..PartialRebuildOutcome::default()
    };
    for m in &plan.matches {
        if plan.matches.len() >= 10_000 && outcome.groups_created.is_multiple_of(10_000) {
            tracing::info!(
                written = outcome.groups_created,
                total = plan.matches.len(),
                "partial write progress"
            );
        }
        let gid = groups.create(TrustLevel::Possible, now_unix_s)?;
        groups.add_member(gid, m.clip)?;
        groups.add_member(gid, m.alignment.source)?;
        let tagged = partial_edge_tagged(m, durations, shared_opening);
        edges_repo.insert(&SimilarityEdge {
            group_id: gid,
            file_a: m.clip,
            file_b: m.alignment.source,
            score_x1000: coverage_score_x1000(m.alignment.coverage_x1000),
            partial_span: (m.alignment.clip_scenes > 0).then_some(PartialEdgeSpan {
                clip_start_ms: m.alignment.clip_start_ms,
                clip_end_ms: m.alignment.clip_end_ms,
                source_start_ms: m.alignment.start_ms,
                source_end_ms: m.alignment.end_ms,
                matched_scenes: m.alignment.matched_scenes,
                clip_scenes: m.alignment.clip_scenes,
            }),
            intro_outro: tagged,
        })?;
        outcome.groups_created += 1;
        outcome.members_added += 2;
        outcome.edges_added += 1;
        if tagged {
            outcome.tagged_intro_outro += 1;
        }
    }
    Ok(outcome)
}

fn coverage_score_x1000(coverage_x1000: u32) -> i32 {
    i32::try_from(coverage_x1000.min(1000)).unwrap_or(1000)
}

#[cfg(test)]
mod hollow_tests {
    use super::*;

    #[test]
    fn scattered_votes_need_a_local_run_at_one_offset() {
        let scene = |i| SceneHash {
            timestamp_ms: i * 1000,
            phash: 0x1234,
        };
        let clip: Vec<_> = (0_u64..120).map(scene).collect();
        let candidate = [(
            0,
            ClipAlignment {
                clip_scenes: 120,
                ..alignment(0, 108_000, 12_000)
            },
        )];
        let accept = |offset, positions: Vec<usize>| {
            let votes = [(0, candidate[0].1), (offset, candidate[0].1)];
            accept_pair_on_grid(&clip, &votes, partial_clip_params(), false, |_| {
                positions.clone()
            })
        };
        let scattered: Vec<_> = (0..120).step_by(10).collect();
        assert!(accept(60_000, scattered.clone()).is_none());
        assert!(accept(2_500, scattered).is_some());
        assert!(accept(60_000, (0..60).chain([108]).collect()).is_some());
    }

    fn alignment(start: u64, end: u64, max_gap: u64) -> ClipAlignment {
        ClipAlignment {
            source: FileId(1),
            source_offset: 0,
            matched_scenes: 10,
            clip_scenes: 40,
            coverage_x1000: 250,
            start_ms: start,
            end_ms: end,
            clip_start_ms: start,
            clip_end_ms: end,
            clip_max_gap_ms: max_gap,
            clip_dense_ms: end - start,
        }
    }

    /// 앞에 60초 동안 바뀌지 않는 채움 장면(색 막대 또는 검은 화면)이 붙은 20초 본편: 본편이 다 맞으면
    /// 설명 비율은 본편 기준이다. 채움이 아닌 짧은 앞 장면은 그대로 분모에 든다.
    #[test]
    fn leading_filler_does_not_count_against_explained_time() {
        let scene = |timestamp_ms: u64, phash: u64| SceneHash {
            timestamp_ms,
            phash,
        };
        let body: Vec<SceneHash> = (60..80).map(|s| scene(s * 1000, 0x1234 + s)).collect();
        let span = [alignment(60_000, 79_000, 1_000)];
        for filler_phash in [0, 0xc3fc_433a_d503_3ac5] {
            let mut clip = vec![scene(0, filler_phash)];
            clip.extend(body.iter().copied());
            assert_eq!(
                explained_x1000(&clip, &span),
                1000,
                "filler {filler_phash:x}"
            );
        }
        // 앞 장면이 5초만 이어지면 본편 앞부분이다: 0~79초 중 60~79초만 설명된다.
        let mut clip = vec![scene(55_000, 0x9999)];
        clip.extend(body.iter().copied());
        assert_eq!(explained_x1000(&clip, &span), 791);
    }

    #[test]
    fn intro_and_outro_only_is_hollow_but_sparse_matches_are_not() {
        // 130초 회차: 인트로(0~20초)와 아웃로(110~130초)만 일치, 가운데 90초가 빔.
        assert!(is_hollow(&alignment(0, 130_000, 90_000), 2_500));
        // 600초 영상에서 성기게(최대 20초 간격) 일치: 범위의 1/4보다 훨씬 작다.
        assert!(!is_hollow(&alignment(0, 600_000, 20_000), 2_500));
        // 키프레임 간격 10초 파일: 일치 사이 25초는 표본 3개분(30초) 안이다.
        assert!(!is_hollow(&alignment(0, 60_000, 25_000), 10_000));
    }

    #[test]
    fn mean_spacing_ignores_uninformative_scenes() {
        let scenes: Vec<SceneHash> = [(0, 1), (2_500, 0), (5_000, 2), (10_000, 3)]
            .into_iter()
            .map(|(timestamp_ms, phash)| SceneHash {
                timestamp_ms,
                phash,
            })
            .collect();
        assert_eq!(mean_sample_spacing_ms(&scenes), 5_000);
        assert_eq!(mean_sample_spacing_ms(&scenes[..1]), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use dupesift_core::splitmix64;

    fn flip_low_bits(h: u64, n: u32) -> u64 {
        if n == 0 {
            return h;
        }
        let mask = if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
        h ^ mask
    }

    fn scene(ts: u64, phash: u64) -> SceneHash {
        SceneHash {
            timestamp_ms: ts,
            phash,
        }
    }

    fn source_seq(seed: u64, n: usize) -> Tier2Fingerprint {
        let mut state = seed;
        let scenes = (0..n)
            .map(|i| scene(i as u64 * 1000, splitmix64(&mut state) | 1))
            .collect();
        Tier2Fingerprint { scenes }
    }

    fn clip_of(
        source: &Tier2Fingerprint,
        start: usize,
        len: usize,
        perturb: u32,
    ) -> Tier2Fingerprint {
        let scenes = source.scenes[start..start + len]
            .iter()
            .enumerate()
            .map(|(i, s)| scene(i as u64 * 1000, flip_low_bits(s.phash, perturb)))
            .collect();
        Tier2Fingerprint { scenes }
    }

    fn alignment(start: u64, end: u64, max_gap: u64) -> ClipAlignment {
        ClipAlignment {
            source: FileId(1),
            source_offset: 0,
            matched_scenes: 10,
            clip_scenes: 40,
            coverage_x1000: 250,
            start_ms: start,
            end_ms: end,
            clip_start_ms: start,
            clip_end_ms: end,
            clip_max_gap_ms: max_gap,
            clip_dense_ms: end - start,
        }
    }

    #[test]
    fn verify_alignment_empty_clip_returns_none() {
        let source = source_seq(1, 8);
        let result = verify_alignment(&[], FileId(1), &source.scenes, 0, partial_clip_params());
        assert!(
            result.is_none(),
            "empty clip yields no alignment, not a panic"
        );
    }

    #[test]
    fn reconstruct_prev_match_reads_persisted_span_with_orientation() {
        let edge = SimilarityEdge {
            group_id: 1,
            file_a: FileId(1),
            file_b: FileId(2),
            score_x1000: 600,
            partial_span: Some(PartialEdgeSpan {
                clip_start_ms: 0,
                clip_end_ms: 5_000,
                source_start_ms: 10_000,
                source_end_ms: 15_000,
                matched_scenes: 6,
                clip_scenes: 6,
            }),
            intro_outro: false,
        };
        let scene_count: BTreeMap<FileId, usize> =
            [(FileId(1), 40), (FileId(2), 6)].into_iter().collect();
        let m = reconstruct_prev_match(&edge, &scene_count);
        assert_eq!(m.clip, FileId(2), "clip is the strictly shorter video");
        assert_eq!(m.alignment.source, FileId(1), "source is the longer video");
        assert_eq!(m.alignment.clip_start_ms, 0);
        assert_eq!(m.alignment.clip_end_ms, 5_000);
        assert_eq!(
            m.alignment.start_ms, 10_000,
            "source-side span maps to start_ms"
        );
        assert_eq!(m.alignment.end_ms, 15_000);
        assert_eq!(
            m.alignment.source_offset, 10_000,
            "offset is rebuilt from the stored span, not reset to 0"
        );
        assert_eq!(m.alignment.matched_scenes, 6);
        assert_eq!(m.alignment.clip_scenes, 6);
        assert_eq!(m.alignment.coverage_x1000, 600);
    }

    #[test]
    fn reconstruct_prev_match_legacy_null_span_yields_zero_offsets() {
        let edge = SimilarityEdge {
            group_id: 1,
            file_a: FileId(1),
            file_b: FileId(2),
            score_x1000: 700,
            partial_span: None,
            intro_outro: false,
        };
        let scene_count: BTreeMap<FileId, usize> =
            [(FileId(1), 40), (FileId(2), 6)].into_iter().collect();
        let m = reconstruct_prev_match(&edge, &scene_count);
        assert_eq!(m.clip, FileId(2));
        assert_eq!(m.alignment.source, FileId(1));
        assert_eq!(m.alignment.clip_start_ms, 0);
        assert_eq!(m.alignment.start_ms, 0);
        assert_eq!(m.alignment.matched_scenes, 0);
        assert_eq!(m.alignment.clip_scenes, 0);
        assert_eq!(m.alignment.coverage_x1000, 700);
    }

    #[test]
    fn params_reject_invalid_configs() {
        assert!(
            AnchorParams::new(3, 6, 600, 3).is_err(),
            "non-divisor bands"
        );
        assert!(
            AnchorParams::new(8, 65, 600, 3).is_err(),
            "oversized distance"
        );
        assert!(AnchorParams::new(8, 6, 1001, 3).is_err(), "coverage > 1.0");
        assert!(AnchorParams::new(8, 6, 600, 3).is_ok());
    }

    #[test]
    fn default_params_match_6_1_band_layout() {
        let p = AnchorParams::default();
        assert_eq!(p.bands(), 8);
        assert_eq!(p.band_bits(), 8);
        assert_eq!(p.max_distance(), 6);
        assert_eq!(p.min_coverage_x1000(), 600);
        assert_eq!(p.min_scenes(), 3);
    }

    #[test]
    fn required_matches_is_ceil_coverage_but_at_least_two() {
        let p = AnchorParams::default();
        assert_eq!(p.required_matches(3), 2);
        assert_eq!(p.required_matches(10), 6);
        assert_eq!(p.required_matches(2), 2);
    }

    /// 원본의 앞 6 scene만 공유하고 나머지는 다른 내용인 24 scene 영상(공통 인트로 모델).
    fn shared_prefix_corpus() -> Vec<(FileId, Tier2Fingerprint)> {
        let source = source_seq(0x7171, 60);
        let mut state = 0x4242u64;
        let mut scenes: Vec<SceneHash> = source.scenes[..6]
            .iter()
            .enumerate()
            .map(|(i, s)| scene(i as u64 * 1000, s.phash))
            .collect();
        for k in 6..24usize {
            scenes.push(scene(k as u64 * 1000, splitmix64(&mut state) | 1));
        }
        vec![
            (FileId(1), Tier2Fingerprint { scenes }),
            (FileId(2), source),
        ]
    }

    #[test]
    fn shared_short_prefix_is_not_a_partial_clip() {
        let plan = plan_partial_clips(shared_prefix_corpus(), partial_clip_params());
        assert!(
            plan.matches.is_empty(),
            "클립의 약 22%만 설명하는 공통 인트로는 부분 클립이 아니다: {:?}",
            plan.matches
        );
    }

    #[test]
    fn highlight_of_three_separate_parts_is_a_partial_clip() {
        let source = source_seq(0x8181, 60);
        let scenes: Vec<SceneHash> = [5usize, 25, 45]
            .iter()
            .flat_map(|&start| source.scenes[start..start + 6].iter())
            .enumerate()
            .map(|(i, s)| scene(i as u64 * 1000, s.phash))
            .collect();
        let corpus = [
            (FileId(1), Tier2Fingerprint { scenes }),
            (FileId(2), source),
        ];
        let plan = plan_partial_clips(corpus, partial_clip_params());
        assert_eq!(plan.matches.len(), 1, "{:?}", plan.matches);
        assert_eq!(plan.matches[0].clip, FileId(1));
    }

    #[test]
    fn min_matched_accepts_short_overlap_in_a_long_clip() {
        let source = source_seq(0x5151, 30);
        let mut state = 0x9999u64;
        let mut scenes: Vec<SceneHash> = source.scenes[12..16]
            .iter()
            .enumerate()
            .map(|(i, s)| scene(i as u64 * 1000, s.phash))
            .collect();
        for k in 0..6usize {
            scenes.push(scene((4 + k) as u64 * 1000, splitmix64(&mut state) | 1));
        }
        let clip = Tier2Fingerprint { scenes };
        let corpus = [(FileId(1), clip), (FileId(2), source)];

        let plan = plan_partial_clips(corpus.clone(), AnchorParams::default());
        assert!(
            plan.matches.is_empty(),
            "the coverage gate alone rejects a 40 % overlap"
        );

        let plan = plan_partial_clips(corpus, AnchorParams::default().with_min_matched(4));
        assert_eq!(
            plan.matches.len(),
            1,
            "min_matched=4 accepts the 4-scene overlap on its own (OR gate): {:?}",
            plan.matches,
        );
    }

    #[test]
    fn min_matched_default_is_disabled_and_with_min_matched_sets_it() {
        assert_eq!(AnchorParams::default().min_matched(), usize::MAX);
        assert_eq!(AnchorParams::default().with_min_matched(4).min_matched(), 4);
    }

    fn adjacent_segment_pair(
        seed_a: u64,
        seed_b: u64,
        a_scenes: usize,
        b_scenes: usize,
        shared: usize,
    ) -> (Tier2Fingerprint, Tier2Fingerprint) {
        assert!(
            shared <= a_scenes && shared <= b_scenes,
            "shared > either video length"
        );

        let mut state_a = seed_a;
        let mut a_unique_scenes: Vec<SceneHash> = Vec::new();
        for i in 0..(a_scenes - shared) {
            a_unique_scenes.push(scene(i as u64 * 1000, splitmix64(&mut state_a) | 1));
        }
        let mut shared_scenes: Vec<SceneHash> = Vec::new();
        for k in 0..shared {
            let ts = (a_scenes - shared + k) as u64 * 1000;
            shared_scenes.push(scene(ts, splitmix64(&mut state_a) | 1));
        }

        let mut a_full = a_unique_scenes;
        a_full.extend(shared_scenes.iter().copied());
        let fp_a = Tier2Fingerprint { scenes: a_full };

        let mut state_b = seed_b;
        let mut b_scenes_vec: Vec<SceneHash> = Vec::new();
        for (k, s) in shared_scenes.iter().enumerate() {
            b_scenes_vec.push(scene(k as u64 * 1000, s.phash));
        }
        for k in 0..(b_scenes - shared) {
            b_scenes_vec.push(scene(
                (shared + k) as u64 * 1000,
                splitmix64(&mut state_b) | 1,
            ));
        }
        let fp_b = Tier2Fingerprint {
            scenes: b_scenes_vec,
        };

        (fp_a, fp_b)
    }

    #[test]
    fn adjacent_segment_accepted_with_min_matched_rejected_coverage_only() {
        let (fp_a, fp_b) = adjacent_segment_pair(0xA_FEED, 0xB_FEED, 15, 10, 3);

        let a_tail = &fp_a.scenes[(15 - 3)..];
        let b_head = &fp_b.scenes[..3];
        for (a, b) in a_tail.iter().zip(b_head.iter()) {
            assert_eq!(a.phash, b.phash, "shared scenes must be identical");
        }

        let corpus = vec![(FileId(1), fp_a), (FileId(2), fp_b)];

        let plan_default = plan_partial_clips(corpus.clone(), AnchorParams::default());
        assert!(
            plan_default.matches.is_empty(),
            "default coverage gate must reject the adjacent-segment pair (30 % < 60 %): {:?}",
            plan_default.matches,
        );

        let params_with_min_matched = AnchorParams::new(8, 6, 600, 3)
            .expect("valid params")
            .with_min_matched(3);
        let plan_min_matched = plan_partial_clips(corpus.clone(), params_with_min_matched);
        assert_eq!(
            plan_min_matched.matches.len(),
            1,
            "min_matched=3 accepts the 3-scene adjacent-segment overlap (OR gate, \
             accepted precision tradeoff — POSSIBLE/review-only): {:?}",
            plan_min_matched.matches,
        );
    }

    #[test]
    fn adjacent_segment_five_shared_scenes_accepted_with_min_matched() {
        let (fp_a, fp_b) = adjacent_segment_pair(0xDECA, 0xFBEE, 25, 20, 5);

        let corpus = vec![(FileId(1), fp_a), (FileId(2), fp_b)];

        let plan_default = plan_partial_clips(corpus.clone(), AnchorParams::default());
        assert!(
            plan_default.matches.is_empty(),
            "coverage-only default must reject the 25 % adjacent-segment pair: {:?}",
            plan_default.matches,
        );

        let params = AnchorParams::new(8, 6, 600, 3)
            .expect("valid params")
            .with_min_matched(5);
        let plan = plan_partial_clips(corpus, params);
        assert_eq!(
            plan.matches.len(),
            1,
            "min_matched=5 accepts the 5-scene adjacent-segment overlap (OR gate, \
             accepted precision tradeoff): {:?}",
            plan.matches,
        );
    }

    #[test]
    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
    fn min_matched_floor_no_false_positives_on_random_corpus() {
        let mut corpus: Vec<(FileId, Tier2Fingerprint)> = Vec::new();
        for i in 0..8u64 {
            corpus.push((
                FileId(i as i64 + 1),
                source_seq(0x1000 + i, 20 + i as usize * 3),
            ));
        }
        let source = source_seq(0xBEEF, 40);
        let clip = clip_of(&source, 10, 8, 3);
        corpus.push((FileId(9), clip));
        corpus.push((FileId(10), source));

        let params = AnchorParams::new(8, 6, 600, 3)
            .expect("params")
            .with_min_matched(3);
        let plan = plan_partial_clips(corpus, params);
        assert_eq!(
            plan.matches.len(),
            1,
            "exactly the real clip pair, no false positives: {:?}",
            plan.matches
        );
        assert_eq!(plan.matches[0].clip, FileId(9));
        assert_eq!(plan.matches[0].alignment.source, FileId(10));
        assert_eq!(plan.matches[0].alignment.matched_scenes, 8);
    }

    #[test]
    fn finds_a_thirty_second_clip_inside_a_long_source() {
        let source = source_seq(0x1111, 60);
        let clip = clip_of(&source, 20, 6, 4);
        let index = AnchorIndex::build([(FileId(1), source.clone())], AnchorParams::default());

        let hits = index.search(&clip.scenes, None);
        assert_eq!(hits.len(), 1, "clip located in exactly the one source");
        let a = hits[0];
        assert_eq!(a.source, FileId(1));
        assert_eq!(
            a.source_offset, 20_000,
            "clip scene 0 (ts 0) aligns at source scene 20 (ts 20_000 ms) — \
             source_offset is now the exact ms gap"
        );
        assert_eq!(a.matched_scenes, 6);
        assert_eq!(a.clip_scenes, 6);
        assert_eq!(a.coverage_x1000, 1000);
        assert_eq!(a.start_ms, 20_000);
        assert_eq!(a.end_ms, 25_000);
        assert!(a.start_ms < a.end_ms, "matched span is timestamp-monotonic");
        assert_eq!(a.clip_start_ms, 0);
        assert_eq!(a.clip_end_ms, 5_000);
        assert!(
            a.clip_end_ms < a.start_ms,
            "clip-side range differs from source-side when offset != 0"
        );
    }

    #[test]
    fn repeated_searches_pick_the_same_alignment_regardless_of_hashmap_iteration_order() {
        // MATCH_TOLERANCE_MS == 2 * VOTE_BUCKET_MS라, 진짜 하나의 정렬(alignment)이
        // VERIFY_MIN_VOTES를 만족하는 여러 인접 bucket에 동시에 표를 받는 게 흔하다 —
        // search_inner의 `votes`/`best`는 HashMap이고, `search()`를 호출할 때마다
        // 반복 순서가 독립적으로 랜덤화된 새 HashMap이 만들어진다. 고치기 전에는
        // (votes를 키로 정렬한 뒤 접기 전에는) `is_better`에서 동점이 난 bucket 중
        // 어느 쪽이 이기는지가 그 호출의 랜덤 순서에 좌우됐다 — 같은 검색을 여러 번
        // 돌려서 매번 바이트 단위로 동일한 출력이 나오는지 확인한다.
        let source = source_seq(0x1111, 60);
        let clip = clip_of(&source, 20, 6, 4);
        let index = AnchorIndex::build([(FileId(1), source)], AnchorParams::default());

        let first = index.search(&clip.scenes, None);
        assert_eq!(first.len(), 1, "clip located in exactly the one source");
        for _ in 0..30 {
            let repeat = index.search(&clip.scenes, None);
            assert_eq!(
                repeat, first,
                "the winning alignment must not depend on this call's HashMap iteration order"
            );
        }
    }

    #[test]
    fn unrelated_clip_does_not_match() {
        let source = source_seq(0x2222, 40);
        let other = source_seq(0xDEAD, 8);
        let index = AnchorIndex::build([(FileId(1), source)], AnchorParams::default());
        assert!(
            index.search(&other.scenes, None).is_empty(),
            "an unrelated sequence must not align anywhere",
        );
    }

    #[test]
    fn equal_scene_counts_measure_the_shorter_content_span_in_both_orders() {
        let mut long = source_seq(0x3333, 5);
        for (scene, time) in long.scenes.iter_mut().zip([0, 1000, 3000, 13000, 44000]) {
            scene.timestamp_ms = time;
        }
        long.scenes[0].phash = 0;
        let mut short = long.clone();
        short.scenes[2..].rotate_right(1);
        short.scenes[2].timestamp_ms = 2000;
        short.scenes[2].phash ^= u64::MAX;
        for (a, b) in [(&short, &long), (&long, &short)] {
            let index = AnchorIndex::build([(FileId(2), b.clone())], partial_clip_params());
            assert_eq!(index.search(&a.scenes, Some(FileId(1))).len(), 1);
        }
        short.scenes[4].timestamp_ms = 29_000;
        let index = AnchorIndex::build([(FileId(2), short)], partial_clip_params());
        assert!(index.search(&long.scenes, Some(FileId(1))).is_empty());
    }

    #[test]
    fn equal_length_match_is_checked_in_canonical_direction() {
        let source = source_seq(0x3333, 12);
        let whole = clip_of(&source, 0, 12, 3);
        let index = AnchorIndex::build([(FileId(1), source)], AnchorParams::default());
        assert_eq!(index.search(&whole.scenes, Some(FileId(0))).len(), 1);
        assert!(index.search(&whole.scenes, Some(FileId(2))).is_empty());
    }

    #[test]
    fn clip_below_min_scenes_is_skipped() {
        let source = source_seq(0x4444, 30);
        let tiny = clip_of(&source, 5, 2, 0);
        let index = AnchorIndex::build([(FileId(1), source)], AnchorParams::default());
        assert!(
            index.search(&tiny.scenes, None).is_empty(),
            "clips shorter than min_scenes are not attempted",
        );
    }

    #[test]
    fn partial_coverage_below_floor_is_rejected() {
        let source = source_seq(0x5555, 40);
        let mut clip = clip_of(&source, 10, 10, 0);
        for s in clip.scenes.iter_mut().skip(4) {
            s.phash = flip_low_bits(s.phash, 40);
        }
        let index = AnchorIndex::build([(FileId(1), source)], AnchorParams::default());
        assert!(
            index.search(&clip.scenes, None).is_empty(),
            "40 % coverage must not clear the 60 % floor",
        );
    }

    #[test]
    fn below_coverage_near_miss_is_counted_not_matched() {
        let source = source_seq(0x5555, 40);
        let mut clip = clip_of(&source, 10, 10, 0);
        for s in clip.scenes.iter_mut().skip(4) {
            s.phash = flip_low_bits(s.phash, 40);
        }
        let corpus = [(FileId(1), clip), (FileId(2), source)];

        let plan = plan_partial_clips(corpus, AnchorParams::default());
        assert!(
            plan.matches.is_empty(),
            "the 40 % near-miss must NOT be force-matched (recall ceiling unchanged): {:?}",
            plan.matches,
        );
        assert!(
            plan.dropped_below_coverage > 0,
            "the below-coverage near-miss must be tallied for observability",
        );
    }

    #[test]
    fn sparse_true_votes_are_verified_but_not_matched() {
        let source = source_seq(0x6363, 30);
        let mut state = 0x00C0_FFEEu64;
        let clip = Tier2Fingerprint {
            scenes: vec![
                scene(0, source.scenes[5].phash),
                scene(1000, source.scenes[20].phash),
                scene(2000, splitmix64(&mut state) | 1),
            ],
        };
        let corpus = [(FileId(1), clip), (FileId(2), source)];

        let plan = plan_partial_clips(corpus, AnchorParams::default());
        assert!(
            plan.matches.is_empty(),
            "two scattered matching scenes must NOT make a match: {:?}",
            plan.matches,
        );
        assert!(
            plan.dropped_below_coverage > 0,
            "the single true votes are verified and the rejection is tallied",
        );
    }

    #[test]
    fn near_miss_counts_are_shard_invariant() {
        let source = source_seq(0x5555, 40);
        let mut clip = clip_of(&source, 10, 10, 0);
        for s in clip.scenes.iter_mut().skip(4) {
            s.phash = flip_low_bits(s.phash, 40);
        }
        let corpus = vec![(FileId(1), clip), (FileId(2), source)];

        let full = plan_partial_clips(corpus.iter().cloned(), AnchorParams::default());
        assert!(
            full.dropped_below_coverage > 0,
            "fixture must drop a near-miss"
        );
        for shard in [1usize, 2, DEFAULT_SHARD_SOURCES] {
            let scoped = plan_partial_clips_scoped(&corpus, AnchorParams::default(), shard);
            assert_eq!(
                scoped.dropped_below_coverage, full.dropped_below_coverage,
                "shard {shard}: below-coverage tally must match the single-index plan",
            );
            assert_eq!(
                scoped.dropped_single_vote, full.dropped_single_vote,
                "shard {shard}: single-vote tally must match the single-index plan",
            );
        }
    }

    #[test]
    fn compilation_matches_each_component_clip() {
        let a = source_seq(0xAAAA, 8);
        let b = source_seq(0xBBBB, 9);
        let mut comp_scenes: Vec<SceneHash> = Vec::new();
        let mut t = 0u64;
        for s in a.scenes.iter().chain(b.scenes.iter()) {
            comp_scenes.push(scene(t, flip_low_bits(s.phash, 3)));
            t += 1000;
        }
        let compilation = Tier2Fingerprint {
            scenes: comp_scenes,
        };

        let plan = plan_partial_clips(
            [(FileId(1), a), (FileId(2), b), (FileId(3), compilation)],
            AnchorParams::default(),
        );
        let pairs: Vec<(FileId, FileId)> = plan
            .matches
            .iter()
            .map(|m| (m.clip, m.alignment.source))
            .collect();
        assert!(
            pairs.contains(&(FileId(1), FileId(3))),
            "A is a clip of the compilation"
        );
        assert!(
            pairs.contains(&(FileId(2), FileId(3))),
            "B is a clip of the compilation"
        );
        assert_eq!(pairs.len(), 2, "exactly the two component matches");
        let b_match = plan
            .matches
            .iter()
            .find(|m| m.clip == FileId(2))
            .expect("B match");
        assert_eq!(b_match.alignment.source_offset, 8_000);
    }

    #[test]
    fn plan_is_deterministic() {
        let source = source_seq(0x9999, 50);
        let c1 = clip_of(&source, 0, 6, 2);
        let c2 = clip_of(&source, 30, 5, 3);
        let corpus = || {
            [
                (FileId(10), source.clone()),
                (FileId(3), c1.clone()),
                (FileId(7), c2.clone()),
            ]
        };
        let first = plan_partial_clips(corpus(), AnchorParams::default());
        let second = plan_partial_clips(corpus(), AnchorParams::default());
        assert_eq!(first, second);
        assert_eq!(
            first
                .matches
                .iter()
                .map(|m| (m.clip, m.alignment.source))
                .collect::<Vec<_>>(),
            vec![(FileId(3), FileId(10)), (FileId(7), FileId(10))],
        );
    }

    fn planted_corpus(sources: usize) -> Vec<(FileId, Tier2Fingerprint)> {
        let mut corpus: Vec<(FileId, Tier2Fingerprint)> = Vec::new();
        for s in 0..sources {
            let seed = 0xC0DE_0000 + u64::try_from(s).unwrap();
            let source = source_seq(seed, 40);
            let source_id = FileId(i64::try_from(s).unwrap() + 1);
            let clip = clip_of(&source, 10, 6, 3);
            let clip_id = FileId(10_000 + i64::try_from(s).unwrap());
            corpus.push((source_id, source));
            corpus.push((clip_id, clip));
        }
        corpus
    }

    #[test]
    fn scoped_matches_full_plan_across_shard_sizes() {
        let corpus = planted_corpus(20);
        let full = plan_partial_clips(corpus.clone(), AnchorParams::default());
        assert!(!full.matches.is_empty(), "fixture must plant real matches");

        for shard in [1usize, 2, 3, 7, 20, 100, DEFAULT_SHARD_SOURCES] {
            let scoped = plan_partial_clips_scoped(&corpus, AnchorParams::default(), shard);
            assert_eq!(
                scoped, full,
                "shard size {shard} must reproduce the full single-index plan",
            );
        }
    }

    #[test]
    fn scoped_one_shard_equals_full_and_huge_shard_is_one_pass() {
        let corpus = planted_corpus(8);
        let full = plan_partial_clips(corpus.clone(), AnchorParams::default());
        let one_pass = plan_partial_clips_scoped(&corpus, AnchorParams::default(), corpus.len());
        let huge = plan_partial_clips_scoped(&corpus, AnchorParams::default(), usize::MAX);
        assert_eq!(one_pass, full);
        assert_eq!(huge, full);
    }

    #[test]
    fn scoped_zero_shard_is_treated_as_one() {
        let corpus = planted_corpus(5);
        let full = plan_partial_clips(corpus.clone(), AnchorParams::default());
        let scoped = plan_partial_clips_scoped(&corpus, AnchorParams::default(), 0);
        assert_eq!(scoped, full);
    }

    #[test]
    fn scoped_counts_short_clips_once_not_per_shard() {
        let mut corpus = planted_corpus(6);
        for k in 0..3i64 {
            corpus.push((
                FileId(50_000 + k),
                source_seq(0xBEEF + u64::try_from(k).unwrap(), 2),
            ));
        }
        let full = plan_partial_clips(corpus.clone(), AnchorParams::default());
        let scoped = plan_partial_clips_scoped(&corpus, AnchorParams::default(), 2);
        assert_eq!(scoped.skipped_short, full.skipped_short);
        assert_eq!(scoped.skipped_short, 3, "exactly the three short videos");
    }

    #[test]
    fn zero_scene_does_not_anchor_or_count() {
        let source = source_seq(0x7777, 30);
        let mut clip = clip_of(&source, 5, 6, 2);
        clip.scenes[2].phash = 0;
        let index = AnchorIndex::build([(FileId(1), source)], AnchorParams::default());
        let hits = index.search(&clip.scenes, None);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].matched_scenes, 5, "the zero scene does not match");
        assert_eq!(
            hits[0].clip_scenes, 6,
            "but still counts in the denominator"
        );
    }

    #[test]
    fn candidate_offsets_stay_well_below_all_pairs() {
        const VIDEOS: i64 = 200;
        let mut corpus: Vec<(FileId, Tier2Fingerprint)> = (0..VIDEOS)
            .map(|i| {
                (
                    FileId(i + 1),
                    source_seq(0x100 + u64::try_from(i).unwrap(), 12),
                )
            })
            .collect();
        let base = corpus[0].1.clone();
        for k in 0..5usize {
            corpus.push((
                FileId(1000 + i64::try_from(k).unwrap()),
                clip_of(&base, k, 5, 2),
            ));
        }

        let plan = plan_partial_clips(corpus, AnchorParams::default());
        let total = usize::try_from(VIDEOS).unwrap() + 5;
        let naive = total * total;
        assert!(
            plan.candidate_offsets_examined < naive / 10,
            "examined {} of naive {} — anchor voting is not pruning",
            plan.candidate_offsets_examined,
            naive,
        );
        let found = plan
            .matches
            .iter()
            .filter(|m| m.clip.0 >= 1000 && m.alignment.source == FileId(1))
            .count();
        assert_eq!(found, 5, "all five planted clips located");
    }

    #[test]
    fn coverage_score_widens_losslessly() {
        assert_eq!(coverage_score_x1000(1000), 1000);
        assert_eq!(coverage_score_x1000(667), 667);
        assert_eq!(coverage_score_x1000(0), 0);
    }

    #[test]
    fn incremental_with_all_changed_equals_full() {
        let corpus = planted_corpus(20);
        let full = plan_partial_clips(corpus.clone(), AnchorParams::default());
        assert!(!full.matches.is_empty(), "fixture must plant real matches");
        let changed: BTreeSet<FileId> = corpus.iter().map(|(id, _)| *id).collect();

        let incr = plan_partial_clips_incremental(
            &corpus,
            &[],
            &changed,
            AnchorParams::default(),
            DEFAULT_SHARD_SOURCES,
        );
        assert_eq!(
            incr.matches, full.matches,
            "matches must match the full plan"
        );
        assert_eq!(
            incr.candidate_offsets_examined, full.candidate_offsets_examined,
            "all-changed must examine the same offsets as the full pass",
        );
        assert_eq!(incr.skipped_short, full.skipped_short);
    }

    #[test]
    fn incremental_delta_matches_full_and_examines_far_fewer() {
        let params = AnchorParams::default();
        let old = planted_corpus(60);
        let prev = plan_partial_clips(old.clone(), params).matches;

        let mut new_corpus = old.clone();
        let mut changed: BTreeSet<FileId> = BTreeSet::new();

        let source0 = old[0].1.clone();
        let new_clip = clip_of(&source0, 25, 6, 3);
        let new_clip_id = FileId(90_001);
        new_corpus.push((new_clip_id, new_clip));
        changed.insert(new_clip_id);

        let mutate_clip_idx = 5;
        for s in &mut new_corpus[mutate_clip_idx].1.scenes {
            s.phash = flip_low_bits(s.phash, 40);
        }
        changed.insert(new_corpus[mutate_clip_idx].0);

        let existing_clip = old[3].1.clone();
        let mut embed = source_seq(0xFEED_BEEF, 40);
        for (k, s) in existing_clip.scenes.iter().enumerate() {
            embed.scenes[12 + k] = scene((12 + k) as u64 * 1000, s.phash);
        }
        let new_source_id = FileId(80_001);
        new_corpus.push((new_source_id, embed));
        changed.insert(new_source_id);

        let full_new = plan_partial_clips(new_corpus.clone(), params);
        let incr = plan_partial_clips_incremental(
            &new_corpus,
            &prev,
            &changed,
            params,
            DEFAULT_SHARD_SOURCES,
        );

        assert_eq!(
            incr.matches, full_new.matches,
            "incremental matches must equal a full rebuild of the new corpus",
        );
        assert!(
            incr.candidate_offsets_examined < full_new.candidate_offsets_examined / 3,
            "incremental examined {} offsets vs full {} — delta work is not bounded",
            incr.candidate_offsets_examined,
            full_new.candidate_offsets_examined,
        );
    }

    #[test]
    fn incremental_drops_matches_of_removed_files() {
        let params = AnchorParams::default();
        let old = planted_corpus(10);
        let prev = plan_partial_clips(old.clone(), params).matches;

        let new_corpus: Vec<(FileId, Tier2Fingerprint)> = old
            .iter()
            .filter(|(id, _)| *id != FileId(1))
            .cloned()
            .collect();
        let changed: BTreeSet<FileId> = BTreeSet::new();

        let full_new = plan_partial_clips(new_corpus.clone(), params);
        let incr = plan_partial_clips_incremental(
            &new_corpus,
            &prev,
            &changed,
            params,
            DEFAULT_SHARD_SOURCES,
        );
        assert_eq!(incr.matches, full_new.matches);
        assert!(
            !incr.matches.iter().any(|m| m.alignment.source == FileId(1)),
            "the removed source must not appear in any carried match",
        );
    }

    #[test]
    fn incremental_source_change_rediscovers_unchanged_clip() {
        let params = AnchorParams::default();
        let clip = source_seq(0xC11D, 6);
        let mut corpus = vec![(FileId(1), clip.clone())];
        let prev = plan_partial_clips(corpus.clone(), params).matches;
        assert!(prev.is_empty());

        let mut source = source_seq(0x5005, 40);
        for (k, s) in clip.scenes.iter().enumerate() {
            source.scenes[20 + k] = scene((20 + k) as u64 * 1000, s.phash);
        }
        corpus.push((FileId(2), source));
        let changed: BTreeSet<FileId> = [FileId(2)].into_iter().collect();

        let full = plan_partial_clips(corpus.clone(), params);
        let incr =
            plan_partial_clips_incremental(&corpus, &prev, &changed, params, DEFAULT_SHARD_SOURCES);
        assert_eq!(incr.matches, full.matches);
        assert_eq!(
            incr.matches.len(),
            1,
            "the clip is found inside the new source"
        );
        assert_eq!(incr.matches[0].clip, FileId(1));
        assert_eq!(incr.matches[0].alignment.source, FileId(2));
    }

    #[test]
    fn incremental_source_change_with_many_clips_matches_full() {
        let params = AnchorParams::default();
        let mut corpus = planted_corpus(40);
        let prev = plan_partial_clips(corpus.clone(), params).matches;

        let target_clip = corpus
            .iter()
            .find(|(id, _)| *id == FileId(10_000))
            .expect("planted clip of source 0")
            .1
            .clone();
        let mut embed = source_seq(0xD00D_F00D, 50);
        for (k, s) in target_clip.scenes.iter().enumerate() {
            embed.scenes[15 + k] = scene((15 + k) as u64 * 1000, s.phash);
        }
        let new_source_id = FileId(70_001);
        corpus.push((new_source_id, embed));
        let changed: BTreeSet<FileId> = [new_source_id].into_iter().collect();

        let full = plan_partial_clips(corpus.clone(), params);
        let incr =
            plan_partial_clips_incremental(&corpus, &prev, &changed, params, DEFAULT_SHARD_SOURCES);

        assert_eq!(
            incr.matches, full.matches,
            "the candidate filter must not change the match set",
        );
        assert!(
            incr.matches
                .iter()
                .any(|m| m.clip == FileId(10_000) && m.alignment.source == new_source_id),
            "the embedded clip must be rediscovered inside the changed source",
        );
        assert!(
            incr.candidate_offsets_examined < full.candidate_offsets_examined,
            "incremental examined {} offsets, full {} — the filter is not pruning",
            incr.candidate_offsets_examined,
            full.candidate_offsets_examined,
        );
    }

    #[test]
    fn incremental_is_deterministic() {
        let params = AnchorParams::default();
        let corpus = planted_corpus(12);
        let changed: BTreeSet<FileId> = [FileId(1), FileId(10_003)].into_iter().collect();
        let first =
            plan_partial_clips_incremental(&corpus, &[], &changed, params, DEFAULT_SHARD_SOURCES);
        let second =
            plan_partial_clips_incremental(&corpus, &[], &changed, params, DEFAULT_SHARD_SOURCES);
        assert_eq!(first, second);
    }

    #[test]
    fn verify_binds_exact_ts_scene_with_neighbors_in_window() {
        let mut state = 0xA11Cu64;
        let src_hashes: Vec<u64> = (0..6).map(|_| splitmix64(&mut state) | 1).collect();
        let source: Vec<SceneHash> = src_hashes
            .iter()
            .enumerate()
            .map(|(i, &h)| scene(i as u64 * 2500, h))
            .collect();
        let clip: Vec<SceneHash> = (0..3)
            .map(|i| scene(i as u64 * 2500, src_hashes[2 + i]))
            .collect();

        for n in [0usize, 1, 3] {
            assert!(
                hamming_distance(src_hashes[2], src_hashes[n])
                    > partial_clip_params().max_distance(),
                "neighbour source scene {n} must be pHash-ineligible for the test to be meaningful",
            );
        }

        for off in [5_000i64, 2_500, 7_500] {
            let a = verify_alignment(&clip, FileId(9), &source, off, partial_clip_params())
                .unwrap_or_else(|| panic!("offset seed {off} must align via the tolerance window"));
            assert_eq!(
                a.matched_scenes, 3,
                "all three exact-ts scenes bind (seed {off})"
            );
            assert_eq!(
                a.start_ms, 5_000,
                "first bound is the exact-ts source scene 2 (ts 5000), not a neighbour (seed {off})",
            );
            assert_eq!(
                a.end_ms, 10_000,
                "last bound is source scene 4 (ts 10000) (seed {off})"
            );
            assert_eq!(a.clip_start_ms, 0);
            assert_eq!(a.clip_end_ms, 5_000);
            assert_eq!(
                a.source_offset, 5_000,
                "canonical measured offset = 5000 ms regardless of the seed centre (seed {off})",
            );
        }
    }

    #[test]
    fn alignments_covered_ms_handles_overlap_and_order() {
        let a1 = alignment(0, 5_000, 1_000);
        let a2 = alignment(3_000, 8_000, 1_000);
        let a3 = alignment(10_000, 15_000, 1_000);
        assert_eq!(alignments_covered_ms(&[a3, a1, a2]), 13_000);
        assert_eq!(alignments_covered_ms(&[]), 0);
    }

    #[test]
    fn weak_prefix_preserves_full_excerpts_and_peer_edits() {
        let mut hit = alignment(0, 9_000, 1_000);
        hit.start_ms = 20_000;
        hit.end_ms = 29_000;
        hit.coverage_x1000 = 250;
        assert!(weak_prefix(&hit, 40_000, 72_000));
        assert!(!weak_prefix(&hit, 40_000, 40_000));
        assert!(!weak_prefix(&hit, 9_000, 72_000));
        hit.clip_end_ms = 10_000;
        assert!(!weak_prefix(&hit, 40_000, 72_000));
    }

    #[test]
    fn accept_pair_requires_union_not_duplicate_or_representative_span() {
        let clip: Vec<_> = (0..=48).map(|s| scene(s * 2_500, s + 1)).collect();
        let first = alignment(0, 40_000, 2_500);
        let mut second = alignment(80_000, 120_000, 2_500);
        second.source_offset = 200_000;
        let params = partial_clip_params();
        assert!(accept_pair(&clip, &[first], params).is_none());
        assert!(accept_pair(&clip, &[second], params).is_none());
        assert!(accept_pair(&clip, &[first, first, first], params).is_none());
        let accepted = accept_pair(&clip, &[first, second], params).expect("80/120 union");
        assert_eq!(accepted, first, "representative is not the accepted union");
        assert_eq!(accept_pair(&clip, &[second, first], params), Some(first));
    }

    #[test]
    fn accept_pair_preserves_zero_padding_content_span() {
        for leading in [false, true] {
            let shift = if leading { 60_000 } else { 0 };
            let mut clip: Vec<_> = (0..=8).map(|s| scene(shift + s * 2_500, s + 1)).collect();
            if leading {
                clip.insert(0, scene(0, 0));
            } else {
                clip.push(scene(80_000, 0));
            }
            let matched = alignment(shift, shift + 20_000, 2_500);
            assert_eq!(explained_x1000(&clip, &[matched]), 1000);
            assert_eq!(
                accept_pair(&clip, &[matched], partial_clip_params()),
                Some(matched)
            );
        }
    }

    #[test]
    fn accept_pair_keeps_existing_long_clip_gap_allowance() {
        let clip: Vec<_> = (0..=240).map(|s| scene(s * 2_500, s + 1)).collect();
        let long_edit = alignment(0, 600_000, 95_000);
        assert_eq!(
            accept_pair(&clip, &[long_edit], partial_clip_params()),
            Some(long_edit),
            "a fixed 90s cap would reject this existing 600s alignment"
        );
        let hollow = alignment(0, 600_000, 400_000);
        assert!(accept_pair(&clip, &[hollow], partial_clip_params()).is_none());
    }

    #[test]
    fn accept_pair_min_overlap_10s_guard() {
        let params = partial_clip_params();
        let make_clip = |total_ms: u64| -> Vec<SceneHash> {
            (0..=total_ms / 1000)
                .map(|s| scene(s * 1000, (s + 1) | 1))
                .collect()
        };

        // 1. Rejection: total 12s, covered 8.9s (< 10s, 8900/12000 = 74.1% < 75%)
        let clip_12s = make_clip(12_000);
        let a_8900 = alignment(0, 8_900, 1_000);
        assert!(
            accept_pair(&clip_12s, &[a_8900], params).is_none(),
            "8.9s < 10s and < 75% of 12s must be rejected"
        );

        // 2. Acceptance: total 12s, covered 9.0s (75.0% >= 75%)
        let a_9000 = alignment(0, 9_000, 1_000);
        assert!(
            accept_pair(&clip_12s, &[a_9000], params).is_some(),
            "9.0s >= 75% of 12s must be accepted"
        );

        // 3. Acceptance: short clip total 10s, covered 8.0s (total < 12s, 80% coverage)
        let clip_10s = make_clip(10_000);
        let a_8000 = alignment(0, 8_000, 1_000);
        assert!(
            accept_pair(&clip_10s, &[a_8000], params).is_some(),
            "short clip total < 12s is protected and accepted"
        );

        // 4. Acceptance: total 20s, covered 11s (>= 10s)
        let clip_20s = make_clip(20_000);
        let a_11000 = alignment(0, 11_000, 1_000);
        assert!(
            accept_pair(&clip_20s, &[a_11000], params).is_some(),
            "covered >= 10s with sufficient explained ratio must be accepted"
        );
    }

    #[test]
    fn accept_pair_min_explained_threshold_boundary() {
        let params = partial_clip_params(); // min_explained = 380
        assert_eq!(params.min_explained_x1000(), 380);

        let clip_100s: Vec<SceneHash> = (0..=100).map(|s| scene(s * 1000, (s + 1) | 1)).collect();

        // 37.9% (379‰ < 380‰) -> Rejected
        let a_379 = alignment(0, 37_900, 1_000);
        assert!(
            accept_pair(&clip_100s, &[a_379], params).is_none(),
            "379‰ must be rejected"
        );

        // 38.0% (380‰ >= 380‰) -> Accepted
        let a_380 = alignment(0, 38_000, 1_000);
        assert!(
            accept_pair(&clip_100s, &[a_380], params).is_some(),
            "515‰ must be accepted"
        );
    }

    /// Three coincidental matches scattered over a 5-minute 1 s-grid clip used to explain the whole
    /// first-to-last span (synthetic-corpus `ED_1024` vs `tears_of_steel` bri-60 false positives).
    #[test]
    fn missed_scene_guard_rejects_scattered_coincidental_matches() {
        let clip: Vec<SceneHash> = (0..300u64)
            .map(|i| scene(i * 1000, i.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1))
            .collect();
        let source: Vec<SceneHash> = clip
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let keep = matches!(i, 0 | 150 | 299);
                scene(s.timestamp_ms, if keep { s.phash } else { !s.phash })
            })
            .collect();

        let off = partial_clip_params().with_max_missed_scenes(usize::MAX);
        let a = verify_alignment(&clip, FileId(9), &source, 0, off).expect("3 matches verify");
        assert_eq!(a.matched_scenes, 3);
        assert_eq!(a.clip_dense_ms, 299_000, "guard off: the whole span counts");
        assert!(
            accept_pair(&clip, &[a], off).is_some(),
            "the old false positive"
        );

        let on = partial_clip_params();
        assert_eq!(on.max_missed_scenes(), 12);
        let a = verify_alignment(&clip, FileId(9), &source, 0, on).expect("3 matches verify");
        assert_eq!(a.clip_dense_ms, 0);
        assert!(accept_pair(&clip, &[a], on).is_none());
    }

    /// Two episodes share the opening (0-19 s), an eyecatch (60-63 s) and the ending (104-123 s) of a
    /// 129 s clip. Every offset within the match tolerance verifies those same scenes; adding their dense
    /// time explained the whole clip (`corpus_scattered`: 8 false partial pairs). The union counts each once.
    #[test]
    fn neighbouring_offsets_explain_the_union_of_their_matches() {
        let clip: Vec<SceneHash> = (0..130u64)
            .map(|t| scene(t * 1000, t.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1))
            .collect();
        let shared = |t: u64| t < 20 || (60..64).contains(&t) || (104..124).contains(&t);
        let episode: Vec<SceneHash> = clip
            .iter()
            .map(|s| {
                let t = s.timestamp_ms / 1000;
                scene(s.timestamp_ms, if shared(t) { s.phash } else { !s.phash })
            })
            .collect();
        let params = partial_clip_params();
        let verify = |source: &[SceneHash], offsets: &[i64]| -> Vec<(i64, ClipAlignment)> {
            offsets
                .iter()
                .filter_map(|&o| {
                    verify_alignment(&clip, FileId(9), source, o, params).map(|a| (o, a))
                })
                .collect()
        };
        let neighbours = verify(&episode, &[-2000, -1000, 0, 1000, 2000]);
        assert_eq!(neighbours.len(), 5, "every neighbouring offset verifies");
        let alignments: Vec<ClipAlignment> = neighbours.iter().map(|&(_, a)| a).collect();
        assert!(
            accept_pair(&clip, &alignments, params).is_some(),
            "adding dense time: the old false positive"
        );
        let accepted = accept_pair_on_grid(&clip, &neighbours, params, false, |o| {
            matched_positions(&clip, &episode, o, params)
        });
        assert!(accepted.is_none());

        // A copy whose middle third sits 12 s later and last third 24 s later (past the match tolerance):
        // one offset matches each third, none passes alone, and the union explains the clip.
        let copy: Vec<SceneHash> = clip
            .iter()
            .map(|s| {
                let shift = match s.timestamp_ms {
                    t if t >= 86_000 => 24_000,
                    t if t >= 43_000 => 12_000,
                    _ => 0,
                };
                scene(s.timestamp_ms + shift, s.phash)
            })
            .collect();
        let halves = verify(&copy, &[0, 12_000, 24_000]);
        assert_eq!(halves.len(), 3);
        for half in &halves {
            assert!(
                accept_pair(&clip, &[half.1], params).is_none(),
                "one third alone"
            );
        }
        let accepted = accept_pair_on_grid(&clip, &halves, params, false, |o| {
            matched_positions(&clip, &copy, o, params)
        });
        assert!(accepted.is_some());
    }

    #[test]
    fn missed_scene_guard_keeps_sparse_clip_whose_scenes_all_match() {
        let clip: Vec<SceneHash> = (0..5u64)
            .map(|i| scene(i * 30_000, i.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1))
            .collect();
        let params = partial_clip_params().with_max_missed_scenes(0);
        let a = verify_alignment(&clip, FileId(9), &clip, 0, params).expect("all match");
        assert_eq!(a.clip_dense_ms, 120_000);
        assert!(accept_pair(&clip, &[a], params).is_some());
    }

    #[test]
    fn accept_pair_accepts_genuine_sparse_long_cut_clip() {
        // 긴 컷 위주의 진짜 부분 클립 (예: 120초 동안 5개 장면, 30초 간격)
        // 장면 전환이 드문 강의·공연·CCTV 영상 모델
        let params = partial_clip_params();
        let clip: Vec<SceneHash> = vec![
            scene(0, 0x1111_2222_3333_4444),
            scene(30_000, 0x5555_6666_7777_8888),
            scene(60_000, 0x9999_aaaa_bbbb_cccc),
            scene(90_000, 0xdddd_eeee_ffff_0000),
            scene(120_000, 0x1234_5678_9abc_def0),
        ];

        let mut a = alignment(0, 120_000, 30_000);
        a.matched_scenes = 5;
        a.clip_scenes = 5;

        let accepted = accept_pair(&clip, &[a], params);
        assert!(
            accepted.is_some(),
            "긴 컷 위주의 진짜 부분 클립(5장면, 120초, 100% 일치)은 성긴 일치 규칙으로 기각되지 않고 수락되어야 함"
        );
    }

    #[test]
    fn matched_partial_scenes_returns_offset_timestamps_and_swaps_consistently() {
        let source = source_seq(0x2026_1121, 30);
        let mut noise = 0x55AA_33CCu64;
        // Clip has 2 unrelated scenes at 0ms & 1000ms, then 15 scenes matching source[7..22]
        // (source timestamps 7000ms..21000ms) placed at clip timestamps 2000ms..16000ms.
        let mut clip_scenes = vec![
            scene(0, splitmix64(&mut noise) | 1),
            scene(1000, splitmix64(&mut noise) | 1),
        ];
        for (i, s) in source.scenes[7..22].iter().enumerate() {
            clip_scenes.push(scene((i as u64 + 2) * 1000, flip_low_bits(s.phash, 2)));
        }
        let params = partial_clip_params();

        let forward =
            matched_partial_scenes(FileId(10), &clip_scenes, FileId(20), &source.scenes, params);
        assert_eq!(
            forward,
            Some(crate::MatchedScenePair {
                left_timestamp_ms: 2000,
                right_timestamp_ms: 7000,
            }),
            "must return actual matched scene timestamps (2000/7000ms), not 0/0"
        );

        let reversed =
            matched_partial_scenes(FileId(20), &source.scenes, FileId(10), &clip_scenes, params);
        assert_eq!(
            reversed,
            Some(crate::MatchedScenePair {
                left_timestamp_ms: 7000,
                right_timestamp_ms: 2000,
            }),
            "swapping left and right must swap returned timestamps identically"
        );

        // Repeated calls are deterministic.
        assert_eq!(
            matched_partial_scenes(FileId(10), &clip_scenes, FileId(20), &source.scenes, params),
            forward
        );
    }

    #[test]
    fn matched_partial_scenes_excludes_rejected_prefix_and_hollow_matches() {
        let params = partial_clip_params();
        let corpus = shared_prefix_corpus();
        assert_eq!(
            matched_partial_scenes(
                corpus[0].0,
                &corpus[0].1.scenes,
                corpus[1].0,
                &corpus[1].1.scenes,
                params,
            ),
            None,
            "shared short prefix rejected by accept_pair_matched must return None"
        );

        // Intro + outro only (hollow): rejected by is_hollow.
        let clip: Vec<SceneHash> = (0..130u64)
            .map(|t| scene(t * 1000, t.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1))
            .collect();
        let episode: Vec<SceneHash> = clip
            .iter()
            .map(|s| {
                let t = s.timestamp_ms / 1000;
                scene(
                    s.timestamp_ms,
                    if (15..115).contains(&t) {
                        !s.phash
                    } else {
                        s.phash
                    },
                )
            })
            .collect();
        assert_eq!(
            matched_partial_scenes(FileId(1), &clip, FileId(2), &episode, params),
            None,
            "hollow intro/outro match must return None"
        );
    }

    #[test]
    fn partial_matching_decisions_are_byte_identical_on_existing_fixtures() {
        let source = source_seq(0x8811_2233, 60);
        let clip_a = clip_of(&source, 10, 18, 2);
        let clip_b = clip_of(&source, 30, 15, 1);
        let prefix = shared_prefix_corpus();
        let corpus = vec![
            (FileId(1), source.clone()),
            (FileId(2), clip_a.clone()),
            (FileId(3), clip_b.clone()),
            (FileId(4), prefix[0].1.clone()),
            (FileId(5), prefix[1].1.clone()),
        ];
        let params = partial_clip_params();
        let first = plan_partial_clips(corpus.clone(), params);
        let before = format!("{first:?}").into_bytes();
        for (left_id, left) in &corpus {
            for (right_id, right) in &corpus {
                let left_blob = format::encode_tier2(left).unwrap();
                let right_blob = format::encode_tier2(right).unwrap();
                let _ = matched_partial_scene_pair(
                    *left_id,
                    &left_blob,
                    *right_id,
                    &right_blob,
                    params,
                )
                .unwrap();
            }
        }
        let second = plan_partial_clips(corpus, params);
        assert_eq!(before, format!("{second:?}").into_bytes());
        assert_eq!(first.matches.len(), 2);
        assert_eq!(first.matches[0].clip, FileId(2));
        assert_eq!(first.matches[0].alignment.source, FileId(1));
        assert_eq!(first.matches[0].alignment.start_ms, 10_000);
        assert_eq!(first.matches[0].alignment.clip_start_ms, 0);
        assert_eq!(first.matches[1].clip, FileId(3));
        assert_eq!(first.matches[1].alignment.source, FileId(1));
        assert_eq!(first.matches[1].alignment.start_ms, 30_000);
        assert_eq!(first.matches[1].alignment.clip_start_ms, 0);
    }

    #[test]
    fn matched_partial_production_api_verifies_crop_and_mirror_branches() {
        let source = source_seq(0x8811_2233, 60);
        let mut clip = clip_of(&source, 10, 18, 2);
        let crops: Vec<_> = clip.scenes.iter().map(|s| [s.phash; 2]).collect();
        let mirrors: Vec<_> = clip.scenes.iter().map(|s| [s.phash, 0, 0]).collect();
        for scene in &mut clip.scenes {
            scene.phash = !scene.phash;
        }
        let right = format::encode_tier2(&source).unwrap();
        for (crop, mirror) in [(crops.as_slice(), &[][..]), (&[][..], mirrors.as_slice())] {
            let (left, _) = format::encode_tier2_with_views(&clip, crop, mirror).unwrap();
            assert_eq!(
                matched_partial_scene_pair(
                    FileId(10),
                    &left,
                    FileId(20),
                    &right,
                    partial_clip_params()
                )
                .unwrap(),
                Some(crate::MatchedScenePair {
                    left_timestamp_ms: 0,
                    right_timestamp_ms: 10000
                })
            );
        }
        let cancel = std::sync::atomic::AtomicBool::new(true);
        assert!(matches!(
            matched_partial_scene_pair_cancellable(
                FileId(1),
                &[],
                FileId(2),
                &[],
                partial_clip_params(),
                &cancel
            ),
            Err(Error::Cancelled)
        ));
    }

    #[test]
    fn matched_partial_uses_first_accepted_relation_per_query() {
        let source = source_seq(0x8811_2233, 60);
        let mut clip = clip_of(&source, 10, 18, 2);
        let crops: Vec<_> = clip.scenes.iter().map(|s| [s.phash; 2]).collect();
        clip.scenes[0].phash = !clip.scenes[0].phash;
        clip.scenes[1].phash = !clip.scenes[1].phash;
        let (left, _) = format::encode_tier2_with_crops(&clip, &crops).unwrap();
        let right = format::encode_tier2(&source).unwrap();
        assert_eq!(
            matched_partial_scene_pair(
                FileId(10),
                &left,
                FileId(20),
                &right,
                partial_clip_params()
            )
            .unwrap(),
            Some(crate::MatchedScenePair {
                left_timestamp_ms: 2000,
                right_timestamp_ms: 12000
            })
        );
    }
}
