use crate::disjoint_set::DisjointSet;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::similarity::PhashMatcher;
use dupesift_core::types::FileId;
use dupesift_core::{Error, Result};
use dupesift_db::Database;
use dupesift_db::repo::{
    DuplicateGroupsRepo, FingerprintsRepo, NearBandPosting, NearIndexRepo, NearQueryKey,
    SimilarityEdge, SimilarityEdgesRepo, SystemMetadataRepo, TrustLevel,
};
use dupesift_fingerprint::format;
use dupesift_fingerprint::tier2::SceneHash;
use dupesift_fingerprint::{CROP_PERCENTS, CropHashes, hamming_distance, hamming_distance_batch};
use rayon::prelude::*;

const PHASH_BITS: u32 = 64;
const NEAR_INDEX_PARAMS_KEY: &str = "near_index_params_v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LshParams {
    bands: usize,
    max_distance: u32,
}

impl LshParams {
    /// 7밴드 × 9비트(63비트, 최상위 1비트는 밴드에 넣지 않는다). 거리 6 이하는 비둘기집으로 한 밴드가
    /// 반드시 같고, 8비트 밴드보다 우연히 같은 밴드 값이 1/2로 줄어 후보가 적다.
    pub const DEFAULT_BANDS: usize = 7;
    pub const DEFAULT_MAX_DISTANCE: u32 = 6;

    pub fn new(bands: usize, max_distance: u32) -> Result<Self> {
        let bands_u32 = u32::try_from(bands)
            .map_err(|_| Error::Unsupported(format!("LSH band count {bands} is out of range")))?;
        if bands_u32 == 0 || bands_u32 > PHASH_BITS {
            return Err(Error::Unsupported(format!(
                "LSH band count {bands} must be between 1 and {PHASH_BITS}"
            )));
        }
        if max_distance > PHASH_BITS {
            return Err(Error::Unsupported(format!(
                "LSH max_distance {max_distance} cannot exceed {PHASH_BITS} bits"
            )));
        }
        Ok(Self {
            bands,
            max_distance,
        })
    }

    #[must_use]
    pub fn bands(&self) -> usize {
        self.bands
    }

    #[must_use]
    pub fn max_distance(&self) -> u32 {
        self.max_distance
    }

    /// 밴드 하나의 비트 수. 64를 나누어떨어지지 않으면 남는 최상위 비트는 어느 밴드에도 넣지 않는다.
    #[must_use]
    pub fn band_bits(&self) -> u32 {
        PHASH_BITS / self.bands_u32()
    }

    #[must_use]
    pub fn guarantees_recall(&self) -> bool {
        self.bands_u32() > self.max_distance
    }

    fn bands_u32(&self) -> u32 {
        u32::try_from(self.bands).unwrap_or(PHASH_BITS)
    }

    pub(crate) fn for_each_band(&self, phash: u64, f: impl FnMut(u8, u64)) {
        crate::for_each_lsh_band(self.bands_u32(), self.band_bits(), phash, f);
    }
}

