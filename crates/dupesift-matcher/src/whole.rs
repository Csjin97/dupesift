use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use dupesift_core::Result;
use dupesift_core::types::FileId;
use dupesift_db::Database;
use dupesift_db::repo::{
    DuplicateGroupsRepo, FingerprintsRepo, SimilarityEdge, SimilarityEdgesRepo, SystemMetadataRepo,
    TrustLevel, WholeIndexRepo,
};
use dupesift_fingerprint::format::decode_tier2_with_views;
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
use dupesift_fingerprint::{CROP_PERCENTS, CropHashes, temporal_flow_similarity_scenes};
use rayon::prelude::*;

use crate::candidate::{CandidateSet, CandidateUnion, Route, RouteCaps};
use crate::partial::{
    AnchorParams, Posting, VOTE_BUCKET_MS, ms_to_i64, spanned_buckets, verify_alignment,
    view_scenes,
};

const BANDS: u32 = AnchorParams::DEFAULT_BANDS;

const WHOLE_INDEX_PARAMS_KEY: &str = "whole_file_index_params_v1";

// 8: 후보 색인을 저장하지 않고 매칭 때마다 메모리에서 만든다(DB v042). 이전 DB는 한 번 전체 재매칭한다.
// 9: 긴 파일(정보 있는 장면 274개 이상)도 간격 표본 장면의 가운데 영역 view 키를 남긴다. 한 번 전체 재매칭해
// 그동안 증분에서 놓친 크롭·미러 크롭 사본을 찾는다.
/// Version of the durable whole-file index and match acceptance rules.
/// v12 protects matching visual traces with replacement soundtracks.
const WHOLE_INDEX_ALGORITHM_VERSION: u32 = 12;

/// 표본 키 posting 하나: 파일의 장면 `scene_index`가 `(band, band_value)` 키를 가진다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WholeBandPosting {
    band: u8,
    band_value: u64,
    file_id: FileId,
    scene_index: usize,
}

/// 질의 키 하나: 질의 파일의 장면 `query_scene_index`가 찾는 `(band, band_value)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WholeQueryKey {
    query_scene_index: usize,
    band: u8,
    band_value: u64,
}

const WHOLE_INDEX_VIDEO_BUDGET: usize = 96 * 1024;

const ESTIMATED_POSTING_BYTES: usize = 24;
const WHOLE_INCREMENTAL_FULL_SCAN_RATIO: usize = 5;

/// 파일 하나를 표본 키 색인에 넣을 때 쓰는 장면 수 상한. 통째 사본은 장면 대부분을 공유하므로 일정 간격으로 고른
/// 장면 키로도 후보가 된다. 판정은 전체 지문으로 검증한다.
const MAX_INDEXED_SCENES: usize = 200;

const MIN_SHARED_POSTINGS: usize = 2;

const MIN_VERIFY_SCENES: usize = 2;

#[derive(Debug, Clone, Copy)]
pub struct WholeFileParams {
    pub scene_ratio_min: f64,
    pub span_coverage_min: f64,
    pub density_floor: f64,
    pub max_distance: u32,
    /// Covered time skips gaps where more than this many informative scenes miss in a row, so a
    /// shared opening and ending plus a few coincidental scenes (other episodes of a series) cannot
    /// span the whole file. Looser than partial clips (5): whole copies of edited footage match
    /// sparsely (VCSL games pairs needed up to 20; 5 lost 2 of 118 pairs, 20 kept all with 0 false
    /// positives on normal, hard, VCSL), while coincidental matches between episodes are minutes apart.
    pub max_missed_scenes: usize,
}

