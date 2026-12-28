use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use rayon::prelude::*;

use dupesift_core::Result;
use dupesift_core::types::FileId;
use dupesift_db::Database;
use dupesift_db::repo::{
    DuplicateGroupsRepo, FilesRepo, FingerprintsRepo,
    PARTIAL_COLD_CHECKPOINT_KEY as COLD_CHECKPOINT_KEY, PARTIAL_INDEX_PARAMS_FP_KEY,
    PARTIAL_INDEX_RECONCILED_KEY as RECONCILED_KEY, PartialMihRepo, SimilarityEdgesRepo,
    SystemMetadataRepo, TrustLevel,
};
use dupesift_fingerprint::format;
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
use dupesift_fingerprint::{CropHashes, MirrorHashes};

use super::mih::MultiIndexHash;
use super::opening::{OpeningMasks, mask_shared_openings, masked_scenes, opening_scene_files};
use super::{
    AnchorParams, ClipAlignment, ClipMatch, NearMissCounts, POSTING_STRIDE, PartialClipPlan,
    PartialRebuildOutcome, Posting, VERIFY_MIN_VOTES, VOTE_BUCKET_MS, accept_pair_matched,
    is_uninformative_phash, load_active_durations, ms_to_i64, partial_edge_tagged, spanned_buckets,
    verify_alignment, view_scenes, write_partial_plan,
};
#[cfg(any(test, feature = "test-support"))]
use super::{mask_plan_openings, plan_partial_clips};

/// Per other file: (clip id, clip scenes, source scenes, alignments with the offset each was verified at).
type PairAlignments<'a> = (
    FileId,
    &'a [SceneHash],
    &'a [SceneHash],
    Vec<(i64, ClipAlignment)>,
);

/// 부분 클립 색인에 넣는 가운데 영역 view 수(`CROP_PERCENTS` 앞에서부터). view마다 메모리 색인이 전체
/// 장면만큼 늘지만 둘 다 쓴다: 85%만 쓰면 평가 corpus Clip 재현율이 835→798/1174로 떨어졌다(15% 잘라 낸 사본과 클립).
const PARTIAL_VIEWS: usize = dupesift_fingerprint::CROP_PERCENTS.len();

/// MIH 조각 수. 거리 10에서 16비트 넷에 반경 2·2·2·1(장면당 키 428개)이다. 3조각(22·21·21비트, 반경 3·3·2)은
/// DB 키 조회가 있을 때 키 수(3,588개)만큼 느려졌고(평가 corpus 부분 매칭 13초 → 66초), 조회를 없앤 뒤에도
/// 560개에서 cold 65 → 79초, 재탐색 139 → 181ms로 느렸다(2026-10-17).
pub const DEFAULT_MIH_CHUNKS: u32 = 4;

pub const COLD_BUILD_PAGE: usize = 2048;

/// 파일 하나의 장면과 장면별 가운데 영역 해시(없으면 빈 목록).
pub type ScenesWithCrops = (Vec<SceneHash>, Vec<CropHashes>);

#[cfg(test)]
fn decode_with_crops(blob: &[u8]) -> Result<ScenesWithCrops> {
    let (fp, crops) = format::decode_tier2_with_crops(blob)?;
    Ok((fp.scenes, crops))
}

fn format_cold_checkpoint(last_completed_page: usize, active_id_count: usize) -> String {
    format!("{last_completed_page}:{active_id_count}")
}

fn parse_cold_checkpoint(value: &str) -> Option<(usize, usize)> {
    let (page, count) = value.split_once(':')?;
    Some((page.parse().ok()?, count.parse().ok()?))
}

// 배열은 한 파일 쌍을 처리하는 동안 살아 있다. 주소는 값을 읽는 데 쓰지 않고 view의 동일성만 구분한다.
#[derive(Default)]
struct PairDistances {
    entries: Vec<DistanceTile>,
    remaining_hits: usize,
    #[cfg(test)]
    trace: Option<Vec<RelationTrace>>,
}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
enum RelationTrace {
    Votes(FileId, usize, Vec<((FileId, i64), usize)>),
    Alignment(FileId, FileId, i64, Option<ClipAlignment>),
}

struct DistanceTile {
    a: usize,
    b: usize,
    b_rows: Vec<Vec<usize>>,
}

impl PairDistances {
    fn new() -> Self {
        Self {
            remaining_hits: 65_536,
            ..Self::default()
        }
    }

    fn rows(&self, a: &[SceneHash], b: &[SceneHash]) -> Option<&[Vec<usize>]> {
        let (a, b) = (a.as_ptr() as usize, b.as_ptr() as usize);
        self.entries
            .iter()
            .find(|tile| (tile.a, tile.b) == (b, a))
            .map(|tile| tile.b_rows.as_slice())
    }