impl Default for LshParams {
    fn default() -> Self {
        Self {
            bands: Self::DEFAULT_BANDS,
            max_distance: Self::DEFAULT_MAX_DISTANCE,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NearMatch {
    pub file_id: FileId,
    pub distance: u32,
}

#[derive(Debug, Clone)]
pub struct LshIndex {
    params: LshParams,
    buckets: HashMap<(u8, u64), Vec<FileId>>,
    phash_of: HashMap<FileId, u64>,
    skipped_uninformative: usize,
}

impl LshIndex {
    #[must_use]
    pub fn build<I>(items: I, params: LshParams) -> Self
    where
        I: IntoIterator<Item = (FileId, u64)>,
    {
        let mut phash_of: HashMap<FileId, u64> = HashMap::new();
        let mut skipped_uninformative = 0usize;
        for (file_id, phash) in items {
            if phash == 0 {
                skipped_uninformative += 1;
                continue;
            }
            phash_of.insert(file_id, phash);
        }
        // buckets는 phash_of가 최종적으로 담고 있는 phash를 기준으로만
        // 인덱싱한다 — 밴드를 먼저 넣어두고 나중에 들어온 phash로 phash_of만
        // 덮어쓰면(같은 file_id가 두 번 들어온 경우) buckets와 phash_of가
        // 서로 다른 phash를 가리키게 돼 근접 중복이 조용히 누락될 수 있다.
        let mut buckets: HashMap<(u8, u64), Vec<FileId>> = HashMap::new();
        for (&file_id, &phash) in &phash_of {
            params.for_each_band(phash, |band, value| {
                buckets.entry((band, value)).or_default().push(file_id);
            });
        }
        Self {
            params,
            buckets,
            phash_of,
            skipped_uninformative,
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.phash_of.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.phash_of.is_empty()
    }

    #[must_use]
    pub fn skipped_uninformative(&self) -> usize {
        self.skipped_uninformative
    }

    #[must_use]
    pub fn params(&self) -> LshParams {
        self.params
    }

    #[must_use]
    pub fn candidates(&self, phash: u64) -> Vec<FileId> {
        // A flat Vec + sort_unstable + dedup instead of a BTreeSet: same
        // sorted-unique output (BTreeSet iteration is sorted with no
        // duplicates, exactly what sort_unstable+dedup produces), but
        // without a tree-node allocation per candidate — one contiguous,
        // cache-friendly buffer instead.
        let mut candidates = Vec::with_capacity(32);
        self.params.for_each_band(phash, |band, value| {
            if let Some(ids) = self.buckets.get(&(band, value)) {
                candidates.extend(ids.iter().copied());
            }
        });
        candidates.sort_unstable();
        candidates.dedup();
        candidates
    }

    #[must_use]
    pub fn query(&self, phash: u64) -> Vec<NearMatch> {
        let mut matches: Vec<NearMatch> = self
            .candidates(phash)
            .into_iter()
            .filter_map(|file_id| {
                let other = *self.phash_of.get(&file_id)?;
                let distance = hamming_distance(phash, other);
                (distance <= self.params.max_distance).then_some(NearMatch { file_id, distance })
            })
            .collect();
        matches.sort_unstable_by(|a, b| {
            a.distance
                .cmp(&b.distance)
                .then_with(|| a.file_id.cmp(&b.file_id))
        });
        matches
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NearEdge {
    pub a: FileId,
    pub b: FileId,
    pub distance: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NearGroup {
    pub members: Vec<FileId>,
    pub edges: Vec<NearEdge>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NearDuplicatePlan {
    pub groups: Vec<NearGroup>,
    pub candidate_pairs_examined: usize,
    pub skipped_uninformative: usize,
}

#[must_use]
pub fn plan_near_duplicates<I>(items: I, params: LshParams) -> NearDuplicatePlan
where
    I: IntoIterator<Item = (FileId, u64)>,
{
    plan_full_hashes(items, params, true)
}

fn plan_full_hashes(
    items: impl IntoIterator<Item = (FileId, u64)>,
    params: LshParams,
    refine: bool,
) -> NearDuplicatePlan {
    let index = LshIndex::build(items, params);

    let mut ids: Vec<FileId> = index.phash_of.keys().copied().collect();
    ids.sort_unstable();
    let position: HashMap<FileId, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();

    // Per-id candidate search only reads the shared, already-built `index`,
    // so it's embarrassingly parallel; the union-find itself is inherently
    // sequential (each union depends on prior ones), so it's kept as a
    // serial merge pass over the parallel-computed edges. Collecting through
    // `.par_iter().collect()` before the merge preserves the exact same
    // per-id, per-candidate order as the old sequential loop, so `edges`
    // (and every dsu.union call) happens in identical order regardless of
    // which worker thread finishes first — required for this crate's
    // determinism guarantees.
    let per_id: Vec<(usize, Vec<NearEdge>)> = ids
        .par_iter()
        .map(|&id| {
            let phash = index.phash_of[&id];
            let candidates: Vec<FileId> = index
                .candidates(phash)
                .into_iter()
                .filter(|&cand| cand > id)
                .collect();
            if candidates.is_empty() {
                return (0, Vec::new());
            }
            let hashes: Vec<u64> = candidates.iter().map(|c| index.phash_of[c]).collect();
            let distances = hamming_distance_batch(phash, &hashes);
            let examined = candidates.len();
            let local_edges: Vec<NearEdge> = candidates
                .into_iter()
                .zip(distances)
                .filter_map(|(cand, distance)| {
                    (distance <= params.max_distance).then_some(NearEdge {
                        a: id,
                        b: cand,
                        distance,
                    })
                })
                .collect();
            (examined, local_edges)
        })
        .collect();

    let mut dsu = DisjointSet::new(ids.len());
    let mut edges: Vec<NearEdge> = Vec::new();
    let mut candidate_pairs_examined = 0usize;
    for (examined, local_edges) in per_id {
        candidate_pairs_examined += examined;
        for edge in local_edges {
            dsu.union(position[&edge.a], position[&edge.b]);
            edges.push(edge);
        }
    }

    let groups = assemble_groups(&ids, &position, &mut dsu, edges);
    let groups = if refine {
        refine_near_groups(groups, |a, b| {
            let (Some(&ha), Some(&hb)) = (index.phash_of.get(&a), index.phash_of.get(&b)) else {
                return false;
            };
            hamming_distance(ha, hb) <= params.max_distance
        })
    } else {
        groups
    };
    NearDuplicatePlan {
        groups,
        candidate_pairs_examined,
        skipped_uninformative: index.skipped_uninformative,
    }
}

fn assemble_groups(
    ids: &[FileId],
    position: &HashMap<FileId, usize>,
    dsu: &mut DisjointSet,
    edges: Vec<NearEdge>,
) -> Vec<NearGroup> {
    let mut members_by_root: BTreeMap<usize, Vec<FileId>> = BTreeMap::new();
    for &id in ids {
        let root = dsu.find(position[&id]);
        members_by_root.entry(root).or_default().push(id);
    }
    let mut edges_by_root: BTreeMap<usize, Vec<NearEdge>> = BTreeMap::new();
    for edge in edges {
        let root = dsu.find(position[&edge.a]);
        edges_by_root.entry(root).or_default().push(edge);
    }

    let mut groups: Vec<NearGroup> = members_by_root
        .into_iter()
        .filter(|(_, members)| members.len() >= 2)
        .map(|(root, mut members)| {
            members.sort_unstable();
            let mut group_edges = edges_by_root.remove(&root).unwrap_or_default();
            group_edges.sort_unstable_by(|x, y| x.a.cmp(&y.a).then_with(|| x.b.cmp(&y.b)));
            NearGroup {
                members,
                edges: group_edges,
            }
        })
        .collect();
    groups.sort_by_key(|g| g.members[0]);
    groups
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NearRebuildOutcome {
    pub groups_cleared: usize,
    pub groups_created: usize,
    pub members_added: usize,
    pub edges_added: usize,
    pub skipped_uninformative: usize,
    pub candidate_pairs_examined: usize,
}

pub fn rebuild_near_duplicate_groups(
    db: &mut Database,
    params: LshParams,
    now_unix_s: i64,
) -> Result<NearRebuildOutcome> {
    // LSH 인덱스 빌드+매칭(plan_near_duplicates)은 트랜잭션 밖에서 계산한다 —
    // whole.rs의 rebuild_whole_file_groups와 동일한 이유(SQLite 쓰기 락을
    // 계산 시간만큼 잡아두지 않기 위해). 그룹 정리+결과 반영만 트랜잭션으로 묶는다.
    let hashes = load_active_near_hashes(&FingerprintsRepo::new(db.conn()))?;
    // Refine only after adding crop edges and verifying scenes, as in the incremental pass.
    let candidates = plan_full_hashes(hashes.iter().map(|(&id, h)| (id, h.full)), params, false);
    let mut edges: Vec<NearEdge> = candidates
        .groups
        .iter()
        .flat_map(|group| group.edges.iter().copied())
        .collect();
    let (crop_edges, crop_examined) = crop_candidate_edges(&hashes, params);
    edges.extend(crop_edges);
    dedup_edges(&mut edges);
    let mut plan = plan_from_edges(
        verify_near_edges(db, edges, params)?,
        candidates.candidate_pairs_examined + crop_examined,
        candidates.skipped_uninformative,
    );
    plan.groups = refine_near_groups_with_db(db, plan.groups, params)?;
    let index_files: Vec<_> = hashes
        .iter()
        .map(|(&file_id, h)| (file_id, h.full, near_postings(*h, params)))
        .collect();
    let params_fingerprint = near_params_fingerprint(params);
    db.transaction(|conn| {
        let groups = DuplicateGroupsRepo::new(conn);
        let edges_repo = SimilarityEdgesRepo::new(conn);
        let index = NearIndexRepo::new(conn);
        let groups_cleared = groups.delete_transitive_by_trust(TrustLevel::VeryLikely)?;
        index.rebuild(&index_files)?;
        SystemMetadataRepo::new(conn).set(NEAR_INDEX_PARAMS_KEY, &params_fingerprint)?;
        write_near_plan(&groups, &edges_repo, &plan, now_unix_s, groups_cleared)
    })
}

/// Probing helper: candidate edges examined during near duplicate detection
/// (both full-hash candidates and crop-hash candidates).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NearCandidateProbeEdge {
    pub a: FileId,
    pub b: FileId,
    pub distance: u32,
    pub is_crop: bool,
}

pub fn probe_near_candidate_edges(
    db: &Database,
    params: LshParams,
) -> Result<Vec<NearCandidateProbeEdge>> {
    let hashes = load_active_near_hashes(&FingerprintsRepo::new(db.conn()))?;
    let candidates = plan_near_duplicates(hashes.iter().map(|(&id, h)| (id, h.full)), params);
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    for group in &candidates.groups {
        for edge in &group.edges {
            let pair = (edge.a.min(edge.b), edge.a.max(edge.b));
            if seen.insert(pair) {
                result.push(NearCandidateProbeEdge {
                    a: pair.0,
                    b: pair.1,
                    distance: edge.distance,
                    is_crop: false,
                });
            }
        }
    }
    let (crop_edges, _) = crop_candidate_edges(&hashes, params);
    for edge in crop_edges {
        let pair = (edge.a.min(edge.b), edge.a.max(edge.b));
        if seen.insert(pair) {
            result.push(NearCandidateProbeEdge {
                a: pair.0,
                b: pair.1,
                distance: edge.distance,
                is_crop: true,
            });
        }
    }
    result.sort_by_key(|e| (e.a, e.b));
    Ok(result)
}

pub fn rebuild_near_duplicate_groups_incremental(
    db: &mut Database,
    params: LshParams,
    now_unix_s: i64,
    changed: &BTreeSet<FileId>,
) -> Result<NearRebuildOutcome> {
    let params_fingerprint = near_params_fingerprint(params);
    let index_is_ready = SystemMetadataRepo::new(db.conn())
        .get(NEAR_INDEX_PARAMS_KEY)?
        .as_deref()
        == Some(params_fingerprint.as_str());
    if !index_is_ready {
        return rebuild_near_duplicate_groups(db, params, now_unix_s);
    }
    let mut effective_changed = changed.clone();
    effective_changed.extend(NearIndexRepo::new(db.conn()).difference_from_active_tier1()?);
    if effective_changed.is_empty() {
        return Ok(NearRebuildOutcome::default());
    }
    let active_changed = update_near_index_for_changed(db, params, &effective_changed)?;
    // Stored groups omit edges discarded during refinement. Walk both the old
    // memberships and the current verified neighbours to recover split bridges.
    let mut affected = effective_changed.clone();
    let mut frontier: Vec<_> = effective_changed.into_iter().collect();
    let mut active = active_changed;
    let mut edges = Vec::new();
    let mut examined = 0;
    let repo = SimilarityEdgesRepo::new(db.conn());
    while !frontier.is_empty() {
        let previous = repo.list_transitive_for_files(TrustLevel::VeryLikely, &frontier)?;
        let (candidates, count) = collect_changed_near_edges(db, params, &active)?;
        examined += count;
        let verified = verify_near_edges(db, candidates, params)?;
        frontier = previous
            .iter()
            .flat_map(|e| [e.file_a, e.file_b])
            .chain(verified.iter().flat_map(|e| [e.a, e.b]))
            .filter(|id| affected.insert(*id))
            .collect();
        edges.extend(verified);
        if !frontier.is_empty() {
            active = near_hashes_by_ids(&FingerprintsRepo::new(db.conn()), &frontier)?
                .into_iter()
                .collect();
        }
    }
    let affected_files: Vec<_> = affected.into_iter().collect();
    dedup_edges(&mut edges);
    let mut plan = plan_from_edges(
        edges,
        examined,
        NearIndexRepo::new(db.conn()).uninformative_count()?,
    );
    plan.groups = refine_near_groups_with_db(db, plan.groups, params)?;

    db.transaction(|conn| {
        let groups = DuplicateGroupsRepo::new(conn);
        let edges_repo = SimilarityEdgesRepo::new(conn);
        let groups_cleared =
            groups.delete_transitive_for_files(TrustLevel::VeryLikely, &affected_files)?;
        write_near_plan(&groups, &edges_repo, &plan, now_unix_s, groups_cleared)
    })
}

fn update_near_index_for_changed(
    db: &mut Database,
    params: LshParams,
    changed: &BTreeSet<FileId>,
) -> Result<BTreeMap<FileId, NearHashes>> {
    let ids: Vec<_> = changed.iter().copied().collect();
    let active: BTreeMap<FileId, NearHashes> =
        near_hashes_by_ids(&FingerprintsRepo::new(db.conn()), &ids)?
            .into_iter()
            .collect();
    db.transaction(|conn| {
        let index = NearIndexRepo::new(conn);
        for &file_id in changed {
            let Some(&hashes) = active.get(&file_id) else {
                index.remove_file(file_id)?;
                continue;
            };
            index.replace_file(file_id, hashes.full, &near_postings(hashes, params))?;
        }
        Ok(())
    })?;
    Ok(active)
}

fn collect_changed_near_edges(
    db: &Database,
    params: LshParams,
    active_changed: &BTreeMap<FileId, NearHashes>,
) -> Result<(Vec<NearEdge>, usize)> {
    let index = NearIndexRepo::new(db.conn());
    let mut query_keys = Vec::with_capacity(active_changed.len().saturating_mul(params.bands()));
    for (&query_file_id, &hashes) in active_changed {
        if hashes.full == 0 {
            continue;
        }
        for_each_near_query_key(hashes, params, |band, band_value| {
            query_keys.push(NearQueryKey {
                query_file_id,
                band,
                band_value,
            });
        });
    }
    let mut candidates_by_query = BTreeMap::<FileId, Vec<FileId>>::new();
    for (query, candidate, _) in index.candidates(&query_keys)? {
        if query == candidate {
            continue;
        }
        candidates_by_query
            .entry(query)
            .or_default()
            .push(candidate);
    }
    let mut candidate_ids: Vec<FileId> = candidates_by_query.values().flatten().copied().collect();
    candidate_ids.sort_unstable();
    candidate_ids.dedup();
    let candidate_hashes = near_hashes_by_ids(&FingerprintsRepo::new(db.conn()), &candidate_ids)?;

    let mut candidate_pairs_examined = 0usize;
    let mut edges = Vec::new();
    for (query, mut candidates) in candidates_by_query {
        candidates.sort_unstable();
        candidates.dedup();
        let Some(&query_hashes) = active_changed.get(&query) else {
            continue;
        };
        candidate_pairs_examined += candidates.len();
        edges.extend(candidates.into_iter().filter_map(|candidate| {
            let distance = near_distance(query_hashes, *candidate_hashes.get(&candidate)?, params)?;
            Some(NearEdge {
                a: query.min(candidate),
                b: query.max(candidate),
                distance,
            })
        }));
    }

    // During upgrade the changed side can still lack mirrors. Probe the new
    // side too, without rebuilding unrelated groups or storing mirror postings.
    if active_changed.values().any(|h| h.mirrors.is_none()) {
        let all = load_active_near_hashes(&FingerprintsRepo::new(db.conn()))?;
        for (&query, &hashes) in active_changed.iter().filter(|(_, h)| h.mirrors.is_none()) {
            for (&other, &other_hashes) in all
                .iter()
                .filter(|(id, h)| **id != query && h.mirrors.is_some())
            {
                candidate_pairs_examined += 1;
                if let Some(distance) = near_distance(hashes, other_hashes, params) {
                    edges.push(NearEdge {
                        a: query.min(other),
                        b: query.max(other),
                        distance,
                    });
                }
            }
        }
    }
    dedup_edges(&mut edges);
    Ok((edges, candidate_pairs_examined))
}

fn plan_from_edges(
    edges: Vec<NearEdge>,
    candidate_pairs_examined: usize,
    skipped_uninformative: usize,
) -> NearDuplicatePlan {
    let mut ids: Vec<FileId> = edges.iter().flat_map(|edge| [edge.a, edge.b]).collect();
    ids.sort_unstable();
    ids.dedup();
    let position: HashMap<FileId, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let mut dsu = DisjointSet::new(ids.len());
    for edge in &edges {
        dsu.union(position[&edge.a], position[&edge.b]);
    }
    NearDuplicatePlan {
        groups: assemble_groups(&ids, &position, &mut dsu, edges),
        candidate_pairs_examined,
        skipped_uninformative,
    }
}

/// Dense multi-member cores (e.g. many encode variants of one source) may miss a few pairwise
/// edges while remaining hub-connected with multiple independent shared neighbors. Require at
/// least this degree and shared-neighbor count before allowing an unverified non-edge pair.
const NEAR_DENSE_CORE_MIN_SUPPORT: usize = 3;

fn relabel_groups(groups: &mut [NearGroup], ids: &HashMap<FileId, FileId>) {
    for group in groups.iter_mut() {
        let map = |id: FileId| ids.get(&id).copied().unwrap_or(id);
        for member in &mut group.members {
            *member = map(*member);
        }
        group.members.sort_unstable();
        for e in &mut group.edges {
            let (a, b) = (map(e.a), map(e.b));
            (e.a, e.b) = (a.min(b), a.max(b));
        }
        group.edges.sort_unstable_by_key(|e| (e.a, e.b));
    }
    groups.sort_by(|a, b| a.members.cmp(&b.members));
}

fn refine_near_groups_with_db(
    db: &Database,
    mut groups: Vec<NearGroup>,
    params: LshParams,
) -> Result<Vec<NearGroup>> {
    let mut probe_ids: Vec<FileId> = groups
        .iter()
        .filter(|g| !is_clique_or_pair(g))
        .flat_map(|g| g.members.iter().copied())
        .collect();
    if probe_ids.is_empty() {
        return Ok(groups);
    }
    probe_ids.sort_unstable();
    probe_ids.dedup();
    // Bridge tie breaks use ID order. Assign stable ranks only inside the
    // refinement graph, resolving all evidence and output back to real IDs.
    let mut files =
        dupesift_db::repo::FilesRepo::new(db.conn()).list_active_previews_by_ids(&probe_ids)?;
    if files.len() != probe_ids.len() {
        return Err(dupesift_core::Error::Unsupported(
            "Missing active near-group member".into(),
        ));
    }
    files.sort_by_cached_key(|f| f.path.compare_key());
    let ranks: HashMap<_, _> = files
        .iter()
        .map(|f| f.id)
        .zip(probe_ids.iter().copied())
        .collect();
    let original: HashMap<_, _> = ranks.iter().map(|(&id, &rank)| (rank, id)).collect();
    relabel_groups(&mut groups, &ranks);
    let fingerprints = FingerprintsRepo::new(db.conn());
    let hashes = near_hashes_by_ids(&fingerprints, &probe_ids)?;
    let scenes = load_scene_views_by_ids(&fingerprints, &probe_ids)?;
    let audio_gate_data = crate::audio_gate::load_phash_inputs(db, &probe_ids, true)?;
    let audio_rejects = |a: FileId, b: FileId| {
        audio_gate_data
            .as_ref()
            .is_some_and(|gate| gate.rejects_voted(a, b))
    };
    let mut refined = refine_near_groups(
        groups,
        DbNearVerifier {
            agrees: |a, b| {
                let (a, b) = (original[&a], original[&b]);
                let (Some(&ha), Some(&hb)) = (hashes.get(&a), hashes.get(&b)) else {
                    return false;
                };
                if verified_near_distance(ha, hb, scenes.get(&a), scenes.get(&b), params).is_none()
                {
                    return false;
                }
                !audio_rejects(a, b)
            },
            vetoes_exemption: |a, b| audio_rejects(original[&a], original[&b]),
        },
    );
    relabel_groups(&mut refined, &original);
    Ok(refined)
}

/// Direct verification used while refining a near component.
trait NearVerifier {
    fn agrees(&mut self, a: FileId, b: FileId) -> bool;

    /// Whether direct evidence says `a` and `b` differ even though enough shared neighbors would
    /// let the dense-core exemption keep them together without a direct check. Shared neighbors
    /// prove a shared source, not a shared time window: two disjoint clips of one static talk
    /// share the original and its re-encodes, but their speech differs.
    fn vetoes_dense_exemption(&mut self, _a: FileId, _b: FileId) -> bool {
        false
    }
}

impl<F: FnMut(FileId, FileId) -> bool> NearVerifier for F {
    fn agrees(&mut self, a: FileId, b: FileId) -> bool {
        self(a, b)
    }
}

/// DB-stage verifier: scene/pHash agreement plus the static-background audio gate, which also
/// vetoes the dense-core exemption.
struct DbNearVerifier<A, V> {
    agrees: A,
    vetoes_exemption: V,
}

impl<A, V> NearVerifier for DbNearVerifier<A, V>
where
    A: FnMut(FileId, FileId) -> bool,
    V: FnMut(FileId, FileId) -> bool,
{
    fn agrees(&mut self, a: FileId, b: FileId) -> bool {
        (self.agrees)(a, b)
    }

    fn vetoes_dense_exemption(&mut self, a: FileId, b: FileId) -> bool {
        (self.vetoes_exemption)(a, b)
    }
}

fn is_clique_or_pair(group: &NearGroup) -> bool {
    let n = group.members.len();
    n <= 2 || group.edges.len() >= n * (n - 1) / 2
}

fn refine_near_groups<F>(groups: Vec<NearGroup>, mut directly_agrees: F) -> Vec<NearGroup>
where
    F: NearVerifier,
{
    let mut cache: HashMap<(FileId, FileId), bool> = HashMap::new();
    let mut out = Vec::with_capacity(groups.len());
    for group in groups {
        let all_edges = group.edges.clone();
        let mut raw = Vec::new();
        refine_near_component(group, &mut directly_agrees, &mut cache, &mut raw);
        if raw.len() <= 1 {
            out.extend(raw);
        } else {
            out.extend(assign_bridges_disjoint(
                raw,
                &all_edges,
                &mut directly_agrees,
                &mut cache,
            ));
        }
    }
    out.sort_by(|a, b| a.members.cmp(&b.members));
    out
}

fn pair_agrees_cached<F>(
    a: FileId,
    b: FileId,
    directly_agrees: &mut F,
    cache: &mut HashMap<(FileId, FileId), bool>,
) -> bool
where
    F: NearVerifier,
{
    if a == b {
        return true;
    }
    let key = (a.min(b), a.max(b));
    if let Some(&cached) = cache.get(&key) {
        return cached;
    }
    let agreed = directly_agrees.agrees(key.0, key.1);
    cache.insert(key, agreed);
    agreed
}

struct ComponentGraph<'a> {
    members: &'a [FileId],
    edges: &'a [NearEdge],
    endpoints: Vec<(usize, usize)>,
    adj: Vec<Vec<(usize, usize)>>,
}

impl<'a> ComponentGraph<'a> {
    fn build(members: &'a [FileId], edges: &'a [NearEdge]) -> Self {
        let pos: HashMap<FileId, usize> =
            members.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        let mut adj = vec![Vec::new(); members.len()];
        let mut endpoints = Vec::with_capacity(edges.len());
        for (ei, edge) in edges.iter().enumerate() {
            let u = pos[&edge.a];
            let v = pos[&edge.b];
            endpoints.push((u, v));
            adj[u].push((v, ei));
            adj[v].push((u, ei));
        }
        for list in &mut adj {
            list.sort_unstable_by_key(|&(nbr, _)| nbr);
        }
        Self {
            members,
            edges,
            endpoints,
            adj,
        }
    }

    fn has_edge(&self, u: usize, v: usize) -> bool {
        self.adj[u]
            .binary_search_by_key(&v, |&(nbr, _)| nbr)
            .is_ok()
    }

    fn common_neighbors(&self, left: usize, right: usize) -> usize {
        let (left_adj, right_adj) = (&self.adj[left], &self.adj[right]);
        let (mut li, mut ri, mut count) = (0, 0, 0);
        while li < left_adj.len() && ri < right_adj.len() {
            match left_adj[li].0.cmp(&right_adj[ri].0) {
                std::cmp::Ordering::Less => li += 1,
                std::cmp::Ordering::Greater => ri += 1,
                std::cmp::Ordering::Equal => {
                    count += 1;
                    li += 1;
                    ri += 1;
                }
            }
        }
        count
    }

    fn side_without_edge(&self, start: usize, skip_edge: usize) -> Vec<bool> {
        let mut in_side = vec![false; self.members.len()];
        let mut stack = vec![start];
        in_side[start] = true;
        while let Some(u) = stack.pop() {
            for &(v, ei) in &self.adj[u] {
                if ei == skip_edge || in_side[v] {
                    continue;
                }
                in_side[v] = true;
                stack.push(v);
            }
        }
        in_side
    }

    fn tarjan_bridges(&self) -> Vec<usize> {
        struct State {
            timer: usize,
            disc: Vec<usize>,
            low: Vec<usize>,
            bridges: Vec<usize>,
        }
        fn dfs(g: &ComponentGraph<'_>, u: usize, parent_edge: Option<usize>, st: &mut State) {
            st.timer += 1;
            st.disc[u] = st.timer;
            st.low[u] = st.timer;
            for &(v, ei) in &g.adj[u] {
                if Some(ei) == parent_edge {
                    continue;
                }
                if st.disc[v] == 0 {
                    dfs(g, v, Some(ei), st);
                    st.low[u] = st.low[u].min(st.low[v]);
                    if st.low[v] > st.disc[u] {
                        st.bridges.push(ei);
                    }
                } else {
                    st.low[u] = st.low[u].min(st.disc[v]);
                }
            }
        }
        let n = self.members.len();
        let mut st = State {
            timer: 0,
            disc: vec![0; n],
            low: vec![0; n],
            bridges: Vec::new(),
        };
        for u in 0..n {
            if st.disc[u] == 0 {
                dfs(self, u, None, &mut st);
            }
        }
        st.bridges.sort_unstable();
        st.bridges
    }

    fn biconnected_edge_blocks(&self) -> Vec<Vec<usize>> {
        struct State {
            timer: usize,
            disc: Vec<usize>,
            low: Vec<usize>,
            edge_stack: Vec<usize>,
            blocks: Vec<Vec<usize>>,
        }
        fn dfs(g: &ComponentGraph<'_>, u: usize, parent_edge: Option<usize>, st: &mut State) {
            st.timer += 1;
            st.disc[u] = st.timer;
            st.low[u] = st.timer;
            for &(v, ei) in &g.adj[u] {
                if Some(ei) == parent_edge {
                    continue;
                }
                if st.disc[v] == 0 {
                    st.edge_stack.push(ei);
                    dfs(g, v, Some(ei), st);
                    st.low[u] = st.low[u].min(st.low[v]);
                    if st.low[v] >= st.disc[u] {
                        let mut block = Vec::new();
                        while let Some(popped) = st.edge_stack.pop() {
                            block.push(popped);
                            if popped == ei {
                                break;
                            }
                        }
                        block.sort_unstable();
                        st.blocks.push(block);
                    }
                } else if st.disc[v] < st.disc[u] {
                    st.edge_stack.push(ei);
                    st.low[u] = st.low[u].min(st.disc[v]);
                }
            }
        }
        let n = self.members.len();
        let mut st = State {
            timer: 0,
            disc: vec![0; n],
            low: vec![0; n],
            edge_stack: Vec::new(),
            blocks: Vec::new(),
        };
        for u in 0..n {
            if st.disc[u] == 0 {
                dfs(self, u, None, &mut st);
            }
        }
        st.blocks
    }
}

fn groups_from_edge_subset(edges: Vec<NearEdge>) -> Vec<NearGroup> {
    if edges.is_empty() {
        return Vec::new();
    }
    let mut ids: Vec<FileId> = edges.iter().flat_map(|edge| [edge.a, edge.b]).collect();
    ids.sort_unstable();
    ids.dedup();
    let position: HashMap<FileId, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let mut dsu = DisjointSet::new(ids.len());
    for edge in &edges {
        dsu.union(position[&edge.a], position[&edge.b]);
    }
    assemble_groups(&ids, &position, &mut dsu, edges)
}

fn bridge_has_direct_support<F>(
    g: &ComponentGraph<'_>,
    bridge_edge: usize,
    directly_agrees: &mut F,
    cache: &mut HashMap<(FileId, FileId), bool>,
) -> bool
where
    F: NearVerifier,
{
    let (u, v) = g.endpoints[bridge_edge];
    let in_u = g.side_without_edge(u, bridge_edge);
    // Re-verify both bridge endpoints directly against the opposite side (O(n)):
    // exact for degree-1 leaves and bridges linking two sub-components.
    for (idx, &on_u) in in_u.iter().enumerate() {
        if on_u
            && idx != u
            && pair_agrees_cached(g.members[idx], g.members[v], directly_agrees, cache)
        {
            return true;
        }
        if !on_u
            && idx != v
            && pair_agrees_cached(g.members[u], g.members[idx], directly_agrees, cache)
        {
            return true;
        }
    }
    false
}

fn try_split_unverified_blocks<F>(
    g: &ComponentGraph<'_>,
    directly_agrees: &mut F,
    cache: &mut HashMap<(FileId, FileId), bool>,
) -> Option<Vec<Vec<NearEdge>>>
where
    F: NearVerifier,
{
    let blocks = g.biconnected_edge_blocks();
    if blocks.len() < 2 {
        return None;
    }
    let block_nodes: Vec<BTreeSet<usize>> = blocks
        .iter()
        .map(|edge_ids| {
            edge_ids
                .iter()
                .flat_map(|&ei| {
                    let (u, v) = g.endpoints[ei];
                    [u, v]
                })
                .collect()
        })
        .collect();
    let mut dsu = DisjointSet::new(blocks.len());
    for i in 0..blocks.len() {
        for j in (i + 1)..blocks.len() {
            let shared: BTreeSet<usize> = block_nodes[i]
                .intersection(&block_nodes[j])
                .copied()
                .collect();
            if shared.is_empty() {
                continue;
            }
            let supported = block_nodes[i]
                .iter()
                .filter(|x| !shared.contains(x))
                .any(|&x| {
                    block_nodes[j]
                        .iter()
                        .filter(|y| !shared.contains(y))
                        .any(|&y| {
                            pair_agrees_cached(g.members[x], g.members[y], directly_agrees, cache)
                        })
                });
            if supported {
                dsu.union(i, j);
            }
        }
    }
    let mut partitions: BTreeMap<usize, Vec<NearEdge>> = BTreeMap::new();
    for (idx, block) in blocks.iter().enumerate() {
        let root = dsu.find(idx);
        let entry = partitions.entry(root).or_default();
        entry.extend(block.iter().map(|&ei| g.edges[ei]));
    }
    (partitions.len() >= 2).then(|| partitions.into_values().collect())
}

fn weakest_unverified_non_edge<F>(
    g: &ComponentGraph<'_>,
    directly_agrees: &mut F,
    cache: &mut HashMap<(FileId, FileId), bool>,
) -> Option<(usize, usize)>
where
    F: NearVerifier,
{
    let n = g.members.len();
    let min_deg = g.adj.iter().map(Vec::len).min().unwrap_or(0);
    let max_deg = g.adj.iter().map(Vec::len).max().unwrap_or(0);
    let hub_dense = max_deg == n - 1 && min_deg >= NEAR_DENSE_CORE_MIN_SUPPORT;

    let mut weakest: Option<(usize, usize, usize, usize)> = None;
    for u in 0..n {
        for v in (u + 1)..n {
            if g.has_edge(u, v) {
                continue;
            }
            let common = g.common_neighbors(u, v);
            if hub_dense
                && common >= NEAR_DENSE_CORE_MIN_SUPPORT
                && !directly_agrees.vetoes_dense_exemption(g.members[u], g.members[v])
            {
                if tracing::enabled!(tracing::Level::DEBUG) {
                    let witnesses: Vec<FileId> = g.adj[u]
                        .iter()
                        .filter(|&&(w, _)| g.has_edge(v, w))
                        .map(|&(w, _)| g.members[w])
                        .collect();
                    tracing::debug!(
                        u = ?g.members[u],
                        v = ?g.members[v],
                        ?witnesses,
                        component = n,
                        "near dense-core exemption"
                    );
                }
                continue;
            }
            if pair_agrees_cached(g.members[u], g.members[v], directly_agrees, cache) {
                continue;
            }
            let candidate = (g.adj[u].len().min(g.adj[v].len()), common, u, v);
            if weakest.is_none_or(|best| candidate < best) {
                weakest = Some(candidate);
            }
        }
    }
    weakest.map(|(_, _, u, v)| (u, v))
}

fn refine_near_component<F>(
    group: NearGroup,
    directly_agrees: &mut F,
    cache: &mut HashMap<(FileId, FileId), bool>,
    out: &mut Vec<NearGroup>,
) where
    F: NearVerifier,
{
    if group.members.len() < 2 || group.edges.is_empty() {
        return;
    }
    if is_clique_or_pair(&group) {
        out.push(group);
        return;
    }

    let g = ComponentGraph::build(&group.members, &group.edges);

    // Step 1: Cut bridge edges (including single-connection degree-1 leaves) that fail direct
    // cross-cut re-verification. Each cut bridge stays as its own 2-member direct group.
    let unverified_bridges: Vec<usize> = g
        .tarjan_bridges()
        .into_iter()
        .filter(|&ei| !bridge_has_direct_support(&g, ei, directly_agrees, cache))
        .collect();
    if !unverified_bridges.is_empty() {
        let mut is_cut = vec![false; group.edges.len()];
        for &ei in &unverified_bridges {
            is_cut[ei] = true;
            let edge = group.edges[ei];
            out.push(NearGroup {
                members: vec![edge.a, edge.b],
                edges: vec![edge],
            });
        }
        let remaining: Vec<NearEdge> = group
            .edges
            .iter()
            .enumerate()
            .filter_map(|(ei, &edge)| (!is_cut[ei]).then_some(edge))
            .collect();
        for sub in groups_from_edge_subset(remaining) {
            refine_near_component(sub, directly_agrees, cache, out);
        }
        return;
    }

    // Step 2: Split biconnected blocks joined at an articulation vertex if no cross-block pair
    // directly agrees.
    if let Some(partitions) = try_split_unverified_blocks(&g, directly_agrees, cache) {
        for part_edges in partitions {
            for sub in groups_from_edge_subset(part_edges) {
                refine_near_component(sub, directly_agrees, cache, out);
            }
        }
        return;
    }

    // Step 3: Split parallel-bridge / weak biconnected components that still contain an
    // unverified non-adjacent pair without dense hub support.
    if let Some((u, v)) = weakest_unverified_non_edge(&g, directly_agrees, cache) {
        let anchor = if g.adj[u].len() <= g.adj[v].len() {
            u
        } else {
            v
        };
        let mut kept = vec![false; group.members.len()];
        kept[anchor] = true;
        for (node, slot) in kept.iter_mut().enumerate() {
            if node != anchor
                && (g.has_edge(anchor, node)
                    || pair_agrees_cached(
                        g.members[anchor],
                        g.members[node],
                        directly_agrees,
                        cache,
                    ))
            {
                *slot = true;
            }
        }
        let mut inside = Vec::new();
        let mut outside = Vec::new();
        for (ei, &edge) in group.edges.iter().enumerate() {
            let (eu, ev) = g.endpoints[ei];
            if kept[eu] && kept[ev] {
                inside.push(edge);
            } else {
                outside.push(edge);
            }
        }
        if !inside.is_empty() && !outside.is_empty() {
            for sub in groups_from_edge_subset(inside) {
                refine_near_component(sub, directly_agrees, cache, out);
            }
            for sub in groups_from_edge_subset(outside) {
                refine_near_component(sub, directly_agrees, cache, out);
            }
            return;
        }
    }

    out.push(group);
}

fn direct_edge_distance(
    edge_dist: &HashMap<(FileId, FileId), u32>,
    a: FileId,
    b: FileId,
) -> Option<u32> {
    edge_dist.get(&(a.min(b), a.max(b))).copied()
}

fn bridge_candidate_key(
    vertex: FileId,
    candidate: &BTreeSet<FileId>,
    common_to_all: &BTreeSet<FileId>,
    edge_dist: &HashMap<(FileId, FileId), u32>,
) -> crate::cluster::BridgeAssignmentKey {
    let exclusive_dist = candidate
        .iter()
        .copied()
        .filter(|&other| other != vertex && !common_to_all.contains(&other))
        .filter_map(|other| direct_edge_distance(edge_dist, vertex, other))
        .min();
    let any_dist = candidate
        .iter()
        .copied()
        .filter(|&other| other != vertex)
        .filter_map(|other| direct_edge_distance(edge_dist, vertex, other))
        .min()
        .unwrap_or(u32::MAX);
    let min_other = candidate
        .iter()
        .copied()
        .find(|&other| other != vertex)
        .unwrap_or(vertex);
    crate::cluster::BridgeAssignmentKey {
        distance: exclusive_dist.unwrap_or(any_dist),
        group_size: std::cmp::Reverse(candidate.len()),
        min_file_id: min_other,
    }
}

fn connected_member_sets(
    members: &BTreeSet<FileId>,
    all_edges: &[NearEdge],
) -> Vec<BTreeSet<FileId>> {
    if members.len() < 2 {
        return Vec::new();
    }
    let internal: Vec<NearEdge> = all_edges
        .iter()
        .copied()
        .filter(|e| members.contains(&e.a) && members.contains(&e.b))
        .collect();
    groups_from_edge_subset(internal)
        .into_iter()
        .map(|g| g.members.into_iter().collect())
        .collect()
}

fn best_contested_assignment(
    candidates: &[BTreeSet<FileId>],
    edge_dist: &HashMap<(FileId, FileId), u32>,
) -> Option<(FileId, usize, Vec<usize>)> {
    let mut owners: BTreeMap<FileId, Vec<usize>> = BTreeMap::new();
    for (ci, members) in candidates.iter().enumerate() {
        if members.len() < 2 {
            continue;
        }
        for &id in members {
            owners.entry(id).or_default().push(ci);
        }
    }
    let mut chosen: Option<(
        crate::cluster::BridgeAssignmentKey,
        FileId,
        usize,
        Vec<usize>,
    )> = None;
    for (vertex, competing) in owners {
        if competing.len() < 2 {
            continue;
        }
        let mut common_to_all = candidates[competing[0]].clone();
        for &ci in &competing[1..] {
            common_to_all.retain(|id| candidates[ci].contains(id));
        }
        let Some((best_key, winner)) = competing
            .iter()
            .map(|&ci| {
                (
                    bridge_candidate_key(vertex, &candidates[ci], &common_to_all, edge_dist),
                    ci,
                )
            })
            .min()
        else {
            continue;
        };
        let better = chosen
            .as_ref()
            .is_none_or(|(prev_key, prev_v, _, _)| (best_key, vertex) < (*prev_key, *prev_v));
        if better {
            chosen = Some((best_key, vertex, winner, competing));
        }
    }
    chosen.map(|(_, vertex, winner, competing)| (vertex, winner, competing))
}

/// Assign every contested bridge file in a split component to its single strongest-matching
/// group (`BridgeAssignmentKey`: smaller direct distance, larger group, smaller min other id).
/// Leftover singletons are dropped as groups, while every original direct edge is retained in
/// `similarity_edges` on an emitted group that contains at least one of its endpoints.
fn assign_bridges_disjoint<F>(
    raw_groups: Vec<NearGroup>,
    all_edges: &[NearEdge],
    directly_agrees: &mut F,
    cache: &mut HashMap<(FileId, FileId), bool>,
) -> Vec<NearGroup>
where
    F: NearVerifier,
{
    let mut edge_dist: HashMap<(FileId, FileId), u32> = HashMap::with_capacity(all_edges.len());
    for edge in all_edges {
        let key = (edge.a.min(edge.b), edge.a.max(edge.b));
        edge_dist
            .entry(key)
            .and_modify(|d| *d = (*d).min(edge.distance))
            .or_insert(edge.distance);
    }

    let mut candidates: Vec<BTreeSet<FileId>> = raw_groups
        .into_iter()
        .filter(|g| g.members.len() >= 2)
        .map(|g| g.members.into_iter().collect())
        .collect();

    while let Some((vertex, winner, competing)) = best_contested_assignment(&candidates, &edge_dist)
    {
        let mut extra = Vec::new();
        for ci in competing {
            if ci == winner {
                continue;
            }
            candidates[ci].remove(&vertex);
            let mut split = connected_member_sets(&candidates[ci], all_edges);
            if let Some(first) = split.pop() {
                candidates[ci] = first;
                extra.extend(split);
            } else {
                candidates[ci].clear();
            }
        }
        candidates.extend(extra);
    }

    let mut member_sets: Vec<Vec<FileId>> = candidates
        .into_iter()
        .filter(|m| m.len() >= 2)
        .map(|m| m.into_iter().collect())
        .collect();

    // Rescue any verified direct edges whose both endpoints became unassigned singletons so
    // disjoint valid pairs are never lost and no verified direct edge is orphaned.
    let mut assigned: HashMap<FileId, usize> = HashMap::new();
    for (idx, members) in member_sets.iter().enumerate() {
        for &id in members {
            assigned.insert(id, idx);
        }
    }
    let unassigned_edges: Vec<NearEdge> = all_edges
        .iter()
        .copied()
        .filter(|e| !assigned.contains_key(&e.a) && !assigned.contains_key(&e.b))
        .collect();
    if !unassigned_edges.is_empty() {
        for sub in groups_from_edge_subset(unassigned_edges) {
            let sub_edges = sub.edges.clone();
            let mut sub_raw = Vec::new();
            refine_near_component(sub, directly_agrees, cache, &mut sub_raw);
            let rescued = if sub_raw.len() <= 1 {
                sub_raw
            } else {
                assign_bridges_disjoint(sub_raw, &sub_edges, directly_agrees, cache)
            };
            for group in rescued {
                let idx = member_sets.len();
                for &id in &group.members {
                    assigned.insert(id, idx);
                }
                member_sets.push(group.members);
            }
        }
    }

    let mut out_groups: Vec<NearGroup> = member_sets
        .into_iter()
        .map(|members| NearGroup {
            members,
            edges: Vec::new(),
        })
        .collect();
    for &edge in all_edges {
        if let Some(&idx) = assigned.get(&edge.a).or_else(|| assigned.get(&edge.b)) {
            out_groups[idx].edges.push(edge);
        }
    }
    for group in &mut out_groups {
        dedup_edges(&mut group.edges);
    }
    out_groups.sort_by(|a, b| a.members.cmp(&b.members));
    out_groups
}

/// 브리지·단일 연결 전이 재검증 규칙 버전. 바뀌면 near 인덱스와 그룹을 다시 만든다.
const NEAR_BRIDGE_VERIFY_VERSION: u32 = 2;

/// near 인덱스와 저장된 edge를 만든 규칙. 바뀌면 다음 재매칭이 전체 재구성으로 저장된 edge를 갈아 끼운다.
fn near_params_fingerprint(params: LshParams) -> String {
    format!(
        "bands={};distance={};scene_verify={NEAR_SCENE_VERIFY_VERSION};crop={NEAR_CROP_VERSION};mirror=1;bridge_verify={NEAR_BRIDGE_VERIFY_VERSION};audio_gate={};fp_profile={}",
        params.bands(),
        params.max_distance(),
        crate::audio_gate::VERSION,
        format::FORMAT_VERSION,
    )
}

/// 장면 검증 규칙 버전. 2: 앞뒤 인트로·아웃트로 구간을 장면 일치율에서 뺀다.
/// 3: 한쪽이라도 장면이 적으면 검증을 건너뛰지 않고 짧은 쪽 장면 전부가 상대에 있어야 한다.
const NEAR_SCENE_VERIFY_VERSION: u32 = 3;
/// 장면 일치율에서 빼는 앞뒤 구간(정보 있는 장면 수의 %). 24분 회차의 오프닝·엔딩(각 약 1.5분)과
/// 오프닝 앞 짧은 도입부까지 덮는다.
const NEAR_INTRO_OUTRO_PCT: usize = 20;
/// 장면 pHash가 같은 장면으로 볼 최대 거리. 부분 클립·whole-file 검증과 같은 값.
const NEAR_SCENE_DISTANCE: u32 = 6;
/// 한쪽이라도 정보 있는 장면이 이보다 적으면 일치율 대신 짧은 쪽 장면 전부의 일치를 요구한다.
const NEAR_VERIFY_MIN_SCENES: usize = 3;
/// 양방향 장면 일치율 하한(%). 합성 코퍼스에서 정답 near 쌍의 최저값은 31%, 같은 채움 화면이
/// 대부분인 서로 다른 영상은 11%였다(`near_verify_probe`). 그 사이에서 정답 쪽 여유를 더 둔다.
const NEAR_MIN_SCENE_COVERAGE_PCT: usize = 20;

/// 평균 pHash가 가까운 두 파일이 장면 단위로도 같은 영상인지. 평균 화면은 같은 채움 화면(컬러 바 등)이
/// 길게 들어간 서로 다른 영상에서도 가까워지므로, 장면 대부분이 상대에게도 있어야 한다.
/// 한쪽에 정보 있는 장면이 없으면 검증할 수 없으므로 통과시킨다(recall 유지).
/// 입력은 [`informative_phashes`]로 만든 파일별 장면 pHash다(파일마다 한 번만 만든다).
#[must_use]
pub(crate) fn near_scenes_agree(a: &[u64], b: &[u64]) -> bool {
    if a.is_empty() || b.is_empty() {
        return true;
    }
    // A short side used to skip verification entirely, so a two-scene file (colour bars plus a
    // single shot) joined every file whose mean hash it resembled. A ratio over one or two scenes
    // says little, so require every scene of the shorter side to be present in the other instead.
    if a.len() < NEAR_VERIFY_MIN_SCENES || b.len() < NEAR_VERIFY_MIN_SCENES {
        let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
        return covers(short, long, 100);
    }
    let (a, b) = (body_scenes(a), body_scenes(b));
    covers(a, b, NEAR_MIN_SCENE_COVERAGE_PCT) && covers(b, a, NEAR_MIN_SCENE_COVERAGE_PCT)
}

/// 앞뒤 `NEAR_INTRO_OUTRO_PCT`%를 뺀 장면. 같은 시리즈의 다른 회차는 오프닝·엔딩(과 앞쪽 채움 화면)을
/// 공유해 장면 일치율이 하한을 넘었다. 같은 영상의 사본은 본편 전체가 고르게 맞으므로 비율이 그대로다.
fn body_scenes(scenes: &[u64]) -> &[u64] {
    let edge = scenes.len() * NEAR_INTRO_OUTRO_PCT / 100;
    &scenes[edge..scenes.len() - edge]
}

/// 정보 있는(0이 아닌) 장면 pHash만 남긴다.
#[cfg(test)]
#[must_use]
pub(crate) fn informative_phashes(scenes: &[SceneHash]) -> Vec<u64> {
    scenes.iter().map(|s| s.phash).filter(|&p| p != 0).collect()
}

/// `from`의 장면 중 하한 비율 이상이 `to`에 가까운 장면을 가지는지. 하한에 닿으면 바로 멈춘다.
fn covers(from: &[u64], to: &[u64], min_pct: usize) -> bool {
    let needed = (from.len() * min_pct).div_ceil(100);
    let similarity = PhashMatcher {
        max_distance: NEAR_SCENE_DISTANCE,
    };
    let mut matched = 0;
    for (index, &scene) in from.iter().enumerate() {
        if to
            .iter()
            .any(|&other| similarity.matches_hash(scene, other))
        {
            matched += 1;
            if matched >= needed {
                return true;
            }
        }
        if matched + (from.len() - index - 1) < needed {
            return false;
        }
    }
    false
}

/// 후보 edge 중 장면 검증을 통과한 것만 남긴다. 전체 해시로 잡힌 edge는 장면 지문이 없으면 그대로 두고,
/// 크롭 관계로만 잡힌 edge는 같은 배율 관계의 장면 검증을 통과해야 한다.
fn verify_near_edges(
    db: &Database,
    edges: Vec<NearEdge>,
    params: LshParams,
) -> Result<Vec<NearEdge>> {
    if edges.is_empty() {
        return Ok(edges);
    }
    let mut ids: Vec<FileId> = edges.iter().flat_map(|edge| [edge.a, edge.b]).collect();
    ids.sort_unstable();
    ids.dedup();
    let fingerprints = FingerprintsRepo::new(db.conn());
    let hashes = near_hashes_by_ids(&fingerprints, &ids)?;
    let scenes = load_scene_views_by_ids(&fingerprints, &ids)?;
    let audio_gate_data = crate::audio_gate::load_phash_inputs(db, &ids, true)?;
    let before = edges.len();
    let kept: Vec<NearEdge> = edges
        .into_par_iter()
        .filter_map(|edge| {
            let (Some(&ha), Some(&hb)) = (hashes.get(&edge.a), hashes.get(&edge.b)) else {
                return Some(edge);
            };
            // The first successful reflected view supplies the bridge distance.
            // Choose its direction from content, independently of insertion order.
            let (a, b, ha, hb) =
                if (ha.full, ha.crops, ha.mirrors) <= (hb.full, hb.crops, hb.mirrors) {
                    (edge.a, edge.b, ha, hb)
                } else {
                    (edge.b, edge.a, hb, ha)
                };
            let distance = verified_near_distance(ha, hb, scenes.get(&a), scenes.get(&b), params)?;
            if audio_gate_data
                .as_ref()
                .is_some_and(|gate| gate.rejects_voted(a, b))
            {
                return None;
            }
            Some(NearEdge { distance, ..edge })
        })
        .collect();
    tracing::info!(
        near_input = before,
        near_pass = kept.len(),
        "near verification"
    );
    if kept.len() < before {
        tracing::debug!(
            rejected = before - kept.len(),
            kept = kept.len(),
            "near edges rejected by scene verification"
        );
    }
    Ok(kept)
}

fn load_scene_views_by_ids(
    fingerprints: &FingerprintsRepo<'_>,
    ids: &[FileId],
) -> Result<HashMap<FileId, SceneViews>> {
    let mut scenes: HashMap<FileId, SceneViews> = HashMap::with_capacity(ids.len());
    for (file_id, blob) in fingerprints.get_active_tier2_by_ids(ids)? {
        let (fp, crops, mirrors) = format::decode_tier2_with_views(&blob)?;
        let mut views = SceneViews::new(&fp.scenes, &crops);
        if !mirrors.is_empty() {
            let reflected: Vec<_> = fp
                .scenes
                .iter()
                .zip(&mirrors)
                .map(|(s, h)| SceneHash {
                    timestamp_ms: s.timestamp_ms,
                    phash: h[0],
                })
                .collect();
            let crops: Vec<_> = mirrors.iter().map(|h| [h[1], h[2]]).collect();
            views.mirrored = Some(Box::new(SceneViews::new(&reflected, &crops)));
        }
        scenes.insert(file_id, views);
    }
    Ok(scenes)
}

fn near_band_postings(phash: u64, params: LshParams) -> Vec<NearBandPosting> {
    if phash == 0 {
        return Vec::new();
    }
    let mut postings = Vec::with_capacity(params.bands());
    params.for_each_band(phash, |band, band_value| {
        postings.push(NearBandPosting { band, band_value });
    });
    postings
}

/// 크롭 관계로 near 후보를 잡는 평균 해시 거리 상한. 크롭 사본(가장자리 10% 제거)과 원본 가운데 85%
/// 해시는 합성 코퍼스에서 6~10, 무관한 쌍은 어떤 배율 관계로도 12 이상이었다(`crop_view_probe`).
/// 확정은 같은 배율 관계의 장면 검증이 맡는다.
const NEAR_CROP_MAX_DISTANCE: u32 = 10;
/// 크롭 관계 양방향 장면 일치율 하한(%). 크롭 사본은 81~89%, 무관한 쌍은 7% 이하였다.
const NEAR_CROP_MIN_SCENE_COVERAGE_PCT: usize = 50;
/// 크롭 view 밴드 번호 시작. 전체 해시 밴드(0..bands)와 겹치지 않는다.
const CROP_BAND_BASE: u8 = 64;
/// 크롭 관계 규칙 버전. 바뀌면 near 인덱스를 다시 만든다.
const NEAR_CROP_VERSION: u32 = 1;

/// 파일 하나의 평균 해시와 가운데 영역 평균 해시(`CROP_PERCENTS` 순서, 1 형식 지문이면 없음).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NearHashes {
    full: u64,
    crops: Option<CropHashes>,
    mirrors: Option<dupesift_fingerprint::MirrorHashes>,
}

impl NearHashes {
    fn reflected(self) -> Option<Self> {
        self.mirrors.map(|h| Self {
            full: h[0],
            crops: Some([h[1], h[2]]),
            mirrors: None,
        })
    }
}

/// 두 파일 사이의 배율 관계. `CropA(v)`는 a의 가운데 영역 v가 b 전체와 같은 화면이라는 뜻이다
/// (b가 a를 잘라 낸 사본). 관계 하나 안에서는 배율을 섞지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NearRelation {
    Full,
    CropA(usize),
    CropB(usize),
}

/// 후보가 될 수 있는 관계와 평균 해시 거리(가까운 순). 전체 해시가 가까우면 기존 판정 그대로 `Full`만 본다.
fn near_relations(a: NearHashes, b: NearHashes, params: LshParams) -> Vec<(NearRelation, u32)> {
    let full = hamming_distance(a.full, b.full);
    if full <= params.max_distance() {
        return vec![(NearRelation::Full, full)];
    }
    let mut out = Vec::new();
    for view in 0..CROP_PERCENTS.len() {
        for (relation, crop, other) in [
            (NearRelation::CropA(view), a.crops, b.full),
            (NearRelation::CropB(view), b.crops, a.full),
        ] {
            let Some(crop) = crop.map(|c| c[view]).filter(|&c| c != 0) else {
                continue;
            };
            let distance = hamming_distance(crop, other);
            if distance <= NEAR_CROP_MAX_DISTANCE {
                out.push((relation, distance));
            }
        }
    }
    out.sort_by_key(|&(_, distance)| distance);
    out
}

fn near_distance(a: NearHashes, b: NearHashes, params: LshParams) -> Option<u32> {
    std::iter::once((a, b))
        .chain(a.reflected().map(|m| (m, b)))
        .chain(b.reflected().map(|m| (a, m)))
        .flat_map(|(a, b)| near_relations(a, b, params))
        .map(|(_, d)| d)
        .min()
}

/// 정보 있는 장면의 전체·가운데 영역 pHash. 가운데 영역 해시가 없으면 해당 목록은 비어 있다.
#[derive(Debug, Clone, Default)]
struct SceneViews {
    full: Vec<u64>,
    crops: [Vec<u64>; CROP_PERCENTS.len()],
    mirrored: Option<Box<SceneViews>>,
}

impl SceneViews {
    fn new(scenes: &[SceneHash], crops: &[CropHashes]) -> Self {
        let mut out = Self::default();
        for (i, scene) in scenes.iter().enumerate() {
            if scene.phash == 0 {
                continue;
            }
            out.full.push(scene.phash);
            if let Some(crop) = crops.get(i) {
                for (list, &hash) in out.crops.iter_mut().zip(crop) {
                    list.push(hash);
                }
            }
        }
        out
    }
}

/// 장면 검증까지 통과한 관계의 평균 해시 거리. 전체 관계는 [`near_scenes_agree`]를 따르고(장면이 없으면
/// 통과), 크롭 관계는 양쪽 장면이 충분하고 같은 배율로 대부분 맞아야 한다.
fn verified_near_distance(
    a: NearHashes,
    b: NearHashes,
    scenes_a: Option<&SceneViews>,
    scenes_b: Option<&SceneViews>,
    params: LshParams,
) -> Option<u32> {
    verified_normal_near_distance(a, b, scenes_a, scenes_b, params)
        .or_else(|| {
            verified_normal_near_distance(
                a.reflected()?,
                b,
                Some(scenes_a?.mirrored.as_deref()?),
                scenes_b,
                params,
            )
        })
        .or_else(|| {
            verified_normal_near_distance(
                a,
                b.reflected()?,
                scenes_a,
                Some(scenes_b?.mirrored.as_deref()?),
                params,
            )
        })
}

fn verified_normal_near_distance(
    a: NearHashes,
    b: NearHashes,
    scenes_a: Option<&SceneViews>,
    scenes_b: Option<&SceneViews>,
    params: LshParams,
) -> Option<u32> {
    near_relations(a, b, params)
        .into_iter()
        .find_map(|(relation, distance)| {
            let agree = match (relation, scenes_a, scenes_b) {
                (NearRelation::Full, Some(sa), Some(sb)) => near_scenes_agree(&sa.full, &sb.full),
                (NearRelation::Full, _, _) => true,
                (NearRelation::CropA(v), Some(sa), Some(sb)) => {
                    crop_scenes_agree(&sa.crops[v], &sb.full)
                }
                (NearRelation::CropB(v), Some(sa), Some(sb)) => {
                    crop_scenes_agree(&sb.crops[v], &sa.full)
                }
                _ => false,
            };
            agree.then_some(distance)
        })
}

fn crop_scenes_agree(crop: &[u64], full: &[u64]) -> bool {
    crop.len() >= NEAR_VERIFY_MIN_SCENES
        && full.len() >= NEAR_VERIFY_MIN_SCENES
        && covers(crop, full, NEAR_CROP_MIN_SCENE_COVERAGE_PCT)
        && covers(full, crop, NEAR_CROP_MIN_SCENE_COVERAGE_PCT)
}

fn crop_band(view: usize, band: u8, params: LshParams) -> u8 {
    let view = u8::try_from(view).unwrap_or(u8::MAX);
    let bands = u8::try_from(params.bands()).unwrap_or(u8::MAX);
    CROP_BAND_BASE
        .saturating_add(view.saturating_mul(bands))
        .saturating_add(band)
}

/// 전체 해시 밴드와 가운데 영역 view 밴드.
fn near_postings(hashes: NearHashes, params: LshParams) -> Vec<NearBandPosting> {
    let mut postings = near_band_postings(hashes.full, params);
    for (view, &crop) in hashes.crops.iter().flatten().enumerate() {
        if crop == 0 {
            continue;
        }
        params.for_each_band(crop, |band, band_value| {
            postings.push(NearBandPosting {
                band: crop_band(view, band, params),
                band_value,
            });
        });
    }
    postings
}

/// 한 파일로 찾을 키: 전체 해시 → 전체·view 밴드(상대가 이 파일의 크롭 사본이거나 같은 파일),
/// 가운데 영역 해시 → 전체 밴드(이 파일이 상대의 크롭 사본).
fn for_each_near_query_key(hashes: NearHashes, params: LshParams, mut f: impl FnMut(u8, u64)) {
    for oriented in std::iter::once(hashes).chain(hashes.reflected()) {
        for_each_normal_near_query_key(oriented, params, &mut f);
    }
}

fn for_each_normal_near_query_key(
    hashes: NearHashes,
    params: LshParams,
    mut f: impl FnMut(u8, u64),
) {
    params.for_each_band(hashes.full, |band, value| {
        f(band, value);
        for view in 0..CROP_PERCENTS.len() {
            f(crop_band(view, band, params), value);
        }
    });
    for &crop in hashes.crops.iter().flatten() {
        if crop != 0 {
            params.for_each_band(crop, &mut f);
        }
    }
}

/// 전체 재구성용: 메모리 인덱스로 크롭 관계 후보 edge를 찾는다. 모든 파일의 전체 해시를 가운데 영역
/// 밴드에 묻기만 해도 두 방향(어느 쪽이 잘린 사본인지)이 모두 잡힌다.
fn crop_candidate_edges(
    hashes: &BTreeMap<FileId, NearHashes>,
    params: LshParams,
) -> (Vec<NearEdge>, usize) {
    let mut buckets: HashMap<(u8, u64), Vec<FileId>> = HashMap::new();
    for (&file_id, h) in hashes {
        for posting in near_postings(*h, params) {
            buckets
                .entry((posting.band, posting.band_value))
                .or_default()
                .push(file_id);
        }
    }
    let per_file: Vec<(usize, Vec<NearEdge>)> = hashes
        .par_iter()
        .map(|(&id, &h)| {
            if h.full == 0 {
                return (0, Vec::new());
            }
            let mut candidates = Vec::new();
            for_each_near_query_key(h, params, |band, value| {
                if let Some(ids) = buckets.get(&(band, value)) {
                    candidates.extend(ids.iter().copied().filter(|&c| c != id));
                }
            });
            candidates.sort_unstable();
            candidates.dedup();
            let edges = candidates
                .iter()
                .filter_map(|&other| {
                    let distance = near_distance(h, hashes[&other], params)?;
                    Some(NearEdge {
                        a: id.min(other),
                        b: id.max(other),
                        distance,
                    })
                })
                .collect();
            (candidates.len(), edges)
        })
        .collect();
    let examined = per_file.iter().map(|(n, _)| n).sum();
    let mut edges: Vec<NearEdge> = per_file.into_iter().flat_map(|(_, e)| e).collect();
    dedup_edges(&mut edges);
    (edges, examined)
}

fn dedup_edges(edges: &mut Vec<NearEdge>) {
    edges.sort_unstable_by_key(|edge| (edge.a, edge.b, edge.distance));
    edges.dedup_by_key(|edge| (edge.a, edge.b));
}

fn decode_near_hashes(blob: &[u8]) -> Result<NearHashes> {
    let (fp, crops, mirrors) = format::decode_tier1_with_views(blob)?;
    Ok(NearHashes {
        full: fp.global_phash,
        crops,
        mirrors,
    })
}

fn load_active_near_hashes(
    fingerprints: &FingerprintsRepo<'_>,
) -> Result<BTreeMap<FileId, NearHashes>> {
    fingerprints
        .list_active_tier1()?
        .into_iter()
        .map(|(file_id, blob)| Ok((file_id, decode_near_hashes(&blob)?)))
        .collect()
}

fn near_hashes_by_ids(
    fingerprints: &FingerprintsRepo<'_>,
    ids: &[FileId],
) -> Result<HashMap<FileId, NearHashes>> {
    fingerprints
        .get_active_tier1_by_ids(ids)?
        .into_iter()
        .map(|(file_id, blob)| Ok((file_id, decode_near_hashes(&blob)?)))
        .collect()
}

fn write_near_plan(
    groups: &DuplicateGroupsRepo<'_>,
    edges_repo: &SimilarityEdgesRepo<'_>,
    plan: &NearDuplicatePlan,
    now_unix_s: i64,
    groups_cleared: usize,
) -> Result<NearRebuildOutcome> {
    let mut outcome = NearRebuildOutcome {
        groups_cleared,
        skipped_uninformative: plan.skipped_uninformative,
        candidate_pairs_examined: plan.candidate_pairs_examined,
        ..NearRebuildOutcome::default()
    };
    for group in &plan.groups {
        let gid = groups.create(TrustLevel::VeryLikely, now_unix_s)?;
        for member in &group.members {
            groups.add_member(gid, *member)?;
        }
        for edge in &group.edges {
            edges_repo.insert(&SimilarityEdge {
                group_id: gid,
                file_a: edge.a,
                file_b: edge.b,
                score_x1000: similarity_score_x1000(edge.distance),
                partial_span: None,
                intro_outro: false,
            })?;
        }
        outcome.groups_created += 1;
        outcome.members_added += group.members.len();
        outcome.edges_added += group.edges.len();
    }
    Ok(outcome)
}

fn similarity_score_x1000(distance: u32) -> i32 {
    let clamped = distance.min(PHASH_BITS);
    let score = (PHASH_BITS - clamped) * 1000 / PHASH_BITS;
    i32::try_from(score).unwrap_or(1000)
}

#[derive(Debug, Clone, Default)]
struct TimestampedSceneViews {
    views: SceneViews,
    timestamps: Vec<u64>,
    mirrored: Option<Box<TimestampedSceneViews>>,
}

impl TimestampedSceneViews {
    fn from_scenes_and_crops(scenes: &[SceneHash], crops: &[CropHashes]) -> Self {
        let views = SceneViews::new(scenes, crops);
        let timestamps = scenes
            .iter()
            .filter(|scene| scene.phash != 0)
            .map(|scene| scene.timestamp_ms)
            .collect();
        Self {
            views,
            timestamps,
            mirrored: None,
        }
    }

    fn from_tier2(
        scenes: &[SceneHash],
        crops: &[CropHashes],
        mirrors: &[dupesift_fingerprint::MirrorHashes],
    ) -> Self {
        let mut out = Self::from_scenes_and_crops(scenes, crops);
        if !mirrors.is_empty() {
            let reflected: Vec<_> = scenes
                .iter()
                .zip(mirrors)
                .map(|(s, h)| SceneHash {
                    timestamp_ms: s.timestamp_ms,
                    phash: h[0],
                })
                .collect();
            let mirror_crops: Vec<_> = mirrors.iter().map(|h| [h[1], h[2]]).collect();
            out.mirrored = Some(Box::new(Self::from_scenes_and_crops(
                &reflected,
                &mirror_crops,
            )));
        }
        out
    }
}

fn body_slice_range(len: usize) -> std::ops::Range<usize> {
    let edge = len * NEAR_INTRO_OUTRO_PCT / 100;
    edge..len - edge
}

fn collect_matching_scene_pairs(
    a_hashes: &[u64],
    a_ts: &[u64],
    b_hashes: &[u64],
    b_ts: &[u64],
    swapped: bool,
) -> Option<crate::MatchedScenePair> {
    let similarity = PhashMatcher {
        max_distance: NEAR_SCENE_DISTANCE,
    };
    let mut earliest: Option<crate::MatchedScenePair> = None;
    for (&ha, &ta) in a_hashes.iter().zip(a_ts) {
        if ha == 0 {
            continue;
        }
        for (&hb, &tb) in b_hashes.iter().zip(b_ts) {
            if hb != 0 && similarity.matches_hash(ha, hb) {
                let pair = if swapped {
                    crate::MatchedScenePair {
                        left_timestamp_ms: tb,
                        right_timestamp_ms: ta,
                    }
                } else {
                    crate::MatchedScenePair {
                        left_timestamp_ms: ta,
                        right_timestamp_ms: tb,
                    }
                };
                earliest = Some(earliest.map_or(pair, |previous| previous.min(pair)));
            }
        }
    }
    earliest
}

fn matched_full_near_scenes(
    a: &TimestampedSceneViews,
    b: &TimestampedSceneViews,
    swapped: bool,
) -> Option<crate::MatchedScenePair> {
    if a.views.full.len() < NEAR_VERIFY_MIN_SCENES || b.views.full.len() < NEAR_VERIFY_MIN_SCENES {
        return None;
    }
    if !near_scenes_agree(&a.views.full, &b.views.full) {
        return None;
    }
    let ra = body_slice_range(a.views.full.len());
    let rb = body_slice_range(b.views.full.len());
    collect_matching_scene_pairs(
        &a.views.full[ra.clone()],
        &a.timestamps[ra],
        &b.views.full[rb.clone()],
        &b.timestamps[rb],
        swapped,
    )
}

/// The relation [`verified_normal_near_distance`] accepts when both scene views exist: the first
/// candidate whose scene check agrees. Same predicate, kept separate so the decision function
/// stays untouched.
fn accepted_normal_near_relation(
    a: NearHashes,
    b: NearHashes,
    scenes_a: &SceneViews,
    scenes_b: &SceneViews,
    params: LshParams,
) -> Option<NearRelation> {
    near_relations(a, b, params)
        .into_iter()
        .map(|(relation, _)| relation)
        .find(|&relation| match relation {
            NearRelation::Full => near_scenes_agree(&scenes_a.full, &scenes_b.full),
            NearRelation::CropA(v) => crop_scenes_agree(&scenes_a.crops[v], &scenes_b.full),
            NearRelation::CropB(v) => crop_scenes_agree(&scenes_b.crops[v], &scenes_a.full),
        })
}

/// Scene pair of the accepted relation only. A relation that yields no pair supplies no
/// evidence; a later relation never stands in for it.
fn matched_normal_near_pair(
    a: NearHashes,
    b: NearHashes,
    scenes_a: &TimestampedSceneViews,
    scenes_b: &TimestampedSceneViews,
    swapped: bool,
    params: LshParams,
) -> Option<crate::MatchedScenePair> {
    match accepted_normal_near_relation(a, b, &scenes_a.views, &scenes_b.views, params)? {
        NearRelation::Full => matched_full_near_scenes(scenes_a, scenes_b, swapped),
        NearRelation::CropA(v) => {
            if scenes_a.views.crops[v].len() != scenes_a.timestamps.len() {
                return None;
            }
            collect_matching_scene_pairs(
                &scenes_a.views.crops[v],
                &scenes_a.timestamps,
                &scenes_b.views.full,
                &scenes_b.timestamps,
                swapped,
            )
        }
        NearRelation::CropB(v) => {
            if scenes_b.views.crops[v].len() != scenes_b.timestamps.len() {
                return None;
            }
            collect_matching_scene_pairs(
                &scenes_a.views.full,
                &scenes_a.timestamps,
                &scenes_b.views.crops[v],
                &scenes_b.timestamps,
                swapped,
            )
        }
    }
}
/// Read-only lookup of one verified near-duplicate scene pair from full scene sequences.
/// Excludes outer intro/outro scenes trimmed by `near_scenes_agree` and any scene exceeding
/// `NEAR_SCENE_DISTANCE`.
#[cfg(test)]
#[must_use]
fn matched_near_scenes(
    left_scenes: &[SceneHash],
    right_scenes: &[SceneHash],
) -> Option<crate::MatchedScenePair> {
    let left = TimestampedSceneViews::from_scenes_and_crops(left_scenes, &[]);
    let right = TimestampedSceneViews::from_scenes_and_crops(right_scenes, &[]);
    matched_full_near_scenes(&left, &right, false)
}

/// Read-only lookup of one verified near-duplicate scene pair from Tier-1 and Tier-2 blobs
/// (including crop and mirror views). Reuses existing verification without altering any decision.
#[cfg(test)]
fn matched_near_scene_pair(
    left_id: FileId,
    left_tier1: &[u8],
    left_tier2: &[u8],
    right_id: FileId,
    right_tier1: &[u8],
    right_tier2: &[u8],
    params: LshParams,
) -> Result<Option<crate::MatchedScenePair>> {
    matched_near_scene_pair_cancellable(
        left_id,
        left_tier1,
        left_tier2,
        right_id,
        right_tier1,
        right_tier2,
        params,
        &std::sync::atomic::AtomicBool::new(false),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn matched_near_scene_pair_cancellable(
    left_id: FileId,
    left_tier1: &[u8],
    left_tier2: &[u8],
    right_id: FileId,
    right_tier1: &[u8],
    right_tier2: &[u8],
    params: LshParams,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Option<crate::MatchedScenePair>> {
    crate::check_evidence_cancel(cancel)?;
    if left_id == right_id {
        return Ok(None);
    }
    let (a_t1, a_t2, b_t1, b_t2, swapped) = if left_id < right_id {
        (left_tier1, left_tier2, right_tier1, right_tier2, false)
    } else {
        (right_tier1, right_tier2, left_tier1, left_tier2, true)
    };
    let ha = decode_near_hashes(a_t1)?;
    let hb = decode_near_hashes(b_t1)?;
    let (a_fp, a_crops, a_mirrors) = format::decode_tier2_with_views(a_t2)?;
    let (b_fp, b_crops, b_mirrors) = format::decode_tier2_with_views(b_t2)?;
    let a = TimestampedSceneViews::from_tier2(&a_fp.scenes, &a_crops, &a_mirrors);
    let b = TimestampedSceneViews::from_tier2(&b_fp.scenes, &b_crops, &b_mirrors);
    let orientations = [
        Some((ha, hb, &a, &b)),
        ha.reflected()
            .zip(a.mirrored.as_deref())
            .map(|(h, a)| (h, hb, a, &b)),
        hb.reflected()
            .zip(b.mirrored.as_deref())
            .map(|(h, b)| (ha, h, &a, b)),
    ];
    // verified_near_distance uses normal.or_else(mirrored A).or_else(mirrored B).
    // An accepted route with too few scenes supplies no evidence, not a different route.
    for (ha, hb, a, b) in orientations.into_iter().flatten() {
        crate::check_evidence_cancel(cancel)?;
        if verified_normal_near_distance(ha, hb, Some(&a.views), Some(&b.views), params).is_some() {
            let found = matched_normal_near_pair(ha, hb, a, b, swapped, params);
            crate::check_evidence_cancel(cancel)?;
            return Ok(found);
        }
    }
    Ok(None)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn splitmix64(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn flip_low_bits(h: u64, n: u32) -> u64 {
        if n == 0 {
            return h;
        }
        let mask = if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
        h ^ mask
    }

    #[test]
    fn params_reject_out_of_range_band_counts() {
        for bad in [0usize, 65] {
            assert!(
                LshParams::new(bad, 4).is_err(),
                "{bad} bands must be rejected"
            );
        }
        for ok in [1usize, 2, 3, 7, 8, 16, 64] {
            assert!(LshParams::new(ok, 4).is_ok(), "{ok} bands must be accepted");
        }
        assert_eq!(LshParams::new(7, 6).unwrap().band_bits(), 9);
    }

    #[test]
    fn params_reject_oversized_distance() {
        assert!(LshParams::new(8, 65).is_err());
        assert!(LshParams::new(8, 64).is_ok());
    }

    #[test]
    fn band_bits_and_recall_guarantee() {
        let p = LshParams::new(8, 6).unwrap();
        assert_eq!(p.band_bits(), 8);
        assert!(p.guarantees_recall(), "8 bands > 6 distance ⇒ guaranteed");

        let loose = LshParams::new(4, 10).unwrap();
        assert!(
            !loose.guarantees_recall(),
            "4 bands < 10 distance ⇒ probabilistic"
        );
    }

    #[test]
    fn near_coverage_matches_reference_at_threshold_and_with_late_matches() {
        fn reference(from: &[u64], to: &[u64]) -> bool {
            let needed = (from.len() * NEAR_MIN_SCENE_COVERAGE_PCT).div_ceil(100);
            from.iter()
                .filter(|&&scene| {
                    to.iter()
                        .any(|&other| (scene ^ other).count_ones() <= NEAR_SCENE_DISTANCE)
                })
                .count()
                >= needed
        }
        let other = [u64::MAX; 3];
        for length in 3..=12 {
            for mask in 0..(1 << length) {
                let from: Vec<_> = (0..length)
                    .map(|i| if mask & (1 << i) == 0 { 0 } else { u64::MAX })
                    .collect();
                let (body, other_body) = (body_scenes(&from), body_scenes(&other));
                let expected = reference(body, other_body) && reference(other_body, body);
                assert_eq!(
                    near_scenes_agree(&from, &other),
                    expected,
                    "길이 {length}, 배치 {mask}"
                );
            }
        }
    }

    #[test]
    fn near_scene_verification_rejects_shared_filler_and_keeps_true_copies() {
        let scene = |i: u64, phash: u64| SceneHash {
            timestamp_ms: i * 1000,
            phash,
        };
        // 같은 채움 장면 1개 + 서로 다른 본편 8개: 일치율 1/9 < 20%.
        let filler = 0xF0F0_F0F0_F0F0_F0F0_u64;
        let a: Vec<_> = std::iter::once(scene(0, filler))
            .chain((1..9).map(|i| scene(i, 0x1111_0000_0000_0000 * i)))
            .collect();
        let b: Vec<_> = std::iter::once(scene(0, filler))
            .chain((1..9).map(|i| scene(i, 0x0000_0000_1111_0000 * i)))
            .collect();
        let agree = |x: &[SceneHash], y: &[SceneHash]| {
            super::near_scenes_agree(
                &super::informative_phashes(x),
                &super::informative_phashes(y),
            )
        };
        assert!(!agree(&a, &b));
        // 같은 영상의 재인코딩: 장면마다 1비트 차이.
        let copy: Vec<_> = a
            .iter()
            .map(|s| scene(s.timestamp_ms / 1000, s.phash ^ 1))
            .collect();
        assert!(agree(&a, &copy));
        // 양쪽 모두 장면이 적어도 같은 채움 장면 하나만 맞으면 다른 영상이다(짧은 쪽 전부가 맞아야 한다).
        assert!(!agree(&a[..2], &b[..2]));
        assert!(agree(&a[..2], &copy[..2]));
    }

    /// Two episodes share the opening and ending (12 % each) and a few recurring shots in the body.
    /// Counted over the whole file that is ~29 % and passed; the body alone is ~8 %.
    #[test]
    fn near_scene_verification_ignores_shared_intro_and_outro() {
        let n = 100u64;
        let shared = |i: u64| i < 12 || i >= n - 12 || [30, 50, 70].contains(&i);
        let mut st = 0x5EED_u64;
        let mut next = move || {
            st = st
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            st | 1
        };
        let a: Vec<u64> = (0..n).map(|_| next()).collect();
        let b: Vec<u64> = a
            .iter()
            .enumerate()
            .map(|(i, &p)| if shared(i as u64) { p ^ 1 } else { next() })
            .collect();
        assert!(!super::near_scenes_agree(&a, &b));
        let copy: Vec<u64> = a.iter().map(|&p| p ^ 1).collect();
        assert!(super::near_scenes_agree(&a, &copy));
    }

    #[test]
    fn short_scene_list_no_longer_bypasses_verification() {
        let bars = 0x0F0F_0F0F_0F0F_0F0F_u64;
        let long: Vec<u64> = (1..=18u64)
            .map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
            .chain([bars])
            .collect();
        // Shared bars, different single shot: one short side must not skip verification.
        let short = [bars, 0x3355_AA77_1199_CCEE];
        assert!(!super::near_scenes_agree(&short, &long));
        assert!(!super::near_scenes_agree(&long, &short));
        // A short clip whose every scene is in the long file is kept.
        let inside = [long[3] ^ 1, long[4] ^ 1];
        assert!(super::near_scenes_agree(&inside, &long));
        assert!(super::near_scenes_agree(&long, &inside));
        // Both short: half shared is rejected, a full copy is accepted.
        let other_short = [bars, 0x7711_EE99_55CC_33AA];
        assert!(!super::near_scenes_agree(&short, &other_short));
        assert!(super::near_scenes_agree(&short, &[bars ^ 1, short[1] ^ 1]));
        // No informative scenes on one side still defers to the mean hash.
        assert!(super::near_scenes_agree(&[], &long));
    }

    #[test]
    fn crop_relation_needs_close_view_hash_and_agreeing_scenes_at_that_scale() {
        let params = LshParams::default();
        let original = NearHashes {
            full: 0xFFFF_0000_FFFF_0000,
            crops: Some([0x0F0F_0F0F_0F0F_0F0F, 0x3333_3333_3333_3333]),
            mirrors: None,
        };
        // 가운데 85%를 잘라 낸 사본: 전체 해시가 원본 85% 해시와 3비트 차이.
        let cropped = NearHashes {
            full: original.crops.unwrap()[0] ^ 0b111,
            crops: Some([1, 2]),
            mirrors: None,
        };
        assert_eq!(
            near_relations(original, cropped, params),
            vec![(NearRelation::CropA(0), 3)]
        );
        assert_eq!(
            near_relations(cropped, original, params),
            vec![(NearRelation::CropB(0), 3)]
        );
        // 1 형식 지문(가운데 영역 해시 없음)은 크롭 관계를 만들지 않는다.
        let legacy = NearHashes {
            crops: None,
            ..original
        };
        assert!(near_relations(legacy, cropped, params).is_empty());

        let scene_hashes: Vec<u64> = (1..=10).map(|i| i * 0x0101_0101_0101_0101).collect();
        let original_scenes = SceneViews {
            full: scene_hashes.iter().map(|h| !h).collect(),
            crops: [scene_hashes.clone(), vec![0; 10]],
            mirrored: None,
        };
        let cropped_scenes = SceneViews {
            full: scene_hashes.iter().map(|h| h ^ 1).collect(),
            crops: [vec![0; 10], vec![0; 10]],
            mirrored: None,
        };
        assert_eq!(
            verified_near_distance(
                original,
                cropped,
                Some(&original_scenes),
                Some(&cropped_scenes),
                params
            ),
            Some(3)
        );
        // 장면이 다른 영상이면 평균 해시가 가까워도 크롭 edge를 만들지 않는다.
        let unrelated_scenes = SceneViews {
            mirrored: None,
            full: (1..=10_u64)
                .map(|i| i.wrapping_mul(0x9E37_79B9_7F4A_7C15))
                .collect(),
            crops: [vec![0; 10], vec![0; 10]],
        };
        assert_eq!(
            verified_near_distance(
                original,
                cropped,
                Some(&original_scenes),
                Some(&unrelated_scenes),
                params
            ),
            None
        );
        // 장면 지문이 없으면 크롭 edge는 확정하지 않는다.
        assert_eq!(
            verified_near_distance(original, cropped, None, None, params),
            None
        );
    }

    #[test]
    fn default_is_seven_nine_bit_bands_distance_six() {
        let p = LshParams::default();
        assert_eq!(p.bands(), 7);
        assert_eq!(p.max_distance(), 6);
        assert_eq!(p.band_bits(), 9);
        assert!(p.guarantees_recall());
    }

    #[test]
    fn seven_bands_keep_the_pigeonhole_guarantee_including_the_unbanded_top_bit() {
        let params = LshParams::default();
        let base = 0xDEAD_BEEF_1234_5678u64;
        // 최상위 비트(어느 밴드에도 없음) + 각 밴드 하나씩 최대 6비트를 뒤집어도 한 밴드는 같다.
        let mut other = base ^ (1 << 63);
        for band in 0..6 {
            other ^= 1 << (band * 9);
        }
        assert_eq!(hamming_distance(base, other), 7);
        let other = other ^ (1 << 63);
        let index = LshIndex::build([(FileId(1), base), (FileId(2), other)], params);
        assert!(index.candidates(base).contains(&FileId(2)));
        assert!(index.query(base).iter().any(|m| m.file_id == FileId(2)));
    }

    #[test]
    fn pigeonhole_guarantees_a_shared_band_within_threshold() {
        let params = LshParams::new(8, 7).unwrap();
        let base = 0xDEAD_BEEF_1234_5678u64;
        for flips in 0..u32::try_from(params.bands()).unwrap() {
            let other = flip_low_bits(base, flips);
            let index = LshIndex::build([(FileId(1), base), (FileId(2), other)], params);
            assert!(
                index.candidates(base).contains(&FileId(2)),
                "{flips} flipped bits must still collide in some band",
            );
        }
    }

    #[test]
    fn build_skips_uninformative_zero_hashes() {
        let index = LshIndex::build(
            [(FileId(1), 0), (FileId(2), 0), (FileId(3), 0xFF)],
            LshParams::default(),
        );
        assert_eq!(index.len(), 1, "only the non-zero hash is indexed");
        assert_eq!(index.skipped_uninformative(), 2);
    }

    #[test]
    fn build_keeps_buckets_consistent_with_the_last_phash_for_a_duplicate_file_id() {
        // 같은 file_id가 서로 다른 phash로 두 번 들어오면 phash_of는 마지막
        // 값을 기록한다 — buckets도 반드시 같은 값으로 인덱싱돼야 한다.
        // 그렇지 않으면 query()가 phash_of의 값으로 거리를 재계산할 때
        // buckets에 없는 phash를 기준으로 삼아 진짜 근접 중복을 놓친다.
        let a = 0x1111_1111_1111_1111u64;
        let b = 0xEEEE_EEEE_EEEE_EEEEu64;
        let index = LshIndex::build([(FileId(1), a), (FileId(1), b)], LshParams::default());

        assert_eq!(index.len(), 1);
        assert!(
            index.candidates(b).contains(&FileId(1)),
            "buckets must be indexed under the phash phash_of actually stores (b)"
        );
        assert!(
            !index.candidates(a).contains(&FileId(1)),
            "a stale earlier phash (a) must not remain indexed once overwritten by b"
        );
    }

    #[test]
    fn query_returns_near_and_rejects_far() {
        let params = LshParams::new(8, 6).unwrap();
        let base = 0x0123_4567_89AB_CDEFu64;
        let near = flip_low_bits(base, 4);
        let far = flip_low_bits(base, 20);
        let index = LshIndex::build(
            [(FileId(10), base), (FileId(20), near), (FileId(30), far)],
            params,
        );
        let hits: Vec<FileId> = index.query(base).into_iter().map(|m| m.file_id).collect();
        assert!(
            hits.contains(&FileId(10)),
            "self hash matches at distance 0"
        );
        assert!(
            hits.contains(&FileId(20)),
            "near copy within threshold matches"
        );
        assert!(
            !hits.contains(&FileId(30)),
            "far copy beyond threshold filtered"
        );
    }

    #[test]
    fn query_orders_by_distance_then_id() {
        let params = LshParams::new(8, 6).unwrap();
        let base = 0xFFFF_0000_FFFF_0000u64;
        let index = LshIndex::build(
            [
                (FileId(1), flip_low_bits(base, 5)),
                (FileId(2), base),
                (FileId(3), flip_low_bits(base, 2)),
            ],
            params,
        );
        let order: Vec<(FileId, u32)> = index
            .query(base)
            .into_iter()
            .map(|m| (m.file_id, m.distance))
            .collect();
        assert_eq!(order, vec![(FileId(2), 0), (FileId(3), 2), (FileId(1), 5)]);
    }

    #[test]
    fn plan_groups_near_copies_and_separates_distinct() {
        let params = LshParams::new(8, 6).unwrap();
        let a = 0x1111_2222_3333_4444u64;
        let b = 0xAAAA_BBBB_CCCC_DDDDu64;
        let plan = plan_near_duplicates(
            [
                (FileId(1), a),
                (FileId(2), flip_low_bits(a, 3)),
                (FileId(3), b),
                (FileId(4), flip_low_bits(b, 2)),
            ],
            params,
        );
        assert_eq!(plan.groups.len(), 2, "two distinct near-duplicate clusters");
        assert_eq!(plan.groups[0].members, vec![FileId(1), FileId(2)]);
        assert_eq!(plan.groups[1].members, vec![FileId(3), FileId(4)]);
        assert_eq!(plan.skipped_uninformative, 0);
    }

    #[test]
    fn plan_unions_transitive_chain_into_one_group() {
        let params = LshParams::new(8, 6).unwrap();
        let a = 0xF0F0_F0F0_F0F0_F0F0u64;
        let b = flip_low_bits(a, 3);
        let c = flip_low_bits(a, 5);
        let plan = plan_near_duplicates([(FileId(1), a), (FileId(2), b), (FileId(3), c)], params);
        assert_eq!(plan.groups.len(), 1);
        assert_eq!(
            plan.groups[0].members,
            vec![FileId(1), FileId(2), FileId(3)]
        );
    }

    #[test]
    fn plan_is_deterministic() {
        let params = LshParams::default();
        let items = [
            (FileId(7), 0x00FF_00FF_00FF_00FFu64),
            (FileId(3), flip_low_bits(0x00FF_00FF_00FF_00FF, 2)),
            (FileId(9), 0x1234_5678_9ABC_DEF0u64),
        ];
        let first = plan_near_duplicates(items, params);
        let second = plan_near_duplicates(items, params);
        assert_eq!(first, second);
    }

    #[test]
    fn candidate_generation_stays_well_below_all_pairs() {
        const N: u64 = 2_000;
        let params = LshParams::default();
        let mut state = 0x5151_5151_5151_5151u64;
        let items: Vec<(FileId, u64)> = (1..=N)
            .map(|i| {
                let h = splitmix64(&mut state) | 1;
                #[allow(clippy::cast_possible_wrap)]
                (FileId(i as i64), h)
            })
            .collect();

        let plan = plan_near_duplicates(items, params);
        let all_pairs = (N * (N - 1) / 2) as usize;
        assert!(
            plan.candidate_pairs_examined < all_pairs / 10,
            "examined {} of {} all-pairs — index is not pruning",
            plan.candidate_pairs_examined,
            all_pairs,
        );
    }

    #[test]
    fn similarity_score_endpoints() {
        assert_eq!(similarity_score_x1000(0), 1000);
        assert_eq!(similarity_score_x1000(64), 0);
        assert_eq!(similarity_score_x1000(6), (58 * 1000) / 64);
    }

    fn clustered_corpus(n: usize, seed: u64) -> Vec<(FileId, u64)> {
        let mut noise = seed;
        (0..n)
            .map(|i| {
                let id = FileId(i64::try_from(i).unwrap_or(i64::MAX) + 1);
                let slot = i % 5;
                let phash = if slot < 2 {
                    let mut s = (i / 5) as u64;
                    s = s.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                    let base = splitmix64(&mut s) | 1;
                    flip_low_bits(base, u32::try_from(slot).unwrap_or(0) * 2)
                } else {
                    splitmix64(&mut noise) | 1
                };
                (id, phash)
            })
            .collect()
    }

    #[test]
    fn matched_near_scenes_excludes_intro_outro_and_rejected_distance_scenes() {
        let mut st = 0xCAFE_BABEu64;
        let mut left = Vec::new();
        let mut right = Vec::new();
        for i in 0..10u64 {
            let h = splitmix64(&mut st) | 1;
            let rh = match i {
                // Outer 20% intro/outro (indices 0,1,8,9): identical hashes, must be excluded!
                0 | 1 | 8 | 9 => h,
                // First body scene (index 2): distance 7 (> NEAR_SCENE_DISTANCE=6), must be excluded!
                2 => flip_low_bits(h, 7),
                // Verified body matches at indices 3 (3000ms <-> 4000ms) and 5 (5000ms <-> 6000ms).
                3 | 5 => flip_low_bits(h, 4),
                // Non-matching body scenes.
                _ => !h,
            };
            left.push(SceneHash {
                timestamp_ms: i * 1000,
                phash: h,
            });
            right.push(SceneHash {
                timestamp_ms: if i == 3 || i == 5 {
                    (i + 1) * 1000
                } else {
                    i * 1000
                },
                phash: rh,
            });
        }

        let forward = matched_near_scenes(&left, &right);
        assert_eq!(
            forward,
            Some(crate::MatchedScenePair {
                left_timestamp_ms: 3000,
                right_timestamp_ms: 4000,
            }),
            "must exclude outer 20% intro/outro and distance-7 body scene"
        );

        let reversed = matched_near_scenes(&right, &left);
        assert_eq!(
            reversed,
            Some(crate::MatchedScenePair {
                left_timestamp_ms: 4000,
                right_timestamp_ms: 3000,
            })
        );

        // Intro/outro only match fails near_scenes_agree -> None.
        let mut intro_only_right = right.clone();
        intro_only_right[3].phash = !left[3].phash;
        intro_only_right[5].phash = !left[5].phash;
        assert_eq!(matched_near_scenes(&left, &intro_only_right), None);

        // Fewer than NEAR_VERIFY_MIN_SCENES (3) bypasses scene verification -> None.
        assert_eq!(matched_near_scenes(&left[..2], &left[..2]), None);
    }

    fn evidence_tier1(hash: u64, mirrors: Option<dupesift_fingerprint::MirrorHashes>) -> Vec<u8> {
        use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
        format::encode_tier1_with_views(
            &Tier1Fingerprint {
                duration_ms: 60_000,
                codec: dupesift_core::types::Codec::H264,
                gop: GopSignature::from_durations(&[]),
                global_phash: hash,
            },
            None,
            mirrors,
        )
        .unwrap()
    }

    #[test]
    fn matched_near_normal_precedes_an_earlier_mirror_pair() {
        use dupesift_fingerprint::tier2::Tier2Fingerprint;
        let mut seed = 0x1122_3344;
        let left: Vec<_> = (0..10)
            .map(|i| SceneHash {
                timestamp_ms: i * 1000,
                phash: splitmix64(&mut seed) | 1,
            })
            .collect();
        let mut right = left.clone();
        right[2].phash ^= 0x7f;
        let mirrors: Vec<_> = right.iter().map(|s| [s.phash, 0, 0]).collect();
        let t1 = evidence_tier1(0x1234_5678_9abc_def0, Some([0x1234_5678_9abc_def0, 0, 0]));
        let (l2, _) =
            format::encode_tier2_with_views(&Tier2Fingerprint { scenes: left }, &[], &mirrors)
                .unwrap();
        let r2 = format::encode_tier2(&Tier2Fingerprint { scenes: right }).unwrap();
        assert_eq!(
            matched_near_scene_pair(
                FileId(1),
                &t1,
                &l2,
                FileId(2),
                &t1,
                &r2,
                LshParams::default()
            )
            .unwrap(),
            Some(crate::MatchedScenePair {
                left_timestamp_ms: 3000,
                right_timestamp_ms: 3000
            })
        );
    }

    #[test]
    fn near_matching_decisions_are_byte_identical_on_existing_fixtures() {
        let params = LshParams::default();
        let items = clustered_corpus(120, 0xFACE_0001);
        let first = plan_near_duplicates(items.iter().copied(), params);
        let before = format!("{first:?}").into_bytes();
        let scenes: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(i, (_, hash))| SceneHash {
                timestamp_ms: i as u64 * 1000,
                phash: *hash,
            })
            .collect();
        let t1 = evidence_tier1(0x1234_5678_9abc_def0, None);
        let t2 = format::encode_tier2(&dupesift_fingerprint::tier2::Tier2Fingerprint { scenes })
            .unwrap();
        let _ = matched_near_scene_pair(FileId(1), &t1, &t2, FileId(2), &t1, &t2, params).unwrap();
        let second = plan_near_duplicates(items.iter().copied(), params);
        assert_eq!(before, format!("{second:?}").into_bytes());
        assert!(!first.groups.is_empty());
    }

    #[test]
    fn matched_near_production_api_verifies_crop_and_mirror_branches() {
        use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
        use dupesift_fingerprint::tier2::Tier2Fingerprint;
        let mut seed = 0x5566_7788;
        let right: Vec<_> = (0..10)
            .map(|i| SceneHash {
                timestamp_ms: i * 1000,
                phash: splitmix64(&mut seed) | 1,
            })
            .collect();
        let left: Vec<_> = right
            .iter()
            .map(|s| SceneHash {
                timestamp_ms: s.timestamp_ms,
                phash: !s.phash,
            })
            .collect();
        let crops: Vec<_> = right.iter().map(|s| [s.phash; 2]).collect();
        let mirrors: Vec<_> = right.iter().map(|s| [s.phash, 0, 0]).collect();
        let hash = 0x1234_5678_9abc_def0;
        let a = Tier1Fingerprint {
            duration_ms: 60_000,
            codec: dupesift_core::types::Codec::H264,
            gop: GopSignature::from_durations(&[]),
            global_phash: !hash,
        };
        let b1 = evidence_tier1(hash, None);
        let b2 = format::encode_tier2(&Tier2Fingerprint { scenes: right }).unwrap();
        for mirrored in [false, true] {
            let a1 = format::encode_tier1_with_views(
                &a,
                (!mirrored).then_some([hash; 2]),
                mirrored.then_some([hash, 0, 0]),
            )
            .unwrap();
            let (a2, _) = format::encode_tier2_with_views(
                &Tier2Fingerprint {
                    scenes: left.clone(),
                },
                if mirrored { &[] } else { &crops },
                if mirrored { &mirrors } else { &[] },
            )
            .unwrap();
            let expected = if mirrored { 2000 } else { 0 };
            assert_eq!(
                matched_near_scene_pair(
                    FileId(1),
                    &a1,
                    &a2,
                    FileId(2),
                    &b1,
                    &b2,
                    LshParams::default()
                )
                .unwrap(),
                Some(crate::MatchedScenePair {
                    left_timestamp_ms: expected,
                    right_timestamp_ms: expected
                })
            );
        }
        let cancel = std::sync::atomic::AtomicBool::new(true);
        assert!(matches!(
            matched_near_scene_pair_cancellable(
                FileId(1),
                &[],
                &[],
                FileId(2),
                &[],
                &[],
                LshParams::default(),
                &cancel
            ),
            Err(Error::Cancelled)
        ));
    }

    #[test]
    fn near_evidence_stops_at_the_first_accepted_crop_relation() {
        use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
        use dupesift_fingerprint::tier2::Tier2Fingerprint;
        let hash = 0x1234_5678_9abc_def0u64;
        // Low-popcount scene hashes: an all-zero crop view still lies within the scene distance.
        let right: Vec<_> = (0..10u64)
            .map(|i| SceneHash {
                timestamp_ms: i * 1000,
                phash: 0b111 << (6 * i),
            })
            .collect();
        let mut seed = 0x9988_7766;
        let left: Vec<_> = (0..10u64)
            .map(|i| SceneHash {
                timestamp_ms: i * 1000,
                phash: splitmix64(&mut seed) | 1,
            })
            .collect();
        // Crop view 0 is the closest relation and passes scene verification, but its hashes are
        // uninformative, so it yields no scene pair; crop view 1 would yield pairs.
        let crops: Vec<_> = right.iter().map(|s| [0, s.phash]).collect();
        let a1 = format::encode_tier1_with_views(
            &Tier1Fingerprint {
                duration_ms: 60_000,
                codec: dupesift_core::types::Codec::H264,
                gop: GopSignature::from_durations(&[]),
                global_phash: !hash,
            },
            Some([hash ^ 0b1, hash ^ 0b111]),
            None,
        )
        .unwrap();
        let (a2, _) = format::encode_tier2_with_views(
            &Tier2Fingerprint {
                scenes: left.clone(),
            },
            &crops,
            &[],
        )
        .unwrap();
        let b1 = evidence_tier1(hash, None);
        let b2 = format::encode_tier2(&Tier2Fingerprint {
            scenes: right.clone(),
        })
        .unwrap();
        let params = LshParams::default();
        let ha = decode_near_hashes(&a1).unwrap();
        let hb = decode_near_hashes(&b1).unwrap();
        assert_eq!(
            near_relations(ha, hb, params),
            vec![(NearRelation::CropA(0), 1), (NearRelation::CropA(1), 3)]
        );
        let sa = SceneViews::new(&left, &crops);
        let sb = SceneViews::new(&right, &[]);
        assert_eq!(
            verified_normal_near_distance(ha, hb, Some(&sa), Some(&sb), params),
            Some(1),
            "the matcher accepts this pair through crop view 0"
        );
        assert_eq!(
            accepted_normal_near_relation(ha, hb, &sa, &sb, params),
            Some(NearRelation::CropA(0))
        );
        // The evidence relation agrees with the decision predicate, including on rejection.
        let unrelated = SceneViews::new(
            &left
                .iter()
                .map(|s| SceneHash {
                    timestamp_ms: s.timestamp_ms,
                    phash: !s.phash,
                })
                .collect::<Vec<_>>(),
            &[],
        );
        for (x, y) in [(&sa, &sb), (&sa, &unrelated), (&sb, &sa)] {
            assert_eq!(
                accepted_normal_near_relation(ha, hb, x, y, params).is_some(),
                verified_normal_near_distance(ha, hb, Some(x), Some(y), params).is_some()
            );
        }
        assert_eq!(
            matched_near_scene_pair(FileId(1), &a1, &a2, FileId(2), &b1, &b2, params).unwrap(),
            None,
            "an accepted relation without a scene pair supplies no evidence, not a later relation"
        );
    }

    #[test]
    fn randomized_near_refinement_produces_disjoint_groups_and_preserves_all_edges() {
        let mut rng = 0xBEEF_CAFE_2026_1214u64;
        for case in 0..200 {
            let n = 3 + usize::try_from(splitmix64(&mut rng) % 9).unwrap();
            let mut edges = Vec::new();
            let mut agreeing_pairs = BTreeSet::new();
            for i in 1..=i64::try_from(n).unwrap() {
                for j in (i + 1)..=i64::try_from(n).unwrap() {
                    let pair = (FileId(i), FileId(j));
                    let roll = splitmix64(&mut rng) % 100;
                    if roll < 38 {
                        let dist = u32::try_from(splitmix64(&mut rng) % 7).unwrap();
                        agreeing_pairs.insert(pair);
                        edges.push(NearEdge {
                            a: pair.0,
                            b: pair.1,
                            distance: dist,
                        });
                    } else if roll < 44 {
                        agreeing_pairs.insert(pair);
                    }
                }
            }
            if edges.is_empty() {
                continue;
            }

            let agrees = |a: FileId, b: FileId| agreeing_pairs.contains(&(a.min(b), a.max(b)));
            let initial = plan_from_edges(edges.clone(), 0, 0).groups;
            let refined = refine_near_groups(initial, agrees);

            // 1. Strict vertex disjointness: every FileId appears in at most one NearGroup.
            let mut seen = BTreeSet::new();
            let mut retained_edges = BTreeSet::new();
            for group in &refined {
                assert!(
                    group.members.len() >= 2,
                    "case {case}: no singleton group allowed: {group:?}"
                );
                let member_set: BTreeSet<FileId> = group.members.iter().copied().collect();
                for &m in &group.members {
                    assert!(
                        seen.insert(m),
                        "case {case}: file {m:?} appeared in multiple NearGroups: {refined:?}"
                    );
                }
                for edge in &group.edges {
                    assert!(
                        member_set.contains(&edge.a) || member_set.contains(&edge.b),
                        "case {case}: edge {edge:?} has neither endpoint in group {member_set:?}"
                    );
                    retained_edges.insert((edge.a, edge.b));
                }
            }

            // 2. Every original verified direct edge is preserved in similarity_edges.
            let expected_edges: BTreeSet<(FileId, FileId)> =
                edges.iter().map(|e| (e.a, e.b)).collect();
            assert_eq!(
                retained_edges, expected_edges,
                "case {case}: all verified direct edges must be retained"
            );

            // 3. Deterministic under reversed edge order.
            let mut rev_edges = edges;
            rev_edges.reverse();
            let rev_initial = plan_from_edges(rev_edges, 0, 0).groups;
            let rev_refined = refine_near_groups(rev_initial, agrees);
            assert_eq!(
                refined, rev_refined,
                "case {case}: refine_near_groups must be order-independent"
            );
        }
    }

    /// Two disjoint clips (1, 2) of one original share the original and its re-encodes (3, 4, 5)
    /// but have no direct edge: the dense-core exemption keeps them together unless direct
    /// evidence (different audio over the same static background) vetoes it.
    fn dense_hub_with_one_missing_edge() -> Vec<NearGroup> {
        let mut edges = Vec::new();
        for i in 1..=5i64 {
            for j in (i + 1)..=5 {
                if (i, j) != (1, 2) {
                    edges.push(NearEdge {
                        a: FileId(i),
                        b: FileId(j),
                        distance: 1,
                    });
                }
            }
        }
        plan_from_edges(edges, 0, 0).groups
    }

    fn together(groups: &[NearGroup], a: FileId, b: FileId) -> bool {
        groups
            .iter()
            .any(|g| g.members.contains(&a) && g.members.contains(&b))
    }

    #[test]
    fn dense_core_exemption_keeps_unverified_pair_without_veto() {
        let refined = refine_near_groups(dense_hub_with_one_missing_edge(), |a: FileId, b| {
            (a, b) != (FileId(1), FileId(2))
        });
        assert_eq!(refined.len(), 1);
        assert!(together(&refined, FileId(1), FileId(2)));
    }

    #[test]
    fn audio_veto_lifts_dense_core_exemption() {
        let mut vetoed = Vec::new();
        let refined = refine_near_groups(
            dense_hub_with_one_missing_edge(),
            DbNearVerifier {
                agrees: |a: FileId, b: FileId| (a, b) != (FileId(1), FileId(2)),
                vetoes_exemption: |a: FileId, b: FileId| {
                    vetoed.push((a, b));
                    (a, b) == (FileId(1), FileId(2))
                },
            },
        );
        assert!(!together(&refined, FileId(1), FileId(2)));
        // The shared neighbors stay grouped with one of the clips; every edge is kept.
        let kept: usize = refined.iter().map(|g| g.edges.len()).sum();
        assert_eq!(kept, 9);
        assert!(vetoed.contains(&(FileId(1), FileId(2))));
    }
}