impl Default for WholeFileParams {
    fn default() -> Self {
        Self {
            scene_ratio_min: 0.80,
            span_coverage_min: 0.80,
            density_floor: 0.15,
            max_distance: AnchorParams::DEFAULT_MAX_DISTANCE,
            max_missed_scenes: 20,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WholeFileCandidate {
    pub a: FileId,
    pub b: FileId,
    pub scene_count_a: usize,
    pub scene_count_b: usize,
    pub scene_ratio: f64,
    pub span_coverage_a: f64,
    pub span_coverage_b: f64,
    pub coverage_ab: f64,
    pub coverage_ba: f64,
    pub offset_ab_ms: i64,
    pub offset_ba_ms: i64,
    pub offset_consistency_ab: f64,
    pub offset_consistency_ba: f64,
    pub passes_gate: bool,
}

#[must_use]
pub fn scan_whole_file_candidates(
    corpus: &[(FileId, Tier2Fingerprint)],
    params: WholeFileParams,
) -> Vec<WholeFileCandidate> {
    scan_whole_file_candidates_fused_with_chunk(corpus, params, DEFAULT_FUSION_CHUNK)
}

#[cfg(test)]
fn scan_whole_file_pairs(
    corpus: &[(FileId, Tier2Fingerprint)],
    pairs: &BTreeSet<(FileId, FileId)>,
    params: WholeFileParams,
) -> Vec<WholeFileCandidate> {
    let index = BandIndex::build(corpus, build_verify_params(params));
    scan_whole_file_pairs_with(&index, pairs, params)
}

/// `scan_whole_file_pairs`와 같고 이미 만든 색인을 쓴다. 제품 증분은 `scan_whole_file_pairs_direct`를 쓰고, 이것은 그 동등성 기준이다.
#[cfg(test)]
fn scan_whole_file_pairs_with(
    index: &BandIndex<'_>,
    pairs: &BTreeSet<(FileId, FileId)>,
    params: WholeFileParams,
) -> Vec<WholeFileCandidate> {
    let verify_params = build_verify_params(params);
    let query_side = query_sides(pairs);
    let outer_files: Vec<_> = query_side
        .values()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut candidates: Vec<_> = outer_files
        .par_chunks(DEFAULT_FUSION_CHUNK.max(1))
        .map(|chunk| {
            let mut votes = HashMap::new();
            accumulate_chunk_votes(index, chunk, &mut votes, |outer, pair| {
                query_side.get(&pair) == Some(&outer)
            });
            votes
                .into_iter()
                .filter_map(|((a, b), pair_votes)| {
                    finalize_fused_pair(index, a, b, &pair_votes, params, verify_params)
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .into_iter()
        .flatten()
        .collect();
    // 질의한 쪽과 무관하게 전체 스캔과 같은 순서(쌍 순서)로 돌려준다.
    candidates.sort_unstable_by_key(|c| (c.a, c.b));
    candidates
}

/// 쌍마다 색인을 질의할 쪽: 쌍에 더 많이 나오는 파일(같으면 작은 id). 증분 재매칭에서는 바뀐 파일이
/// 모든 쌍에 들어 있어 그 파일만 질의한다. 투표는 두 파일의 장면 쌍에서 대칭이라 어느 쪽에서 세도 같다.
/// 작은 id 쪽에서만 질의하면 새 파일(가장 큰 id) 하나에도 나머지 파일이 모두 전체 색인을 훑었다
/// (파일 수 n에 대해 O(n²)).
#[cfg(test)]
fn query_sides(pairs: &BTreeSet<(FileId, FileId)>) -> HashMap<(FileId, FileId), FileId> {
    let mut count: HashMap<FileId, usize> = HashMap::new();
    for &(a, b) in pairs {
        *count.entry(a).or_default() += 1;
        *count.entry(b).or_default() += 1;
    }
    pairs
        .iter()
        .map(|&(a, b)| ((a, b), if count[&b] > count[&a] { b } else { a }))
        .collect()
}

const DEFAULT_FUSION_CHUNK: usize = 8;

#[cfg(test)]
fn scan_whole_file_candidates_legacy(
    corpus: &[(FileId, Tier2Fingerprint)],
    params: WholeFileParams,
) -> Vec<WholeFileCandidate> {
    let verify_params = build_verify_params(params);
    let index = BandIndex::build(corpus, verify_params);

    let mut pairs: BTreeSet<(FileId, FileId)> = BTreeSet::new();
    for (file_id, fp) in corpus {
        for partner in index.partners(&fp.scenes, *file_id) {
            let pair = if *file_id < partner {
                (*file_id, partner)
            } else {
                (partner, *file_id)
            };
            pairs.insert(pair);
        }
    }

    pairs
        .into_iter()
        .filter_map(|(a, b)| analyze_pair(&index, a, b, params, verify_params))
        .collect()
}

fn scan_whole_file_candidates_fused_with_chunk(
    corpus: &[(FileId, Tier2Fingerprint)],
    params: WholeFileParams,
    chunk_size: usize,
) -> Vec<WholeFileCandidate> {
    let index = BandIndex::build(corpus, build_verify_params(params));
    scan_whole_file_candidates_with(&index, params, chunk_size)
}

/// `scan_whole_file_candidates`와 같고 이미 만든 색인을 쓴다(처음 검사에서 크롭 스캔과 색인을 공유).
fn scan_whole_file_candidates_with(
    index: &BandIndex<'_>,
    params: WholeFileParams,
    chunk_size: usize,
) -> Vec<WholeFileCandidate> {
    let verify_params = build_verify_params(params);
    let chunk_size = chunk_size.max(1);

    let outer_order: Vec<FileId> = index.sources.keys().copied().collect();

    // Each chunk owns a disjoint set of pairs (a pair is only ever recorded
    // from the chunk containing its smaller FileId), so chunks are safe to
    // process in parallel. Collecting into a Vec<Vec<_>> before flattening
    // preserves the exact same chunk order as the sequential version, so
    // results stay byte-for-byte deterministic regardless of which worker
    // thread finishes first.
    outer_order
        .par_chunks(chunk_size)
        .map(|chunk| {
            let mut pair_votes: HashMap<(FileId, FileId), FusedVotes> = HashMap::new();
            accumulate_chunk_votes(index, chunk, &mut pair_votes, |outer, (a, _)| a == outer);
            let mut ordered_votes: Vec<_> = pair_votes.into_iter().collect();
            ordered_votes.sort_unstable_by_key(|(pair, _)| *pair);
            ordered_votes
                .into_iter()
                .filter_map(|((a, b), votes)| {
                    finalize_fused_pair(index, a, b, &votes, params, verify_params)
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .into_iter()
        .flatten()
        .collect()
}

fn build_verify_params(params: WholeFileParams) -> AnchorParams {
    AnchorParams::new(BANDS, params.max_distance.min(64), 0, MIN_VERIFY_SCENES)
        .expect("BANDS divides 64, distance <= 64, coverage 0 <= 1000")
        .with_max_missed_scenes(params.max_missed_scenes)
}

struct BandIndex<'a> {
    params: AnchorParams,
    /// 키 순서로 정렬한 posting(같은 키 안에서는 파일·장면을 넣은 순서). 키마다 작은 Vec을 두면 키 140만 개
    /// (1,120개)를 할당하느라 색인 구성이 약 1.7초 걸렸다.
    postings: Vec<Posting>,
    ranges: HashMap<(u8, u64), (u32, u32)>,
    sources: BTreeMap<FileId, &'a [SceneHash]>,
}

impl<'a> BandIndex<'a> {
    fn build(corpus: &'a [(FileId, Tier2Fingerprint)], params: AnchorParams) -> Self {
        let started = std::time::Instant::now();
        let mut keyed: Vec<((u8, u64), Posting)> = corpus
            .par_iter()
            .flat_map_iter(|(file_id, fp)| {
                let mut out = Vec::new();
                for (scene_index, scene) in fp.scenes.iter().enumerate() {
                    if scene.phash == 0 {
                        continue;
                    }
                    let posting = Posting {
                        file_id: *file_id,
                        scene_index,
                    };
                    for_each_durable_key(params, scene.phash, |band, value| {
                        out.push(((band, value), posting));
                    });
                }
                out
            })
            .collect();
        // 안정 정렬이라 같은 키 안의 순서는 넣은 순서(파일 → 장면)로 남는다.
        keyed.par_sort_by_key(|(key, _)| *key);
        let mut ranges = HashMap::new();
        let mut start = 0usize;
        while start < keyed.len() {
            let key = keyed[start].0;
            let end = start + keyed[start..].partition_point(|(k, _)| *k == key);
            ranges.insert(
                key,
                (
                    u32::try_from(start).unwrap_or(u32::MAX),
                    u32::try_from(end).unwrap_or(u32::MAX),
                ),
            );
            start = end;
        }
        let postings: Vec<Posting> = keyed.into_iter().map(|(_, posting)| posting).collect();
        let sources: BTreeMap<FileId, &'a [SceneHash]> = corpus
            .iter()
            .map(|(file_id, fp)| (*file_id, fp.scenes.as_slice()))
            .collect();
        tracing::debug!(
            stage = "whole_band_index",
            files = corpus.len(),
            keys = ranges.len(),
            build_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "whole-file band index built",
        );
        Self {
            params,
            postings,
            ranges,
            sources,
        }
    }

    /// 키 하나의 posting(넣은 순서).
    fn bucket(&self, band: u8, value: u64) -> Option<&[Posting]> {
        self.ranges
            .get(&(band, value))
            .map(|&(start, end)| &self.postings[start as usize..end as usize])
    }

    #[cfg(test)]
    fn partners(&self, clip: &[SceneHash], exclude: FileId) -> std::collections::BTreeSet<FileId> {
        let mut set = std::collections::BTreeSet::new();
        for cs in clip {
            if cs.phash == 0 {
                continue;
            }
            for_each_durable_key(self.params, cs.phash, |band, value| {
                if let Some(list) = self.bucket(band, value) {
                    for posting in list {
                        if posting.file_id != exclude {
                            set.insert(posting.file_id);
                        }
                    }
                }
            });
        }
        set
    }
}

/// 색인 키가 같은 장면 중 실제 거리가 먼 것은 판정 검증에서도 맞지 않으므로 투표하지 않는다. 띠가
/// 8비트라 무관한 장면 쌍도 약 3%가 키를 공유해, 거르지 않으면 표가 파일 수 제곱으로 쌓였다.
fn within_distance(params: AnchorParams, a: u64, b: u64) -> bool {
    (a ^ b).count_ones() <= params.max_distance()
}

pub(crate) fn for_each_band(params: AnchorParams, phash: u64, f: impl FnMut(u8, u64)) {
    crate::for_each_lsh_band(params.bands(), params.band_bits(), phash, f);
}

/// 표본 키 색인의 키: 64비트 중 정해진 24비트만 남긴 값, 표 5개. 통째 사본은 장면 수백 개를 공유하므로 장면
/// 쌍마다 빠짐없이 찾을 필요가 없고, 우연한 적중을 거의 없애는 쪽이 중요하다. 띠 쌍 키(16비트, 28개)는
/// 장면 수백 개짜리 파일끼리 우연한 적중이 쌍마다 수백 개 쌓여 거의 모든 파일이 증분 후보가 됐다.
/// 표 5개 중 하나라도 키를 공유할 확률은 거리 2·4·6 장면 쌍에서 약 0.91·0.54·0.23(비트가 독립이라는 가정의
/// 추정)이고, 무관한 장면 쌍은 표마다 2^-24다. 메모리 전체 스캔은 빠짐없는 띠 쌍 키를 그대로 쓴다.
const SAMPLED_KEY_MASKS: [u64; 5] = [
    0x904c_6415_f293_2181,
    0x20a3_98a8_0c64_9c6c,
    0xcf30_0742_0d0c_461a,
    0x5558_5202_202a_e947,
    0x0206_a975_d2d0_12b0,
];

/// `gather_bits(·, SAMPLED_KEY_MASKS[t])`의 바이트별 조회표. 키 하나에 바이트 8번 조회로 끝난다(비트별 반복은
/// 마스크 비트 24개를 돌았다).
fn sampled_key_tables() -> &'static [[[u32; 256]; 8]] {
    static TABLES: std::sync::OnceLock<Vec<[[u32; 256]; 8]>> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| {
        let mut out = vec![[[0u32; 256]; 8]; SAMPLED_KEY_MASKS.len()];
        for (rows, &mask) in out.iter_mut().zip(&SAMPLED_KEY_MASKS) {
            for (byte, row) in rows.iter_mut().enumerate() {
                for (v, slot) in row.iter_mut().enumerate() {
                    let gathered = gather_bits((v as u64) << (8 * byte), mask);
                    *slot = u32::try_from(gathered).unwrap_or(u32::MAX);
                }
            }
        }
        out
    })
}

fn for_each_sampled_key(phash: u64, mut f: impl FnMut(u8, u64)) {
    let bytes = phash.to_le_bytes();
    for (table, lut) in sampled_key_tables().iter().enumerate() {
        let value = bytes
            .iter()
            .zip(lut)
            .fold(0u32, |acc, (&b, row)| acc | row[usize::from(b)]);
        f(u8::try_from(table).unwrap_or(u8::MAX), u64::from(value));
    }
}

/// `mask`의 비트 자리만 낮은 쪽부터 모아 붙인다(24비트 값). 그대로 `phash & mask`를 쓰면 키가 64비트 범위로
/// 흩어져 DB 행 키가 커지고 B-tree가 성겨진다.
fn gather_bits(value: u64, mut mask: u64) -> u64 {
    let mut out = 0u64;
    let mut bit = 0u32;
    while mask != 0 {
        let lowest = mask & mask.wrapping_neg();
        if value & lowest != 0 {
            out |= 1 << bit;
        }
        bit += 1;
        mask ^= lowest;
    }
    out
}

fn for_each_durable_key(params: AnchorParams, phash: u64, mut f: impl FnMut(u8, u64)) {
    if params.bands() < 2 || params.max_distance() > params.bands().saturating_sub(2) {
        for_each_band(params, phash, f);
        return;
    }

    let bits = params.band_bits();
    let mask = (1u64 << bits) - 1;
    let values: Vec<_> = (0..params.bands())
        .map(|band| (phash >> (bits * band)) & mask)
        .collect();
    let mut key_id = 0u8;
    for left in 0..values.len() {
        for right in left + 1..values.len() {
            f(key_id, values[left] | (values[right] << bits));
            key_id = key_id.saturating_add(1);
        }
    }
}

fn whole_index_params_fingerprint(params: WholeFileParams) -> String {
    format!(
        "v{}:bands={}:ratio={:016x}:span={:016x}:density={:016x}:distance={}:miss={}",
        WHOLE_INDEX_ALGORITHM_VERSION,
        BANDS,
        params.scene_ratio_min.to_bits(),
        params.span_coverage_min.to_bits(),
        params.density_floor.to_bits(),
        params.max_distance,
        params.max_missed_scenes,
    )
}

/// 전체 장면 키와 가운데 영역 view 장면 키(밴드 번호 `CROP_BAND_BASE`부터). view 키 덕분에 증분 재매칭에서
/// 나중에 들어온 크롭 사본의 전체 장면이 이미 색인된 원본의 가운데 영역과 만난다. 정보 있는 장면은
/// `MAX_INDEXED_SCENES` 안으로 먼저 간격을 두고 골라(`whole_postings_within_budget`의 첫 간격과 같은 장면)
/// 버릴 장면의 posting을 만들지 않는다.
fn whole_band_postings(
    file_id: FileId,
    scenes: &[SceneHash],
    crops: &[CropHashes],
    max_distance: u32,
) -> Vec<WholeBandPosting> {
    let _ = max_distance;
    let views = 1 + if crops.len() == scenes.len() {
        CROP_PERCENTS.len()
    } else {
        0
    };
    let stride = informative_count(scenes)
        .div_ceil(MAX_INDEXED_SCENES)
        .max(1);
    let mut postings = Vec::with_capacity(
        scenes
            .len()
            .min(MAX_INDEXED_SCENES)
            .saturating_mul(SAMPLED_KEY_MASKS.len())
            .saturating_mul(views),
    );
    let informative = scenes
        .iter()
        .enumerate()
        .filter(|(_, scene)| scene.phash != 0)
        .step_by(stride);
    for (scene_index, scene) in informative {
        for_each_sampled_key(scene.phash, |band, band_value| {
            postings.push(WholeBandPosting {
                band,
                band_value,
                file_id,
                scene_index,
            });
        });
        if views == 1 {
            continue;
        }
        for (view, &hash) in crops[scene_index].iter().enumerate() {
            // 가운데가 고른 장면은 view 해시가 0이다. 0은 모든 파일이 공유하는 값이라 넣지 않는다.
            if hash == 0 {
                continue;
            }
            for_each_sampled_key(hash, |band, band_value| {
                postings.push(WholeBandPosting {
                    band: crop_band(view, band),
                    band_value,
                    file_id,
                    scene_index,
                });
            });
        }
    }
    postings
}

/// 크롭 view 키 밴드 번호 시작. 전체 장면 키 번호(최대 28)와 겹치지 않는다.
const CROP_BAND_BASE: u8 = 64;
const CROP_BAND_STRIDE: u8 = 32;

fn crop_band(view: usize, band: u8) -> u8 {
    let view = u8::try_from(view).unwrap_or(u8::MAX);
    CROP_BAND_BASE
        .saturating_add(view.saturating_mul(CROP_BAND_STRIDE))
        .saturating_add(band)
}

/// 표본 키 색인에 넣을 posting과 색인한 장면 수. 장면을 `MAX_INDEXED_SCENES` 안으로 일정 간격으로 고르고,
/// 그래도 예산을 넘으면 가운데 영역 view 키를 빼고, 그래도 넘으면 간격을 넓힌다(통째로 빼서 모든 파일과
/// 비교하던 fallback 대신). view 키를 장면 선택보다 먼저 빼면 긴 원본(장면 274개 이상)의 view 키가 모두
/// 사라져 나중에 들어온 크롭·미러 크롭 사본이 증분에서 후보가 되지 못했다. 통째 사본은 장면 대부분을
/// 공유하므로 일부 장면 키로도 후보가 되고, 판정은 전체 지문으로 검증한다. 장면 수는 후보 밀도
/// 기준(`required_pairs`)에 쓰이므로 색인한 장면 수를 돌려준다.
fn whole_postings_within_budget(postings: Vec<WholeBandPosting>) -> (Vec<WholeBandPosting>, usize) {
    let cap = WHOLE_INDEX_VIDEO_BUDGET / ESTIMATED_POSTING_BYTES;
    let scenes: Vec<usize> = postings
        .iter()
        .map(|p| p.scene_index)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    // 이미 두 상한 안이면(`whole_band_postings`가 장면을 골라 둔 보통의 경우) 그대로 쓴다.
    if scenes.len() <= MAX_INDEXED_SCENES && postings.len() <= cap {
        return (postings, scenes.len());
    }
    // 장면 수 상한과 posting 예산을 모두 지키는 가장 작은 간격으로 장면을 고른다.
    let mut stride = scenes.len().div_ceil(MAX_INDEXED_SCENES).max(1);
    loop {
        let kept_scenes: BTreeSet<usize> = scenes.iter().copied().step_by(stride).collect();
        let mut kept: Vec<_> = postings
            .iter()
            .filter(|p| kept_scenes.contains(&p.scene_index))
            .copied()
            .collect();
        if kept.len() > cap {
            kept.retain(|p| p.band < CROP_BAND_BASE);
        }
        if kept.len() <= cap || stride >= scenes.len() {
            return (kept, kept_scenes.len());
        }
        stride += 1;
    }
}

/// 증분 후보 키: 전체 장면 → 전체·view 키(상대가 이 파일을 잘라 낸 원본이거나 같은 영상),
/// 가운데 영역 view 장면 → 전체 키(이 파일이 상대를 잘라 낸 원본).
fn for_each_whole_query_key(
    scenes: &[SceneHash],
    crops: &[CropHashes],
    max_distance: u32,
    mut f: impl FnMut(usize, u8, u64),
) {
    let _ = max_distance;
    let with_crops = crops.len() == scenes.len();
    for (query_scene_index, scene) in scenes.iter().enumerate() {
        if scene.phash == 0 {
            continue;
        }
        for_each_sampled_key(scene.phash, |band, band_value| {
            f(query_scene_index, band, band_value);
            // 상대가 이 파일의 원본이면 상대의 view 키에 맞는다. 이 파일에 view 해시가 없어도 묻는다.
            for view in 0..CROP_PERCENTS.len() {
                f(query_scene_index, crop_band(view, band), band_value);
            }
        });
        if with_crops {
            for &hash in &crops[query_scene_index] {
                if hash != 0 {
                    for_each_sampled_key(hash, |band, band_value| {
                        f(query_scene_index, band, band_value);
                    });
                }
            }
        }
    }
}

fn whole_query_keys(
    scenes: &[SceneHash],
    crops: &[CropHashes],
    max_distance: u32,
) -> Vec<WholeQueryKey> {
    let mut keys = Vec::with_capacity(scenes.len().saturating_mul(SAMPLED_KEY_MASKS.len()));
    for_each_whole_query_key(
        scenes,
        crops,
        max_distance,
        |query_scene_index, band, band_value| {
            keys.push(WholeQueryKey {
                query_scene_index,
                band,
                band_value,
            });
        },
    );
    keys
}

#[cfg(test)]
#[allow(clippy::similar_names)]
fn analyze_pair(
    index: &BandIndex<'_>,
    a: FileId,
    b: FileId,
    params: WholeFileParams,
    verify_params: AnchorParams,
) -> Option<WholeFileCandidate> {
    let a_scenes = *index.sources.get(&a)?;
    let b_scenes = *index.sources.get(&b)?;

    let (offset_ab_ms, offset_consistency_ab, votes_ab) =
        dominant_offset(index, a_scenes, b, b_scenes);
    if votes_ab < MIN_SHARED_POSTINGS {
        return None;
    }
    let (offset_ba_ms, offset_consistency_ba, _votes_ba) =
        dominant_offset(index, b_scenes, a, a_scenes);

    Some(build_candidate(
        a,
        a_scenes,
        b,
        b_scenes,
        offset_ab_ms,
        offset_consistency_ab,
        offset_ba_ms,
        offset_consistency_ba,
        params,
        verify_params,
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_candidate(
    a: FileId,
    a_scenes: &[SceneHash],
    b: FileId,
    b_scenes: &[SceneHash],
    offset_ab_ms: i64,
    offset_consistency_ab: f64,
    offset_ba_ms: i64,
    offset_consistency_ba: f64,
    params: WholeFileParams,
    verify_params: AnchorParams,
) -> WholeFileCandidate {
    let align_ab = verify_alignment(a_scenes, b, b_scenes, offset_ab_ms, verify_params);
    let align_ba = verify_alignment(b_scenes, a, a_scenes, offset_ba_ms, verify_params);
    // 가운데가 빈 정렬(인트로·아웃로만 일치하는 서로 다른 회차)은 덮은 범위를 0으로 본다. 그 밖에는 연속으로
    // 놓친 장면이 `max_missed_scenes`개 이하인 구간만 덮은 범위로 센다(중간의 우연한 일치 몇 개가 빈 구간을
    // 쪼개도 인트로·아웃로만으로는 범위가 차지 않는다).
    let solid_span = |al: &crate::partial::ClipAlignment, scenes: &[SceneHash]| {
        if crate::partial::is_hollow(al, crate::partial::mean_sample_spacing_ms(scenes)) {
            0
        } else {
            al.clip_dense_ms.min(span_ms(al))
        }
    };
    let (span_a, matched_ab) =
        align_ab.map_or((0, 0), |al| (solid_span(&al, a_scenes), al.matched_scenes));
    let (span_b, matched_ba) =
        align_ba.map_or((0, 0), |al| (solid_span(&al, b_scenes), al.matched_scenes));

    let scene_count_a = informative_count(a_scenes);
    let scene_count_b = informative_count(b_scenes);
    let scene_ratio = ratio_usize(
        scene_count_a.min(scene_count_b),
        scene_count_a.max(scene_count_b),
    );
    let span_coverage_a = ratio_u64(span_a, duration_ms(a_scenes));
    let span_coverage_b = ratio_u64(span_b, duration_ms(b_scenes));
    let coverage_ab = ratio_usize(matched_ab, scene_count_a);
    let coverage_ba = ratio_usize(matched_ba, scene_count_b);

    let passes_gate = whole_file_gate(
        scene_ratio,
        span_coverage_a,
        span_coverage_b,
        coverage_ab,
        coverage_ba,
        params,
    );
    let boundary_margin = 0.10;
    // 판정과 무관한 비교용 점수라 단계 시간 로그(DEBUG)와 섞이지 않게 TRACE에서만 계산한다.
    if tracing::enabled!(tracing::Level::TRACE)
        && ((scene_ratio - params.scene_ratio_min).abs() <= boundary_margin
            || (coverage_ab.min(coverage_ba) - params.density_floor).abs() <= boundary_margin)
    {
        let flow_similarity = temporal_flow_similarity_scenes(a_scenes, b_scenes);
        tracing::trace!(
            stage = "whole_temporal_flow_shadow",
            file_a = a.0,
            file_b = b.0,
            flow_similarity,
            passes_gate,
            "borderline whole-file candidate temporal-flow shadow score",
        );
    }

    WholeFileCandidate {
        a,
        b,
        scene_count_a,
        scene_count_b,
        scene_ratio,
        span_coverage_a,
        span_coverage_b,
        coverage_ab,
        coverage_ba,
        offset_ab_ms,
        offset_ba_ms,
        offset_consistency_ab,
        offset_consistency_ba,
        passes_gate,
    }
}

#[cfg(test)]
fn dominant_offset(
    index: &BandIndex<'_>,
    clip: &[SceneHash],
    source_id: FileId,
    source_scenes: &[SceneHash],
) -> (i64, f64, usize) {
    let mut votes: BTreeMap<i64, usize> = BTreeMap::new();
    let mut total = 0usize;
    for cs in clip {
        if cs.phash == 0 {
            continue;
        }
        let clip_ts = ms_to_i64(cs.timestamp_ms);
        let mut seen: BTreeSet<usize> = BTreeSet::new();
        for_each_durable_key(index.params, cs.phash, |band, value| {
            if let Some(list) = index.bucket(band, value) {
                for posting in list {
                    if posting.file_id == source_id {
                        seen.insert(posting.scene_index);
                    }
                }
            }
        });
        for &j in &seen {
            let Some(src) = source_scenes.get(j) else {
                continue;
            };
            if !within_distance(index.params, cs.phash, src.phash) {
                continue;
            }
            let offset = ms_to_i64(src.timestamp_ms) - clip_ts;
            total += 1;
            for bucket in spanned_buckets(offset) {
                *votes.entry(bucket).or_default() += 1;
            }
        }
    }
    let (bucket, top) = median_max_bucket(&votes);
    (
        bucket.saturating_mul(VOTE_BUCKET_MS),
        consistency(top, total),
        total,
    )
}

#[cfg(test)]
fn median_max_bucket(votes: &BTreeMap<i64, usize>) -> (i64, usize) {
    let Some(max) = votes.values().copied().max() else {
        return (0, 0);
    };
    let tied: Vec<i64> = votes
        .iter()
        .filter(|&(_, &v)| v == max)
        .map(|(&k, _)| k)
        .collect();
    (tied[tied.len() / 2], max)
}

#[derive(Debug, Default)]
struct FusedVotes {
    hist_ab: HashMap<i16, u16>,
    hist_ba: HashMap<i16, u16>,
    total: usize,
}

fn add_vote(hist: &mut HashMap<i16, u16>, bucket: i64) {
    let clamped = i16::try_from(bucket).unwrap_or(if bucket > 0 { i16::MAX } else { i16::MIN });
    hist.entry(clamped)
        .and_modify(|v| *v = v.saturating_add(1))
        .or_insert(1);
}

fn median_max_bucket_compact(votes: &HashMap<i16, u16>) -> (i64, usize) {
    let Some(max) = votes.values().copied().max() else {
        return (0, 0);
    };
    let mut tied: Vec<i64> = votes
        .iter()
        .filter(|&(_, &v)| v == max)
        .map(|(&b, _)| i64::from(b))
        .collect();
    tied.sort_unstable();
    (tied[tied.len() / 2], usize::from(max))
}

/// `outer_chunk`의 파일로 색인을 찾아 쌍별 투표를 모은다. `count(outer, pair)`가 참인 쌍만 센다(쌍마다 한
/// 쪽에서만 세야 두 번 세지 않는다). 쌍 키는 (작은 id, 큰 id)이고 offset은 질의 방향과 무관하게 b − a다.
fn accumulate_chunk_votes(
    index: &BandIndex<'_>,
    outer_chunk: &[FileId],
    pair_votes: &mut HashMap<(FileId, FileId), FusedVotes>,
    count: impl Fn(FileId, (FileId, FileId)) -> bool,
) {
    for &outer_file in outer_chunk {
        let Some(outer_scenes) = index.sources.get(&outer_file).copied() else {
            continue;
        };
        for cs in outer_scenes {
            if cs.phash == 0 {
                continue;
            }
            let clip_ts = ms_to_i64(cs.timestamp_ms);
            let mut seen: Vec<(FileId, usize)> = Vec::with_capacity(32);
            for_each_durable_key(index.params, cs.phash, |band, value| {
                if let Some(list) = index.bucket(band, value) {
                    for posting in list {
                        if posting.file_id != outer_file {
                            seen.push((posting.file_id, posting.scene_index));
                        }
                    }
                }
            });
            seen.sort_unstable();
            seen.dedup();
            for (partner_file, partner_idx) in seen {
                let pair = ordered_pair(outer_file, partner_file);
                if !count(outer_file, pair) {
                    continue;
                }
                let Some(partner_scenes) = index.sources.get(&partner_file).copied() else {
                    continue;
                };
                let Some(partner_scene) = partner_scenes.get(partner_idx) else {
                    continue;
                };
                if !within_distance(index.params, cs.phash, partner_scene.phash) {
                    continue;
                }
                let partner_ts = ms_to_i64(partner_scene.timestamp_ms);
                let (ts_a, ts_b) = if outer_file == pair.0 {
                    (clip_ts, partner_ts)
                } else {
                    (partner_ts, clip_ts)
                };
                let offset_ab = ts_b - ts_a;
                let offset_ba = ts_a - ts_b;
                let entry = pair_votes.entry(pair).or_default();
                entry.total += 1;
                for bucket in spanned_buckets(offset_ab) {
                    add_vote(&mut entry.hist_ab, bucket);
                }
                for bucket in spanned_buckets(offset_ba) {
                    add_vote(&mut entry.hist_ba, bucket);
                }
            }
        }
    }
}

fn finalize_fused_pair(
    index: &BandIndex<'_>,
    a: FileId,
    b: FileId,
    votes: &FusedVotes,
    params: WholeFileParams,
    verify_params: AnchorParams,
) -> Option<WholeFileCandidate> {
    let a_scenes = *index.sources.get(&a)?;
    let b_scenes = *index.sources.get(&b)?;
    finalize_fused_scenes(a, a_scenes, b, b_scenes, votes, params, verify_params)
}

fn finalize_fused_scenes(
    a: FileId,
    a_scenes: &[SceneHash],
    b: FileId,
    b_scenes: &[SceneHash],
    votes: &FusedVotes,
    params: WholeFileParams,
    verify_params: AnchorParams,
) -> Option<WholeFileCandidate> {
    if votes.total < MIN_SHARED_POSTINGS {
        return None;
    }

    let (bucket_ab, top_ab) = median_max_bucket_compact(&votes.hist_ab);
    let (bucket_ba, top_ba) = median_max_bucket_compact(&votes.hist_ba);
    let offset_ab_ms = bucket_ab.saturating_mul(VOTE_BUCKET_MS);
    let offset_ba_ms = bucket_ba.saturating_mul(VOTE_BUCKET_MS);
    let offset_consistency_ab = consistency(top_ab, votes.total);
    let offset_consistency_ba = consistency(top_ba, votes.total);

    Some(build_candidate(
        a,
        a_scenes,
        b,
        b_scenes,
        offset_ab_ms,
        offset_consistency_ab,
        offset_ba_ms,
        offset_consistency_ba,
        params,
        verify_params,
    ))
}

/// 파일별 장면 가운데 영역 해시. 장면 수와 같은 파일만 담는다.
#[derive(Default)]
struct WholeViews {
    crops: Vec<CropHashes>,
    mirrored: Vec<SceneHash>,
    mirror_crops: Vec<CropHashes>,
}

impl std::ops::Deref for WholeViews {
    type Target = [CropHashes];
    fn deref(&self) -> &Self::Target {
        &self.crops
    }
}

impl From<Vec<CropHashes>> for WholeViews {
    fn from(crops: Vec<CropHashes>) -> Self {
        Self {
            crops,
            ..Self::default()
        }
    }
}

fn decode_whole_views(blob: &[u8]) -> Result<(Tier2Fingerprint, WholeViews)> {
    let (fp, crops, mirrors) = decode_tier2_with_views(blob)?;
    let mirrored = fp
        .scenes
        .iter()
        .zip(&mirrors)
        .map(|(s, h)| SceneHash {
            timestamp_ms: s.timestamp_ms,
            phash: h[0],
        })
        .collect();
    let mirror_crops = mirrors.iter().map(|h| [h[1], h[2]]).collect();
    Ok((
        fp,
        WholeViews {
            crops,
            mirrored,
            mirror_crops,
        },
    ))
}

fn for_each_whole_oriented_query_key(
    scenes: &[SceneHash],
    views: Option<&WholeViews>,
    distance: u32,
    mut f: impl FnMut(usize, u8, u64),
) {
    let crops = views.map_or(&[][..], |v| v.crops.as_slice());
    for_each_whole_query_key(scenes, crops, distance, &mut f);
    if let Some(v) = views {
        for_each_whole_query_key(&v.mirrored, &v.mirror_crops, distance, &mut f);
    }
}

fn whole_oriented_query_keys(
    scenes: &[SceneHash],
    views: Option<&WholeViews>,
    distance: u32,
) -> Vec<WholeQueryKey> {
    let crops = views.map_or(&[][..], |v| v.crops.as_slice());
    let mut keys = whole_query_keys(scenes, crops, distance);
    if let Some(v) = views {
        keys.extend(whole_query_keys(&v.mirrored, &v.mirror_crops, distance));
    }
    keys
}

type CropCorpus = HashMap<FileId, WholeViews>;

/// 크롭 관계 후보: 각 파일의 가운데 영역 view 장면으로 전체 장면 색인을 찾아, 같은 배율 관계에서
/// whole-file 관문을 통과한 쌍만 돌려준다(한쪽이 다른 쪽을 잘라 낸 사본). 모든 파일이 질의하므로 어느
/// 쪽이 잘린 사본이든 잡힌다. `pairs`가 있으면 그 쌍만 본다(증분 재매칭).
#[cfg(test)]
fn scan_crop_candidates(
    corpus: &[(FileId, Tier2Fingerprint)],
    crops: &CropCorpus,
    pairs: Option<&BTreeSet<(FileId, FileId)>>,
    params: WholeFileParams,
) -> Vec<WholeFileCandidate> {
    if crops.is_empty() {
        return Vec::new();
    }
    let index = BandIndex::build(corpus, build_verify_params(params));
    scan_crop_candidates_with(&index, corpus, crops, pairs, params)
}

/// `scan_crop_candidates`와 같고 이미 만든 전체 색인을 쓴다.
#[cfg(test)]
fn scan_crop_candidates_with(
    index: &BandIndex<'_>,
    corpus: &[(FileId, Tier2Fingerprint)],
    crops: &CropCorpus,
    pairs: Option<&BTreeSet<(FileId, FileId)>>,
    params: WholeFileParams,
) -> Vec<WholeFileCandidate> {
    if crops.is_empty() {
        return Vec::new();
    }
    let verify_params = build_verify_params(params);
    // 증분이면 쌍의 질의 쪽(바뀐 파일)이 아닌 파일은 상대가 모두 질의 쪽 파일이다. 그런 파일은 질의 쪽
    // 파일만 담은 작은 색인을 찾는다. 전체 색인에서 쌍으로 거른 결과와 같고, 파일 수에 비례하는 질의가
    // 전체 색인을 훑지 않는다.
    let query_files: Option<BTreeSet<FileId>> =
        pairs.map(|pairs| query_sides(pairs).into_values().collect());
    let side_corpus: Vec<(FileId, Tier2Fingerprint)> = query_files
        .as_ref()
        .map(|files| {
            corpus
                .iter()
                .filter(|(id, _)| files.contains(id))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let side_index = BandIndex::build(&side_corpus, verify_params);
    corpus
        .par_iter()
        .flat_map_iter(|(outer, fp)| {
            let mut out = Vec::new();
            let Some(outer_crops) = crops.get(outer) else {
                return out;
            };
            let index = match &query_files {
                Some(files) if !files.contains(outer) => &side_index,
                _ => index,
            };
            for view in 0..CROP_PERCENTS.len() {
                let scenes = view_scenes(&fp.scenes, outer_crops, view);
                let mut votes = vote_partners(index, *outer, &scenes, |partner| {
                    pairs.is_none_or(|pairs| pairs.contains(&ordered_pair(*outer, partner)))
                })
                .into_iter()
                .collect::<Vec<_>>();
                votes.sort_unstable_by_key(|(partner, _)| *partner);
                for (partner, v) in votes {
                    let Some(partner_scenes) = index.sources.get(&partner).copied() else {
                        continue;
                    };
                    out.extend(crop_candidate(
                        *outer,
                        &scenes,
                        partner,
                        partner_scenes,
                        &v,
                        params,
                        verify_params,
                    ));
                }
            }
            out
        })
        .collect()
}

/// 크롭 관계 표(`outer`의 view 장면 기준)로 후보를 만들어 관문을 통과하면 돌려준다.
fn crop_candidate(
    outer: FileId,
    scenes: &[SceneHash],
    partner: FileId,
    partner_scenes: &[SceneHash],
    v: &FusedVotes,
    params: WholeFileParams,
    verify_params: AnchorParams,
) -> Option<WholeFileCandidate> {
    if v.total < MIN_SHARED_POSTINGS {
        return None;
    }
    let (bucket_ab, top_ab) = median_max_bucket_compact(&v.hist_ab);
    let (bucket_ba, top_ba) = median_max_bucket_compact(&v.hist_ba);
    let ab = (
        bucket_ab.saturating_mul(VOTE_BUCKET_MS),
        consistency(top_ab, v.total),
    );
    let ba = (
        bucket_ba.saturating_mul(VOTE_BUCKET_MS),
        consistency(top_ba, v.total),
    );
    let candidate = if outer < partner {
        build_candidate(
            outer,
            scenes,
            partner,
            partner_scenes,
            ab.0,
            ab.1,
            ba.0,
            ba.1,
            params,
            verify_params,
        )
    } else {
        build_candidate(
            partner,
            partner_scenes,
            outer,
            scenes,
            ba.0,
            ba.1,
            ab.0,
            ab.1,
            params,
            verify_params,
        )
    };
    candidate.passes_gate.then_some(candidate)
}

/// 두 장면 목록을 모두 직접 비교한 offset 표(`a` 기준: ab = b 시각 - a 시각). 색인으로 찾을 때와 같은 장면
/// 쌍(0 해시 제외, 거리 안, `a`의 장면마다 `b`의 각 장면 한 번씩)을 세므로 표가 같다. 쌍이 정해진 증분에서는
/// 색인을 만들고 목록을 훑는 것보다 싸다(목록 길이가 라이브러리 크기에 비례해 늘지 않는다).
fn direct_votes(a: &[SceneHash], b: &[SceneHash], max_distance: u32) -> FusedVotes {
    let mut votes = FusedVotes::default();
    for sa in a.iter().filter(|s| s.phash != 0) {
        let ta = ms_to_i64(sa.timestamp_ms);
        for sb in b.iter().filter(|s| s.phash != 0) {
            if (sa.phash ^ sb.phash).count_ones() <= max_distance {
                let tb = ms_to_i64(sb.timestamp_ms);
                votes.total += 1;
                for bucket in spanned_buckets(tb - ta) {
                    add_vote(&mut votes.hist_ab, bucket);
                }
                for bucket in spanned_buckets(ta - tb) {
                    add_vote(&mut votes.hist_ba, bucket);
                }
            }
        }
    }
    votes
}

/// 정해진 쌍만 직접 비교해 전체 관계 후보를 만든다(`scan_whole_file_pairs_with`와 같은 결과, 쌍 순서).
fn scan_whole_file_pairs_direct(
    corpus: &[(FileId, Tier2Fingerprint)],
    pairs: &BTreeSet<(FileId, FileId)>,
    params: WholeFileParams,
) -> Vec<WholeFileCandidate> {
    let verify_params = build_verify_params(params);
    let scenes: HashMap<FileId, &[SceneHash]> = corpus
        .iter()
        .map(|(id, fp)| (*id, fp.scenes.as_slice()))
        .collect();
    let pairs: Vec<(FileId, FileId)> = pairs.iter().copied().collect();
    pairs
        .par_iter()
        .filter_map(|&(a, b)| {
            let (a_scenes, b_scenes) = (*scenes.get(&a)?, *scenes.get(&b)?);
            let votes = direct_votes(a_scenes, b_scenes, verify_params.max_distance());
            finalize_fused_scenes(a, a_scenes, b, b_scenes, &votes, params, verify_params)
        })
        .collect()
}

/// 정해진 쌍만 직접 비교해 크롭 관계 후보를 만든다(`scan_crop_candidates_with`에 쌍을 준 것과 같은 결과·순서).
/// `skip`(정렬된 쌍)에 든 쌍은 비교하지 않는다. 전체 관계로 이미 통과한 쌍을 넘기면, 그 쌍의 크롭 후보는
/// `merge_crop_candidates`가 어차피 버리므로 병합 결과가 같다.
fn scan_crop_pairs_direct(
    corpus: &[(FileId, Tier2Fingerprint)],
    crops: &CropCorpus,
    pairs: &BTreeSet<(FileId, FileId)>,
    skip: &BTreeSet<(FileId, FileId)>,
    params: WholeFileParams,
) -> Vec<WholeFileCandidate> {
    if crops.is_empty() {
        return Vec::new();
    }
    let verify_params = build_verify_params(params);
    let scenes: HashMap<FileId, &[SceneHash]> = corpus
        .iter()
        .map(|(id, fp)| (*id, fp.scenes.as_slice()))
        .collect();
    let mut mates: HashMap<FileId, BTreeSet<FileId>> = HashMap::new();
    for &(a, b) in pairs {
        if skip.contains(&ordered_pair(a, b)) {
            continue;
        }
        mates.entry(a).or_default().insert(b);
        mates.entry(b).or_default().insert(a);
    }
    corpus
        .par_iter()
        .flat_map_iter(|(outer, fp)| {
            let mut out = Vec::new();
            let (Some(outer_crops), Some(partners)) = (crops.get(outer), mates.get(outer)) else {
                return out;
            };
            if !outer_crops.mirrored.is_empty() {
                // 미러 크롭 view는 상대와 무관하므로 view마다 한 번만 만든다.
                let mirror_crop_views: Vec<Vec<SceneHash>> = (0..CROP_PERCENTS.len())
                    .map(|view| view_scenes(&outer_crops.mirrored, &outer_crops.mirror_crops, view))
                    .collect();
                for &partner in partners {
                    let Some(&partner_scenes) = scenes.get(&partner) else {
                        continue;
                    };
                    let mirrored = &outer_crops.mirrored;
                    let votes =
                        direct_votes(mirrored, partner_scenes, verify_params.max_distance());
                    out.extend(crop_candidate(
                        *outer,
                        mirrored,
                        partner,
                        partner_scenes,
                        &votes,
                        params,
                        verify_params,
                    ));
                    for (view, mirror_crop) in mirror_crop_views.iter().enumerate() {
                        let votes =
                            direct_votes(mirror_crop, partner_scenes, verify_params.max_distance());
                        out.extend(crop_candidate(
                            *outer,
                            mirror_crop,
                            partner,
                            partner_scenes,
                            &votes,
                            params,
                            verify_params,
                        ));
                        if let Some(partner_crops) = crops.get(&partner) {
                            let partner_crop = view_scenes(partner_scenes, partner_crops, view);
                            let votes =
                                direct_votes(mirrored, &partner_crop, verify_params.max_distance());
                            out.extend(crop_candidate(
                                *outer,
                                mirrored,
                                partner,
                                &partner_crop,
                                &votes,
                                params,
                                verify_params,
                            ));
                        }
                    }
                }
            }
            for view in 0..CROP_PERCENTS.len() {
                let view = view_scenes(&fp.scenes, outer_crops, view);
                for &partner in partners {
                    let Some(&partner_scenes) = scenes.get(&partner) else {
                        continue;
                    };
                    let v = direct_votes(&view, partner_scenes, verify_params.max_distance());
                    out.extend(crop_candidate(
                        *outer,
                        &view,
                        partner,
                        partner_scenes,
                        &v,
                        params,
                        verify_params,
                    ));
                }
            }
            out
        })
        .collect()
}

fn ordered_pair(a: FileId, b: FileId) -> (FileId, FileId) {
    if a < b { (a, b) } else { (b, a) }
}

/// `scenes`(질의 파일 `outer`의 장면)로 색인을 찾아 상대 파일별 offset 표를 모은다.
#[cfg(test)]
fn vote_partners(
    index: &BandIndex<'_>,
    outer: FileId,
    scenes: &[SceneHash],
    keep: impl Fn(FileId) -> bool,
) -> HashMap<FileId, FusedVotes> {
    let mut votes: HashMap<FileId, FusedVotes> = HashMap::new();
    for cs in scenes {
        if cs.phash == 0 {
            continue;
        }
        let clip_ts = ms_to_i64(cs.timestamp_ms);
        let mut seen: Vec<(FileId, usize)> = Vec::with_capacity(32);
        for_each_durable_key(index.params, cs.phash, |band, value| {
            if let Some(list) = index.bucket(band, value) {
                seen.extend(
                    list.iter()
                        .filter(|p| p.file_id != outer)
                        .map(|p| (p.file_id, p.scene_index)),
                );
            }
        });
        seen.sort_unstable();
        seen.dedup();
        for (partner, partner_idx) in seen {
            if !keep(partner) {
                continue;
            }
            let Some(partner_scene) = index
                .sources
                .get(&partner)
                .and_then(|scenes| scenes.get(partner_idx))
            else {
                continue;
            };
            if !within_distance(index.params, cs.phash, partner_scene.phash) {
                continue;
            }
            let partner_ts = ms_to_i64(partner_scene.timestamp_ms);
            let entry = votes.entry(partner).or_default();
            entry.total += 1;
            for bucket in spanned_buckets(partner_ts - clip_ts) {
                add_vote(&mut entry.hist_ab, bucket);
            }
            for bucket in spanned_buckets(clip_ts - partner_ts) {
                add_vote(&mut entry.hist_ba, bucket);
            }
        }
    }
    votes
}

/// 전체 관계 후보 뒤에, 전체 관계로 통과하지 못한 쌍의 크롭 관계 후보를 쌍마다 하나만 더한다.
fn merge_crop_candidates(
    mut candidates: Vec<WholeFileCandidate>,
    crop: Vec<WholeFileCandidate>,
) -> Vec<WholeFileCandidate> {
    let mut passed: BTreeSet<(FileId, FileId)> = candidates
        .iter()
        .filter(|c| c.passes_gate)
        .map(|c| (c.a, c.b))
        .collect();
    for candidate in crop {
        if passed.insert((candidate.a, candidate.b)) {
            candidates.push(candidate);
        }
    }
    candidates
}

fn whole_file_gate(
    scene_ratio: f64,
    span_coverage_a: f64,
    span_coverage_b: f64,
    coverage_ab: f64,
    coverage_ba: f64,
    params: WholeFileParams,
) -> bool {
    let g1 = scene_ratio >= params.scene_ratio_min;
    let g2 =
        span_coverage_a >= params.span_coverage_min && span_coverage_b >= params.span_coverage_min;
    let g4 = coverage_ab.min(coverage_ba) >= params.density_floor;
    g1 && g2 && g4
}

/// 내용이 있는 재생 구간(ms). 앞쪽의 정지 화면(컬러 바·검은 화면처럼 다음 장면까지 표본 간격 3개분보다
/// 오래 바뀌지 않는 장면)과 앞뒤의 정보 없는 장면은 뺀다. 같은 본편에 서로 다른 채움 화면을 붙인 사본은
/// 채움 길이 때문에 덮은 범위 비율이 낮아지지만, 채움은 비교할 내용이 아니다.
fn duration_ms(scenes: &[SceneHash]) -> u64 {
    if scenes.len() < 2 {
        return 0;
    }
    let mut gaps: Vec<u64> = scenes
        .windows(2)
        .filter(|w| w[0].phash != 0)
        .map(|w| w[1].timestamp_ms.saturating_sub(w[0].timestamp_ms))
        .collect();
    gaps.sort_unstable();
    let typical = gaps.get(gaps.len() / 2).copied().unwrap_or(0);
    let hold = 3 * typical.max(dupesift_core::SPARSE_GRID_INTERVAL_MS);
    let mut lo = 0;
    while lo + 1 < scenes.len()
        && (scenes[lo].phash == 0
            || scenes[lo + 1]
                .timestamp_ms
                .saturating_sub(scenes[lo].timestamp_ms)
                > hold)
    {
        lo += 1;
    }
    let mut hi = scenes.len() - 1;
    while hi > lo && scenes[hi].phash == 0 {
        hi -= 1;
    }
    scenes[hi]
        .timestamp_ms
        .saturating_sub(scenes[lo].timestamp_ms)
}

fn span_ms(align: &crate::partial::ClipAlignment) -> u64 {
    align.clip_end_ms.saturating_sub(align.clip_start_ms)
}

fn informative_count(scenes: &[SceneHash]) -> usize {
    scenes.iter().filter(|s| s.phash != 0).count()
}

#[allow(clippy::cast_precision_loss)]
fn ratio_u64(num: u64, den: u64) -> f64 {
    if den == 0 {
        0.0
    } else {
        num as f64 / den as f64
    }
}

#[allow(clippy::cast_precision_loss)]
fn ratio_usize(num: usize, den: usize) -> f64 {
    if den == 0 {
        0.0
    } else {
        num as f64 / den as f64
    }
}

#[allow(clippy::cast_precision_loss)]
fn consistency(top: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        top as f64 / total as f64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WholeFileMatch {
    pub a: FileId,
    pub b: FileId,
    pub score_x1000: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WholeFilePlan {
    pub matches: Vec<WholeFileMatch>,
}

#[must_use]
pub fn plan_whole_file_matches(candidates: &[WholeFileCandidate]) -> WholeFilePlan {
    let matches = candidates
        .iter()
        .filter(|c| c.passes_gate)
        .map(|c| WholeFileMatch {
            a: c.a,
            b: c.b,
            score_x1000: density_score_x1000(c.coverage_ab.min(c.coverage_ba)),
        })
        .collect();
    WholeFilePlan { matches }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn density_score_x1000(density: f64) -> i32 {
    (density.clamp(0.0, 1.0) * 1000.0).round() as i32
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WholeFileRebuildOutcome {
    pub groups_cleared: usize,
    pub groups_created: usize,
    pub members_added: usize,
    pub edges_added: usize,
    pub pairs_covered_skipped: usize,
}

fn load_active_tier2_corpus(
    db: &Database,
) -> Result<(Vec<(FileId, Tier2Fingerprint)>, CropCorpus)> {
    let mut corpus = Vec::new();
    let mut crops = CropCorpus::new();
    for (file_id, blob) in FingerprintsRepo::new(db.conn()).list_active_tier2()? {
        let (fp, file_crops) = decode_whole_views(&blob)?;
        if !file_crops.is_empty() || !file_crops.mirrored.is_empty() {
            crops.insert(file_id, file_crops);
        }
        corpus.push((file_id, fp));
    }
    Ok((corpus, crops))
}

/// 전체 라이브러리 스캔: 표본 키 후보 쌍(`sampled_candidate_pairs`)마다 장면을 직접 비교한다. 정확 검색
/// 메모리 색인(`scan_whole_file_candidates`)은 목록이 라이브러리 크기에 비례해 길어져 파일 수 제곱으로
/// 느렸다(4,480개 스캔 23.8초 → 3.8초, 합성 라이브러리 1,120·2,240·4,480개와 평가 corpus에서 결과 같음).
fn sampled_full_scan(
    corpus: &[(FileId, Tier2Fingerprint)],
    crops: &CropCorpus,
    files: &[(FileId, usize, Vec<WholeBandPosting>)],
    params: WholeFileParams,
) -> Vec<WholeFileCandidate> {
    let candidates = union_candidates(sampled_candidate_pairs(corpus, crops, files, params, None));
    verify_candidates(corpus, crops, &candidates, params)
}

/// The candidate layer's union of every route for whole-file matching. Only the pHash whole
/// route exists today; later routes add their batches here and verification stays unchanged.
fn union_candidates(phash_whole: BTreeSet<(FileId, FileId)>) -> CandidateSet {
    let mut union = CandidateUnion::new(RouteCaps::uncapped());
    union.add_route(Route::PhashWhole, phash_whole);
    union.finish()
}

/// Verifies the union's pairs (full view and crop views) into whole-file candidates.
fn verify_candidates(
    corpus: &[(FileId, Tier2Fingerprint)],
    crops: &CropCorpus,
    candidates: &CandidateSet,
    params: WholeFileParams,
) -> Vec<WholeFileCandidate> {
    let pairs = candidates.pairs();
    let whole = scan_whole_file_pairs_direct(corpus, pairs, params);
    // 전체 관계로 통과한 쌍은 병합에서 크롭 후보가 버려지므로 크롭·미러 비교를 하지 않는다.
    let passed: BTreeSet<(FileId, FileId)> = whole
        .iter()
        .filter(|c| c.passes_gate)
        .map(|c| (c.a, c.b))
        .collect();
    let merged = merge_crop_candidates(
        whole,
        scan_crop_pairs_direct(corpus, crops, pairs, &passed, params),
    );
    tracing::info!(
        whole_input = pairs.len(),
        whole_pass = merged.iter().filter(|c| c.passes_gate).count(),
        "whole verification"
    );
    merged
}

/// (센 장면 쌍 수, 필요 수, 센 (질의 장면, 상대 장면) 쌍).
type PartnerHits<S = u32> = (usize, usize, HashSet<(usize, S)>);

/// 밀도 하한(천분율).
fn min_density_x1000(params: WholeFileParams) -> usize {
    // clamp로 0..=1000 범위를 보장하며 소수부를 버리는 것이 점수 규칙이다.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let value = (params.density_floor.clamp(0.0, 1.0) * 1000.0).floor() as usize;
    value
}

/// 후보가 되는 데 필요한 서로 다른 (질의 장면, 색인 장면) 쌍 수. 처음 검사와 증분의 모든 후보 경로가 이 값을
/// 쓴다(경로마다 다르면 처음 검사와 증분의 결과가 달라진다).
fn required_pairs(query_scenes: usize, index_scenes: usize, min_density_x1000: usize) -> usize {
    let density = query_scenes
        .min(index_scenes)
        .saturating_mul(min_density_x1000)
        .div_ceil(1000);
    MIN_SHARED_POSTINGS.max(density).max(1)
}

/// 장면 쌍 하나를 센다. 필요 수에 이르면 쌍 집합을 버리고 더 모으지 않는다(같은 장면이 반복되는 영상에서
/// 쌍 수가 장면 수의 곱으로 늘지 않게).
fn count_pair<S: Eq + std::hash::Hash>(slot: &mut PartnerHits<S>, pair: (usize, S)) {
    if slot.0 < slot.1 && slot.2.insert(pair) {
        slot.0 += 1;
        if slot.0 == slot.1 {
            slot.2 = HashSet::new();
        }
    }
}

/// 후보 쌍: 모든 파일의 표본 키 posting을 메모리에 정렬해 두고, 질의 파일마다 서로 다른 장면 쌍 수가 최소
/// 공유 수와 밀도 하한 이상인 상대를 고른다. `queries`가 없으면 모든 파일이 질의하고(처음 검사), 있으면 그
/// 파일만 질의한다(바뀐 파일이 많은 증분). 처음 검사와 증분이 같은 규칙이라 결과가 같아진다. 키가 24비트라
/// 목록이 라이브러리 크기에 거의 비례하지 않는다(정확 검색 색인은 목록이 길어져 스캔이 파일 수 제곱으로 늘었다).
fn sampled_candidate_pairs(
    corpus: &[(FileId, Tier2Fingerprint)],
    crops: &CropCorpus,
    files: &[(FileId, usize, Vec<WholeBandPosting>)],
    params: WholeFileParams,
    queries: Option<&BTreeSet<FileId>>,
) -> BTreeSet<(FileId, FileId)> {
    // 키(band 8비트 + 표본 값 24비트)를 32비트로 묶으면 정렬 순서가 같고 엔트리가 12B로 줄어든다.
    let pack = |band: u8, value: u64| -> u32 {
        (u32::from(band) << 24) | u32::try_from(value & 0x00FF_FFFF).unwrap_or(0)
    };
    let mut keyed: Vec<(u32, u32, u32)> = files
        .iter()
        .enumerate()
        .flat_map(|(fi, (_, _, postings))| {
            postings.iter().map(move |p| {
                (
                    pack(p.band, p.band_value),
                    u32::try_from(fi).unwrap_or(u32::MAX),
                    u32::try_from(p.scene_index).unwrap_or(u32::MAX),
                )
            })
        })
        .collect();
    if keyed.is_empty() {
        return BTreeSet::new();
    }
    keyed.par_sort_unstable();
    // 키마다 구간을 HashMap에 넣는 대신 접두어의 누적 개수만 두고, 조회는 배열 한 칸과 그 접두어 안의
    // 이분 탐색으로 한다.
    let log = keyed.len().next_power_of_two().trailing_zeros();
    let bits = (log + 3).clamp(8, 24);
    let shift = 32 - bits;
    let mut starts = vec![0u32; (1usize << bits) + 1];
    for &(k, _, _) in &keyed {
        starts[(k >> shift) as usize + 1] += 1;
    }
    for i in 1..starts.len() {
        starts[i] += starts[i - 1];
    }
    let range = |k: u32| {
        let p = (k >> shift) as usize;
        let (base, end) = (starts[p] as usize, starts[p + 1] as usize);
        if base == end {
            return None;
        }
        let bucket = &keyed[base..end];
        let lo = bucket.partition_point(|&(ek, _, _)| ek < k);
        let hi = lo + bucket[lo..].partition_point(|&(ek, _, _)| ek == k);
        (lo < hi).then_some((base + lo, base + hi))
    };
    let file_index: HashMap<FileId, usize> =
        files.iter().enumerate().map(|(i, f)| (f.0, i)).collect();
    let min_density_x1000 = min_density_x1000(params);
    let partners: Vec<(FileId, Vec<FileId>)> = corpus
        .par_iter()
        .filter(|(query, _)| queries.is_none_or(|q| q.contains(query)))
        .map(|(query, fp)| {
            let query_scenes = informative_count(&fp.scenes);
            let own = file_index.get(query).copied();
            // 상대 파일 → (센 장면 쌍 수, 필요 수, 센 장면 쌍). 필요 수에 이르면 장면 쌍을 버린다.
            // count_pair의 HashSet이 (query_scene, scene) 중복을 거르므로 질의 키 정렬·중복 제거가 필요 없다.
            let mut hits: HashMap<u32, PartnerHits> = HashMap::new();
            for_each_whole_oriented_query_key(
                &fp.scenes,
                crops.get(query),
                params.max_distance,
                |query_scene, band, value| {
                    let Some((lo, hi)) = range(pack(band, value)) else {
                        return;
                    };
                    for &(_, file, scene) in &keyed[lo..hi] {
                        if Some(file as usize) == own {
                            continue;
                        }
                        let slot = hits.entry(file).or_insert_with(|| {
                            let required = required_pairs(
                                query_scenes,
                                files[file as usize].1,
                                min_density_x1000,
                            );
                            (0, required, HashSet::new())
                        });
                        count_pair(slot, (query_scene, scene));
                    }
                },
            );
            let found = hits
                .into_iter()
                .filter(|(_, (count, required, _))| count >= required)
                .map(|(file, _)| files[file as usize].0)
                .collect();
            (*query, found)
        })
        .collect();
    partners
        .into_iter()
        .flat_map(|(query, found)| found.into_iter().map(move |p| ordered_pair(query, p)))
        .collect()
}

/// 메모리 색인에 쓰는 표본 키 posting(파일마다 장면 상한 안). 두 번째 값은 장면 상한으로 줄인 파일 수.
fn whole_index_files(
    corpus: &[(FileId, Tier2Fingerprint)],
    crops: &CropCorpus,
    params: WholeFileParams,
) -> (Vec<(FileId, usize, Vec<WholeBandPosting>)>, usize) {
    let mut sampled_files = 0usize;
    let files = corpus
        .iter()
        .map(|(file_id, fingerprint)| {
            let file_crops = crops.get(file_id).map_or(&[][..], |v| v.crops.as_slice());
            let postings = whole_band_postings(
                *file_id,
                &fingerprint.scenes,
                file_crops,
                params.max_distance,
            );
            let (postings, scene_count) = whole_postings_within_budget(postings);
            sampled_files += usize::from(scene_count < informative_count(&fingerprint.scenes));
            (*file_id, scene_count, postings)
        })
        .collect();
    (files, sampled_files)
}

fn rebuild_whole_file_groups_and_index(
    db: &mut Database,
    params: WholeFileParams,
    now_unix_s: i64,
) -> Result<WholeFileRebuildOutcome> {
    let started = std::time::Instant::now();
    let (corpus, crops) = load_active_tier2_corpus(db)?;
    let loaded = std::time::Instant::now();
    let (files, sampled_files) = whole_index_files(&corpus, &crops, params);
    let candidates = sampled_full_scan(&corpus, &crops, &files, params);
    let scanned = std::time::Instant::now();
    let mut plan = plan_whole_file_matches(&candidates);
    filter_whole_plan_with_audio_gate(db, &mut plan)?;
    let planned = std::time::Instant::now();
    let params_fp = whole_index_params_fingerprint(params);

    let outcome = db.transaction(|conn| {
        let groups = DuplicateGroupsRepo::new(conn);
        let edges = SimilarityEdgesRepo::new(conn);
        let index = WholeIndexRepo::new(conn);
        let groups_cleared = groups.delete_non_transitive_by_trust(TrustLevel::VeryLikely)?;
        let covered = if plan.matches.is_empty() {
            BTreeMap::new()
        } else {
            transitive_component_roots(&groups, &mut Vec::new())?
        };
        let outcome =
            write_whole_file_plan(&groups, &edges, &plan, &covered, now_unix_s, groups_cleared)?;

        // 후보 색인은 저장하지 않는다. 이번 매칭이 본 파일 집합만 남겨 다음 증분이 빠진 변화를 찾게 한다.
        index.clear()?;
        index.add_files(corpus.iter().map(|(id, _)| *id))?;
        SystemMetadataRepo::new(conn).set(WHOLE_INDEX_PARAMS_KEY, &params_fp)?;
        Ok(outcome)
    })?;
    let ms = |d: std::time::Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
    tracing::info!(
        indexed_files = corpus.len(),
        sampled_files,
        load_ms = ms(loaded - started),
        scan_ms = ms(scanned - loaded),
        plan_ms = ms(planned - scanned),
        write_ms = ms(planned.elapsed()),
        "whole-file full rematch complete",
    );
    Ok(outcome)
}

/// 바뀐 파일 수 × 이 값이 활성 파일 수 이상이면 라이브러리 posting을 한 번 정렬해 질의마다 찾는다. 그보다
/// 적으면 바뀐 파일의 키 표에 라이브러리 posting을 흘려 맞춘다(`streamed_candidate_pairs`).
/// 2026-11-10 시제품 측정(32벌 뒤 파일 하나 추가의 whole 후보 단계): 정렬 590ms(VCSL 1,472개)·1,100ms(합성
/// 4,480개), 흘려 맞추기 61ms·250ms. 묶음 추가(합성 280개씩 7회)는 정렬 쪽이 전체 53.7초, 흘려 맞추기 59.6초.
// ponytail: 비율은 후보 색인을 DB에 두던 때의 고정값을 그대로 쓴다. 큰 실제 라이브러리에서 어긋나면 다시 잰다.
const WHOLE_SCAN_QUERY_RATIO: usize = 64;
/// 흘려 맞추기는 바뀐 파일의 질의 키를 모두 한 표에 올린다. 질의 쪽은 장면 상한이 없으므로 파일 수로 표의
/// 크기를 묶고, 이보다 많으면 정렬 쪽으로 간다.
const WHOLE_STREAM_MAX_QUERIES: usize = 256;

/// 바뀐 파일(`queries`)을 질의로, 모든 활성 파일의 표본 키 posting을 색인으로 한 후보 쌍.
/// `sampled_candidate_pairs`와 같은 규칙이다. 질의 키만 표에 두고 파일마다 posting을 만들어 맞춘 뒤 버리므로
/// 라이브러리 전체 posting을 정렬하거나 보관하지 않는다.
fn streamed_candidate_pairs(
    corpus: &[(FileId, Tier2Fingerprint)],
    crops: &CropCorpus,
    queries: &BTreeSet<FileId>,
    params: WholeFileParams,
) -> BTreeSet<(FileId, FileId)> {
    let min_density_x1000 = min_density_x1000(params);
    let mut query_list: Vec<(FileId, usize)> = Vec::new();
    // 키 → (질의 번호, 질의 장면).
    let mut table: HashMap<(u8, u64), Vec<(usize, usize)>> = HashMap::new();
    for (id, fp) in corpus.iter().filter(|(id, _)| queries.contains(id)) {
        let mut keys: Vec<(usize, u8, u64)> =
            whole_oriented_query_keys(&fp.scenes, crops.get(id), params.max_distance)
                .into_iter()
                .map(|k| (k.query_scene_index, k.band, k.band_value))
                .collect();
        keys.sort_unstable();
        keys.dedup();
        for (scene, band, value) in keys {
            table
                .entry((band, value))
                .or_default()
                .push((query_list.len(), scene));
        }
        query_list.push((*id, informative_count(&fp.scenes)));
    }
    corpus
        .par_iter()
        .flat_map_iter(|(file, fp)| {
            let file_crops = crops.get(file).map_or(&[][..], |v| v.crops.as_slice());
            let (postings, scene_count) = whole_postings_within_budget(whole_band_postings(
                *file,
                &fp.scenes,
                file_crops,
                params.max_distance,
            ));
            // 질의 번호 → (센 장면 쌍 수, 필요 수, 센 (질의 장면, 이 파일 장면) 쌍).
            let mut hits: HashMap<usize, PartnerHits<usize>> = HashMap::new();
            for p in &postings {
                let Some(list) = table.get(&(p.band, p.band_value)) else {
                    continue;
                };
                for &(qi, query_scene) in list {
                    let (query, query_scenes) = query_list[qi];
                    if query == *file {
                        continue;
                    }
                    let slot = hits.entry(qi).or_insert_with(|| {
                        let required = required_pairs(query_scenes, scene_count, min_density_x1000);
                        (0, required, HashSet::new())
                    });
                    count_pair(slot, (query_scene, p.scene_index));
                }
            }
            hits.into_iter()
                .filter(|(_, (count, required, _))| count >= required)
                .map(|(qi, _)| ordered_pair(query_list[qi].0, *file))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// 바뀐 파일의 후보 쌍과, 그 검증에 쓸 모든 활성 지문, 그리고 그 지문 안에 있는 바뀐 파일. 후보 색인은
/// 저장하지 않고 패스마다 지문에서 만든다. 지워진 파일만 있는 패스(`any_active`가 거짓)는 지문을 읽지 않는다.
fn collect_incremental_candidate_pairs(
    db: &Database,
    params: WholeFileParams,
    changed: &BTreeSet<FileId>,
    any_active: bool,
) -> Result<IncrementalCandidates> {
    if !any_active {
        return Ok((
            Vec::new(),
            CropCorpus::new(),
            CandidateSet::default(),
            BTreeSet::new(),
        ));
    }
    let (corpus, crops) = load_active_tier2_corpus(db)?;
    // 질의 파일은 방금 읽은 지문에서 고른다(따로 조회하면 그 사이의 변화로 두 집합이 어긋날 수 있다).
    let active_changed: BTreeSet<FileId> = corpus
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| changed.contains(id))
        .collect();
    let streamed = active_changed.len() <= WHOLE_STREAM_MAX_QUERIES
        && active_changed.len().saturating_mul(WHOLE_SCAN_QUERY_RATIO) < corpus.len();
    let mut pairs = if streamed {
        streamed_candidate_pairs(&corpus, &crops, &active_changed, params)
    } else {
        let (files, _) = whole_index_files(&corpus, &crops, params);
        sampled_candidate_pairs(&corpus, &crops, &files, params, Some(&active_changed))
    };
    // Mirrored query keys and capped postings are asymmetric. Probe unchanged
    // files against only the changed postings to recover the other direction.
    let unchanged: BTreeSet<_> = corpus
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| !active_changed.contains(id))
        .collect();
    if !unchanged.is_empty() {
        let mut targets = Vec::new();
        for entry in corpus.iter().filter(|(id, _)| active_changed.contains(id)) {
            targets.extend(whole_index_files(std::slice::from_ref(entry), &crops, params).0);
        }
        pairs.extend(sampled_candidate_pairs(
            &corpus,
            &crops,
            &targets,
            params,
            Some(&unchanged),
        ));
    }
    Ok((corpus, crops, union_candidates(pairs), active_changed))
}

/// (모든 활성 지문, view, 후보 쌍, 지문이 있는 바뀐 파일).
type IncrementalCandidates = (
    Vec<(FileId, Tier2Fingerprint)>,
    CropCorpus,
    CandidateSet,
    BTreeSet<FileId>,
);

pub fn rebuild_whole_file_groups_incremental(
    db: &mut Database,
    params: WholeFileParams,
    now_unix_s: i64,
    changed: &BTreeSet<FileId>,
) -> Result<WholeFileRebuildOutcome> {
    let started = std::time::Instant::now();
    let lap = |t: &mut std::time::Instant| {
        let ms = t.elapsed().as_millis();
        *t = std::time::Instant::now();
        ms
    };
    let mut t = std::time::Instant::now();
    let index = WholeIndexRepo::new(db.conn());
    let params_match = SystemMetadataRepo::new(db.conn())
        .get(WHOLE_INDEX_PARAMS_KEY)?
        .as_deref()
        == Some(whole_index_params_fingerprint(params).as_str());
    if !params_match || !index.difference_is_within(changed)? {
        return rebuild_whole_file_groups_and_index(db, params, now_unix_s);
    }
    if changed.is_empty() {
        return Ok(WholeFileRebuildOutcome::default());
    }

    let (active_count, changed_active) =
        FingerprintsRepo::new(db.conn()).active_tier2_counts(changed)?;
    // 색인 표시가 없거나 활성 파일이 모두 바뀌었으면(전체 재그룹) 증분으로 얻을 것이 없다.
    if active_count > 0 && (!index.has_files()? || changed_active == active_count) {
        return rebuild_whole_file_groups_and_index(db, params, now_unix_s);
    }
    let changed_ids: Vec<_> = changed.iter().copied().collect();
    let check_ms = lap(&mut t);

    let (corpus, crops, pairs, active_changed) =
        collect_incremental_candidate_pairs(db, params, changed, changed_active > 0)?;
    let candidates_ms = lap(&mut t);
    let full_pair_count = active_count.saturating_mul(active_count.saturating_sub(1)) / 2;
    if pairs
        .len()
        .saturating_mul(WHOLE_INCREMENTAL_FULL_SCAN_RATIO)
        > full_pair_count
    {
        tracing::info!(
            changed_files = changed.len(),
            candidate_pairs = pairs.len(),
            full_pair_count,
            "whole-file candidate overflow; falling back to full scan",
        );
        return rebuild_whole_file_groups_and_index(db, params, now_unix_s);
    }
    let candidates = verify_candidates(&corpus, &crops, &pairs, params);
    let scan_ms = lap(&mut t);
    let mut plan = plan_whole_file_matches(&candidates);
    filter_whole_plan_with_audio_gate(db, &mut plan)?;

    let outcome = db.transaction(|conn| {
        let groups = DuplicateGroupsRepo::new(conn);
        let edges = SimilarityEdgesRepo::new(conn);
        let index = WholeIndexRepo::new(conn);
        // 매칭이 반영한 파일 목록을 결과와 함께 맞춘다(활성 지문이 있으면 넣고, 없으면 뺀다).
        for file_id in changed.difference(&active_changed) {
            index.remove_file(*file_id)?;
        }
        index.add_files(active_changed.iter().copied())?;
        let groups_cleared =
            groups.delete_non_transitive_for_files(TrustLevel::VeryLikely, &changed_ids)?;
        // A new bridge can cover an old pair even if neither endpoint changed.
        let mut stale = Vec::new();
        let covered = transitive_component_roots(&groups, &mut stale)?;
        for &id in &stale {
            groups.delete(id)?;
        }
        write_whole_file_plan(
            &groups,
            &edges,
            &plan,
            &covered,
            now_unix_s,
            groups_cleared + stale.len(),
        )
    })?;
    tracing::info!(
        changed_files = changed.len(),
        candidate_pairs = pairs.len(),
        groups_created = outcome.groups_created,
        check_ms,
        candidates_ms,
        scan_ms,
        write_ms = lap(&mut t),
        total_ms = started.elapsed().as_millis(),
        "whole-file incremental rematch complete",
    );
    Ok(outcome)
}
fn filter_whole_plan_with_audio_gate(db: &Database, plan: &mut WholeFilePlan) -> Result<()> {
    if plan.matches.is_empty() {
        return Ok(());
    }
    let mut ids: Vec<FileId> = plan.matches.iter().flat_map(|m| [m.a, m.b]).collect();
    ids.sort_unstable();
    ids.dedup();
    let Some(gate) = crate::audio_gate::load_phash_inputs(db, &ids, true)? else {
        return Ok(());
    };
    let before = plan.matches.len();
    plan.matches = std::mem::take(&mut plan.matches)
        .into_par_iter()
        .filter(|m| !gate.rejects_voted(m.a, m.b))
        .collect();
    if plan.matches.len() < before {
        tracing::debug!(
            rejected = before - plan.matches.len(),
            kept = plan.matches.len(),
            "whole-file matches rejected by audio gate"
        );
    }
    Ok(())
}

fn transitive_component_roots(
    groups: &DuplicateGroupsRepo<'_>,
    stale: &mut Vec<i64>,
) -> Result<BTreeMap<FileId, FileId>> {
    let mut pairs = Vec::new();
    let memberships: Vec<crate::cluster::GroupMembership> = groups
        .list_all_with_members()?
        .into_iter()
        .filter(|(group, members)| {
            if group.non_transitive
                && group.trust_level == TrustLevel::VeryLikely
                && let [a, b] = members.as_slice()
            {
                pairs.push((group.id, *a, *b));
            }
            !group.non_transitive
                && matches!(
                    group.trust_level,
                    TrustLevel::Exact | TrustLevel::VeryLikely
                )
        })
        .map(|(group, members)| crate::cluster::GroupMembership {
            group_id: group.id,
            trust: group.trust_level,
            members,
            non_transitive: group.non_transitive,
        })
        .collect();
    let mut roots = BTreeMap::new();
    for cluster in crate::cluster::cluster_components(&memberships) {
        let Some(root) = cluster.members.first().map(|m| m.file_id) else {
            continue;
        };
        for member in cluster.members {
            roots.insert(member.file_id, root);
        }
    }
    stale.extend(pairs.into_iter().filter_map(|(id, a, b)| {
        (roots.contains_key(&a) && roots.get(&a) == roots.get(&b)).then_some(id)
    }));
    Ok(roots)
}

fn write_whole_file_plan(
    groups: &DuplicateGroupsRepo<'_>,
    edges_repo: &SimilarityEdgesRepo<'_>,
    plan: &WholeFilePlan,
    covered: &BTreeMap<FileId, FileId>,
    now_unix_s: i64,
    groups_cleared: usize,
) -> Result<WholeFileRebuildOutcome> {
    let mut outcome = WholeFileRebuildOutcome {
        groups_cleared,
        ..WholeFileRebuildOutcome::default()
    };
    for m in &plan.matches {
        if let (Some(root_a), Some(root_b)) = (covered.get(&m.a), covered.get(&m.b))
            && root_a == root_b
        {
            outcome.pairs_covered_skipped += 1;
            continue;
        }
        let gid = groups.create_non_transitive(TrustLevel::VeryLikely, now_unix_s)?;
        groups.add_member(gid, m.a)?;
        groups.add_member(gid, m.b)?;
        edges_repo.insert(&SimilarityEdge {
            group_id: gid,
            file_a: m.a,
            file_b: m.b,
            score_x1000: m.score_x1000,
            partial_span: None,
            intro_outro: false,
        })?;
        outcome.groups_created += 1;
        outcome.members_added += 2;
        outcome.edges_added += 1;
    }
    Ok(outcome)
}

fn matched_whole_view_pair(
    a_id: FileId,
    a_scenes: &[SceneHash],
    b_id: FileId,
    b_scenes: &[SceneHash],
    swapped: bool,
    params: WholeFileParams,
    verify_params: AnchorParams,
) -> Option<crate::MatchedScenePair> {
    let votes = direct_votes(a_scenes, b_scenes, verify_params.max_distance());
    let candidate = finalize_fused_scenes(
        a_id,
        a_scenes,
        b_id,
        b_scenes,
        &votes,
        params,
        verify_params,
    )?;
    if !candidate.passes_gate {
        return None;
    }
    let mut pairs = Vec::new();
    let spacing_a = crate::partial::mean_sample_spacing_ms(a_scenes);
    if let Some((al, ab_pairs)) = crate::partial::matched_scene_pairs_for_alignment(
        a_scenes,
        b_scenes,
        candidate.offset_ab_ms,
        verify_params,
    ) && !crate::partial::is_hollow(&al, spacing_a)
    {
        pairs.extend(ab_pairs);
    }
    let spacing_b = crate::partial::mean_sample_spacing_ms(b_scenes);
    if let Some((al, ba_pairs)) = crate::partial::matched_scene_pairs_for_alignment(
        b_scenes,
        a_scenes,
        candidate.offset_ba_ms,
        verify_params,
    ) && !crate::partial::is_hollow(&al, spacing_b)
    {
        pairs.extend(ba_pairs.into_iter().map(|(b_ts, a_ts)| (a_ts, b_ts)));
    }
    let oriented = pairs
        .into_iter()
        .map(|(a_ts, b_ts)| {
            if swapped {
                crate::MatchedScenePair {
                    left_timestamp_ms: b_ts,
                    right_timestamp_ms: a_ts,
                }
            } else {
                crate::MatchedScenePair {
                    left_timestamp_ms: a_ts,
                    right_timestamp_ms: b_ts,
                }
            }
        })
        .collect();
    crate::select_earliest_scene_pair(oriented)
}

/// Read-only lookup of one verified whole-file matched scene pair from raw scene sequences.
#[cfg(test)]
#[must_use]
fn matched_whole_scenes(
    left_id: FileId,
    left_scenes: &[SceneHash],
    right_id: FileId,
    right_scenes: &[SceneHash],
    params: WholeFileParams,
) -> Option<crate::MatchedScenePair> {
    if left_id == right_id {
        return None;
    }
    let verify_params = build_verify_params(params);
    if left_id < right_id {
        matched_whole_view_pair(
            left_id,
            left_scenes,
            right_id,
            right_scenes,
            false,
            params,
            verify_params,
        )
    } else {
        matched_whole_view_pair(
            right_id,
            right_scenes,
            left_id,
            left_scenes,
            true,
            params,
            verify_params,
        )
    }
}

/// Read-only lookup of one verified whole-file matched scene pair from Tier-2 blobs (including crop
/// and mirror views). Reuses existing verification without altering any matching decision.
#[cfg(test)]
pub fn matched_whole_scene_pair(
    left_id: FileId,
    left_blob: &[u8],
    right_id: FileId,
    right_blob: &[u8],
    params: WholeFileParams,
) -> Result<Option<crate::MatchedScenePair>> {
    matched_whole_scene_pair_cancellable(
        left_id,
        left_blob,
        right_id,
        right_blob,
        params,
        &std::sync::atomic::AtomicBool::new(false),
    )
}

/// The comparison request may stop between view combinations; matching decisions are untouched.
#[allow(clippy::too_many_lines)]
pub fn matched_whole_scene_pair_cancellable(
    left_id: FileId,
    left_blob: &[u8],
    right_id: FileId,
    right_blob: &[u8],
    params: WholeFileParams,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Option<crate::MatchedScenePair>> {
    crate::check_evidence_cancel(cancel)?;
    if left_id == right_id {
        return Ok(None);
    }
    let (a_id, a_blob, b_id, b_blob, swapped) = if left_id < right_id {
        (left_id, left_blob, right_id, right_blob, false)
    } else {
        (right_id, right_blob, left_id, left_blob, true)
    };
    let (a_fp, a_views) = decode_whole_views(a_blob)?;
    let (b_fp, b_views) = decode_whole_views(b_blob)?;
    let verify_params = build_verify_params(params);
    let compare = |a: &[SceneHash], b: &[SceneHash]| -> Result<Option<crate::MatchedScenePair>> {
        crate::check_evidence_cancel(cancel)?;
        let found = matched_whole_view_pair(a_id, a, b_id, b, swapped, params, verify_params);
        crate::check_evidence_cancel(cancel)?;
        Ok(found)
    };
    // merge_crop_candidates keeps a passing full relation before any crop/mirror candidate.
    if let Some(found) = compare(&a_fp.scenes, &b_fp.scenes)? {
        return Ok(Some(found));
    }
    // Match scan_crop_pairs_direct's file/view order and its first passing crop relation.
    for outer_is_a in [true, false] {
        let (outer, views, partner, partner_views) = if outer_is_a {
            (&a_fp, &a_views, &b_fp, &b_views)
        } else {
            (&b_fp, &b_views, &a_fp, &a_views)
        };
        let oriented = |query: &[SceneHash], other: &[SceneHash]| {
            if outer_is_a {
                compare(query, other)
            } else {
                compare(other, query)
            }
        };
        if !views.mirrored.is_empty() {
            if let Some(found) = oriented(&views.mirrored, &partner.scenes)? {
                return Ok(Some(found));
            }
            for view in 0..CROP_PERCENTS.len() {
                if views.mirror_crops.len() == views.mirrored.len() {
                    let crop = view_scenes(&views.mirrored, &views.mirror_crops, view);
                    if let Some(found) = oriented(&crop, &partner.scenes)? {
                        return Ok(Some(found));
                    }
                }
                if partner_views.crops.len() == partner.scenes.len() {
                    let crop = view_scenes(&partner.scenes, &partner_views.crops, view);
                    if let Some(found) = oriented(&views.mirrored, &crop)? {
                        return Ok(Some(found));
                    }
                }
            }
        }
        if views.crops.len() == outer.scenes.len() {
            for view in 0..CROP_PERCENTS.len() {
                let crop = view_scenes(&outer.scenes, &views.crops, view);
                if let Some(found) = oriented(&crop, &partner.scenes)? {
                    return Ok(Some(found));
                }
            }
        }
    }
    Ok(None)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_plan_preserves_cleanup_without_component_roots() -> Result<()> {
        let db = dupesift_db::open_in_memory()?;
        let groups = DuplicateGroupsRepo::new(db.conn());
        let edges = SimilarityEdgesRepo::new(db.conn());
        let plan = plan_whole_file_matches(&[]);
        let roots = BTreeMap::from([(FileId(1), FileId(1)), (FileId(2), FileId(1))]);
        let expected = write_whole_file_plan(&groups, &edges, &plan, &roots, 0, 2)?;
        assert_eq!(expected.groups_cleared, 2);
        assert_eq!(
            write_whole_file_plan(&groups, &edges, &plan, &BTreeMap::new(), 0, 2)?,
            expected
        );
        Ok(())
    }

    use dupesift_core::splitmix64;

    fn scene(ts: u64, phash: u64) -> SceneHash {
        SceneHash {
            timestamp_ms: ts,
            phash,
        }
    }

    fn fp(scenes: Vec<SceneHash>) -> Tier2Fingerprint {
        Tier2Fingerprint { scenes }
    }

    fn reencode_pair(n: usize) -> (Vec<SceneHash>, Vec<SceneHash>) {
        reencode_pair_seeded(n, 0x5151_u64)
    }

    fn reencode_pair_seeded(n: usize, seed: u64) -> (Vec<SceneHash>, Vec<SceneHash>) {
        let mut st = seed;
        let a: Vec<SceneHash> = (0..n)
            .map(|i| scene(i as u64 * 1000, splitmix64(&mut st) | 1))
            .collect();
        let b: Vec<SceneHash> = a
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let ph = if i % 5 == 0 {
                    s.phash ^ 0b110
                } else {
                    splitmix64(&mut st) | 1
                };
                scene(s.timestamp_ms + 2500, ph)
            })
            .collect();
        (a, b)
    }

    fn dispersed_pair(n: usize, seed: u64) -> (Vec<SceneHash>, Vec<SceneHash>) {
        let mut st = seed;
        let a: Vec<SceneHash> = (0..n)
            .map(|i| scene(i as u64 * 1000, splitmix64(&mut st) | 1))
            .collect();
        let intro = n / 20;
        let b: Vec<SceneHash> = a
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let shared = i < intro || i >= n - intro;
                let ph = if shared {
                    s.phash ^ 0b110
                } else {
                    splitmix64(&mut st) | 1
                };
                scene(s.timestamp_ms, ph)
            })
            .collect();
        (a, b)
    }

    fn partial_pair(
        n: usize,
        start: usize,
        len: usize,
        seed: u64,
    ) -> (Vec<SceneHash>, Vec<SceneHash>) {
        let mut st = seed;
        let source: Vec<SceneHash> = (0..n)
            .map(|i| scene(i as u64 * 1000, splitmix64(&mut st) | 1))
            .collect();
        let clip: Vec<SceneHash> = source[start..start + len]
            .iter()
            .enumerate()
            .map(|(i, s)| scene(i as u64 * 1000, s.phash ^ 0b110))
            .collect();
        (clip, source)
    }

    #[track_caller]
    fn assert_candidates_eq(x: &WholeFileCandidate, y: &WholeFileCandidate) {
        assert_eq!(x.a, y.a);
        assert_eq!(x.b, y.b);
        assert_eq!(x.scene_count_a, y.scene_count_a);
        assert_eq!(x.scene_count_b, y.scene_count_b);
        assert_eq!(x.scene_ratio.to_bits(), y.scene_ratio.to_bits());
        assert_eq!(x.span_coverage_a.to_bits(), y.span_coverage_a.to_bits());
        assert_eq!(x.span_coverage_b.to_bits(), y.span_coverage_b.to_bits());
        assert_eq!(x.coverage_ab.to_bits(), y.coverage_ab.to_bits());
        assert_eq!(x.coverage_ba.to_bits(), y.coverage_ba.to_bits());
        assert_eq!(x.offset_ab_ms, y.offset_ab_ms);
        assert_eq!(x.offset_ba_ms, y.offset_ba_ms);
        assert_eq!(
            x.offset_consistency_ab.to_bits(),
            y.offset_consistency_ab.to_bits()
        );
        assert_eq!(
            x.offset_consistency_ba.to_bits(),
            y.offset_consistency_ba.to_bits()
        );
        assert_eq!(x.passes_gate, y.passes_gate);
    }

    #[test]
    fn sampled_keys_are_24_bits_and_match_identical_scenes() {
        for mask in SAMPLED_KEY_MASKS {
            assert_eq!(mask.count_ones(), 24);
        }
        let hash = 0x0123_4567_89AB_CDEFu64;
        let mut keys = Vec::new();
        for_each_sampled_key(hash, |band, value| keys.push((band, value)));
        assert_eq!(keys.len(), 5);
        // 첫 표본에 없는 비트 하나만 바뀌면 첫 표의 키는 같다.
        let outside = !SAMPLED_KEY_MASKS[0];
        let lowest_outside = outside & outside.wrapping_neg();
        let mut flipped = Vec::new();
        for_each_sampled_key(hash ^ lowest_outside, |band, value| {
            flipped.push((band, value));
        });
        assert_eq!(flipped[0], keys[0]);
        assert!(keys.iter().all(|&(_, value)| value < 1 << 24));
        assert_eq!(gather_bits(0b1011_0110, 0b1111_0000), 0b1011);
    }

    #[test]
    fn sampled_key_lookup_matches_bit_gather() {
        let mut st = 0x5EED_u64;
        for _ in 0..2000 {
            let h = splitmix64(&mut st);
            let mut got = Vec::new();
            for_each_sampled_key(h, |b, v| got.push((b, v)));
            let want: Vec<_> = SAMPLED_KEY_MASKS
                .iter()
                .enumerate()
                .map(|(t, &m)| (u8::try_from(t).unwrap(), gather_bits(h, m)))
                .collect();
            assert_eq!(got, want);
        }
    }

    #[test]
    fn durable_two_band_keys_preserve_distance_six_recall() {
        let params = build_verify_params(WholeFileParams {
            max_distance: 6,
            ..WholeFileParams::default()
        });
        let original = 0x0123_4567_89AB_CDEFu64;
        let changed = original
            ^ (1u64 << 0)
            ^ (1u64 << 8)
            ^ (1u64 << 16)
            ^ (1u64 << 24)
            ^ (1u64 << 32)
            ^ (1u64 << 40);
        let mut left = BTreeSet::new();
        let mut right = BTreeSet::new();
        for_each_durable_key(params, original, |band, value| {
            left.insert((band, value));
        });
        for_each_durable_key(params, changed, |band, value| {
            right.insert((band, value));
        });
        assert_eq!(left.len(), 28);
        assert_eq!(right.len(), 28);
        assert!(!left.is_disjoint(&right));
    }

    #[test]
    fn t1_whole_reencode_positive() {
        let (a, b) = reencode_pair(1000);
        let corpus = vec![(FileId(1), fp(a)), (FileId(2), fp(b))];
        let out = scan_whole_file_candidates(&corpus, WholeFileParams::default());
        assert_eq!(out.len(), 1, "one whole-file candidate for the pair");
        let c = &out[0];
        assert_eq!((c.a, c.b), (FileId(1), FileId(2)), "canonical a < b");
        assert!(
            c.scene_ratio > 0.999,
            "near-equal length: {}",
            c.scene_ratio
        );
        assert!(
            c.span_coverage_a > 0.9 && c.span_coverage_b > 0.9,
            "matches span the whole file: {} / {}",
            c.span_coverage_a,
            c.span_coverage_b
        );
        assert!(
            c.coverage_ab > 0.15 && c.coverage_ab < 0.30,
            "~20 % cross-codec density: {}",
            c.coverage_ab
        );
        assert!(c.passes_gate, "whole re-encode clears G1 && G2 && G4");
    }

    #[test]
    fn t2_dispersed_shared_records_honest_gate_outcome() {
        let n = 1000usize;
        let (a, b) = dispersed_pair(n, 0xBEEF_u64);
        let corpus = vec![(FileId(1), fp(a)), (FileId(2), fp(b))];
        let out = scan_whole_file_candidates(&corpus, WholeFileParams::default());
        assert_eq!(out.len(), 1, "the dispersed pair is still measured");
        let c = &out[0];
        assert!(c.scene_ratio > 0.999, "G1 passes (equal length)");
        // 첫·끝 범위만 보던 G2는 흩어진 일치를 보지 못했다. 가운데가 빈 정렬 검사(`is_hollow`)가 생긴 뒤에는
        // 일치 사이 간격이 범위의 3/5를 넘는 쪽이 덮은 범위 0으로 잡힐 수 있다. 어느 쪽이든 아래에서 거부된다.
        assert!(
            c.span_coverage_a <= 1.0 && c.span_coverage_b <= 1.0,
            "span coverage stays a ratio: {} / {}",
            c.span_coverage_a,
            c.span_coverage_b
        );
        assert!(
            c.coverage_ab < 0.15,
            "real shared density is ~10 %: {}",
            c.coverage_ab
        );
        assert!(
            !c.passes_gate,
            "the density floor (and the hollow check) rejects ~10 % dispersed sharing"
        );
    }

    /// Two episodes of a series share the opening and ending (20 % of scenes) and a few scenes in
    /// between (recap, eyecatch, title card). The isolated middle matches split the gap, so the
    /// hollow check alone let the first-to-last span cover the whole file.
    #[test]
    fn episodes_sharing_intro_outro_and_scattered_scenes_are_not_similar() {
        let n = 1200usize;
        let mut st = 0xE915_u64;
        let a: Vec<SceneHash> = (0..n)
            .map(|i| scene(i as u64 * 1000, splitmix64(&mut st) | 1))
            .collect();
        let shared = |i: usize| i < 120 || i >= n - 120 || [300, 550, 800, 950].contains(&i);
        let b: Vec<SceneHash> = a
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let ph = if shared(i) {
                    s.phash ^ 0b110
                } else {
                    splitmix64(&mut st) | 1
                };
                scene(s.timestamp_ms, ph)
            })
            .collect();
        let corpus = vec![(FileId(1), fp(a)), (FileId(2), fp(b))];
        let out = scan_whole_file_candidates(&corpus, WholeFileParams::default());
        assert_eq!(out.len(), 1, "the pair is still measured");
        let c = &out[0];
        assert!(
            c.span_coverage_a < 0.5 && c.span_coverage_b < 0.5,
            "only the shared runs count as covered: {} / {}",
            c.span_coverage_a,
            c.span_coverage_b
        );
        assert!(!c.passes_gate, "different episodes are not similar");
    }

    #[test]
    fn t3_partial_clip_fails_g1() {
        let n = 1000usize;
        let (clip, source) = partial_pair(n, 400, 200, 0xC0FF_u64);
        let corpus = vec![(FileId(1), fp(clip)), (FileId(2), fp(source))];
        let out = scan_whole_file_candidates(&corpus, WholeFileParams::default());
        assert_eq!(out.len(), 1, "the partial clip is still measured");
        let c = &out[0];
        assert!(
            c.scene_ratio < 0.30,
            "scene_ratio ~0.2 is far below the 0.9 floor: {}",
            c.scene_ratio
        );
        assert!(!c.passes_gate, "G1 rejects a partial clip");
    }

    #[test]
    fn t4_bidirectional_symmetry_canonical() {
        let (a, b) = reencode_pair(1000);
        let fwd = scan_whole_file_candidates(
            &[(FileId(1), fp(a.clone())), (FileId(2), fp(b.clone()))],
            WholeFileParams::default(),
        );
        let rev = scan_whole_file_candidates(
            &[(FileId(2), fp(b)), (FileId(1), fp(a))],
            WholeFileParams::default(),
        );
        assert_eq!(fwd.len(), 1);
        assert_eq!(rev.len(), 1);
        assert_candidates_eq(&fwd[0], &rev[0]);
    }

    #[test]
    fn t5_gate_boundaries() {
        let p = WholeFileParams::default();
        assert!(
            whole_file_gate(0.80, 0.80, 0.80, 0.15, 0.15, p),
            "all three gates exactly at their floors pass"
        );
        assert!(whole_file_gate(0.80, 0.85, 0.85, 0.30, 0.30, p));
        assert!(
            !whole_file_gate(0.7999, 0.85, 0.85, 0.30, 0.30, p),
            "scene_ratio below R"
        );
        assert!(
            !whole_file_gate(0.95, 0.7999, 0.85, 0.30, 0.30, p),
            "span_coverage_a below S"
        );
        assert!(
            !whole_file_gate(0.95, 0.85, 0.7999, 0.30, 0.30, p),
            "span_coverage_b below S"
        );
        assert!(
            whole_file_gate(0.95, 0.85, 0.85, 0.15, 0.90, p),
            "min coverage exactly at the floor"
        );
        assert!(
            !whole_file_gate(0.95, 0.85, 0.85, 0.1499, 0.90, p),
            "min coverage below the floor"
        );
    }

    #[test]
    fn budget_drops_view_keys_before_falling_back() {
        let posting = |band: u8| WholeBandPosting {
            band,
            band_value: 0,
            file_id: FileId(1),
            scene_index: 0,
        };
        let make = |full: usize, view: usize| -> Vec<WholeBandPosting> {
            std::iter::repeat_n(posting(0), full)
                .chain(std::iter::repeat_n(posting(CROP_BAND_BASE), view))
                .collect()
        };
        let cap = WHOLE_INDEX_VIDEO_BUDGET / ESTIMATED_POSTING_BYTES;
        assert_eq!(whole_postings_within_budget(make(10, 10)).0.len(), 20);
        assert_eq!(
            whole_postings_within_budget(make(cap - 10, 100)).0.len(),
            cap - 10,
            "view keys go first"
        );
        // 장면마다 키 5개인 장면 2,000개: 간격을 두고 골라 예산 안에 넣는다(통째로 빼지 않음).
        let many: Vec<_> = (0..2000)
            .flat_map(|scene_index| {
                std::iter::repeat_n(
                    WholeBandPosting {
                        band: 0,
                        band_value: 0,
                        file_id: FileId(1),
                        scene_index,
                    },
                    5,
                )
            })
            .collect();
        let (kept, scenes) = whole_postings_within_budget(many);
        assert!(kept.len() <= cap && !kept.is_empty());
        assert_eq!(kept.len(), scenes * 5, "a kept scene keeps all of its keys");
    }

    /// 색인 장면은 정보 있는 장면을 `MAX_INDEXED_SCENES` 안으로 간격을 두고 고른 것이고(posting을 만들기 전에
    /// 골라도 이전 선택과 같다), 고른 장면은 길이와 상관없이 view 키를 모두 가진다.
    #[test]
    fn indexed_scenes_are_strided_informative_scenes_with_their_view_keys() {
        let mut st = 0x5CE7_E000_0000_0001_u64;
        for n in [1_u64, 50, 200, 201, 273, 274, 400, 1_000, 3_600] {
            // 일곱 번째 장면마다 정보 없는 장면(0)이다.
            let scenes: Vec<SceneHash> = (0..n)
                .map(|i| {
                    scene(
                        i * 1000,
                        if i % 7 == 3 {
                            0
                        } else {
                            splitmix64(&mut st) | 1
                        },
                    )
                })
                .collect();
            let crops: Vec<CropHashes> = scenes
                .iter()
                .map(|s| [s.phash.rotate_left(7), s.phash.rotate_left(13)])
                .collect();
            let (postings, scene_count) =
                whole_postings_within_budget(whole_band_postings(FileId(1), &scenes, &crops, 0));
            let informative: Vec<usize> = (0..scenes.len())
                .filter(|&i| scenes[i].phash != 0)
                .collect();
            let stride = informative.len().div_ceil(MAX_INDEXED_SCENES).max(1);
            let expected: BTreeSet<usize> = informative.into_iter().step_by(stride).collect();
            let indexed: BTreeSet<usize> = postings.iter().map(|p| p.scene_index).collect();
            assert_eq!(indexed, expected, "{n} scenes");
            assert_eq!(scene_count, expected.len(), "{n} scenes");
            let per_scene = SAMPLED_KEY_MASKS.len() * (1 + CROP_PERCENTS.len());
            assert_eq!(
                postings.len(),
                expected.len() * per_scene,
                "{n} scenes keep view keys"
            );
        }
    }

    #[test]
    fn crop_pass_finds_a_cropped_copy_at_one_scale_and_ignores_unrelated_files() {
        let mut st = 0xC40D_0000_0000_0001;
        let n = 40_u64;
        let original: Vec<SceneHash> = (0..n)
            .map(|i| scene(i * 1000, splitmix64(&mut st) | 1))
            .collect();
        let original_crops: Vec<CropHashes> = (0..n)
            .map(|_| [splitmix64(&mut st) | 1, splitmix64(&mut st) | 1])
            .collect();
        // 가운데 85%를 잘라 낸 사본: 전체 장면 = 원본 85% 장면(조금 다름).
        let cropped: Vec<SceneHash> = original
            .iter()
            .zip(&original_crops)
            .map(|(s, c)| scene(s.timestamp_ms, c[0] ^ 0b101))
            .collect();
        let cropped_crops: Vec<CropHashes> = (0..n)
            .map(|_| [splitmix64(&mut st) | 1, splitmix64(&mut st) | 1])
            .collect();
        let unrelated: Vec<SceneHash> = (0..n)
            .map(|i| scene(i * 1000, splitmix64(&mut st) | 1))
            .collect();
        let corpus = vec![
            (FileId(1), fp(original)),
            (FileId(2), fp(cropped)),
            (FileId(3), fp(unrelated)),
        ];
        let crops: CropCorpus = [(FileId(1), original_crops), (FileId(2), cropped_crops)]
            .into_iter()
            .map(|(id, crops)| (id, crops.into()))
            .collect();
        let params = WholeFileParams::default();
        assert!(
            scan_whole_file_candidates(&corpus, params)
                .iter()
                .all(|c| !c.passes_gate),
            "full-frame scenes do not match a cropped copy"
        );
        let crop = scan_crop_candidates(&corpus, &crops, None, params);
        let pairs: Vec<_> = crop.iter().map(|c| (c.a, c.b)).collect();
        assert_eq!(pairs, vec![(FileId(1), FileId(2))]);
        let merged = merge_crop_candidates(Vec::new(), crop.clone());
        assert_eq!(
            merge_crop_candidates(merged, crop).len(),
            1,
            "one candidate per pair"
        );
        let only_other_pair: BTreeSet<_> = [(FileId(1), FileId(3))].into_iter().collect();
        assert!(scan_crop_candidates(&corpus, &crops, Some(&only_other_pair), params).is_empty());
        // 쌍을 직접 비교하는 증분 경로도 색인 경로와 같은 후보를 같은 순서로 낸다.
        let all_pairs: BTreeSet<_> = [(1, 2), (1, 3), (2, 3)]
            .into_iter()
            .map(|(a, b)| (FileId(a), FileId(b)))
            .collect();
        let (files, _) = whole_index_files(&corpus, &crops, params);
        let sampled: Vec<_> = sampled_full_scan(&corpus, &crops, &files, params)
            .into_iter()
            .filter(|c| c.passes_gate)
            .map(|c| (c.a, c.b))
            .collect();
        assert_eq!(
            sampled,
            vec![(FileId(1), FileId(2))],
            "sampled scan finds the cropped copy"
        );
        for pairs in [&all_pairs, &only_other_pair] {
            assert_full_scan_eq(
                &scan_crop_pairs_direct(&corpus, &crops, pairs, &BTreeSet::new(), params),
                &scan_crop_candidates(&corpus, &crops, Some(pairs), params),
            );
        }
    }

    #[test]
    fn t6_duration_and_span_formulas() {
        let scenes = vec![scene(1000, 1), scene(3000, 2), scene(9000, 3)];
        assert_eq!(duration_ms(&scenes), 8000, "last - first");
        assert_eq!(duration_ms(&[]), 0, "empty is degenerate");
        assert_eq!(duration_ms(&scenes[0..1]), 0, "single scene spans zero");
        // 앞쪽 60초 정지 화면(컬러 바 한 장면)이나 검은 화면은 재생 구간에서 빠진다.
        let body: Vec<_> = (0..20)
            .map(|i| scene(60_000 + i * 1_000, 100 + i))
            .collect();
        let bars: Vec<_> = std::iter::once(scene(0, 7))
            .chain(body.iter().copied())
            .collect();
        let black: Vec<_> = std::iter::once(scene(0, 0))
            .chain(body.iter().copied())
            .collect();
        assert_eq!(duration_ms(&bars), 19_000);
        assert_eq!(duration_ms(&black), 19_000);
        // 표본 간격이 넓은 파일은 간격 자체를 정지로 보지 않는다.
        let sparse: Vec<_> = (0..10).map(|i| scene(i * 20_000, 1 + i)).collect();
        assert_eq!(duration_ms(&sparse), 180_000);
        let align = crate::partial::ClipAlignment {
            source: FileId(2),
            source_offset: 0,
            matched_scenes: 4,
            clip_scenes: 10,
            coverage_x1000: 400,
            start_ms: 5000,
            end_ms: 15_000,
            clip_start_ms: 2000,
            clip_end_ms: 12_000,
            clip_max_gap_ms: 0,
            clip_dense_ms: 10_000,
        };
        assert_eq!(span_ms(&align), 10_000, "clip_end - clip_start");
    }

    fn synth_multi_corpus(
        n_pairs: usize,
        n_noise: usize,
        scenes_per_pair: usize,
        seed: u64,
    ) -> Vec<(FileId, Tier2Fingerprint)> {
        let mut corpus = Vec::new();
        let mut next_id = 1i64;
        for i in 0..n_pairs {
            let pair_seed = seed ^ (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let (a, b) = match i % 3 {
                0 => reencode_pair_seeded(scenes_per_pair, pair_seed),
                1 => dispersed_pair(scenes_per_pair, pair_seed),
                _ => {
                    let len = (scenes_per_pair / 5).max(2);
                    let start = scenes_per_pair.saturating_sub(len) / 2;
                    partial_pair(scenes_per_pair, start, len, pair_seed)
                }
            };
            corpus.push((FileId(next_id), fp(a)));
            next_id += 1;
            corpus.push((FileId(next_id), fp(b)));
            next_id += 1;
        }
        let mut noise_state = seed ^ 0xF00D_F00D_u64;
        for _ in 0..n_noise {
            let scenes: Vec<SceneHash> = (0..scenes_per_pair)
                .map(|s| scene(s as u64 * 1000, splitmix64(&mut noise_state) | 1))
                .collect();
            corpus.push((FileId(next_id), fp(scenes)));
            next_id += 1;
        }
        corpus
    }

    #[track_caller]
    fn assert_full_scan_eq(x: &[WholeFileCandidate], y: &[WholeFileCandidate]) {
        assert_eq!(x.len(), y.len(), "surviving candidate count must match");
        for (cx, cy) in x.iter().zip(y) {
            assert_candidates_eq(cx, cy);
        }
    }

    #[test]
    fn fusion_oracle_matches_legacy_across_seeds_and_chunks() {
        const SEEDS: [u64; 8] = [
            0x0000_0001,
            0x1234_5678,
            0x9ABC_DEF0,
            0xDEAD_BEEF,
            0xC0FF_EE00,
            0x5EED_F00D,
            0x7777_7777,
            0xFACE_B00C,
        ];
        const CHUNK_SIZES: [usize; 5] = [1, 2, 3, DEFAULT_FUSION_CHUNK, 64];
        const SHAPES: [(usize, usize, usize); 4] =
            [(1, 0, 40), (3, 2, 30), (6, 4, 25), (10, 6, 20)];

        for &seed in &SEEDS {
            for &(n_pairs, n_noise, scenes) in &SHAPES {
                let corpus = synth_multi_corpus(n_pairs, n_noise, scenes, seed);
                let legacy = scan_whole_file_candidates_legacy(&corpus, WholeFileParams::default());
                for &chunk in &CHUNK_SIZES {
                    let fused = scan_whole_file_candidates_fused_with_chunk(
                        &corpus,
                        WholeFileParams::default(),
                        chunk,
                    );
                    assert_full_scan_eq(&fused, &legacy);
                }
            }
        }
    }

    /// 표본 키 후보 + 직접 비교 전체 스캔은 정확 검색 색인 전체 스캔과 같은 후보를 낸다(합성 재인코딩·
    /// 흩어진 일치·일부 일치 쌍과 잡음 파일, 여러 시드). 후보 생성만 확률적이므로 이 결과가 다르면 놓친 것이다.
    #[test]
    fn sampled_full_scan_matches_exact_index_scan() {
        let params = WholeFileParams::default();
        for seed in [0x1234_5678_u64, 0xDEAD_BEEF, 0x5EED_F00D, 0xC0FF_EE00] {
            for (n_pairs, n_noise, scenes) in [(3, 2, 30), (6, 4, 60), (10, 6, 120)] {
                let corpus = synth_multi_corpus(n_pairs, n_noise, scenes, seed);
                let crops = CropCorpus::new();
                let exact = scan_whole_file_candidates_fused_with_chunk(&corpus, params, 64);
                let (files, _) = whole_index_files(&corpus, &crops, params);
                let sampled = sampled_full_scan(&corpus, &crops, &files, params);
                let passed = |c: &[WholeFileCandidate]| -> Vec<(FileId, FileId)> {
                    c.iter()
                        .filter(|c| c.passes_gate)
                        .map(|c| (c.a, c.b))
                        .collect()
                };
                assert_eq!(
                    passed(&sampled),
                    passed(&exact),
                    "seed {seed:x} shape {n_pairs}/{scenes}"
                );
            }
        }
    }

    /// 증분 스캔은 쌍마다 한쪽(바뀐 파일)에서만 색인을 찾는다. 투표가 대칭이므로 어느 파일이 바뀌어도
    /// 전체 스캔 결과를 그 파일의 쌍으로 거른 것과 같아야 한다.
    #[test]
    fn incremental_pair_scan_matches_full_scan_for_every_changed_file() {
        for seed in [0x1234_5678_u64, 0xDEAD_BEEF, 0x5EED_F00D] {
            let corpus = synth_multi_corpus(3, 2, 30, seed);
            let params = WholeFileParams::default();
            let full = scan_whole_file_candidates_fused_with_chunk(&corpus, params, 64);
            for &(changed, _) in &corpus {
                let pairs: BTreeSet<_> = corpus
                    .iter()
                    .filter(|(other, _)| *other != changed)
                    .map(|&(other, _)| ordered_pair(changed, other))
                    .collect();
                let expected: Vec<_> = full
                    .iter()
                    .filter(|c| c.a == changed || c.b == changed)
                    .cloned()
                    .collect();
                assert_full_scan_eq(&scan_whole_file_pairs(&corpus, &pairs, params), &expected);
                assert_full_scan_eq(
                    &scan_whole_file_pairs_direct(&corpus, &pairs, params),
                    &expected,
                );
            }
        }
    }

    /// 중복 질의 키(원본·크롭·미러 해시가 같은 장면)를 정렬·중복 제거 없이 흘려도 `count_pair`가
    /// 장면 쌍을 두 번 세지 않아 거짓 후보를 만들지 않는다.
    #[test]
    fn sampled_candidate_pairs_does_not_double_count_duplicate_query_keys() {
        let shared = 0x55AA_55AA_55AA_55AA_u64;
        let mut st_a = 0x1000_0001_u64;
        let mut st_b = 0x9000_0007_u64;
        let a_scenes: Vec<SceneHash> = (0..10)
            .map(|i| {
                let h = if i == 0 {
                    shared
                } else {
                    splitmix64(&mut st_a) | 1
                };
                scene(i * 1000, h)
            })
            .collect();
        let b_scenes: Vec<SceneHash> = (0..10)
            .map(|i| {
                let h = if i == 0 {
                    shared
                } else {
                    splitmix64(&mut st_b) | 1
                };
                scene(i * 1000, h)
            })
            .collect();
        let corpus = vec![(FileId(1), fp(a_scenes.clone())), (FileId(2), fp(b_scenes))];
        // File 1's crops and mirrored views repeat the exact same hashes as its primary scenes,
        // producing duplicate (query_scene, band, value) keys on every scene.
        let mut crops = CropCorpus::new();
        crops.insert(
            FileId(1),
            WholeViews {
                crops: a_scenes.iter().map(|s| [s.phash, s.phash]).collect(),
                mirrored: a_scenes.clone(),
                mirror_crops: a_scenes.iter().map(|s| [s.phash, s.phash]).collect(),
            },
        );
        let params = WholeFileParams::default();
        assert!(required_pairs(10, 10, min_density_x1000(params)) >= 2);
        let (files, _) = whole_index_files(&corpus, &crops, params);
        // Only 1 of 10 scenes matches (< MIN_SHARED_POSTINGS), so repeated views must not inflate count.
        let pairs = sampled_candidate_pairs(&corpus, &crops, &files, params, None);
        assert!(
            pairs.is_empty(),
            "duplicate keys must not inflate hits: {pairs:?}"
        );
    }

    /// 바뀐 파일의 키 표에 라이브러리 posting을 흘려 맞춘 후보는, 정렬 색인에서 그 파일만 질의한 후보와 같다.
    #[test]
    fn streamed_candidates_match_the_sorted_index_for_every_query_subset() {
        for seed in [0x1234_5678_u64, 0xDEAD_BEEF, 0x5EED_F00D] {
            let mut corpus = synth_multi_corpus(3, 2, 30, seed);
            let base = corpus[0].1.scenes.clone();
            let derived = |f: fn(u64) -> u64| -> Vec<SceneHash> {
                base.iter()
                    .map(|s| scene(s.timestamp_ms, f(s.phash)))
                    .collect()
            };
            let mut next = corpus.iter().map(|(id, _)| id.0).max().unwrap_or(0);
            let mut push = |corpus: &mut Vec<(FileId, Tier2Fingerprint)>, scenes| {
                next += 1;
                corpus.push((FileId(next), fp(scenes)));
                FileId(next)
            };
            // 첫 파일의 좌우 반전본, 첫 파일의 가운데 영역만 담은 사본, 장면 예산(200)을 넘는 긴 사본 쌍.
            let mirror_copy = push(&mut corpus, derived(u64::reverse_bits));
            let crop_copy = push(&mut corpus, derived(|h| h.rotate_left(7)));
            let (long_a, long_b) = reencode_pair_seeded(260, seed ^ 0xABCD);
            let long_a = push(&mut corpus, long_a);
            let long_b = push(&mut corpus, long_b);
            // 모든 파일에 가운데 영역 view와 미러 view를 준다.
            let crops: CropCorpus = corpus
                .iter()
                .map(|(id, fp)| {
                    let view = |h: u64| [h.rotate_left(7), h.rotate_left(13)];
                    let mirrored: Vec<SceneHash> = fp
                        .scenes
                        .iter()
                        .map(|s| scene(s.timestamp_ms, s.phash.reverse_bits()))
                        .collect();
                    let views = WholeViews {
                        crops: fp.scenes.iter().map(|s| view(s.phash)).collect(),
                        mirror_crops: mirrored.iter().map(|s| view(s.phash)).collect(),
                        mirrored,
                    };
                    (*id, views)
                })
                .collect();
            let params = WholeFileParams::default();
            let (files, sampled_files) = whole_index_files(&corpus, &crops, params);
            assert!(sampled_files >= 2, "the long files must exceed the budget");
            let all = sampled_candidate_pairs(&corpus, &crops, &files, params, None);
            let first = corpus[0].0;
            for pair in [
                ordered_pair(first, mirror_copy),
                ordered_pair(first, crop_copy),
                ordered_pair(long_a, long_b),
            ] {
                assert!(all.contains(&pair), "the fixture must produce {pair:?}");
            }
            let ids: Vec<FileId> = corpus.iter().map(|(id, _)| *id).collect();
            let subsets = ids.iter().map(|id| BTreeSet::from([*id])).chain([
                ids.iter().copied().collect(),
                ids[..2].iter().copied().collect(),
            ]);
            for queries in subsets {
                let sorted =
                    sampled_candidate_pairs(&corpus, &crops, &files, params, Some(&queries));
                assert_eq!(
                    streamed_candidate_pairs(&corpus, &crops, &queries, params),
                    sorted,
                    "queries {queries:?}"
                );
            }
        }
    }

    /// 정보 있는 장면이 예산(274개 이상 × 키 15개)을 넘는 긴 원본도 간격 표본 장면의 view 키를 남긴다.
    /// view 키를 먼저 버리면 나중에 들어온 크롭 사본·미러 크롭 사본이 증분에서 후보가 되지 못하고 처음 검사만
    /// 찾았다.
    #[test]
    fn incremental_crop_copies_of_a_long_original_match_the_cold_scan() {
        let mut st = 0x10A6_C409_0000_0001_u64;
        let len = 400_u64;
        let mut random = || -> Vec<u64> { (0..len).map(|_| splitmix64(&mut st) | 1).collect() };
        // 원본 장면·가운데 영역 view 0·미러·미러의 가운데 영역 view 0.
        let (base, center, mirror, mirror_center) = (random(), random(), random(), random());
        let scenes = |h: &[u64]| -> Vec<SceneHash> {
            (0..len).zip(h).map(|(i, &h)| scene(i * 1000, h)).collect()
        };
        let make_views =
            |crops: (&[u64], &[u64]), mirrored: &[u64], mirror_crops: (&[u64], &[u64])| {
                WholeViews {
                    crops: crops.0.iter().zip(crops.1).map(|(&a, &b)| [a, b]).collect(),
                    mirrored: scenes(mirrored),
                    mirror_crops: mirror_crops
                        .0
                        .iter()
                        .zip(mirror_crops.1)
                        .map(|(&a, &b)| [a, b])
                        .collect(),
                }
            };
        let (original, crop_copy, mirror_crop_copy) = (FileId(1), FileId(2), FileId(3));
        let mut corpus = vec![
            (original, fp(scenes(&base))),
            // 원본 가운데 영역(view 0) 사본.
            (crop_copy, fp(scenes(&center))),
            // 원본 미러의 가운데 영역 사본: 이 파일의 미러 = 원본 가운데 영역, 크롭 사본과 서로 미러.
            (mirror_crop_copy, fp(scenes(&mirror_center))),
        ];
        let mut crops = CropCorpus::new();
        for (id, view0, mirrored, mirror_view0) in [
            (original, &center, &mirror, &mirror_center),
            (crop_copy, &random(), &mirror_center, &random()),
            (mirror_crop_copy, &random(), &center, &random()),
        ] {
            let (view1, mirror_view1) = (random(), random());
            crops.insert(
                id,
                make_views((view0, &view1), mirrored, (mirror_view0, &mirror_view1)),
            );
        }
        for id in 4..8 {
            let (other, v0, v1, mirrored, mv0, mv1) =
                (random(), random(), random(), random(), random(), random());
            crops.insert(FileId(id), make_views((&v0, &v1), &mirrored, (&mv0, &mv1)));
            corpus.push((FileId(id), fp(scenes(&other))));
        }
        let params = WholeFileParams::default();
        let (files, sampled_files) = whole_index_files(&corpus, &crops, params);
        assert!(sampled_files >= 3, "the long files must exceed the budget");
        let cold = sampled_candidate_pairs(&corpus, &crops, &files, params, None);
        for copy in [crop_copy, mirror_crop_copy] {
            let pair = ordered_pair(original, copy);
            assert!(cold.contains(&pair), "the cold scan finds {pair:?}");
            let expected: BTreeSet<_> = cold
                .iter()
                .filter(|(a, b)| *a == copy || *b == copy)
                .copied()
                .collect();
            let queries = BTreeSet::from([copy]);
            assert_eq!(
                streamed_candidate_pairs(&corpus, &crops, &queries, params),
                expected,
                "streamed incremental candidates for {copy:?}"
            );
            assert_eq!(
                sampled_candidate_pairs(&corpus, &crops, &files, params, Some(&queries)),
                expected,
                "sorted incremental candidates for {copy:?}"
            );
        }
    }

    /// 전체 관계로 통과한 쌍의 크롭·미러 비교를 건너뛰어도, 모든 쌍을 비교하고 병합에서 버리던 이전 결과와
    /// 후보·순서가 같다(전체 통과 쌍, 미러 사본, 크롭 사본이 함께 있는 합성 코퍼스).
    #[test]
    fn verify_candidates_skipping_passed_pairs_matches_full_crop_scan() {
        for seed in [0x1234_5678_u64, 0xDEAD_BEEF, 0x5EED_F00D] {
            let mut corpus = synth_multi_corpus(3, 2, 30, seed);
            let base = corpus[0].1.scenes.clone();
            let derived = |f: fn(u64) -> u64| -> Vec<SceneHash> {
                base.iter()
                    .map(|s| scene(s.timestamp_ms, f(s.phash)))
                    .collect()
            };
            let next = corpus.iter().map(|(id, _)| id.0).max().unwrap_or(0);
            corpus.push((FileId(next + 1), fp(derived(u64::reverse_bits))));
            corpus.push((FileId(next + 2), fp(derived(|h| h.rotate_left(7)))));
            let crops: CropCorpus = corpus
                .iter()
                .map(|(id, fp)| {
                    let view = |h: u64| [h.rotate_left(7), h.rotate_left(13)];
                    let mirrored: Vec<SceneHash> = fp
                        .scenes
                        .iter()
                        .map(|s| scene(s.timestamp_ms, s.phash.reverse_bits()))
                        .collect();
                    let views = WholeViews {
                        crops: fp.scenes.iter().map(|s| view(s.phash)).collect(),
                        mirror_crops: mirrored.iter().map(|s| view(s.phash)).collect(),
                        mirrored,
                    };
                    (*id, views)
                })
                .collect();
            let params = WholeFileParams::default();
            let ids: Vec<FileId> = corpus.iter().map(|(id, _)| *id).collect();
            let pairs: BTreeSet<(FileId, FileId)> = ids
                .iter()
                .enumerate()
                .flat_map(|(i, &a)| ids[i + 1..].iter().map(move |&b| ordered_pair(a, b)))
                .collect();
            let whole = scan_whole_file_pairs_direct(&corpus, &pairs, params);
            let crop_all =
                scan_crop_pairs_direct(&corpus, &crops, &pairs, &BTreeSet::new(), params);
            assert!(
                whole.iter().any(|c| c.passes_gate),
                "the fixture must have whole-passing pairs"
            );
            assert!(
                crop_all.iter().any(|c| {
                    !whole
                        .iter()
                        .any(|w| w.passes_gate && (w.a, w.b) == (c.a, c.b))
                }),
                "the fixture must have crop/mirror-only pairs"
            );
            let reference = merge_crop_candidates(whole, crop_all);
            let set = union_candidates(pairs);
            assert_full_scan_eq(
                &verify_candidates(&corpus, &crops, &set, params),
                &reference,
            );
        }
    }

    #[test]
    fn fusion_oracle_matches_legacy_on_t1_t2_t3_shapes_chunk_one() {
        let cases: Vec<(Vec<SceneHash>, Vec<SceneHash>)> = vec![
            reencode_pair(1000),
            dispersed_pair(1000, 0xBEEF_u64),
            partial_pair(1000, 400, 200, 0xC0FF_u64),
        ];
        for (a, b) in cases {
            let corpus = vec![(FileId(1), fp(a)), (FileId(2), fp(b))];
            let legacy = scan_whole_file_candidates_legacy(&corpus, WholeFileParams::default());
            let fused =
                scan_whole_file_candidates_fused_with_chunk(&corpus, WholeFileParams::default(), 1);
            assert_full_scan_eq(&fused, &legacy);
        }
    }

    #[test]
    fn public_entry_uses_fused_default_chunk() {
        let (a, b) = reencode_pair(500);
        let corpus = vec![(FileId(1), fp(a)), (FileId(2), fp(b))];
        let via_public = scan_whole_file_candidates(&corpus, WholeFileParams::default());
        let via_fused = scan_whole_file_candidates_fused_with_chunk(
            &corpus,
            WholeFileParams::default(),
            DEFAULT_FUSION_CHUNK,
        );
        assert_full_scan_eq(&via_public, &via_fused);
    }

    #[test]
    fn median_max_bucket_compact_matches_btreemap_version() {
        let cases: Vec<Vec<(i64, usize)>> = vec![
            vec![],
            vec![(5, 3)],
            vec![(1, 2), (2, 2)],
            vec![(-3, 4), (0, 4), (7, 4)],
            vec![(2, 1), (5, 9), (9, 1)],
        ];
        for case in cases {
            let btree: BTreeMap<i64, usize> = case.iter().copied().collect();
            let compact: HashMap<i16, u16> = case
                .iter()
                .map(|&(b, v)| (i16::try_from(b).unwrap(), u16::try_from(v).unwrap()))
                .collect();
            let want = median_max_bucket(&btree);
            let got = median_max_bucket_compact(&compact);
            assert_eq!(got, want, "case {case:?}");
        }
    }

    #[test]
    fn matched_whole_scenes_returns_verified_timestamps_and_rejects_failed_gates() {
        let (mut a, mut b) = reencode_pair_seeded(60, 0x4455_6677);
        // Make scene 0 mismatch by distance 7 (> max_distance 6) so the first verified match is
        // scene 5 (a=5000ms, b=7500ms, since reencode_pair matches every 5th scene with +2500ms)
        // while the remaining span (5000..55000 / 59000 = 84.7%) still passes the 80% span gate.
        b[0].phash = a[0].phash ^ 0x7f;
        let params = WholeFileParams::default();

        let forward = matched_whole_scenes(FileId(1), &a, FileId(2), &b, params);
        assert_eq!(
            forward,
            Some(crate::MatchedScenePair {
                left_timestamp_ms: 5000,
                right_timestamp_ms: 7500,
            }),
            "rejected scene 0 (distance 7) must be excluded; first verified pair is 5000/7500ms"
        );

        let reversed = matched_whole_scenes(FileId(2), &b, FileId(1), &a, params);
        assert_eq!(
            reversed,
            Some(crate::MatchedScenePair {
                left_timestamp_ms: 7500,
                right_timestamp_ms: 5000,
            }),
            "swapping left and right must swap returned timestamps"
        );

        // Dispersed intro/outro pair fails whole_file_gate and must return None.
        let (da, db) = dispersed_pair(100, 0xBEEF_u64);
        assert_eq!(
            matched_whole_scenes(FileId(3), &da, FileId(4), &db, params),
            None,
            "pair failing whole_file_gate must return None"
        );

        // Also ensure mutating a to drop coverage below floor returns None.
        for s in a.iter_mut().skip(6) {
            s.phash = !s.phash;
        }
        assert_eq!(
            matched_whole_scenes(FileId(1), &a, FileId(2), &b, params),
            None
        );
    }

    #[test]
    fn evidence_keeps_a_passing_full_relation_before_crop_views() {
        use dupesift_fingerprint::format;
        let (a, _) = reencode_pair_seeded(60, 0x4455_6677);
        let b = a.clone();
        let crops: Vec<_> = a.iter().map(|s| [s.phash; CROP_PERCENTS.len()]).collect();
        let mut a = fp(a);
        a.scenes[0].phash ^= 0x7f;
        let (left, _) = format::encode_tier2_with_crops(&a, &crops).unwrap();
        let right = format::encode_tier2(&fp(b)).unwrap();
        assert_eq!(
            matched_whole_scene_pair(
                FileId(1),
                &left,
                FileId(2),
                &right,
                WholeFileParams::default()
            )
            .unwrap(),
            Some(crate::MatchedScenePair {
                left_timestamp_ms: 1000,
                right_timestamp_ms: 1000,
            })
        );
    }
    #[test]
    fn whole_matching_decisions_are_byte_identical_on_existing_fixtures() {
        let (ra, rb) = reencode_pair_seeded(60, 0x1122_3344);
        let (da, db) = dispersed_pair(60, 0x5566_7788);
        let corpus = vec![
            (FileId(1), fp(ra)),
            (FileId(2), fp(rb)),
            (FileId(3), fp(da)),
            (FileId(4), fp(db)),
        ];
        let params = WholeFileParams::default();
        let c1 = scan_whole_file_candidates(&corpus, params);
        let before = format!("{c1:?} {:?}", plan_whole_file_matches(&c1)).into_bytes();
        for (left_id, left) in &corpus {
            for (right_id, right) in &corpus {
                let left_blob = dupesift_fingerprint::format::encode_tier2(left).unwrap();
                let right_blob = dupesift_fingerprint::format::encode_tier2(right).unwrap();
                let _ =
                    matched_whole_scene_pair(*left_id, &left_blob, *right_id, &right_blob, params)
                        .unwrap();
            }
        }
        let c2 = scan_whole_file_candidates(&corpus, params);
        assert_eq!(
            before,
            format!("{c2:?} {:?}", plan_whole_file_matches(&c2)).into_bytes()
        );
        assert_full_scan_eq(&c1, &c2);
        let plan = plan_whole_file_matches(&c1);
        assert_eq!(plan.matches.len(), 1);
        assert_eq!(plan.matches[0].a, FileId(1));
        assert_eq!(plan.matches[0].b, FileId(2));
    }

    #[test]
    fn matched_whole_uses_full_before_an_earlier_crop_match() {
        use dupesift_fingerprint::format;
        let (a, mut b) = reencode_pair_seeded(60, 0x4455_6677);
        b[0].phash = a[0].phash ^ 0x7f;
        let crops: Vec<_> = b.iter().map(|scene| [scene.phash; 2]).collect();
        let (left, _) = format::encode_tier2_with_crops(&fp(a), &crops).unwrap();
        let right = format::encode_tier2(&fp(b)).unwrap();
        assert_eq!(
            matched_whole_scene_pair(
                FileId(1),
                &left,
                FileId(2),
                &right,
                WholeFileParams::default()
            )
            .unwrap(),
            Some(crate::MatchedScenePair {
                left_timestamp_ms: 5000,
                right_timestamp_ms: 7500
            })
        );
    }

    #[test]
    fn matched_whole_stops_after_the_current_view_when_cancelled_during_compute() {
        use dupesift_fingerprint::format;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let (a, b) = reencode_pair_seeded(60, 0x4455_6677);
        let left = format::encode_tier2(&fp(a)).unwrap();
        let right = format::encode_tier2(&fp(b)).unwrap();
        let params = WholeFileParams::default();
        assert!(
            matched_whole_scene_pair(FileId(1), &left, FileId(2), &right, params)
                .unwrap()
                .is_some(),
            "without cancellation the full view yields a pair"
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let checks = Arc::new(AtomicUsize::new(0));
        let result = crate::evidence_cancel_probe::with_hook(
            {
                let cancel = Arc::clone(&cancel);
                let checks = Arc::clone(&checks);
                // Check 1 is the entry check and check 2 passes just before the full view
                // computes: cancelling there lands while that view is computing.
                move || {
                    if checks.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
                        cancel.store(true, Ordering::Release);
                    }
                }
            },
            || {
                matched_whole_scene_pair_cancellable(
                    FileId(1),
                    &left,
                    FileId(2),
                    &right,
                    params,
                    &cancel,
                )
            },
        );
        assert!(matches!(result, Err(dupesift_core::Error::Cancelled)));
        assert_eq!(
            checks.load(Ordering::SeqCst),
            3,
            "stops at the check right after the view that was computing"
        );
    }
}