    fn votes(
        &mut self,
        query: &[SceneHash],
        other: &[SceneHash],
        max_distance: u32,
    ) -> HashMap<i64, usize> {
        let mut votes = HashMap::new();
        let sign = match other.len().cmp(&query.len()) {
            Ordering::Less => -1,
            Ordering::Greater | Ordering::Equal => 1,
        };
        // Hashes and times in separate arrays: the inner loop reads only hashes (hits are under 1 %), so
        // each cache line holds twice as many candidates as interleaved `(hash, time)` pairs.
        let (hashes, times): (Vec<u64>, Vec<i64>) = other
            .iter()
            .step_by(POSTING_STRIDE)
            .filter(|s| !is_uninformative_phash(s.phash))
            .map(|s| (s.phash, ms_to_i64(s.timestamp_ms)))
            .unzip();
        let cached = self.rows(query, other);
        // 가까운 셀만 보관한다. 밀집 입력은 예산을 넘기면 원래 거리 계산으로 돌아가며 후보를 자르지 않는다.
        let row_count = query.len().div_ceil(POSTING_STRIDE) + other.len().div_ceil(POSTING_STRIDE);
        let mut tile =
            (cached.is_none() && self.remaining_hits > 0 && row_count <= 8192).then(|| {
                DistanceTile {
                    a: query.as_ptr() as usize,
                    b: other.as_ptr() as usize,
                    b_rows: vec![Vec::new(); other.len().div_ceil(POSTING_STRIDE)],
                }
            });
        let indices: Vec<_> = if tile.is_some() {
            other
                .iter()
                .enumerate()
                .step_by(POSTING_STRIDE)
                .filter(|(_, s)| !is_uninformative_phash(s.phash))
                .map(|(i, _)| i)
                .collect()
        } else {
            Vec::new()
        };
        let mut hits = 0;
        for (qi, q) in query
            .iter()
            .enumerate()
            .filter(|(_, s)| !is_uninformative_phash(s.phash))
        {
            let mut vote = |other_ts: i64| {
                for bucket in spanned_buckets(sign * (other_ts - ms_to_i64(q.timestamp_ms))) {
                    *votes.entry(bucket).or_default() += 1;
                }
            };
            if qi.is_multiple_of(POSTING_STRIDE)
                && let Some(rows) = cached
            {
                for &oi in &rows[qi / POSTING_STRIDE] {
                    vote(ms_to_i64(other[oi].timestamp_ms));
                }
                continue;
            }
            for (position, &phash) in hashes.iter().enumerate() {
                if (q.phash ^ phash).count_ones() <= max_distance {
                    vote(times[position]);
                    if qi.is_multiple_of(POSTING_STRIDE)
                        && let Some(t) = &mut tile
                    {
                        if hits == self.remaining_hits {
                            tile = None;
                        } else {
                            let oi = indices[position];
                            t.b_rows[oi / POSTING_STRIDE].push(qi);
                            hits += 1;
                        }
                    }
                }
            }
        }
        if let Some(tile) = tile {
            self.remaining_hits -= hits;
            self.entries.push(tile);
        }
        votes
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobSource {
    Tier2,
    Partial,
}

#[derive(Debug, Clone)]
pub struct PartialClipIndex {
    params: AnchorParams,
    blob_source: BlobSource,
    scenes: BTreeMap<FileId, Arc<Vec<SceneHash>>>,
    mih: MultiIndexHash,
    /// 가운데 영역 view(`PARTIAL_VIEWS`개) 장면과 그 MIH. 가운데 영역 해시가 있는 파일만 담는다.
    views: [BTreeMap<FileId, Arc<Vec<SceneHash>>>; PARTIAL_VIEWS],
    mirrors: [BTreeMap<FileId, Arc<Vec<SceneHash>>>; 3],
    view_mih: [MultiIndexHash; PARTIAL_VIEWS],
    matches: BTreeMap<(FileId, FileId), ClipMatch>,
    short_count: usize,
    last_examined: usize,
    last_near_miss: NearMissCounts,
    last_rediscovered: usize,
    bootstrapped: bool,
    preload_after: Option<i64>,
    audio_gate_decisions: crate::audio_gate::PhashGateDecisionCache,
    /// 저장 대기 파일의 장면 수(`write_to_db`가 장면 수 표에 쓴다).
    pending_persist: BTreeMap<FileId, usize>,
    pending_remove: BTreeSet<FileId>,
    results_need_full_rebuild: bool,
    /// MIH 없이 상대 장면을 직접 비교한다(두 단계 매칭의 2단계용 작은 색인).
    direct: bool,
}

pub(super) fn matched_scene_pair(
    left_id: FileId,
    left_blob: &[u8],
    right_id: FileId,
    right_blob: &[u8],
    params: AnchorParams,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Option<crate::MatchedScenePair>> {
    let mut library = BTreeMap::new();
    let mut mirrors = BTreeMap::new();
    for (id, blob) in [(left_id, left_blob), (right_id, right_blob)] {
        crate::check_evidence_cancel(cancel)?;
        let (fp, crops, reflected) = format::decode_tier2_with_views(blob)?;
        library.insert(id, (fp.scenes, crops));
        mirrors.insert(id, reflected);
    }
    let queries = [left_id, right_id].into_iter().collect();
    let (partners, mirror_pairs) =
        super::lsh::candidate_partners_with_mirrors(&queries, &library, &mirrors);
    crate::check_evidence_cancel(cancel)?;
    let pair = (left_id.min(right_id), left_id.max(right_id));
    let mut prepared = PartialClipIndex::new_direct(params, BlobSource::Partial);
    for (id, (scenes, crops)) in library {
        let reflected = if mirror_pairs.contains(&pair) {
            mirrors[&id].as_slice()
        } else {
            &[]
        };
        prepared.upsert_with_views(id, scenes, &crops, reflected);
    }
    let mut queries = Vec::new();
    for (id, others) in partners {
        let other = if id == left_id { right_id } else { left_id };
        if others.contains(&other) {
            queries.push(prepared.matched_pair_for_query(id, left_id, cancel)?);
        }
    }
    Ok(final_query_evidence(queries))
}

/// One query's evidence outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueryEvidence {
    NoRelation,
    /// The query accepted a relation; its scene pair, if the relation yields one.
    Accepted(Option<crate::MatchedScenePair>),
}

/// Discovery applies query results in ID order, so the larger query's accepted relation wins,
/// even when it yields no scene pair; an earlier query's pair never stands in for it.
fn final_query_evidence(
    queries: impl IntoIterator<Item = QueryEvidence>,
) -> Option<crate::MatchedScenePair> {
    queries
        .into_iter()
        .fold(None, |selected, query| match query {
            QueryEvidence::NoRelation => selected,
            QueryEvidence::Accepted(pair) => pair,
        })
}

impl PartialClipIndex {
    /// Read-only pair lookup through the same directional votes and relation order as discovery.
    fn matched_pair_for_query(
        &self,
        file_id: FileId,
        left_id: FileId,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<QueryEvidence> {
        let Some(full) = self.scenes.get(&file_id) else {
            return Ok(QueryEvidence::NoRelation);
        };
        let mut relations = vec![(full.as_slice(), &self.mih, &self.scenes)];
        for view in 0..PARTIAL_VIEWS {
            relations.push((full.as_slice(), &self.view_mih[view], &self.views[view]));
            if let Some(query) = self.views[view].get(&file_id) {
                relations.push((query.as_slice(), &self.mih, &self.scenes));
                relations.push((query.as_slice(), &self.view_mih[view], &self.views[view]));
            }
        }
        for (view, mirrors) in self.mirrors.iter().enumerate() {
            if let Some(query) = mirrors.get(&file_id) {
                relations.push((query.as_slice(), &self.mih, &self.scenes));
                if view == 0 {
                    for crop in 0..PARTIAL_VIEWS {
                        relations.push((query.as_slice(), &self.view_mih[crop], &self.views[crop]));
                    }
                }
            }
        }
        let mut distances = PairDistances::new();
        let mut examined = 0;
        let mut near_miss = NearMissCounts::default();
        for (query, mih, others) in relations {
            crate::check_evidence_cancel(cancel)?;
            let found = self.discover_relation(
                file_id,
                query,
                mih,
                others,
                &BTreeSet::new(),
                &mut examined,
                &mut near_miss,
                &mut distances,
            );
            crate::check_evidence_cancel(cancel)?;
            if let Some(matched) = found.first() {
                let other = if matched.clip == file_id {
                    matched.alignment.source
                } else {
                    matched.clip
                };
                let other_scenes = others[&other].as_slice();
                let (clip, source) = if matched.clip == file_id {
                    (query, other_scenes)
                } else {
                    (other_scenes, query)
                };
                let pairs = super::matched_scene_pairs_for_alignment(
                    clip,
                    source,
                    matched.alignment.source_offset,
                    self.params,
                );
                return Ok(QueryEvidence::Accepted(pairs.and_then(|(_, pairs)| {
                    pairs
                        .into_iter()
                        .map(|(clip_ms, source_ms)| {
                            let (left_timestamp_ms, right_timestamp_ms) = if matched.clip == left_id
                            {
                                (clip_ms, source_ms)
                            } else {
                                (source_ms, clip_ms)
                            };
                            crate::MatchedScenePair {
                                left_timestamp_ms,
                                right_timestamp_ms,
                            }
                        })
                        .min()
                })));
            }
        }
        Ok(QueryEvidence::NoRelation)
    }

    #[must_use]
    pub fn new(params: AnchorParams) -> Self {
        Self::new_with_source(params, BlobSource::Tier2)
    }

    #[must_use]
    pub fn new_with_source(params: AnchorParams, blob_source: BlobSource) -> Self {
        Self {
            params,
            blob_source,
            scenes: BTreeMap::new(),
            mih: MultiIndexHash::new(DEFAULT_MIH_CHUNKS, params.max_distance()),
            views: Default::default(),
            mirrors: Default::default(),
            view_mih: std::array::from_fn(|_| {
                MultiIndexHash::new(DEFAULT_MIH_CHUNKS, params.max_distance())
            }),
            matches: BTreeMap::new(),
            short_count: 0,
            last_examined: 0,
            last_near_miss: NearMissCounts::default(),
            last_rediscovered: 0,
            bootstrapped: false,
            preload_after: None,
            audio_gate_decisions: crate::audio_gate::PhashGateDecisionCache::default(),
            pending_persist: BTreeMap::new(),
            pending_remove: BTreeSet::new(),
            results_need_full_rebuild: false,
            direct: false,
        }
    }

    /// 두 단계 매칭의 2단계용: MIH를 만들지 않고 재탐색 때 상대 장면을 직접 비교한다. 후보가 수십 개인 작은
    /// 색인에서는 색인을 만들고 찾는 비용이 비교보다 컸다. 찾는 장면 쌍(색인 쪽 두 표본마다, 원래 장면 번호
    /// 기준, 0 해시 제외, 거리 상한 안)과 이후 투표·정렬·판정은 MIH 경로와 같다.
    fn new_direct(params: AnchorParams, blob_source: BlobSource) -> Self {
        let mut index = Self::new_with_source(params, blob_source);
        index.direct = true;
        index
    }

    #[must_use]
    pub fn blob_source(&self) -> BlobSource {
        self.blob_source
    }

    fn params_fingerprint(&self) -> String {
        let p = self.params;
        format!(
            "v14;src={:?};bands={};maxd={};cov={};mm={};ms={};me={};miss={};union=1;crop=1;stride=2;keys=1;mih={};mirror=2;equal=2;sameview=1;intro=credits;audio_gate={};fp_profile={}",
            self.blob_source,
            p.bands(),
            p.max_distance(),
            p.min_coverage_x1000(),
            p.min_matched(),
            p.min_scenes(),
            p.min_explained_x1000(),
            p.max_missed_scenes(),
            DEFAULT_MIH_CHUNKS,
            crate::audio_gate::VERSION,
            format::FORMAT_VERSION,
        )
    }

    pub fn provenance_reconciled(&self, db: &Database) -> Result<bool> {
        let meta = SystemMetadataRepo::new(db.conn());
        if !meta.contains(RECONCILED_KEY)? {
            return Ok(false);
        }
        Ok(meta.get(PARTIAL_INDEX_PARAMS_FP_KEY)? == Some(self.params_fingerprint()))
    }

    #[must_use]
    pub fn params(&self) -> AnchorParams {
        self.params
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.scenes.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.scenes.is_empty()
    }

    #[must_use]
    pub fn last_rediscovered(&self) -> usize {
        self.last_rediscovered
    }

    #[must_use]
    pub fn plan(&self) -> PartialClipPlan {
        PartialClipPlan {
            matches: self.matches.values().copied().collect(),
            candidate_offsets_examined: self.last_examined,
            skipped_short: self.short_count,
            dropped_below_coverage: self.last_near_miss.below_coverage,
            dropped_single_vote: self.last_near_miss.single_vote,
        }
    }

    #[must_use]
    pub fn matches(&self) -> Vec<ClipMatch> {
        self.matches.values().copied().collect()
    }

    pub fn upsert(&mut self, file_id: FileId, scenes: Vec<SceneHash>) {
        self.upsert_with_crops(file_id, scenes, &[]);
    }

    /// `upsert`와 같고, 장면별 가운데 영역 해시가 있으면 크롭 관계 탐지용 view도 색인한다.
    pub fn upsert_with_crops(
        &mut self,
        file_id: FileId,
        scenes: Vec<SceneHash>,
        crops: &[CropHashes],
    ) {
        self.upsert_with_views(file_id, scenes, crops, &[]);
    }

    pub fn upsert_with_views(
        &mut self,
        file_id: FileId,
        scenes: Vec<SceneHash>,
        crops: &[CropHashes],
        mirrors: &[MirrorHashes],
    ) {
        let old_len = self.remove_postings_and_scenes(file_id);
        let new_len = scenes.len();
        if !self.direct {
            for (scene_index, scene) in scenes.iter().enumerate().step_by(POSTING_STRIDE) {
                self.mih.insert(
                    scene.phash,
                    Posting {
                        file_id,
                        scene_index,
                    },
                );
            }
        }
        if crops.len() == scenes.len() {
            for (view, (views, mih)) in self.views.iter_mut().zip(&mut self.view_mih).enumerate() {
                let view_scenes = view_scenes(&scenes, crops, view);
                if !self.direct {
                    for (scene_index, scene) in
                        view_scenes.iter().enumerate().step_by(POSTING_STRIDE)
                    {
                        mih.insert(
                            scene.phash,
                            Posting {
                                file_id,
                                scene_index,
                            },
                        );
                    }
                }
                views.insert(file_id, Arc::new(view_scenes));
            }
        }
        if mirrors.len() == scenes.len() {
            for (view, map) in self.mirrors.iter_mut().enumerate() {
                map.insert(
                    file_id,
                    Arc::new(
                        scenes
                            .iter()
                            .zip(mirrors)
                            .map(|(s, h)| SceneHash {
                                timestamp_ms: s.timestamp_ms,
                                phash: if is_uninformative_phash(s.phash)
                                    || is_uninformative_phash(h[view])
                                {
                                    0
                                } else {
                                    h[view]
                                },
                            })
                            .collect(),
                    ),
                );
            }
        }
        self.scenes.insert(file_id, Arc::new(scenes));
        self.update_short_count(old_len, Some(new_len));
        self.drop_matches_touching(file_id);
    }

    fn shared_direct_subset(&self, ids: impl Iterator<Item = FileId>) -> Self {
        let mut subset = Self::new_direct(self.params, self.blob_source);
        for id in ids {
            if let Some(scenes) = self.scenes.get(&id) {
                subset.scenes.insert(id, Arc::clone(scenes));
                subset.update_short_count(None, Some(scenes.len()));
            }
            for (source, target) in self.views.iter().zip(&mut subset.views) {
                if let Some(scenes) = source.get(&id) {
                    target.insert(id, Arc::clone(scenes));
                }
            }
            for (source, target) in self.mirrors.iter().zip(&mut subset.mirrors) {
                if let Some(scenes) = source.get(&id) {
                    target.insert(id, Arc::clone(scenes));
                }
            }
        }
        subset
    }

    pub fn remove(&mut self, file_id: FileId) {
        let old_len = self.remove_postings_and_scenes(file_id);
        self.update_short_count(old_len, None);
        self.drop_matches_touching(file_id);
    }

    pub fn rediscover(&mut self, changed: &BTreeSet<FileId>) {
        for &file_id in changed {
            self.drop_matches_touching(file_id);
        }
        // 파일마다 색인을 읽기만 하므로 병렬로 찾는다(매칭 rayon 풀 = 성능 모드 스레드 수). 결과는 파일 순서대로
        // 넣어 순차 실행과 같다. 처음 전체 매칭에서 이 재탐색이 시간의 대부분이다(560개 59.5초 중 약 54초).
        let mut ids: BTreeSet<FileId> = changed
            .iter()
            .copied()
            .filter(|file_id| self.scenes.contains_key(file_id))
            .collect();
        for &id in changed {
            if let Some(scenes) = self.scenes.get(&id) {
                ids.extend(
                    self.scenes
                        .range(..id)
                        .filter_map(|(&other, fp)| (fp.len() == scenes.len()).then_some(other)),
                );
            }
        }
        let ids: Vec<_> = ids.into_iter().collect();
        let found: Vec<(Vec<ClipMatch>, usize, NearMissCounts)> = ids
            .par_iter()
            .map(|&file_id| {
                let mut examined = 0usize;
                let mut near_miss = NearMissCounts::default();
                let matches = self.discover_for(file_id, &mut examined, &mut near_miss);
                (matches, examined, near_miss)
            })
            .collect();
        let rediscovered = ids.len();
        let mut examined = 0usize;
        let mut near_miss = NearMissCounts::default();
        for (matches, file_examined, file_near_miss) in found {
            examined += file_examined;
            near_miss.below_coverage += file_near_miss.below_coverage;
            near_miss.single_vote += file_near_miss.single_vote;
            for m in matches {
                self.matches.insert((m.clip, m.alignment.source), m);
            }
        }
        self.last_examined = examined;
        self.last_near_miss = near_miss;
        self.last_rediscovered = rediscovered;
    }

    pub fn bootstrap<I>(&mut self, corpus: I)
    where
        I: IntoIterator<Item = (FileId, Tier2Fingerprint)>,
    {
        let mut all: BTreeSet<FileId> = BTreeSet::new();
        for (file_id, fp) in corpus {
            self.upsert(file_id, fp.scenes);
            all.insert(file_id);
        }
        self.rediscover(&all);
        self.bootstrapped = true;
    }

    fn remove_postings_and_scenes(&mut self, file_id: FileId) -> Option<usize> {
        for mirror in &mut self.mirrors {
            mirror.remove(&file_id);
        }
        for (views, mih) in self.views.iter_mut().zip(&mut self.view_mih) {
            if let Some(view_scenes) = views.remove(&file_id) {
                let mut seen: BTreeSet<u64> = BTreeSet::new();
                for scene in view_scenes.iter() {
                    if seen.insert(scene.phash) {
                        mih.remove(scene.phash, file_id);
                    }
                }
            }
        }
        let scenes = self.scenes.remove(&file_id)?;
        let mut seen: BTreeSet<u64> = BTreeSet::new();
        for scene in scenes.iter() {
            if seen.insert(scene.phash) {
                self.mih.remove(scene.phash, file_id);
            }
        }
        Some(scenes.len())
    }

    fn update_short_count(&mut self, old: Option<usize>, new: Option<usize>) {
        let min = self.params.min_scenes();
        if matches!(old, Some(n) if n < min) {
            self.short_count -= 1;
        }
        if matches!(new, Some(n) if n < min) {
            self.short_count += 1;
        }
    }

    fn drop_matches_touching(&mut self, file_id: FileId) {
        self.matches
            .retain(|&(clip, source), _| clip != file_id && source != file_id);
        self.audio_gate_decisions.invalidate_file(file_id);
    }

    /// 전체 관계, 재프레이밍 관계(전체 ↔ crop), 동종 crop 관계로 찾는다.
    /// 기존 관계를 먼저 쓰고, 새 crop ↔ crop 비교는 같은 배율끼리만 후보와 정렬을 검증한다.
    fn discover_for(
        &self,
        file_id: FileId,
        examined: &mut usize,
        near_miss: &mut NearMissCounts,
    ) -> Vec<ClipMatch> {
        self.discover_for_shared(file_id, examined, near_miss, &mut PairDistances::default())
    }

    fn discover_for_shared(
        &self,
        file_id: FileId,
        examined: &mut usize,
        near_miss: &mut NearMissCounts,
        distances: &mut PairDistances,
    ) -> Vec<ClipMatch> {
        let Some(f_scenes) = self.scenes.get(&file_id) else {
            return Vec::new();
        };
        let mut found = self.discover_relation(
            file_id,
            f_scenes,
            &self.mih,
            &self.scenes,
            &BTreeSet::new(),
            examined,
            near_miss,
            distances,
        );

        let mut seen: BTreeSet<(FileId, FileId)> =
            found.iter().map(|m| (m.clip, m.alignment.source)).collect();
        for view in 0..PARTIAL_VIEWS {
            let relations =
                std::iter::once((f_scenes.as_slice(), &self.view_mih[view], &self.views[view]))
                    .chain(
                        self.views[view]
                            .get(&file_id)
                            .map(|f_view| (f_view.as_slice(), &self.mih, &self.scenes)),
                    )
                    .chain(self.views[view].get(&file_id).map(|f_view| {
                        (f_view.as_slice(), &self.view_mih[view], &self.views[view])
                    }));
            // 앞선 관계가 채택한 쌍은 뒤 관계의 결과를 버리므로 비교·투표도 생략한다.
            for (query, mih, others) in relations {
                for m in self.discover_relation(
                    file_id, query, mih, others, &seen, examined, near_miss, distances,
                ) {
                    if seen.insert((m.clip, m.alignment.source)) {
                        found.push(m);
                    }
                }
            }
        }
        for (view, mirror) in self.mirrors.iter().enumerate() {
            let Some(query) = mirror.get(&file_id) else {
                continue;
            };
            let relations = std::iter::once((&self.mih, &self.scenes)).chain(
                self.view_mih.iter().zip(&self.views).take(if view == 0 {
                    PARTIAL_VIEWS
                } else {
                    0
                }),
            );
            for (mih, others) in relations {
                for m in self.discover_relation(
                    file_id, query, mih, others, &seen, examined, near_miss, distances,
                ) {
                    if seen.insert((m.clip, m.alignment.source)) {
                        found.push(m);
                    }
                }
            }
        }

        found
    }

    /// `mirror_pairs`가 있으면 그 쌍(작은 번호, 큰 번호)만 미러 관계를 비교한다. 1단계가 정상 ↔ 미러 표로 확정하지
    /// 않은 쌍은 미러 관계에서도 맞지 않는다고 보고 건너뛴다(없으면 모든 쌍).
    fn discover_pairs(
        &self,
        searches: &BTreeMap<FileId, BTreeSet<FileId>>,
        mirror_pairs: Option<&BTreeSet<(FileId, FileId)>>,
    ) -> Vec<(FileId, Vec<ClipMatch>, usize, NearMissCounts)> {
        let pairs: BTreeSet<_> = searches
            .iter()
            .flat_map(|(&a, others)| others.iter().map(move |&b| (a.min(b), a.max(b))))
            .collect();
        let mut found: Vec<_> = pairs
            .par_iter()
            .flat_map_iter(|&(a, b)| {
                let mut subset = self.shared_direct_subset([a, b].into_iter());
                if mirror_pairs.is_some_and(|m| !m.contains(&(a, b))) {
                    subset.mirrors = Default::default();
                }
                let mut distances = PairDistances::new();
                [a, b].into_iter().filter_map(move |id| {
                    let other = if id == a { b } else { a };
                    if !searches
                        .get(&id)
                        .is_some_and(|others| others.contains(&other))
                    {
                        return None;
                    }
                    let mut examined = 0;
                    let mut nm = NearMissCounts::default();
                    let matches =
                        subset.discover_for_shared(id, &mut examined, &mut nm, &mut distances);
                    Some((id, matches, examined, nm))
                })
            })
            .collect();
        // 원래 파일별 반영 순서: 같은 쌍은 큰 FileId 쪽 검색 결과가 마지막에 남는다.
        found.sort_by_key(|(id, _, _, _)| *id);
        found
    }

    /// `f_scenes`(파일 `file_id`의 한 view)로 `mih`를 찾아 `others`(같은 MIH에 색인한 장면 목록)와 맞춘다.
    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    fn discover_relation(
        &self,
        file_id: FileId,
        f_scenes: &[SceneHash],
        mih: &MultiIndexHash,
        others: &BTreeMap<FileId, Arc<Vec<SceneHash>>>,
        seen: &BTreeSet<(FileId, FileId)>,
        examined: &mut usize,
        near_miss: &mut NearMissCounts,
        distances: &mut PairDistances,
    ) -> Vec<ClipMatch> {
        let f_len = f_scenes.len();

        let max_distance = self.params.max_distance();
        let mut votes: HashMap<(FileId, i64), usize> = HashMap::new();
        if self.direct {
            // 직접 비교 모드: 상대마다 색인 쪽 장면(두 표본마다, 원래 장면 번호, 0 해시 제외)을 연속 배열로 두고
            // 상대 단위로 투표를 모은다. 장면 수가 같으면 작은 FileId 쪽에서만 찾는다.
            for (other, other_scenes) in others.iter().filter(|(id, _)| **id != file_id) {
                if other_scenes.len() == f_len && file_id > *other {
                    continue;
                }
                if seen.contains(&(file_id, *other)) || seen.contains(&(*other, file_id)) {
                    continue;
                }
                let local = distances.votes(f_scenes, other_scenes, max_distance);
                votes.extend(local.into_iter().map(|(bucket, n)| ((*other, bucket), n)));
            }
        }
        for scene in f_scenes.iter().filter(|_| !self.direct) {
            if is_uninformative_phash(scene.phash) {
                continue;
            }
            let f_ts = ms_to_i64(scene.timestamp_ms);
            for posting in mih.candidates(scene.phash) {
                if posting.file_id == file_id {
                    continue;
                }
                if seen.contains(&(file_id, posting.file_id))
                    || seen.contains(&(posting.file_id, file_id))
                {
                    continue;
                }
                let Some(other_scenes) = others.get(&posting.file_id) else {
                    continue;
                };
                let Some(other_scene) = other_scenes.get(posting.scene_index) else {
                    continue;
                };
                // MIH는 조각 하나가 가까운 장면을 모두 돌려준다. 실제 거리가 먼 장면은 검증에서도 맞지 않으므로
                // 투표하지 않는다. 그대로 두면 장면이 수백 개인 파일끼리는 우연히 겹친 장면만으로 시차마다 표가
                // 2개 넘게 쌓여, 거의 모든 파일 쌍·시차를 검증했다.
                if (scene.phash ^ other_scene.phash).count_ones() > max_distance {
                    continue;
                }
                let other_ts = ms_to_i64(other_scene.timestamp_ms);
                let offset_ms = match other_scenes.len().cmp(&f_len) {
                    Ordering::Greater => other_ts - f_ts,
                    Ordering::Less => f_ts - other_ts,
                    Ordering::Equal if file_id < posting.file_id => other_ts - f_ts,
                    Ordering::Equal => continue,
                };
                for bucket in spanned_buckets(offset_ms) {
                    *votes.entry((posting.file_id, bucket)).or_default() += 1;
                }
            }
        }

        // partial.rs::search_inner와 같은 이유(HashMap 반복 순서가 진짜 동점의
        // 승자를 프로세스마다 다르게 만들 수 있음)로 처리 순서를 키로 고정한다.
        let mut sorted_votes: Vec<(&(FileId, i64), &usize)> = votes.iter().collect();
        sorted_votes.sort_unstable_by_key(|&(&key, _)| key);
        #[cfg(test)]
        if let Some(trace) = &mut distances.trace {
            trace.push(RelationTrace::Votes(
                file_id,
                f_scenes.as_ptr() as usize,
                sorted_votes
                    .iter()
                    .map(|&(key, count)| (*key, *count))
                    .collect(),
            ));
        }

        // 상대 파일별로 (클립 ID, 클립 scene, 검증된 정렬들)을 모은 뒤 쌍 단위로 판정한다.
        let mut per_other: HashMap<FileId, PairAlignments<'_>> = HashMap::new();
        for (&(other, bucket), &count) in sorted_votes {
            if count < VERIFY_MIN_VOTES {
                near_miss.single_vote += 1;
                continue;
            }
            let Some(other_scenes) = others.get(&other) else {
                continue;
            };
            let other_scenes = other_scenes.as_slice();
            let (clip_id, clip_scenes, source_id, source_scenes) = if other_scenes.len() >= f_len {
                (file_id, f_scenes, other, other_scenes)
            } else {
                (other, other_scenes, file_id, f_scenes)
            };
            if clip_scenes.len() < self.params.min_scenes() {
                continue;
            }
            *examined += 1;
            let alignment = verify_alignment(
                clip_scenes,
                source_id,
                source_scenes,
                bucket * VOTE_BUCKET_MS,
                self.params,
            );
            #[cfg(test)]
            if let Some(trace) = &mut distances.trace {
                trace.push(RelationTrace::Alignment(file_id, other, bucket, alignment));
            }
            match alignment {
                Some(alignment) => {
                    // 판정과 무관한 비교용 점수다. 계산이 비싸 단계 시간 로그(DEBUG)와 섞이지 않게 TRACE에서만 낸다.
                    if tracing::enabled!(tracing::Level::TRACE) {
                        let flow_similarity = dupesift_fingerprint::temporal_flow_similarity_scenes(
                            clip_scenes,
                            source_scenes,
                        );
                        tracing::trace!(
                            stage = "partial_temporal_flow_shadow",
                            clip_id = clip_id.0,
                            source_id = source_id.0,
                            flow_similarity,
                            coverage_x1000 = alignment.coverage_x1000,
                            "verified partial candidate temporal-flow shadow score",
                        );
                    }
                    per_other
                        .entry(other)
                        .or_insert_with(|| (clip_id, clip_scenes, source_scenes, Vec::new()))
                        .3
                        .push((bucket * VOTE_BUCKET_MS, alignment));
                }
                None => near_miss.below_coverage += 1,
            }
        }
        let mut matches: Vec<(FileId, ClipMatch)> = per_other
            .into_iter()
            .filter_map(|(other, (clip, clip_scenes, source_scenes, alignments))| {
                let accepted =
                    accept_pair_matched(clip_scenes, source_scenes, &alignments, self.params);

                if accepted.is_none() {
                    near_miss.below_coverage += 1;
                }
                accepted.map(|m| {
                    (
                        other,
                        ClipMatch {
                            clip,
                            alignment: m.alignment,
                            explained_x1000: m.explained_x1000,
                        },
                    )
                })
            })
            .collect();
        matches.sort_unstable_by_key(|(other, _)| *other);
        matches.into_iter().map(|(_, matched)| matched).collect()
    }

    /// Restore one bounded page directly into the eventual foreground index.
    /// A pending delta always finishes the cursor before rediscovery, including shared credits.
    pub fn preload_page(&mut self, db: &Database) -> Result<bool> {
        if self.bootstrapped
            || self.preload_after == Some(i64::MAX)
            || self.matches.len() >= 400_000
            || !self.provenance_reconciled(db)?
            || !PartialMihRepo::new(db.conn()).results_current()?
        {
            return Ok(false);
        }
        self.restore_page(db, true)
    }

    fn restore_page(&mut self, db: &Database, warm: bool) -> Result<bool> {
        let mut page = Vec::new();
        let mut counts = BTreeMap::new();
        let next = SimilarityEdgesRepo::new(db.conn()).partial_page(
            self.preload_after.unwrap_or(i64::MIN),
            1024,
            |edge, a, b| {
                counts.insert(edge.file_a, a);
                counts.insert(edge.file_b, b);
                page.push(super::reconstruct_prev_match(&edge, &counts));
            },
        )?;
        if warm && !page.is_empty() {
            self.cache_audio(db, &page)?;
        }
        for m in page {
            self.matches.insert((m.clip, m.alignment.source), m);
        }
        self.preload_after = Some(next.unwrap_or(i64::MAX));
        Ok(next.is_some())
    }

    pub fn bootstrap_from_db(
        &mut self,
        db: &mut Database,
        changed: &BTreeSet<FileId>,
    ) -> Result<()> {
        let reconciled = self.provenance_reconciled(db)?;
        if reconciled && self.preload_after.is_some() {
            while self.preload_after != Some(i64::MAX) {
                self.restore_page(db, false)?;
            }
            let mut resume = changed.clone();
            for (a, b) in PartialMihRepo::new(db.conn()).shared_credits()? {
                resume.extend([a, b]);
            }
            self.apply_delta_db(db, &resume)?;
        } else if reconciled {
            let start = std::time::Instant::now();
            let prior = SimilarityEdgesRepo::new(db.conn()).list_by_trust(TrustLevel::Possible)?;
            let edges_ms = ms(start.elapsed());
            let counts = std::time::Instant::now();
            // One scan of the scene counts instead of a query per edge endpoint; only endpoints are kept.
            let endpoints: BTreeSet<FileId> = prior
                .iter()
                .flat_map(|edge| [edge.file_a, edge.file_b])
                .collect();
            let scene_count: BTreeMap<FileId, usize> = if endpoints.is_empty() {
                BTreeMap::new()
            } else {
                PartialMihRepo::new(db.conn())
                    .load_all_scene_counts()?
                    .into_iter()
                    .filter(|(id, _)| endpoints.contains(id))
                    .collect()
            };
            let counts_ms = ms(counts.elapsed());
            let reconstruct = std::time::Instant::now();
            for edge in &prior {
                let m = super::reconstruct_prev_match(edge, &scene_count);
                if scene_count.contains_key(&m.clip)
                    && scene_count.contains_key(&m.alignment.source)
                {
                    self.matches.insert((m.clip, m.alignment.source), m);
                }
            }
            let reconstruct_ms = ms(reconstruct.elapsed());
            let delta = std::time::Instant::now();
            let mut resume = changed.clone();
            for (a, b) in PartialMihRepo::new(db.conn()).shared_credits()? {
                resume.extend([a, b]);
            }
            self.apply_delta_db(db, &resume)?;
            tracing::info!(
                edges = prior.len(),
                edges_ms,
                counts_ms,
                reconstruct_ms,
                resume = resume.len(),
                delta_ms = ms(delta.elapsed()),
                "partial bootstrap timings"
            );
        } else {
            if SystemMetadataRepo::new(db.conn()).contains(RECONCILED_KEY)? {
                tracing::info!(
                    blob_source = ?self.blob_source,
                    "durable partial index provenance changed; cold-rebuilding",
                );
            }
            if self.preload_after.take().is_some() {
                self.matches.clear();
                self.audio_gate_decisions = crate::audio_gate::PhashGateDecisionCache::default();
            }
            self.cold_build_paged(db, COLD_BUILD_PAGE)?;
        }
        self.bootstrapped = true;
        Ok(())
    }

    fn cold_build_paged(&mut self, db: &mut Database, page: usize) -> Result<()> {
        self.results_need_full_rebuild = true;
        let page = page.max(1);
        let fp_repo = FingerprintsRepo::new(db.conn());
        let ids = match self.blob_source {
            BlobSource::Tier2 => fp_repo.list_active_tier2_ids()?,
            BlobSource::Partial => fp_repo.list_active_partial_ids()?,
        };
        let id_count = ids.len();

        let stored = SystemMetadataRepo::new(db.conn()).get(COLD_CHECKPOINT_KEY)?;
        let resume_after_page = match stored.as_deref().and_then(parse_cold_checkpoint) {
            Some((last_page, ck_count))
                if ck_count == id_count && last_page < id_count.div_ceil(page) =>
            {
                // An addition can mask a deletion and shift a file into a completed page.
                let done = (last_page + 1).saturating_mul(page).min(id_count);
                PartialMihRepo::new(db.conn())
                    .load_all_scene_counts()?
                    .into_iter()
                    .map(|(id, _)| id)
                    .eq(ids[..done].iter().copied())
                    .then_some(last_page)
            }
            _ => None,
        };

        if resume_after_page.is_none() {
            db.transaction(|conn| PartialMihRepo::new(conn).clear_scene_counts())?;
        }
        for (page_idx, chunk) in ids.chunks(page).enumerate() {
            if matches!(resume_after_page, Some(done) if page_idx <= done) {
                continue;
            }
            let blob_source = self.blob_source;
            db.transaction(|conn| {
                let fp = FingerprintsRepo::new(conn);
                let pmih = PartialMihRepo::new(conn);
                // 장면 수만 읽는다. 장면·view 전체 디코드(와 검증)는 아래 재탐색이 같은 blob으로 한다.
                for (file_id, blob) in fetch_active_blobs(&fp, blob_source, chunk)? {
                    pmih.set_scene_count(file_id, format::tier2_scene_count(&blob)?)?;
                }
                let ck = format_cold_checkpoint(page_idx, id_count);
                SystemMetadataRepo::new(conn).set(COLD_CHECKPOINT_KEY, &ck)
            })?;
        }

        // 재탐색은 한 번에 한다. 페이지로 나눠도 매번 모든 파일을 읽고 LSH 표를 전체로 다시 만들어 메모리는
        // 같고, 페이지 수가 파일 수에 비례해 LSH가 파일 수 제곱으로 늘었다(4,480개: 페이지 셋에 LSH 11.3초).
        // 페이지 사이 쌍은 양쪽 페이지에서 두 방향으로 네 번 찾았다. 결과는 같다(모든 쌍을 두 방향에서 찾고 같은
        // 쌍은 번호가 큰 쪽 결과).
        let all: BTreeSet<FileId> = ids.iter().copied().collect();
        let (examined, rediscovered, near_miss) = self.discover_delta_db(db, &all, false, true)?;
        self.last_examined = examined;
        self.last_near_miss = near_miss;
        self.last_rediscovered = rediscovered;
        Ok(())
    }

    pub fn apply_change_from_db(
        &mut self,
        db: &Database,
        changed: &BTreeSet<FileId>,
    ) -> Result<()> {
        self.apply_delta_db(db, changed)
    }

    fn apply_delta_db(&mut self, db: &Database, changed: &BTreeSet<FileId>) -> Result<()> {
        let (examined, rediscovered, near_miss) =
            self.discover_delta_db(db, changed, true, false)?;
        self.last_examined = examined;
        self.last_near_miss = near_miss;
        self.last_rediscovered = rediscovered;
        Ok(())
    }

    /// `changed`의 파일을 이미 색인된 파일과 맞춘다. 상대 후보는 장면 수가 기록된(색인된) 파일 전부다.
    /// 파일 단위 MIH posting 조회는 우연한 키 일치 때문에 거의 거르지 못해(2026-10-17, 140·280·560개에서
    /// 후보 = 색인된 파일 전부) 조회 비용만 들었다. 실제 거리·정렬 검증은 임시 색인의 재탐색이 한다.
    /// `changed_is_all`이면 `changed`가 활성 파일 전부라 더할 후보가 없다.
    #[allow(clippy::too_many_lines)]
    fn discover_delta_db(
        &mut self,
        db: &Database,
        changed: &BTreeSet<FileId>,
        stage: bool,
        changed_is_all: bool,
    ) -> Result<(usize, usize, NearMissCounts)> {
        let fp = FingerprintsRepo::new(db.conn());
        let pmih = PartialMihRepo::new(db.conn());

        let started = std::time::Instant::now();
        let changed_ids: Vec<_> = changed.iter().copied().collect();
        let mut present = BTreeMap::new();
        let mut mirrors = BTreeMap::new();
        for (file_id, blob) in fetch_active_blobs(&fp, self.blob_source, &changed_ids)? {
            let (fp, crops, mirror) = format::decode_tier2_with_views(&blob)?;
            mirrors.insert(file_id, mirror);
            present.insert(file_id, (fp.scenes, crops));
        }
        let mut removed = changed.clone();
        removed.retain(|file_id| !present.contains_key(file_id));

        let present_changed: BTreeSet<FileId> = present.keys().copied().collect();
        // 저장 대기에는 장면 수만 넘긴다(`write_to_db`가 쓰는 값은 장면 수뿐이다).
        let changed_scene_counts: BTreeMap<FileId, usize> = present
            .iter()
            .map(|(file_id, (scenes, _))| (*file_id, scenes.len()))
            .collect();
        let mut subgraph = present;
        let mut candidates = Vec::new();
        if !changed_is_all && !present_changed.is_empty() {
            candidates.extend(pmih.load_all_scene_counts()?.into_iter().map(|(id, _)| id));
        }
        candidates.sort_unstable();
        candidates.dedup();
        candidates.retain(|file_id| !subgraph.contains_key(file_id));
        let queried = std::time::Instant::now();
        for (file_id, blob) in fetch_active_blobs(&fp, self.blob_source, &candidates)? {
            let (fp, crops, mirror) = format::decode_tier2_with_views(&blob)?;
            mirrors.insert(file_id, mirror);
            subgraph.insert(file_id, (fp.scenes, crops));
        }
        let loaded = std::time::Instant::now();

        // 두 단계: 1) 메모리 LSH로 바뀐 파일마다 후보 상대를 고르고, 2) 그 파일과 후보만으로 만든 작은 색인을
        // 재탐색한다(판정은 지금과 같다). 라이브러리 전체 색인을 재탐색하면 MIH 일치의 97%가 우연한 잡음이라
        // 비용이 파일 수의 제곱으로 늘었다(560개 처음 검사 약 54초, 2026-10-17).
        let (partners, mirror_pairs) =
            super::lsh::candidate_partners_with_mirrors(&present_changed, &subgraph, &mirrors);
        let indexed = std::time::Instant::now();
        // 처음 검사는 모든 파일 쪽에서 찾고, 같은 쌍의 결과는 번호가 큰 파일 쪽 것이 남는다(아래 반영 순서).
        // 증분도 같게: 바뀐 파일과 바뀌지 않은 상대의 쌍은 상대 쪽에서도 찾는다. 한쪽에서만 찾을 수 있는
        // 일치(색인 쪽은 두 장면마다라 대칭이 아니다)를 파일 순서와 무관하게 지킨다.
        let mut searches: BTreeMap<FileId, BTreeSet<FileId>> = partners.clone();
        for (file_id, others) in &partners {
            for other in others.iter().filter(|o| !present_changed.contains(o)) {
                searches.entry(*other).or_default().insert(*file_id);
            }
        }
        searches.retain(|_, others| !others.is_empty());
        let needed: BTreeSet<_> = searches
            .iter()
            .flat_map(|(&id, others)| std::iter::once(id).chain(others.iter().copied()))
            .collect();
        // 실제 검색에 쓰는 파일만 소유권을 옮겨 전체·크롭 배열을 한 번 준비한다.
        let mut prepared = Self::new_direct(self.params, self.blob_source);
        for (id, (scenes, crops)) in &mut subgraph {
            if needed.contains(id) {
                prepared.upsert_with_views(
                    *id,
                    std::mem::take(scenes),
                    crops,
                    mirrors.get(id).map_or(&[], Vec::as_slice),
                );
            }
        }
        let prepared_files = prepared.len();
        let found = prepared.discover_pairs(&searches, Some(&mirror_pairs));
        drop(prepared);
        let pairs: usize = searches.values().map(BTreeSet::len).sum();
        tracing::info!(
            stage = "partial_delta",
            changed = changed.len(),
            candidates = candidates.len(),
            partner_pairs = pairs,
            partial_input = found.len(),
            partial_pass = found.iter().filter(|(_, m, _, _)| !m.is_empty()).count(),
            loaded_files = subgraph.len(),
            prepared_files,
            query_ms = ms(queried - started),
            load_ms = ms(loaded - queried),
            lsh_ms = ms(indexed - loaded),
            rediscover_ms = ms(indexed.elapsed()),
            "partial delta timings",
        );

        self.matches
            .retain(|&(clip, source), _| !changed.contains(&clip) && !changed.contains(&source));
        self.audio_gate_decisions.invalidate_files(changed);
        let mut examined = 0usize;
        let mut near_miss = NearMissCounts::default();
        for (_, matches, file_examined, file_near_miss) in found {
            examined += file_examined;
            near_miss.below_coverage += file_near_miss.below_coverage;
            near_miss.single_vote += file_near_miss.single_vote;
            for m in matches {
                self.matches.insert((m.clip, m.alignment.source), m);
            }
        }

        if stage {
            for file_id in removed {
                self.pending_remove.insert(file_id);
                self.pending_persist.remove(&file_id);
            }
            for (file_id, scene_count) in changed_scene_counts {
                self.pending_remove.remove(&file_id);
                self.pending_persist.insert(file_id, scene_count);
            }
        }
        Ok((examined, present_changed.len(), near_miss))
    }

    fn cache_audio(&mut self, db: &Database, matches: &[ClipMatch]) -> Result<()> {
        let mut all_ids: Vec<FileId> = matches
            .iter()
            .flat_map(|m| [m.clip, m.alignment.source])
            .collect();
        all_ids.sort_unstable();
        all_ids.dedup();
        self.audio_gate_decisions
            .refresh_audio_states(db, &all_ids)?;
        let uncached: Vec<ClipMatch> = matches
            .iter()
            .copied()
            .filter(|m| {
                self.audio_gate_decisions
                    .at_offset(m.clip, m.alignment.source, m.alignment.source_offset)
                    .is_none()
            })
            .collect();
        if !uncached.is_empty() {
            let mut ids: Vec<FileId> = uncached
                .iter()
                .flat_map(|m| [m.clip, m.alignment.source])
                .collect();
            ids.sort_unstable();
            ids.dedup();
            let prefer_partial = matches!(self.blob_source, BlobSource::Partial);
            let gate = crate::audio_gate::load_gate_inputs(db, &ids, prefer_partial, true)?;
            let decisions: Vec<(FileId, FileId, i64, bool)> = uncached
                .par_iter()
                .map(|m| {
                    (
                        m.clip,
                        m.alignment.source,
                        m.alignment.source_offset,
                        gate.as_ref().is_some_and(|inputs| {
                            inputs.opening_only(m)
                                || inputs.scattered_silent(m)
                                || inputs.rejects_at_offset(
                                    m.clip,
                                    m.alignment.source,
                                    m.alignment.source_offset,
                                )
                        }),
                    )
                })
                .collect();
            for (clip, source, offset_ms, rejects) in decisions {
                self.audio_gate_decisions
                    .insert_at_offset(clip, source, offset_ms, rejects);
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    pub fn write_to_db(
        &mut self,
        db: &mut Database,
        now_unix_s: i64,
    ) -> Result<PartialRebuildOutcome> {
        let write_start = std::time::Instant::now();
        let min_scenes = self.params.min_scenes();
        let results_need_full_rebuild = self.results_need_full_rebuild;
        let params_fp = self.params_fingerprint();
        let mut matches: Vec<ClipMatch> = self.matches.values().copied().collect();
        if matches.len() >= 10_000 {
            tracing::info!(pairs = matches.len(), "partial audio gate start");
        }
        if !matches.is_empty() {
            self.cache_audio(db, &matches)?;
            let before = matches.len();
            matches.retain(|m| {
                !self
                    .audio_gate_decisions
                    .at_offset(m.clip, m.alignment.source, m.alignment.source_offset)
                    .expect("audio gate decision was cached")
            });
            if matches.len() < before {
                tracing::debug!(
                    rejected = before - matches.len(),
                    kept = matches.len(),
                    "partial matches rejected by audio gate"
                );
            }
        }
        let last_examined = self.last_examined;
        let last_near_miss = self.last_near_miss;
        let pending_persist = std::mem::take(&mut self.pending_persist);
        let pending_remove = std::mem::take(&mut self.pending_remove);
        let mut affected_files: Vec<_> = pending_persist
            .keys()
            .copied()
            .chain(pending_remove.iter().copied())
            .collect();
        affected_files.sort_unstable();
        affected_files.dedup();
        // 재생 시간은 파일 표 전체를 읽으므로 쓰기 트랜잭션 밖에서 읽는다.
        let started = std::time::Instant::now();
        let durations = load_active_durations(&FilesRepo::new(db.conn()))?;
        let audio_ms = ms(started.duration_since(write_start));
        let opening_load = std::time::Instant::now();
        // Shared openings are judged across every current match; a new or removed episode can change
        // the stored match and tag of edges between files this write does not otherwise touch.
        // The index keeps scenes only while it searches (a cold build reads blobs page by page), so
        // the continuation check and the masked re-match load the files they may read.
        let candidates: Vec<FileId> = opening_scene_files(&matches, &durations)
            .into_iter()
            .collect();
        let mut loaded: HashMap<FileId, ViewedScenes> = HashMap::new();
        if !candidates.is_empty() {
            let fp_repo = FingerprintsRepo::new(db.conn());
            for (id, blob) in fetch_active_blobs(&fp_repo, self.blob_source, &candidates)? {
                if let Ok((fp, crops, mirrors)) = format::decode_tier2_with_views(&blob) {
                    loaded.insert(id, (fp.scenes, crops, mirrors));
                }
            }
        }
        let (params, blob_source) = (self.params, self.blob_source);
        if matches.len() >= 10_000 {
            tracing::info!(
                pairs = matches.len(),
                files = loaded.len(),
                "partial opening start"
            );
        }
        let load_ms = ms(opening_load.elapsed());
        let (mut matches, shared_opening) = mask_shared_openings(
            &matches,
            &durations,
            |f| loaded.get(&f).map(|(s, _, _)| s.as_slice()),
            |m, masks| rematch_masked_views(m, masks, &loaded, params, blob_source),
        );
        let mut suppressed = BTreeSet::new();
        if self.params.min_explained_x1000() > 0 {
            matches.retain(|m| {
                let pair = (m.clip, m.alignment.source);
                if shared_opening.contains(&pair) && super::opening::episode_edges(m, &durations) {
                    suppressed.insert((pair.0.min(pair.1), pair.0.max(pair.1)));
                    return false;
                }
                true
            });
        }
        let durations_ms = ms(started.elapsed());
        let mut stage_ms = [0u64; 3];
        let mut closure_done = None;
        let outcome = db.transaction(|conn| {
            let t = std::time::Instant::now();
            let pmih = PartialMihRepo::new(conn);
            for file_id in &pending_remove {
                pmih.delete_scene_count(*file_id)?;
            }
            for (file_id, scene_count) in &pending_persist {
                pmih.set_scene_count(*file_id, *scene_count)?;
            }
            let skipped_short = pmih.count_short(min_scenes)?;
            stage_ms[0] = ms(t.elapsed());

            let groups = DuplicateGroupsRepo::new(conn);
            let edges = SimilarityEdgesRepo::new(conn);
            let t = std::time::Instant::now();
            let mut affected_files = affected_files.clone();
            let previous = pmih.shared_credits()?;
            if suppressed != previous {
                for &(a, b) in previous.symmetric_difference(&suppressed) {
                    affected_files.extend([a, b]);
                }
                pmih.set_shared_credits(&suppressed)?;
            }
            if !results_need_full_rebuild {
                // Rewrite the files of any stored edge whose tag the current library would change.
                let by_pair: HashMap<(FileId, FileId), &ClipMatch> = matches
                    .iter()
                    .map(|m| ((m.clip, m.alignment.source), m))
                    .collect();
                for stored in edges.list_by_trust(TrustLevel::Possible)? {
                    let Some(m) = by_pair.get(&(stored.file_a, stored.file_b)) else {
                        continue;
                    };
                    let span_moved = stored.partial_span.is_some_and(|s| {
                        let a = &m.alignment;
                        (
                            s.clip_start_ms,
                            s.clip_end_ms,
                            s.source_start_ms,
                            s.source_end_ms,
                        ) != (a.clip_start_ms, a.clip_end_ms, a.start_ms, a.end_ms)
                    });
                    if span_moved
                        || stored.intro_outro != partial_edge_tagged(m, &durations, &shared_opening)
                    {
                        affected_files.push(stored.file_a);
                        affected_files.push(stored.file_b);
                    }
                }
                affected_files.sort_unstable();
                affected_files.dedup();
            }
            let cleared = if results_need_full_rebuild {
                groups.delete_by_trust(TrustLevel::Possible)?
            } else {
                groups.delete_for_files(TrustLevel::Possible, &affected_files)?
            };
            stage_ms[1] = ms(t.elapsed());
            let t = std::time::Instant::now();
            let plan = PartialClipPlan {
                matches: if results_need_full_rebuild {
                    matches.clone()
                } else {
                    matches
                        .iter()
                        .copied()
                        .filter(|matched| {
                            affected_files.binary_search(&matched.clip).is_ok()
                                || affected_files
                                    .binary_search(&matched.alignment.source)
                                    .is_ok()
                        })
                        .collect()
                },
                candidate_offsets_examined: last_examined,
                skipped_short,
                dropped_below_coverage: last_near_miss.below_coverage,
                dropped_single_vote: last_near_miss.single_vote,
            };
            let outcome = write_partial_plan(
                &groups,
                &edges,
                &plan,
                now_unix_s,
                cleared,
                &durations,
                &shared_opening,
            )?;
            stage_ms[2] = ms(t.elapsed());
            let meta = SystemMetadataRepo::new(conn);
            meta.set(RECONCILED_KEY, "1")?;
            meta.set(PARTIAL_INDEX_PARAMS_FP_KEY, &params_fp)?;
            meta.delete(COLD_CHECKPOINT_KEY)?;
            closure_done = Some(std::time::Instant::now());
            Ok(outcome)
        })?;
        let commit_ms = closure_done.map_or(0, |t| ms(t.elapsed()));

        tracing::info!(
            stage = "partial_write",
            audio_ms,
            load_ms,
            full_ms = ms(write_start.elapsed()),
            files = pending_remove.len() + pending_persist.len(),
            durations_ms,
            scene_count_ms = stage_ms[0],
            delete_groups_ms = stage_ms[1],
            write_plan_ms = stage_ms[2],
            commit_ms,
            total_ms = ms(started.elapsed()),
            "partial write timings",
        );
        self.short_count = outcome.skipped_short;
        self.results_need_full_rebuild = false;
        Ok(outcome)
    }
}

use dupesift_core::duration_ms as ms;

/// A file's scenes with its crop and mirror hashes, as discovery reads them.
type ViewedScenes = (Vec<SceneHash>, Vec<CropHashes>, Vec<MirrorHashes>);

/// Matches `m`'s pair again with `masks` blanked out of both files, through the same candidate filter,
/// relations and acceptance as discovery (a two-file direct index). A file not in `library` keeps the
/// original match.
fn rematch_masked_views(
    m: &ClipMatch,
    masks: &OpeningMasks,
    library: &HashMap<FileId, ViewedScenes>,
    params: AnchorParams,
    blob_source: BlobSource,
) -> Option<ClipMatch> {
    let pair = [m.clip, m.alignment.source];
    let mut subgraph = BTreeMap::new();
    let mut mirrors = BTreeMap::new();
    for id in pair {
        let Some((scenes, crops, mirror)) = library.get(&id) else {
            return Some(*m);
        };
        let scenes = masks
            .get(&id)
            .map_or_else(|| scenes.clone(), |spans| masked_scenes(scenes, spans));
        subgraph.insert(id, (scenes, crops.clone()));
        mirrors.insert(id, mirror.clone());
    }
    let queries: BTreeSet<FileId> = pair.into_iter().collect();
    let (mut searches, mirror_pairs) =
        super::lsh::candidate_partners_with_mirrors(&queries, &subgraph, &mirrors);
    searches.retain(|_, others| {
        others.retain(|o| queries.contains(o));
        !others.is_empty()
    });
    let mut prepared = PartialClipIndex::new_direct(params, blob_source);
    for (id, (scenes, crops)) in subgraph {
        prepared.upsert_with_views(id, scenes, &crops, &mirrors[&id]);
    }
    // Same order as discovery: the larger file's search result for the pair is the one kept.
    prepared
        .discover_pairs(&searches, Some(&mirror_pairs))
        .into_iter()
        .flat_map(|(_, found, _, _)| found)
        .rfind(|f| f.clip == m.clip && f.alignment.source == m.alignment.source)
}

fn fetch_active_blobs(
    fp: &FingerprintsRepo<'_>,
    blob_source: BlobSource,
    file_ids: &[FileId],
) -> Result<Vec<(FileId, Vec<u8>)>> {
    match blob_source {
        BlobSource::Tier2 => fp.get_active_tier2_by_ids(file_ids),
        BlobSource::Partial => fp.get_active_partial_by_ids(file_ids),
    }
}

/// 부분 클립 탐지를 끌 때 영속 상태(장면 수·재개 메타)와 POSSIBLE 그룹을 한 트랜잭션으로 지운다.
/// 메타까지 지워야 나중에 다시 켤 때 빈 장면 수 표를 재구축 완료로 오인하지 않는다.
/// 반환값은 지운 POSSIBLE 그룹 수다.
pub fn clear_partial_clip_state(db: &mut Database) -> Result<usize> {
    db.transaction(|conn| {
        PartialMihRepo::new(conn).clear_persisted_state()?;
        DuplicateGroupsRepo::new(conn).delete_by_trust(TrustLevel::Possible)
    })
}

pub fn rebuild_partial_clip_groups_durable(
    index: &mut PartialClipIndex,
    db: &mut Database,
    now_unix_s: i64,
    changed: &BTreeSet<FileId>,
) -> Result<PartialRebuildOutcome> {
    if index.bootstrapped {
        index.apply_change_from_db(db, changed)?;
    } else {
        index.bootstrap_from_db(db, changed)?;
    }
    index.write_to_db(db, now_unix_s)
}

#[cfg(any(test, feature = "test-support"))]
pub fn rebuild_partial_clip_groups_from_fingerprints(
    db: &mut Database,
    params: AnchorParams,
    now_unix_s: i64,
) -> Result<PartialRebuildOutcome> {
    db.transaction(|conn| {
        let mut corpus: Vec<(FileId, Tier2Fingerprint)> = Vec::new();
        for (id, blob) in FingerprintsRepo::new(conn).list_active_partial()? {
            if let Ok(fp) = format::decode_tier2(&blob) {
                corpus.push((id, fp));
            }
        }
        let mut plan = plan_partial_clips(corpus.iter().cloned(), params);
        let groups = DuplicateGroupsRepo::new(conn);
        let edges = SimilarityEdgesRepo::new(conn);
        let files = FilesRepo::new(conn);
        let cleared = groups.delete_by_trust(TrustLevel::Possible)?;
        let durations = load_active_durations(&files)?;
        let shared_opening = mask_plan_openings(&mut plan, &durations, &corpus, params);
        write_partial_plan(
            &groups,
            &edges,
            &plan,
            now_unix_s,
            cleared,
            &durations,
            &shared_opening,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::partial::{partial_clip_params, partial_clip_params_with, plan_partial_clips};

    #[test]
    fn partial_evidence_keeps_the_larger_query_relation_even_without_a_pair() {
        let pair = crate::MatchedScenePair {
            left_timestamp_ms: 2000,
            right_timestamp_ms: 12_000,
        };
        assert_eq!(
            final_query_evidence([
                QueryEvidence::Accepted(Some(pair)),
                QueryEvidence::Accepted(None)
            ]),
            None,
            "the larger query's accepted relation without a pair supplies no evidence"
        );
        assert_eq!(
            final_query_evidence([
                QueryEvidence::Accepted(Some(pair)),
                QueryEvidence::NoRelation
            ]),
            Some(pair)
        );
        assert_eq!(
            final_query_evidence([
                QueryEvidence::NoRelation,
                QueryEvidence::Accepted(Some(pair))
            ]),
            Some(pair)
        );
        assert_eq!(final_query_evidence(Vec::<QueryEvidence>::new()), None);
    }

    #[test]
    fn cold_checkpoint_round_trips_and_rejects_malformed() {
        let s = format_cold_checkpoint(7, 12_000);
        assert_eq!(parse_cold_checkpoint(&s), Some((7, 12_000)));
        assert_eq!(
            parse_cold_checkpoint(&format_cold_checkpoint(0, 0)),
            Some((0, 0))
        );
        assert_eq!(parse_cold_checkpoint("nope"), None);
        assert_eq!(parse_cold_checkpoint("3:"), None);
        assert_eq!(parse_cold_checkpoint("3:x"), None);
    }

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

    fn source_embedding(
        seed: u64,
        n: usize,
        at: usize,
        clip: &Tier2Fingerprint,
    ) -> Tier2Fingerprint {
        let mut src = source_seq(seed, n);
        for (k, s) in clip.scenes.iter().enumerate() {
            src.scenes[at + k] = scene((at + k) as u64 * 1000, s.phash);
        }
        src
    }

    fn planted_corpus(sources: usize) -> Vec<(FileId, Tier2Fingerprint)> {
        let mut corpus = Vec::new();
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

    fn assert_small_pair_trace(a: &[SceneHash], b: &[SceneHash], params: AnchorParams) {
        let mut index = PartialClipIndex::new_direct(params, BlobSource::Partial);
        index.upsert(FileId(1), a.to_vec());
        index.upsert(FileId(2), b.to_vec());
        let mut shared = PairDistances::new();
        for id in [FileId(1), FileId(2)] {
            let mut reference = PairDistances {
                trace: Some(Vec::new()),
                ..PairDistances::default()
            };
            shared.trace = Some(Vec::new());
            let (mut e1, mut e2) = (0, 0);
            let (mut n1, mut n2) = (NearMissCounts::default(), NearMissCounts::default());
            let expected = index.discover_for_shared(id, &mut e1, &mut n1, &mut reference);
            let actual = index.discover_for_shared(id, &mut e2, &mut n2, &mut shared);
            assert_eq!(shared.trace, reference.trace);
            assert_eq!(actual, expected);
            assert_eq!(
                (e2, n2.single_vote, n2.below_coverage),
                (e1, n1.single_vote, n1.below_coverage)
            );
        }
    }

    #[test]
    fn equal_scene_counts_find_partial_in_one_direction() {
        let a = source_seq(0x1234, 60);
        let common = clip_of(&a, 0, 40, 0);
        let b = source_embedding(0x5678, 60, 20, &common);
        let corpus = [(FileId(1), a.clone()), (FileId(2), b.clone())];
        for direct in [false, true] {
            let mut index = if direct {
                PartialClipIndex::new_direct(partial_clip_params(), BlobSource::Partial)
            } else {
                PartialClipIndex::new_with_source(partial_clip_params(), BlobSource::Partial)
            };
            index.upsert(FileId(1), a.scenes.clone());
            index.upsert(FileId(2), b.scenes.clone());
            let found = index.discover_pairs(
                &BTreeMap::from([
                    (FileId(1), BTreeSet::from([FileId(2)])),
                    (FileId(2), BTreeSet::from([FileId(1)])),
                ]),
                None,
            );
            let matches: Vec<_> = found.into_iter().flat_map(|(_, m, _, _)| m).collect();
            assert_eq!(matches.len(), 1, "direct={direct}");
            assert_eq!(matches[0].clip, FileId(1));
            assert_eq!(matches[0].alignment.source, FileId(2));
        }
        let mut index = PartialClipIndex::new(partial_clip_params());
        index.bootstrap(corpus.clone());
        assert_eq!(index.matches().len(), 1);
        index.upsert(FileId(2), b.scenes.clone());
        index.rediscover(&BTreeSet::from([FileId(2)]));
        assert_eq!(index.matches().len(), 1, "larger-ID incremental query");
        let (mut db, _) = seed_db_partial(&corpus);
        let mut durable =
            PartialClipIndex::new_with_source(partial_clip_params(), BlobSource::Partial);
        durable
            .bootstrap_from_db(&mut db, &BTreeSet::new())
            .unwrap();
        assert_eq!(durable.matches().len(), 1, "cold DB path");
        durable.write_to_db(&mut db, 0).unwrap();
        SystemMetadataRepo::new(db.conn())
            .set(PARTIAL_INDEX_PARAMS_FP_KEY, "v7;stale")
            .unwrap();
        let mut reload =
            PartialClipIndex::new_with_source(partial_clip_params(), BlobSource::Partial);
        reload.bootstrap_from_db(&mut db, &BTreeSet::new()).unwrap();
        assert_eq!(reload.matches().len(), 1, "stale provenance rematches");
        reload.write_to_db(&mut db, 1).unwrap();
        reload
            .apply_change_from_db(&db, &BTreeSet::from([FileId(2)]))
            .unwrap();
        assert_eq!(reload.matches().len(), 1, "larger-ID DB delta");
        assert_eq!(
            plan_partial_clips(corpus, partial_clip_params())
                .matches
                .len(),
            1
        );
    }

    #[test]
    fn shared_distance_votes_preserve_original_indices_and_both_directions() {
        for a_len in 0..12 {
            for b_len in 0..12 {
                let a: Vec<_> = (0..a_len)
                    .map(|i| {
                        scene(
                            i * 731,
                            [0, 1, 3, u64::MAX][usize::try_from(i % 4).unwrap()],
                        )
                    })
                    .collect();
                let b: Vec<_> = (0..b_len)
                    .map(|i| {
                        scene(
                            i * 997,
                            [3, 0, 1, u64::MAX][usize::try_from(i % 4).unwrap()],
                        )
                    })
                    .collect();
                for distance in [0, 1, 10, 64] {
                    let reference = |query: &[SceneHash], other: &[SceneHash]| {
                        let mut votes = HashMap::new();
                        let sign = if query.len() <= other.len() { 1 } else { -1 };
                        {
                            for q in query.iter().filter(|s| s.phash != 0) {
                                for o in other
                                    .iter()
                                    .step_by(POSTING_STRIDE)
                                    .filter(|s| s.phash != 0)
                                {
                                    if (q.phash ^ o.phash).count_ones() <= distance {
                                        for bucket in spanned_buckets(
                                            sign * (ms_to_i64(o.timestamp_ms)
                                                - ms_to_i64(q.timestamp_ms)),
                                        ) {
                                            *votes.entry(bucket).or_insert(0usize) += 1;
                                        }
                                    }
                                }
                            }
                        }
                        votes
                    };
                    let mut shared = PairDistances::new();
                    assert_eq!(shared.votes(&a, &b, distance), reference(&a, &b));
                    assert_eq!(shared.votes(&b, &a, distance), reference(&b, &a));
                    assert_small_pair_trace(
                        &a,
                        &b,
                        AnchorParams::new(8, distance, 600, 2).unwrap(),
                    );
                }
            }
        }
    }

    #[test]
    fn pair_search_preserves_direction_view_priority_and_final_matches() {
        let mut prepared = PartialClipIndex::new_direct(partial_clip_params(), BlobSource::Partial);
        let host = source_seq(0xCAFE, 40);
        let cropped = clip_of(&host, 9, 12, 2);
        let mut state = 0xBEAD;
        for (id, fp) in planted_corpus(3).into_iter().chain([
            (FileId(300), host),
            (FileId(301), cropped),
            (FileId(302), source_seq(77, 40)),
        ]) {
            let crops: Vec<_> = fp
                .scenes
                .iter()
                .map(|s| [s.phash, splitmix64(&mut state)])
                .collect();
            prepared.upsert_with_crops(id, fp.scenes, &crops);
        }
        let ids: Vec<_> = prepared.scenes.keys().copied().collect();
        for asymmetric in [false, true] {
            let searches: BTreeMap<_, BTreeSet<_>> = ids
                .iter()
                .map(|&a| {
                    (
                        a,
                        ids.iter()
                            .copied()
                            .filter(|&b| a != b && (!asymmetric || a.0 % 2 == 0 || a < b))
                            .collect(),
                    )
                })
                .collect();
            let mut expected = BTreeMap::new();
            for (&id, others) in &searches {
                let subset = prepared
                    .shared_direct_subset(std::iter::once(id).chain(others.iter().copied()));
                let (mut examined, mut nm) = (0, NearMissCounts::default());
                let matches = subset.discover_for(id, &mut examined, &mut nm);
                for m in matches {
                    expected.insert((id, m.clip, m.alignment.source), m);
                }
            }
            let mut actual = BTreeMap::new();
            for (id, matches, _, _) in prepared.discover_pairs(&searches, None) {
                for m in matches {
                    actual.insert((id, m.clip, m.alignment.source), m);
                }
            }
            assert!(!expected.is_empty());
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn shared_distance_budget_falls_back_without_dropping_votes() {
        let a: Vec<_> = (0..8).map(|i| scene(i * 1000, 7)).collect();
        let b: Vec<_> = (0..9).map(|i| scene(i * 1000, 7)).collect();
        let mut limited = PairDistances {
            remaining_hits: 1,
            ..PairDistances::default()
        };
        let mut reference = PairDistances::default();
        assert_eq!(limited.votes(&a, &b, 0), reference.votes(&a, &b, 0));
        assert!(limited.rows(&a, &b).is_none());
        assert_eq!(limited.votes(&b, &a, 0), reference.votes(&b, &a, 0));
    }

    #[test]
    #[ignore = "합성 DB 사본을 TILE_DB로 지정하고 독점 창에서 release로 실행"]
    fn tile_share_real_db_equivalence() {
        let path = std::env::var_os("TILE_DB").expect("TILE_DB 합성 DB 사본 필요");
        let db = dupesift_db::open_file(std::path::Path::new(&path)).unwrap();
        let corpus: BTreeMap<_, _> = FingerprintsRepo::new(db.conn())
            .list_active_partial()
            .unwrap()
            .into_iter()
            .map(|(id, blob)| (id, decode_with_crops(&blob).unwrap()))
            .collect();
        let ids = corpus.keys().copied().collect();
        let searches = crate::partial::lsh::candidate_partners(&ids, &corpus);
        let pairs: BTreeSet<_> = searches
            .iter()
            .flat_map(|(&a, others)| others.iter().map(move |&b| (a.min(b), a.max(b))))
            .collect();
        let mut prepared = PartialClipIndex::new_direct(partial_clip_params(), BlobSource::Partial);
        for (id, (scenes, crops)) in corpus {
            prepared.upsert_with_crops(id, scenes, &crops);
        }
        let verified: usize = pairs
            .par_iter()
            .map(|&(a, b)| {
                let subset = prepared.shared_direct_subset([a, b].into_iter());
                let mut shared = PairDistances::new();
                let mut count = 0;
                for (id, other) in [(a, b), (b, a)] {
                    if !searches.get(&id).is_some_and(|set| set.contains(&other)) {
                        continue;
                    }
                    let mut reference = PairDistances {
                        trace: Some(Vec::new()),
                        ..PairDistances::default()
                    };
                    shared.trace = Some(Vec::new());
                    let (mut e1, mut e2) = (0, 0);
                    let (mut n1, mut n2) = (NearMissCounts::default(), NearMissCounts::default());
                    let expected = subset.discover_for_shared(id, &mut e1, &mut n1, &mut reference);
                    let actual = subset.discover_for_shared(id, &mut e2, &mut n2, &mut shared);
                    assert_eq!(
                        shared.trace, reference.trace,
                        "모든 투표·정렬: {id:?}/{other:?}"
                    );
                    assert_eq!(actual, expected, "방향별 최종 쌍: {id:?}/{other:?}");
                    assert_eq!(
                        (e2, n2.single_vote, n2.below_coverage),
                        (e1, n1.single_vote, n1.below_coverage)
                    );
                    count += e1;
                }
                count
            })
            .sum();
        println!(
            "files={} candidate_directions={} unordered_pairs={} verified_offsets={verified}",
            prepared.len(),
            searches.values().map(BTreeSet::len).sum::<usize>(),
            pairs.len()
        );
    }

    #[test]
    fn shared_direct_subset_matches_owned_input_and_survives_source_drop() {
        let params = partial_clip_params();
        let corpus = planted_corpus(2);
        let ids: BTreeSet<_> = corpus.iter().map(|(id, _)| *id).collect();
        let mut prepared = PartialClipIndex::new_direct(params, BlobSource::Tier2);
        for (id, fp) in corpus {
            prepared.upsert(id, fp.scenes);
        }
        let mut subset = prepared.shared_direct_subset(ids.iter().copied());
        prepared.rediscover(&ids);
        let expected = prepared.plan();
        drop(prepared);
        subset.rediscover(&ids);
        assert_eq!(subset.matches(), expected.matches);
        assert_eq!(
            subset.plan().candidate_offsets_examined,
            expected.candidate_offsets_examined
        );
    }

    /// 2단계 직접 비교 모드는 MIH 모드와 결과가 같아야 한다: 일치(시차·구간·맞은 장면 수 포함), 검증한 시차 수,
    /// near-miss 집계. 전체·크롭 관계(상대 가운데 영역 ≈ 이 파일 전체)와 여러 거리 설정을 함께 본다.
    #[test]
    fn direct_mode_matches_mih_mode_exactly() {
        let mut corpus: Vec<(FileId, Tier2Fingerprint, Vec<CropHashes>)> = Vec::new();
        let mut state = 0xD1EC_u64;
        let crops_for = |scenes: &[SceneHash], state: &mut u64| -> Vec<CropHashes> {
            scenes
                .iter()
                .map(|s| [splitmix64(state) | 1, flip_low_bits(s.phash, 4) ^ 0xF0])
                .collect()
        };
        for (fid, fp) in planted_corpus(5) {
            let crops = crops_for(&fp.scenes, &mut state);
            corpus.push((fid, fp, crops));
        }
        let host = source_seq(0xAB, 50);
        let host_crops = crops_for(&host.scenes, &mut state);
        // 크롭 관계: 원본의 가운데 영역 view 일부를 전체 장면으로 가진 짧은 파일.
        let cropped = Tier2Fingerprint {
            scenes: view_scenes(&host.scenes, &host_crops, 0)[12..24]
                .iter()
                .enumerate()
                .map(|(i, s)| scene(i as u64 * 1000, flip_low_bits(s.phash, 2)))
                .collect(),
        };
        let embedded = source_embedding(0xCD, 45, 20, &clip_of(&host, 3, 8, 1));
        for (fid, fp) in [
            (FileId(500), host),
            (FileId(501), cropped),
            (FileId(502), embedded),
        ] {
            let crops = crops_for(&fp.scenes, &mut state);
            corpus.push((fid, fp, crops));
        }
        // 0 해시 장면과 가운데 영역이 없는 파일도 섞는다.
        let mut with_zero = source_seq(0xEE, 30);
        with_zero.scenes[5].phash = 0;
        corpus.push((FileId(600), with_zero, Vec::new()));

        let all: BTreeSet<FileId> = corpus.iter().map(|(id, _, _)| *id).collect();
        for distance in [6, 10, 14] {
            let params = partial_clip_params_with(distance);
            let mut mih = PartialClipIndex::new(params);
            let mut direct = PartialClipIndex::new_direct(params, BlobSource::Tier2);
            for (id, fp, crops) in &corpus {
                mih.upsert_with_crops(*id, fp.scenes.clone(), crops);
                direct.upsert_with_crops(*id, fp.scenes.clone(), crops);
            }
            mih.rediscover(&all);
            direct.rediscover(&all);
            assert!(
                !mih.matches().is_empty(),
                "distance {distance}: corpus has matches"
            );
            assert_eq!(
                direct.matches(),
                mih.matches(),
                "distance {distance}: matches"
            );
            assert_eq!(
                direct.last_examined, mih.last_examined,
                "distance {distance}: examined"
            );
            assert_eq!(
                direct.last_near_miss, mih.last_near_miss,
                "distance {distance}: near miss"
            );
        }
    }

    #[test]
    fn durable_rejects_shared_short_prefix_like_full_plan() {
        let source = source_seq(0x7171, 60);
        let mut state = 0x4242u64;
        let mut scenes: Vec<SceneHash> = source.scenes[..6]
            .iter()
            .enumerate()
            .map(|(i, s)| scene(u64::try_from(i).unwrap() * 1000, s.phash))
            .collect();
        for k in 6..24u64 {
            scenes.push(scene(k * 1000, splitmix64(&mut state) | 1));
        }
        let corpus = vec![
            (FileId(1), Tier2Fingerprint { scenes }),
            (FileId(2), source),
        ];
        let mut index = PartialClipIndex::new(crate::partial::partial_clip_params());
        index.bootstrap(corpus.clone());
        assert!(index.matches().is_empty(), "{:?}", index.matches());
        assert_matches_full(&index, &corpus);
    }

    fn assert_matches_full(index: &PartialClipIndex, corpus: &[(FileId, Tier2Fingerprint)]) {
        let full = plan_partial_clips(corpus.iter().cloned(), index.params());
        assert_eq!(
            index.matches(),
            full.matches,
            "durable matches must equal the full plan",
        );
        assert_eq!(
            index.plan().skipped_short,
            full.skipped_short,
            "skipped_short must match the full plan",
        );
    }

    #[test]
    fn partial_matches_same_crop_views_without_mixing_crop_scales() {
        let source = source_seq(0x781A, 120).scenes;
        let clip = source_seq(0x991B, 40).scenes;
        let mut state = 0x4352_4F50_5649_4557;
        let source_crops: Vec<CropHashes> = (0..source.len())
            .map(|_| [splitmix64(&mut state) | 1, splitmix64(&mut state) | 1])
            .collect();
        for view in 0..PARTIAL_VIEWS {
            let mut clip_crops: Vec<CropHashes> = (0..clip.len())
                .map(|_| [splitmix64(&mut state) | 1, splitmix64(&mut state) | 1])
                .collect();
            for (i, hashes) in clip_crops.iter_mut().enumerate() {
                hashes[view] = source_crops[i + 40][view] ^ 3;
            }
            let corpus = BTreeMap::from([
                (FileId(1), (source.clone(), source_crops.clone())),
                (FileId(2), (clip.clone(), clip_crops.clone())),
            ]);
            let candidates =
                super::super::lsh::candidate_partners(&BTreeSet::from([FileId(2)]), &corpus);
            assert!(candidates[&FileId(2)].contains(&FileId(1)));
            for direct in [false, true] {
                let mut index = if direct {
                    PartialClipIndex::new_direct(AnchorParams::default(), BlobSource::Tier2)
                } else {
                    PartialClipIndex::new(AnchorParams::default())
                };
                for (&id, (scenes, crops)) in &corpus {
                    index.upsert_with_crops(id, scenes.clone(), crops);
                }
                index.rediscover(&BTreeSet::from([FileId(1), FileId(2)]));
                let matches = index.matches();
                assert_eq!(matches.len(), 1, "view={view} direct={direct}");
                assert_eq!(matches[0].alignment.source_offset, 40_000);
                assert_eq!(matches[0].clip, FileId(2));
            }
            // Crop85 vs crop70 is not a newly supported relation.
            for hashes in &mut clip_crops {
                hashes.swap(0, 1);
            }
            let mut index = PartialClipIndex::new(AnchorParams::default());
            index.upsert_with_crops(FileId(1), source.clone(), &source_crops);
            index.upsert_with_crops(FileId(2), clip.clone(), &clip_crops);
            index.rediscover(&BTreeSet::from([FileId(1), FileId(2)]));
            assert!(index.matches().is_empty(), "cross-scale crop match");
        }
    }

    #[test]
    fn cropped_clip_matches_its_source_through_the_centre_view() {
        let mut state = 0xC40D_C11F_0000_0001;
        let source = source_seq(0x5EED, 120).scenes;
        let source_crops: Vec<CropHashes> = (0..source.len())
            .map(|_| [splitmix64(&mut state) | 1, splitmix64(&mut state) | 1])
            .collect();
        // 원본 40~79번 장면 구간을 가운데 85%만 남기고 잘라 낸 클립(시각은 0부터).
        let clip: Vec<SceneHash> = (40..80)
            .map(|i: usize| scene((i as u64 - 40) * 1000, source_crops[i][0] ^ 0b11))
            .collect();
        let clip_crops: Vec<CropHashes> = (0..clip.len())
            .map(|_| [splitmix64(&mut state) | 1, splitmix64(&mut state) | 1])
            .collect();

        let mut index = PartialClipIndex::new(AnchorParams::default());
        index.upsert_with_crops(FileId(1), source.clone(), &source_crops);
        index.upsert_with_crops(FileId(2), clip.clone(), &clip_crops);
        index.rediscover(&[FileId(1), FileId(2)].into_iter().collect());
        let matches = index.matches();
        assert_eq!(matches.len(), 1, "{matches:?}");
        assert_eq!(matches[0].clip, FileId(2));
        assert_eq!(matches[0].alignment.source, FileId(1));
        assert_eq!(matches[0].alignment.source_offset, 40_000);

        // 가운데 영역 해시가 없으면(1 형식 지문) 크롭 관계로는 찾지 않는다.
        let mut plain = PartialClipIndex::new(AnchorParams::default());
        plain.upsert(FileId(1), source);
        plain.upsert(FileId(2), clip);
        plain.rediscover(&[FileId(1), FileId(2)].into_iter().collect());
        assert!(plain.matches().is_empty());
    }

    #[test]
    fn bootstrap_matches_full_plan() {
        let corpus = planted_corpus(15);
        let mut index = PartialClipIndex::new(AnchorParams::default());
        index.bootstrap(corpus.iter().cloned());
        assert!(!index.matches().is_empty(), "fixture plants real matches");
        assert_matches_full(&index, &corpus);
    }

    #[test]
    fn last_rediscovered_tracks_files_actually_searched() {
        let corpus = planted_corpus(5);
        let mut index = PartialClipIndex::new(AnchorParams::default());
        index.bootstrap(corpus.iter().cloned());
        assert_eq!(
            index.last_rediscovered(),
            corpus.len(),
            "bootstrap discovers every file",
        );

        let one = corpus[0].0;
        index.rediscover(&[one].into_iter().collect());
        assert_eq!(index.last_rediscovered(), 1);

        index.rediscover(&[FileId(999_999)].into_iter().collect());
        assert_eq!(index.last_rediscovered(), 0);
    }

    #[test]
    fn source_only_burst_rediscovers_via_changed_source_query() {
        let params = AnchorParams::default();
        let clip = source_seq(0xC11D, 6);
        let mut index = PartialClipIndex::new(params);
        index.bootstrap([(FileId(1), clip.clone())]);
        assert!(index.matches().is_empty(), "lone clip matches nothing");

        let source = source_embedding(0x5005, 40, 20, &clip);
        index.upsert(FileId(2), source.scenes.clone());
        index.rediscover(&[FileId(2)].into_iter().collect());

        let corpus = vec![(FileId(1), clip), (FileId(2), source)];
        assert_matches_full(&index, &corpus);
        assert_eq!(index.matches().len(), 1);
        assert_eq!(index.matches()[0].clip, FileId(1));
        assert_eq!(index.matches()[0].alignment.source, FileId(2));
    }

    #[test]
    fn clip_only_burst_rediscovers_via_changed_clip_query() {
        let params = AnchorParams::default();
        let source = source_seq(0x00A1, 40);
        let mut index = PartialClipIndex::new(params);
        index.bootstrap([(FileId(1), source.clone())]);
        assert!(index.matches().is_empty());

        let clip = clip_of(&source, 12, 6, 3);
        index.upsert(FileId(2), clip.scenes.clone());
        index.rediscover(&[FileId(2)].into_iter().collect());

        let corpus = vec![(FileId(1), source), (FileId(2), clip)];
        assert_matches_full(&index, &corpus);
        assert_eq!(index.matches().len(), 1);
        assert_eq!(index.matches()[0].clip, FileId(2));
        assert_eq!(index.matches()[0].alignment.source, FileId(1));
    }

    /// 전체 장면 관계가 채택한 쌍을 crop view 관계가 다시 찾을 때(crop 해시 = 장면 해시) 그 비교를 생략해도,
    /// 어느 파일이 나중에 들어와 질의가 되든(클립 쪽·원본 쪽) 같은 쌍이 같은 방향으로 한 번만 남는다.
    #[test]
    fn crop_view_skip_keeps_one_match_in_both_query_directions() {
        let params = AnchorParams::default();
        let source = source_seq(0x0C0F, 40);
        let clip = clip_of(&source, 12, 6, 3);
        let crops = |fp: &Tier2Fingerprint| -> Vec<CropHashes> {
            fp.scenes.iter().map(|s| [s.phash, s.phash]).collect()
        };
        for clip_first in [true, false] {
            let order = if clip_first {
                [(FileId(2), &clip), (FileId(1), &source)]
            } else {
                [(FileId(1), &source), (FileId(2), &clip)]
            };
            let mut index = PartialClipIndex::new(params);
            for (id, fp) in order {
                index.upsert_with_crops(id, fp.scenes.clone(), &crops(fp));
                index.rediscover(&[id].into_iter().collect());
            }
            assert_eq!(index.matches().len(), 1, "clip_first={clip_first}");
            assert_eq!(
                index.matches()[0].clip,
                FileId(2),
                "clip_first={clip_first}"
            );
            assert_eq!(
                index.matches()[0].alignment.source,
                FileId(1),
                "clip_first={clip_first}"
            );
        }
    }

    #[test]
    fn removing_a_source_drops_its_carried_match() {
        let params = AnchorParams::default();
        let source = source_seq(0x2222, 40);
        let clip = clip_of(&source, 8, 6, 2);
        let mut index = PartialClipIndex::new(params);
        index.bootstrap([(FileId(1), source), (FileId(2), clip.clone())]);
        assert_eq!(index.matches().len(), 1);

        index.remove(FileId(1));
        index.rediscover(&BTreeSet::new());
        assert!(
            index.matches().is_empty(),
            "removing the source leaves the clip with nothing to match",
        );
        let corpus = vec![(FileId(2), clip)];
        assert_matches_full(&index, &corpus);
    }

    #[test]
    fn mutating_a_source_out_from_under_a_clip_drops_the_match() {
        let params = AnchorParams::default();
        let source = source_seq(0x3333, 40);
        let clip = clip_of(&source, 8, 6, 2);
        let mut index = PartialClipIndex::new(params);
        index.bootstrap([(FileId(1), source), (FileId(2), clip.clone())]);
        assert_eq!(index.matches().len(), 1);

        let unrelated = source_seq(0x9999, 40);
        index.upsert(FileId(1), unrelated.scenes.clone());
        index.rediscover(&[FileId(1)].into_iter().collect());
        assert!(index.matches().is_empty());
        let corpus = vec![(FileId(1), unrelated), (FileId(2), clip)];
        assert_matches_full(&index, &corpus);
    }

    #[test]
    fn both_endpoints_changed_is_deduped_not_doubled() {
        let params = AnchorParams::default();
        let source = source_seq(0x7777, 40);
        let clip = clip_of(&source, 15, 6, 2);
        let mut index = PartialClipIndex::new(params);
        index.upsert(FileId(1), source.scenes.clone());
        index.upsert(FileId(2), clip.scenes.clone());
        index.rediscover(&[FileId(1), FileId(2)].into_iter().collect());
        assert_eq!(index.matches().len(), 1, "the pair is not double-counted");
        let corpus = vec![(FileId(1), source), (FileId(2), clip)];
        assert_matches_full(&index, &corpus);
    }

    #[test]
    fn many_burst_sequence_stays_equal_to_full_plan() {
        let params = AnchorParams::default();
        let mut index = PartialClipIndex::new(params);
        let mut corpus: BTreeMap<FileId, Tier2Fingerprint> = BTreeMap::new();

        let initial = planted_corpus(12);
        for (id, fp) in &initial {
            corpus.insert(*id, fp.clone());
        }
        index.bootstrap(initial.iter().cloned());
        assert_matches_full(
            &index,
            &corpus
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect::<Vec<_>>(),
        );

        let target_clip = corpus[&FileId(10_000)].clone();
        let embed = source_embedding(0xD00D, 50, 18, &target_clip);
        corpus.insert(FileId(50_001), embed.clone());
        index.upsert(FileId(50_001), embed.scenes.clone());
        index.rediscover(&[FileId(50_001)].into_iter().collect());
        assert_matches_full(
            &index,
            &corpus
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect::<Vec<_>>(),
        );

        let noise = source_seq(0xBADD, 40);
        corpus.insert(FileId(2), noise.clone());
        index.upsert(FileId(2), noise.scenes.clone());
        index.rediscover(&[FileId(2)].into_iter().collect());
        assert_matches_full(
            &index,
            &corpus
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect::<Vec<_>>(),
        );

        corpus.remove(&FileId(10_002));
        index.remove(FileId(10_002));
        index.rediscover(&BTreeSet::new());
        assert_matches_full(
            &index,
            &corpus
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect::<Vec<_>>(),
        );

        let s3 = corpus[&FileId(4)].clone();
        let new_clip = clip_of(&s3, 5, 7, 3);
        corpus.insert(FileId(60_001), new_clip.clone());
        index.upsert(FileId(60_001), new_clip.scenes.clone());
        index.rediscover(&[FileId(60_001)].into_iter().collect());
        assert_matches_full(
            &index,
            &corpus
                .iter()
                .map(|(k, v)| (*k, v.clone()))
                .collect::<Vec<_>>(),
        );
    }

    fn seed_db(
        corpus: &[(FileId, Tier2Fingerprint)],
    ) -> (Database, Vec<(FileId, Tier2Fingerprint)>) {
        use dupesift_core::types::{Codec, NormalizedPath};
        use dupesift_db::open_in_memory;
        use dupesift_db::repo::{FilesRepo, Fingerprint, FingerprintsRepo, NewFile};
        use dupesift_fingerprint::format::{self, FORMAT_VERSION};
        use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};

        let db = open_in_memory().expect("open db");
        let mut remapped = Vec::with_capacity(corpus.len());
        for (i, (_, fp)) in corpus.iter().enumerate() {
            let path = format!("/v/{i:06}.mp4");
            let new_file = NewFile {
                path: NormalizedPath::new(&path),
                size_bytes: 1024,
                mtime_ns: 1,
                first_seen_at: 0,
                last_seen_at: 0,
                ..Default::default()
            };
            let id = FilesRepo::new(db.conn()).insert(&new_file).expect("insert");
            let t1 = Tier1Fingerprint {
                duration_ms: 60_000,
                codec: Codec::H264,
                gop: GopSignature::from_durations(&[]),
                global_phash: fp.scenes.first().map_or(0, |s| s.phash),
            };
            FingerprintsRepo::new(db.conn())
                .upsert(&Fingerprint {
                    file_id: id,
                    tier1_global: format::encode_tier1_with_crops(&t1, None).expect("encode t1"),
                    tier2_temporal: Some(format::encode_tier2(fp).expect("encode t2")),
                    format_version: u32::from(FORMAT_VERSION),
                    created_at: 0,
                })
                .expect("upsert fp");
            remapped.push((id, fp.clone()));
        }
        (db, remapped)
    }

    #[test]
    fn unmatched_changed_files_keep_scene_counts_without_clip_matches() {
        let corpus = [
            (FileId(1), source_seq(0x71, 20)),
            (FileId(2), source_seq(0x92, 23)),
        ];
        let (mut db, corpus) = seed_db(&corpus);
        let changed = corpus.iter().map(|(id, _)| *id).collect();
        let mut index = PartialClipIndex::new(AnchorParams::default());
        index.apply_change_from_db(&db, &changed).unwrap();
        assert!(index.matches().is_empty());
        index.write_to_db(&mut db, 0).unwrap();
        let expected: Vec<_> = corpus.iter().map(|(id, fp)| (*id, fp.len())).collect();
        assert_eq!(
            PartialMihRepo::new(db.conn())
                .load_all_scene_counts()
                .unwrap(),
            expected
        );
    }

    #[test]
    fn cold_paged_build_matches_full_plan_across_pages() {
        let params = AnchorParams::default();
        let (mut db, corpus) = seed_db(&planted_corpus(8));

        let mut index = PartialClipIndex::new(params);
        index
            .cold_build_paged(&mut db, 1)
            .expect("paged cold build");

        let full = plan_partial_clips(corpus.iter().cloned(), params);
        assert!(!full.matches.is_empty(), "fixture plants real matches");
        assert_eq!(
            index.matches(),
            full.matches,
            "paged cold build must equal the full plan",
        );

        assert!(
            index.is_empty(),
            "paged build retains no resident corpus scene map",
        );
        assert_eq!(
            index.last_rediscovered(),
            corpus.len(),
            "a genuine first plan searches every file",
        );
    }

    #[test]
    fn cold_paged_build_persists_postings_and_writes_groups() {
        use dupesift_db::repo::{DuplicateGroupsRepo, PartialMihRepo, TrustLevel};

        let params = AnchorParams::default();
        let (mut db, corpus) = seed_db(&planted_corpus(5));

        let mut index = PartialClipIndex::new(params);
        index
            .cold_build_paged(&mut db, 3)
            .expect("paged cold build");
        let outcome = index.write_to_db(&mut db, 0).expect("write");

        let counts = PartialMihRepo::new(db.conn())
            .load_all_scene_counts()
            .expect("counts");
        assert_eq!(counts.len(), corpus.len());

        let full = plan_partial_clips(corpus.iter().cloned(), params);
        let groups = DuplicateGroupsRepo::new(db.conn());
        let possible = (1..=512)
            .filter_map(|gid| groups.get(gid).expect("get"))
            .filter(|g| g.trust_level == TrustLevel::Possible)
            .count();
        assert_eq!(possible, full.matches.len(), "one group per planted match");
        assert_eq!(outcome.groups_created, full.matches.len());
    }

    #[test]
    fn resumed_membership_swap_preserves_pairs_on_next_addition() {
        let params = AnchorParams::default();
        let (mut db, corpus) = seed_db(&planted_corpus(2));
        let [first, _, replacement, clip] = std::array::from_fn(|i| corpus[i].0);
        let hide = |db: &Database, id: FileId, value: Option<i64>| {
            db.conn()
                .execute("UPDATE files SET deleted_at=?1 WHERE id=?2", (value, id.0))
                .unwrap();
        };
        hide(&db, replacement, Some(1));
        hide(&db, clip, Some(1));
        PartialClipIndex::new(params)
            .cold_build_paged(&mut db, 1)
            .unwrap();
        hide(&db, first, Some(1));
        hide(&db, replacement, None);
        let mut resumed = PartialClipIndex::new(params);
        resumed.cold_build_paged(&mut db, 1).unwrap();
        resumed.write_to_db(&mut db, 2).unwrap();
        hide(&db, clip, None);
        resumed
            .apply_change_from_db(&db, &BTreeSet::from([clip]))
            .unwrap();
        let full = plan_partial_clips(corpus.into_iter().filter(|(id, _)| *id != first), params);
        assert!(
            full.matches
                .iter()
                .any(|m| m.clip == clip && m.alignment.source == replacement)
        );
        assert_eq!(resumed.matches(), full.matches);
    }

    #[test]
    fn cold_build_resume_after_pass1_equals_uninterrupted() {
        use dupesift_db::repo::SystemMetadataRepo;
        let params = AnchorParams::default();
        let (mut db, corpus) = seed_db(&planted_corpus(8));
        let full = plan_partial_clips(corpus.iter().cloned(), params);
        assert!(!full.matches.is_empty(), "fixture plants real matches");

        let mut crashed = PartialClipIndex::new(params);
        crashed
            .cold_build_paged(&mut db, 1)
            .expect("interrupted build");
        assert_eq!(crashed.matches(), full.matches);
        {
            let meta = SystemMetadataRepo::new(db.conn());
            let has_ck = meta.contains(COLD_CHECKPOINT_KEY).expect("ck");
            let reconciled = meta.contains(RECONCILED_KEY).expect("mk");
            assert!(has_ck, "checkpoint left for resume");
            assert!(!reconciled, "marker not set pre-write");
        }

        let mut resumed = PartialClipIndex::new(params);
        resumed.cold_build_paged(&mut db, 1).expect("resume build");
        assert_eq!(
            resumed.matches(),
            full.matches,
            "resume after Pass-1 reproduces the uninterrupted match set",
        );
        assert!(resumed.is_empty(), "resume retains no resident corpus");
    }

    #[test]
    fn cold_build_resume_mid_pass1_equals_uninterrupted() {
        use dupesift_db::repo::{FingerprintsRepo, SystemMetadataRepo};
        let params = AnchorParams::default();
        let (mut db, corpus) = seed_db(&planted_corpus(8));
        let full = plan_partial_clips(corpus.iter().cloned(), params);

        let mut first = PartialClipIndex::new(params);
        first.cold_build_paged(&mut db, 1).expect("first build");
        let id_count = FingerprintsRepo::new(db.conn())
            .list_active_tier2_ids()
            .expect("ids")
            .len();
        SystemMetadataRepo::new(db.conn())
            .set(COLD_CHECKPOINT_KEY, &format_cold_checkpoint(0, id_count))
            .expect("rewind checkpoint");

        let mut resumed = PartialClipIndex::new(params);
        resumed.cold_build_paged(&mut db, 1).expect("resume build");
        assert_eq!(
            resumed.matches(),
            full.matches,
            "resume from a mid Pass-1 checkpoint reproduces the uninterrupted match set",
        );
    }

    #[test]
    fn cold_build_snapshot_idcount_mismatch_restarts_clean() {
        use dupesift_db::repo::SystemMetadataRepo;
        let params = AnchorParams::default();
        let (mut db, corpus) = seed_db(&planted_corpus(5));
        let full = plan_partial_clips(corpus.iter().cloned(), params);

        SystemMetadataRepo::new(db.conn())
            .set(COLD_CHECKPOINT_KEY, &format_cold_checkpoint(3, 99_999))
            .expect("stale checkpoint");

        let mut index = PartialClipIndex::new(params);
        index.cold_build_paged(&mut db, 2).expect("clean rebuild");
        assert_eq!(
            index.matches(),
            full.matches,
            "id-count mismatch restarts clean and equals the full plan",
        );
    }

    #[test]
    fn cold_build_marker_set_and_checkpoint_cleared_atomically() {
        use dupesift_db::repo::SystemMetadataRepo;
        let params = AnchorParams::default();
        let (mut db, _corpus) = seed_db(&planted_corpus(5));

        let mut index = PartialClipIndex::new(params);
        index.cold_build_paged(&mut db, 3).expect("cold build");
        {
            let meta = SystemMetadataRepo::new(db.conn());
            let has_ck = meta.contains(COLD_CHECKPOINT_KEY).expect("ck");
            let reconciled = meta.contains(RECONCILED_KEY).expect("mk");
            assert!(has_ck, "checkpoint present pre-write");
            assert!(!reconciled, "marker absent pre-write");
        }
        index.write_to_db(&mut db, 0).expect("write");
        let meta = SystemMetadataRepo::new(db.conn());
        let reconciled = meta.contains(RECONCILED_KEY).expect("mk2");
        let has_ck = meta.contains(COLD_CHECKPOINT_KEY).expect("ck2");
        assert!(reconciled, "marker set after write");
        assert!(!has_ck, "checkpoint cleared atomically with the marker");
    }

    fn seed_db_partial(
        corpus: &[(FileId, Tier2Fingerprint)],
    ) -> (Database, Vec<(FileId, Tier2Fingerprint)>) {
        use dupesift_core::types::{Codec, NormalizedPath};
        use dupesift_db::open_in_memory;
        use dupesift_db::repo::{FilesRepo, Fingerprint, FingerprintsRepo, NewFile};
        use dupesift_fingerprint::format::{self, FORMAT_VERSION};
        use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};

        let db = open_in_memory().expect("open db");
        let mut remapped = Vec::with_capacity(corpus.len());
        for (i, (_, fp)) in corpus.iter().enumerate() {
            let path = format!("/v/{i:06}.mp4");
            let new_file = NewFile {
                path: NormalizedPath::new(&path),
                size_bytes: 1024,
                mtime_ns: 1,
                first_seen_at: 0,
                last_seen_at: 0,
                ..Default::default()
            };
            let id = FilesRepo::new(db.conn()).insert(&new_file).expect("insert");
            let dummy_tier2 = Tier2Fingerprint {
                scenes: vec![scene(0, 0xDEAD_BEEF | u64::try_from(i).unwrap())],
            };
            let t1 = Tier1Fingerprint {
                duration_ms: 60_000,
                codec: Codec::H264,
                gop: GopSignature::from_durations(&[]),
                global_phash: fp.scenes.first().map_or(0, |s| s.phash),
            };
            let fp_repo = FingerprintsRepo::new(db.conn());
            fp_repo
                .upsert(&Fingerprint {
                    file_id: id,
                    tier1_global: format::encode_tier1_with_crops(&t1, None).expect("encode t1"),
                    tier2_temporal: Some(format::encode_tier2(&dummy_tier2).expect("encode t2")),
                    format_version: u32::from(FORMAT_VERSION),
                    created_at: 0,
                })
                .expect("upsert fp");
            fp_repo
                .set_partial(id, &format::encode_tier2(fp).expect("encode partial"))
                .expect("set partial");
            remapped.push((id, fp.clone()));
        }
        (db, remapped)
    }

    #[test]
    fn change_after_preload_continues_the_same_index() {
        let params = partial_clip_params();
        let (mut db, _) = seed_db_partial(&planted_corpus(6));
        let new_index = || PartialClipIndex::new_with_source(params, BlobSource::Partial);
        let mut cold = new_index();
        rebuild_partial_clip_groups_durable(&mut cold, &mut db, 1, &BTreeSet::new()).unwrap();
        PartialMihRepo::new(db.conn())
            .mark_results_current()
            .unwrap();
        let mut warm = new_index();
        assert!(warm.preload_page(&db).unwrap());
        let loaded = warm.matches();
        assert!(!loaded.is_empty());
        let changed = BTreeSet::from([loaded[0].clip]);
        let mut expected = new_index();
        expected.bootstrap_from_db(&mut db, &changed).unwrap();
        warm.bootstrap_from_db(&mut db, &changed).unwrap();
        assert_eq!(warm.matches(), expected.matches());
        assert!(!warm.preload_page(&db).unwrap());
    }

    /// A file deleted after its matches were preloaded (the delete RPC path: mark deleted, leave its
    /// groups, queue it for regroup) reaches the bootstrap through `changed`, so the warmed index
    /// ends where a fresh read of the edges would.
    #[test]
    fn delete_after_preload_matches_a_fresh_bootstrap() {
        use dupesift_db::repo::{DuplicateGroupsRepo, FilesRepo};
        let params = partial_clip_params();
        let (mut db, _) = seed_db_partial(&planted_corpus(6));
        let new_index = || PartialClipIndex::new_with_source(params, BlobSource::Partial);
        let mut cold = new_index();
        rebuild_partial_clip_groups_durable(&mut cold, &mut db, 1, &BTreeSet::new()).unwrap();
        PartialMihRepo::new(db.conn())
            .mark_results_current()
            .unwrap();
        let mut warm = new_index();
        while warm.preload_page(&db).unwrap() {}
        let victim = warm.matches()[0].alignment.source;
        db.transaction(|conn| {
            FilesRepo::new(conn).mark_deleted(victim, 2)?;
            let groups = DuplicateGroupsRepo::new(conn);
            for group in groups.find_groups_containing(victim)? {
                groups.remove_member(group.id, victim)?;
                if !groups.has_at_least_two_members(group.id)? {
                    groups.delete(group.id)?;
                }
            }
            Ok(())
        })
        .unwrap();
        let changed = BTreeSet::from([victim]);
        let mut expected = new_index();
        expected.bootstrap_from_db(&mut db, &changed).unwrap();
        warm.bootstrap_from_db(&mut db, &changed).unwrap();
        assert_eq!(warm.matches(), expected.matches());
        assert!(
            warm.matches()
                .iter()
                .all(|m| m.clip != victim && m.alignment.source != victim)
        );
    }

    #[test]
    fn partial_source_cold_build_reads_partial_not_tier2() {
        use dupesift_db::repo::FingerprintsRepo;
        let params = partial_clip_params();
        let (mut db, corpus) = seed_db_partial(&planted_corpus(6));

        let full_partial = plan_partial_clips(corpus.iter().cloned(), params);
        assert!(
            !full_partial.matches.is_empty(),
            "partial corpus plants real matches",
        );
        let tier2_corpus: Vec<(FileId, Tier2Fingerprint)> = corpus
            .iter()
            .map(|(id, _)| {
                let blob = FingerprintsRepo::new(db.conn())
                    .get_active_tier2(*id)
                    .expect("tier2")
                    .expect("tier2 present");
                (*id, format::decode_tier2(&blob).expect("decode tier2"))
            })
            .collect();
        assert!(
            plan_partial_clips(tier2_corpus.into_iter(), params)
                .matches
                .is_empty(),
            "contradictory tier2 corpus must group nothing",
        );

        let mut index = PartialClipIndex::new_with_source(params, BlobSource::Partial);
        assert_eq!(index.blob_source(), BlobSource::Partial);
        index
            .cold_build_paged(&mut db, 1)
            .expect("partial cold build");
        assert_eq!(
            index.matches(),
            full_partial.matches,
            "partial-source cold build must equal the full plan over partial_temporal",
        );
    }

    #[test]
    fn partial_source_delta_burst_reads_partial_not_tier2() {
        let params = partial_clip_params();
        let (mut db, corpus) = seed_db_partial(&planted_corpus(6));
        let full_partial = plan_partial_clips(corpus.iter().cloned(), params);
        assert!(!full_partial.matches.is_empty());

        let mut index = PartialClipIndex::new_with_source(params, BlobSource::Partial);
        index
            .bootstrap_from_db(&mut db, &BTreeSet::new())
            .expect("bootstrap");
        index.write_to_db(&mut db, 0).expect("write");

        let clip_id = corpus
            .iter()
            .map(|(id, _)| *id)
            .find(|id| full_partial.matches.iter().any(|m| m.clip == *id))
            .expect("a planted clip id");
        let changed: BTreeSet<FileId> = [clip_id].into_iter().collect();
        index
            .apply_change_from_db(&db, &changed)
            .expect("delta burst");
        assert_eq!(
            index.matches(),
            full_partial.matches,
            "partial-source delta burst must equal the full plan over partial_temporal",
        );
    }

    #[test]
    fn discover_for_offset_sign_correct_in_both_orientations() {
        let params = AnchorParams::default();
        let clip = source_seq(0xC11D, 6);
        let source = source_embedding(0x5005, 40, 20, &clip);
        let expected_offset = 20_000i64;

        let mut via_clip = PartialClipIndex::new(params);
        via_clip.upsert(FileId(1), clip.scenes.clone());
        via_clip.upsert(FileId(2), source.scenes.clone());
        via_clip.rediscover(&[FileId(1)].into_iter().collect());
        let m_clip = via_clip.matches();

        let mut via_source = PartialClipIndex::new(params);
        via_source.upsert(FileId(1), clip.scenes.clone());
        via_source.upsert(FileId(2), source.scenes.clone());
        via_source.rediscover(&[FileId(2)].into_iter().collect());
        let m_source = via_source.matches();

        assert_eq!(
            m_clip, m_source,
            "both orientations must yield the identical ClipMatch set (offset sign)",
        );
        assert_eq!(m_clip.len(), 1, "exactly the embedded clip⊂source pair");
        assert_eq!(m_clip[0].clip, FileId(1));
        assert_eq!(m_clip[0].alignment.source, FileId(2));
        assert_eq!(
            m_clip[0].alignment.source_offset, expected_offset,
            "source-frame offset is +20_000 ms in both orientations",
        );
    }

    #[allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
    fn jittered_corpus(pairs: usize) -> Vec<(FileId, Tier2Fingerprint)> {
        let mut corpus = Vec::new();
        for s in 0..pairs {
            let su = u64::try_from(s).unwrap();
            let mut content = 0x71D5_0000 + su;
            let mut src_ts_st = 0x5151_0000 + su;
            let mut ts: u64 = 0;
            let mut src_scenes = Vec::new();
            let mut src_hashes = Vec::new();
            for _ in 0..30 {
                let h = splitmix64(&mut content) | 1;
                src_hashes.push(h);
                src_scenes.push(scene(ts, h));
                let jit = (splitmix64(&mut src_ts_st) % 401) as i64 - 200;
                ts = u64::try_from((ts as i64) + 2500 + jit).unwrap();
            }
            let mut clip_ts_st = 0x9999_0000 + su;
            let mut clip_ts: u64 = 0;
            let mut clip_scenes = Vec::new();
            for k in 0..8usize {
                clip_scenes.push(scene(clip_ts, flip_low_bits(src_hashes[8 + k], 3)));
                let jit = (splitmix64(&mut clip_ts_st) % 401) as i64 - 200;
                clip_ts = u64::try_from((clip_ts as i64) + 2500 + jit).unwrap();
            }
            let src_id = FileId(i64::try_from(s).unwrap() * 2 + 1);
            let clip_id = FileId(i64::try_from(s).unwrap() * 2 + 2);
            corpus.push((src_id, Tier2Fingerprint { scenes: src_scenes }));
            corpus.push((
                clip_id,
                Tier2Fingerprint {
                    scenes: clip_scenes,
                },
            ));
        }
        corpus
    }

    #[test]
    fn durable_equals_in_memory_on_jittered_native_idr_corpus() {
        let params = AnchorParams::default();
        let (mut db, corpus) = seed_db(&jittered_corpus(4));

        let in_memory = plan_partial_clips(corpus.iter().cloned(), params);
        assert!(
            !in_memory.matches.is_empty(),
            "jittered fixture must plant real matches (else the lock is vacuous)",
        );

        let mut index = PartialClipIndex::new(params);
        index
            .bootstrap_from_db(&mut db, &BTreeSet::new())
            .expect("cold build over jittered corpus");
        assert_eq!(
            index.matches(),
            in_memory.matches,
            "durable (discover_delta_db) must equal in-memory plan on a jittered \
             native-IDR corpus",
        );
    }

    #[test]
    fn flat_checkerboard_scenes_do_not_produce_false_matches() {
        assert!(is_uninformative_phash(0));
        assert!(!is_uninformative_phash(0x1234_5678_9abc_def0));

        let params = partial_clip_params();
        let mut prep = PartialClipIndex::new_direct(params, BlobSource::Partial);

        let scenes_a: Vec<_> = (0..50)
            .map(|i| SceneHash {
                timestamp_ms: i * 2000,
                phash: if i % 15 == 0 {
                    0x9bc9_6426_f699_9991
                } else {
                    0
                },
            })
            .collect();
        let crops_a = vec![[0; 2]; 50];
        let mirrors_a = vec![[0; 3]; 50];

        let scenes_b: Vec<_> = (0..60)
            .map(|i| SceneHash {
                timestamp_ms: i * 2000,
                phash: if i % 12 == 0 {
                    0x9999_6666_6699_9999
                } else {
                    0
                },
            })
            .collect();
        let crops_b = vec![[0; 2]; 60];
        let mirrors_b = vec![[0; 3]; 60];

        prep.upsert_with_views(FileId(1), scenes_a, &crops_a, &mirrors_a);
        prep.upsert_with_views(FileId(2), scenes_b, &crops_b, &mirrors_b);

        let searches = BTreeMap::from([
            (FileId(1), BTreeSet::from([FileId(2)])),
            (FileId(2), BTreeSet::from([FileId(1)])),
        ]);
        let found = prep.discover_pairs(&searches, None);
        for (_, matches, _, _) in found {
            assert!(
                matches.is_empty(),
                "flat checkerboard frames must not match"
            );
        }
    }
}
