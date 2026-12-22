use super::{
    Arc, ClusterMemberDetail, ClusterStats, ClusterSummary, Database, DuplicateGroupsRepo,
    FilesRepo, HashMap, Instant, IpcTrust, Mutex, Ordering, PoisonError, ReadPool, Result,
    ReviewDecisionsRepo, ReviewStatus, SimilarityEdgesRepo, SystemMetadataRepo,
    calculate_reclaimable_with_max, cluster_all_tagged_intro_outro, cluster_crosses_roots,
    db_to_ipc_trust, duration_ms, file_record_to_detail, stable_cluster_ids,
};
use dupesift_core::types::FileId;
use dupesift_db::repo::TrustLevel;
use dupesift_matcher::cluster::ClusterMember;
use std::sync::{Condvar, OnceLock};

mod changes;
use std::sync::atomic::{AtomicBool, AtomicU64};

#[cfg(test)]
mod folder_match_tests {
    use super::super::cluster_crosses_roots;

    #[test]
    fn folder_filter_keeps_only_clusters_spanning_registered_roots() {
        let roots = vec!["C:/media/a".to_owned(), "C:/media/b".to_owned()];
        assert!(!cluster_crosses_roots(
            &[
                "C:/media/a/one.mp4".to_owned(),
                "C:/media/a/two.mp4".to_owned()
            ],
            &roots,
        ));
        assert!(cluster_crosses_roots(
            &[
                "C:/media/a/one.mp4".to_owned(),
                "C:/media/b/two.mp4".to_owned()
            ],
            &roots,
        ));
        assert!(cluster_crosses_roots(
            &[
                "C:/media/ab/one.mp4".to_owned(),
                "C:/media/a/two.mp4".to_owned()
            ],
            &roots,
        ));
    }
}

use dupesift_ipc::FolderMatchMode;
use dupesift_ipc::protocol::ClusterSort;

const FILTER_SLOTS: usize = 16;

#[derive(Default)]
struct FilteredPositions {
    /// Indices into `LibraryViewSnapshot::summaries` that match `(trust, review)` in order.
    matched: Vec<usize>,
    /// Next raw position (`summaries` for `All`, `FilteredView::indices` for `AcrossRootsOnly`).
    next_raw: usize,
}

fn filter_slot(trust: Option<IpcTrust>, review: Option<ReviewStatus>) -> usize {
    let trust_idx = trust.map_or(0, |value| value as usize);
    let review_idx = review.map_or(0, |value| value as usize);
    trust_idx * 4 + review_idx
}

fn empty_positions() -> [Mutex<FilteredPositions>; FILTER_SLOTS] {
    std::array::from_fn(|_| Mutex::new(FilteredPositions::default()))
}

fn matches_summary_filter(
    summary: &ClusterSummary,
    trust: Option<IpcTrust>,
    review: Option<ReviewStatus>,
) -> bool {
    trust.is_none_or(|t| summary.representative_trust == t)
        && review.is_none_or(|r| summary.review_status == r)
}

fn advance_positions(
    slot: &Mutex<FilteredPositions>,
    raw_len: usize,
    summary_index: impl Fn(usize) -> usize,
    predicate: impl Fn(usize) -> bool,
    offset: usize,
    limit: usize,
) -> (Vec<usize>, usize) {
    let needed = offset.saturating_add(limit);
    let mut pos = slot.lock().unwrap_or_else(PoisonError::into_inner);
    let mut visits = 0usize;
    while pos.matched.len() < needed && pos.next_raw < raw_len {
        let idx = summary_index(pos.next_raw);
        pos.next_raw += 1;
        visits += 1;
        if predicate(idx) {
            pos.matched.push(idx);
        }
    }
    let start = offset.min(pos.matched.len());
    let end = needed.min(pos.matched.len());
    (pos.matched[start..end].to_vec(), visits)
}

/// Exact clamped rational match rate (`matched_scenes / clip_scenes`) used for deterministic,
/// float-free `ClusterSort::MatchRateDesc` / `MatchRateAsc` ordering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MatchRate {
    matched: u64,
    total: u64,
}

impl MatchRate {
    fn new(matched: u64, total: u64) -> Option<Self> {
        (total > 0).then_some(Self {
            matched: matched.min(total),
            total,
        })
    }
}

impl Ord for MatchRate {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (u128::from(self.matched) * u128::from(other.total))
            .cmp(&(u128::from(other.matched) * u128::from(self.total)))
    }
}

impl PartialOrd for MatchRate {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub(super) struct LibraryViewSnapshot {
    nonce: OnceLock<[u8; 16]>,
    revision: u64,
    pub summaries: Vec<ClusterSummary>,
    /// Precomputed max `matched_scenes / clip_scenes` per summary (parallel to `summaries`).
    max_match_rates: Vec<Option<MatchRate>>,
    stats: [[ClusterStats; 4]; 4],
    all_positions: [Mutex<FilteredPositions>; FILTER_SLOTS],
    filtered: Mutex<Option<Arc<FilteredView>>>,
    /// Last search/sort result, so paging through it does not filter and sort again.
    searched: Mutex<Option<(SearchKey, Arc<SearchResult>)>>,
}

/// Everything a search result depends on besides the snapshot itself.
#[derive(Clone, PartialEq, Eq, serde::Serialize)]
pub(super) struct SearchKey {
    pub trust: Option<IpcTrust>,
    pub review: Option<ReviewStatus>,
    pub mode: FolderMatchMode,
    pub roots: Vec<String>,
    /// Trimmed and lowercased; empty means no search.
    pub search: String,
    pub sort: Option<ClusterSort>,
}

pub(super) struct SearchResult {
    indices: Vec<usize>,
    stats: ClusterStats,
}

/// Substring check equivalent to `path.to_lowercase().contains(needle)` without allocating
/// when `path` is ASCII. `needle` is expected to be lowercased already.
fn path_contains_lowercased(path: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if path.is_ascii() {
        if !needle.is_ascii() {
            return false;
        }
        let needle = needle.as_bytes();
        return path.as_bytes().windows(needle.len()).any(|window| {
            window
                .iter()
                .zip(needle)
                .all(|(&h, &n)| h.to_ascii_lowercase() == n)
        });
    }
    path.to_lowercase().contains(needle)
}

/// The UI's search: the exact cluster id, or a substring of a member path ignoring case.
fn matches_search(summary: &ClusterSummary, needle: &str) -> bool {
    needle.is_empty()
        || (needle.parse::<i64>() == Ok(summary.cluster_id)
            && summary.cluster_id.to_string() == needle)
        || summary
            .members
            .iter()
            .any(|m| path_contains_lowercased(&m.file.path, needle))
}

fn members_size_stats(members: &[ClusterMemberDetail], best_file_id: Option<i64>) -> (u64, i64) {
    calculate_reclaimable_with_max(
        members
            .iter()
            .map(|m| (m.file.size_bytes, Some(m.file.file_id) == best_file_id)),
    )
}

fn summary_reclaimable(summary: &ClusterSummary) -> u64 {
    members_size_stats(&summary.members, summary.best_file_id).0
}

fn for_each_candidate(
    filtered: Option<&FilteredView>,
    total_len: usize,
    mut visit: impl FnMut(usize),
) {
    match filtered {
        Some(view) => {
            for &idx in &view.indices {
                visit(idx);
            }
        }
        None => {
            for idx in 0..total_len {
                visit(idx);
            }
        }
    }
}

struct FilteredView {
    mode: FolderMatchMode,
    roots: Vec<String>,
    indices: Vec<usize>,
    stats: [[ClusterStats; 4]; 4],
    positions: [Mutex<FilteredPositions>; FILTER_SLOTS],
}

pub(super) struct LibrarySettings {
    generation: u64,
    pub mode: FolderMatchMode,
    pub roots: Vec<String>,
}

pub(super) fn load_folder_settings(db: &Database) -> Result<(FolderMatchMode, Vec<String>)> {
    let settings = crate::settings::try_load(db).map_err(|err| match err {
        crate::settings::LoadError::Read(err) => err,
        crate::settings::LoadError::Corrupt => {
            dupesift_core::Error::Database("invalid daemon_settings payload".into())
        }
    })?;
    Ok((settings.folder_match_mode, settings.scan_folders))
}

impl super::DaemonRequestHandler {
    pub(super) fn library_query_view(
        &self,
    ) -> Result<(Arc<LibraryViewSnapshot>, Arc<LibrarySettings>)> {
        let generation = self.throttle_control.settings_generation();
        let settings = {
            let mut cache = self
                .library_settings
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if cache
                .as_ref()
                .is_none_or(|cached| cached.generation != generation)
            {
                let (mode, roots) = self.with_read_db(load_folder_settings)?;
                *cache = Some(Arc::new(LibrarySettings {
                    generation,
                    mode,
                    roots,
                }));
            }
            Arc::clone(cache.as_ref().expect("settings initialized above"))
        };
        let view = if self.read_pool.is_some() {
            self.published_library_view()?
        } else {
            self.with_db(|db| refresh_db(db, &self.library_view.inner))?
        };
        Ok((view, settings))
    }
}

/// In display order, choose the smallest group ID at the member's trust, then the smallest at
/// any trust. Exact twins displayed indirectly may have no membership in these groups.
fn member_group_ids<'a>(
    members: &[ClusterMember],
    groups: impl Iterator<Item = (i64, TrustLevel, &'a [FileId])>,
) -> impl Iterator<Item = i64> {
    let positions: HashMap<_, _> = members
        .iter()
        .enumerate()
        .map(|(i, m)| (m.file_id, i))
        .collect();
    let mut choices = vec![(true, i64::MAX); members.len()];
    for (group_id, trust, files) in groups {
        for file in files {
            if let Some(&i) = positions.get(file) {
                choices[i] = choices[i].min((members[i].trust != trust, group_id));
            }
        }
    }
    choices.into_iter().map(|(_, id)| id)
}

impl LibraryViewSnapshot {
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn stats(
        &self,
        trust: Option<IpcTrust>,
        review: Option<ReviewStatus>,
        mode: FolderMatchMode,
        roots: &[String],
    ) -> ClusterStats {
        if mode == FolderMatchMode::All {
            return self.stats[trust.map_or(0, |value| value as usize)]
                [review.map_or(0, |value| value as usize)];
        }
        self.filtered_view(mode, roots).stats[trust.map_or(0, |value| value as usize)]
            [review.map_or(0, |value| value as usize)]
    }

    pub fn tab_counts(
        &self,
        trust: Option<IpcTrust>,
        review: ReviewStatus,
        mode: FolderMatchMode,
        roots: &[String],
    ) -> dupesift_ipc::ClusterTabCounts {
        let table = if mode == FolderMatchMode::All {
            self.stats
        } else {
            self.filtered_view(mode, roots).stats
        };
        let trust_idx = trust.map_or(0, |value| value as usize);
        let review_idx = review as usize;
        dupesift_ipc::ClusterTabCounts {
            all: table[0][review_idx].cluster_count,
            exact: table[IpcTrust::Exact as usize][review_idx].cluster_count,
            very_likely: table[IpcTrust::VeryLikely as usize][review_idx].cluster_count,
            possible: table[IpcTrust::Possible as usize][review_idx].cluster_count,
            unreviewed: table[trust_idx][ReviewStatus::Unreviewed as usize].cluster_count,
            hold: table[trust_idx][ReviewStatus::Hold as usize].cluster_count,
            done: table[trust_idx][ReviewStatus::Done as usize].cluster_count,
        }
    }

    #[cfg(test)]
    pub fn filtered_summaries(
        &self,
        mode: FolderMatchMode,
        roots: &[String],
    ) -> Box<dyn Iterator<Item = &ClusterSummary> + '_> {
        if mode == FolderMatchMode::All {
            return Box::new(self.summaries.iter());
        }
        let filtered = self.filtered_view(mode, roots);
        Box::new(
            (0..filtered.indices.len()).map(move |index| &self.summaries[filtered.indices[index]]),
        )
    }

    pub fn page_summaries(
        &self,
        trust: Option<IpcTrust>,
        review: Option<ReviewStatus>,
        mode: FolderMatchMode,
        roots: &[String],
        offset: usize,
        limit: usize,
    ) -> Vec<ClusterSummary> {
        self.page_summaries_measured(trust, review, mode, roots, offset, limit)
            .0
    }

    fn page_summaries_measured(
        &self,
        trust: Option<IpcTrust>,
        review: Option<ReviewStatus>,
        mode: FolderMatchMode,
        roots: &[String],
        offset: usize,
        limit: usize,
    ) -> (Vec<ClusterSummary>, usize) {
        if limit == 0 {
            return (Vec::new(), 0);
        }
        if mode == FolderMatchMode::All {
            if offset >= self.summaries.len() {
                return (Vec::new(), 0);
            }
            if trust.is_none() && review.is_none() {
                let end = offset.saturating_add(limit).min(self.summaries.len());
                return (self.summaries[offset..end].to_vec(), 0);
            }
            let slot = filter_slot(trust, review);
            let (indices, visits) = advance_positions(
                &self.all_positions[slot],
                self.summaries.len(),
                |raw| raw,
                |idx| matches_summary_filter(&self.summaries[idx], trust, review),
                offset,
                limit,
            );
            let page = indices
                .into_iter()
                .map(|idx| self.summaries[idx].clone())
                .collect();
            return (page, visits);
        }

        let filtered = self.filtered_view(mode, roots);
        if offset >= filtered.indices.len() {
            return (Vec::new(), 0);
        }
        if trust.is_none() && review.is_none() {
            let end = offset.saturating_add(limit).min(filtered.indices.len());
            let page = filtered.indices[offset..end]
                .iter()
                .map(|&idx| self.summaries[idx].clone())
                .collect();
            return (page, 0);
        }
        let slot = filter_slot(trust, review);
        let (indices, visits) = advance_positions(
            &filtered.positions[slot],
            filtered.indices.len(),
            |raw| filtered.indices[raw],
            |idx| matches_summary_filter(&self.summaries[idx], trust, review),
            offset,
            limit,
        );
        let page = indices
            .into_iter()
            .map(|idx| self.summaries[idx].clone())
            .collect();
        (page, visits)
    }

    /// The clusters of one tab that match `key.search`, in `key.sort` order (ties keep the
    /// default order), with their stats. The last result is cached for paging.
    pub fn search(&self, key: &SearchKey) -> Arc<SearchResult> {
        let mut cache = self.searched.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((cached_key, result)) = cache.as_ref()
            && cached_key == key
        {
            return Arc::clone(result);
        }
        let filtered =
            (key.mode != FolderMatchMode::All).then(|| self.filtered_view(key.mode, &key.roots));
        let mut reclaimable_bytes = 0u64;
        let matches = |idx: usize| -> bool {
            let summary = &self.summaries[idx];
            matches_summary_filter(summary, key.trust, key.review)
                && matches_search(summary, &key.search)
        };
        let indices: Vec<usize> = match key.sort {
            None => {
                let mut indices = Vec::new();
                for_each_candidate(filtered.as_deref(), self.summaries.len(), |idx| {
                    if matches(idx) {
                        reclaimable_bytes += summary_reclaimable(&self.summaries[idx]);
                        indices.push(idx);
                    }
                });
                indices
            }
            Some(ClusterSort::Members) => {
                let mut indices = Vec::new();
                for_each_candidate(filtered.as_deref(), self.summaries.len(), |idx| {
                    if matches(idx) {
                        reclaimable_bytes += summary_reclaimable(&self.summaries[idx]);
                        indices.push(idx);
                    }
                });
                indices.sort_by_key(|&idx| std::cmp::Reverse(self.summaries[idx].members.len()));
                indices
            }
            Some(ClusterSort::MaxSize) => {
                let mut keyed: Vec<(i64, usize)> = Vec::new();
                for_each_candidate(filtered.as_deref(), self.summaries.len(), |idx| {
                    if matches(idx) {
                        let summary = &self.summaries[idx];
                        let (reclaimable, max_size) =
                            members_size_stats(&summary.members, summary.best_file_id);
                        reclaimable_bytes += reclaimable;
                        keyed.push((max_size, idx));
                    }
                });
                keyed.sort_by(|a, b| b.0.cmp(&a.0));
                keyed.into_iter().map(|(_, idx)| idx).collect()
            }
            Some(ClusterSort::Reclaimable) => {
                let mut keyed: Vec<(u64, usize)> = Vec::new();
                for_each_candidate(filtered.as_deref(), self.summaries.len(), |idx| {
                    if matches(idx) {
                        let reclaimable = summary_reclaimable(&self.summaries[idx]);
                        reclaimable_bytes += reclaimable;
                        keyed.push((reclaimable, idx));
                    }
                });
                keyed.sort_by(|a, b| b.0.cmp(&a.0));
                keyed.into_iter().map(|(_, idx)| idx).collect()
            }
            Some(ClusterSort::MatchRateDesc | ClusterSort::MatchRateAsc) => {
                let descending = key.sort == Some(ClusterSort::MatchRateDesc);
                let mut indices = Vec::new();
                for_each_candidate(filtered.as_deref(), self.summaries.len(), |idx| {
                    if matches(idx) {
                        reclaimable_bytes += summary_reclaimable(&self.summaries[idx]);
                        indices.push(idx);
                    }
                });
                indices.sort_by(|&a, &b| {
                    match (self.max_match_rates[a], self.max_match_rates[b]) {
                        (Some(ra), Some(rb)) => {
                            if descending {
                                rb.cmp(&ra)
                            } else {
                                ra.cmp(&rb)
                            }
                        }
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => std::cmp::Ordering::Equal,
                    }
                });
                indices
            }
        };
        let stats = ClusterStats {
            cluster_count: indices.len() as u64,
            reclaimable_bytes,
        };
        let result = Arc::new(SearchResult { indices, stats });
        *cache = Some((key.clone(), Arc::clone(&result)));
        result
    }

    pub fn search_page(&self, key: &SearchKey, offset: usize, limit: usize) -> Vec<ClusterSummary> {
        let result = self.search(key);
        let start = offset.min(result.indices.len());
        let end = offset.saturating_add(limit).min(result.indices.len());
        result.indices[start..end]
            .iter()
            .map(|&idx| self.summaries[idx].clone())
            .collect()
    }

    pub fn search_stats(&self, key: &SearchKey) -> ClusterStats {
        self.search(key).stats
    }

    fn filtered_view(&self, mode: FolderMatchMode, roots: &[String]) -> Arc<FilteredView> {
        let mut cache = self.filtered.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cached) = cache.as_ref()
            && cached.mode == mode
            && cached.roots == roots
        {
            return Arc::clone(cached);
        }
        let indices: Vec<_> = self
            .summaries
            .iter()
            .enumerate()
            .filter(|(_, summary)| {
                mode == FolderMatchMode::All
                    || cluster_crosses_roots(
                        &summary
                            .members
                            .iter()
                            .map(|m| m.file.path.clone())
                            .collect::<Vec<_>>(),
                        roots,
                    )
            })
            .map(|(index, _)| index)
            .collect();
        let mut stats = if mode == FolderMatchMode::All {
            self.stats
        } else {
            [[ClusterStats::default(); 4]; 4]
        };
        if mode == FolderMatchMode::AcrossRootsOnly {
            for &index in &indices {
                let summary = &self.summaries[index];
                let reclaimable = summary_reclaimable(summary);
                for trust in [0, summary.representative_trust as usize] {
                    for review in [0, summary.review_status as usize] {
                        stats[trust][review].cluster_count += 1;
                        stats[trust][review].reclaimable_bytes += reclaimable;
                    }
                }
            }
        }
        let filtered = Arc::new(FilteredView {
            mode,
            roots: roots.to_vec(),
            indices,
            stats,
            positions: empty_positions(),
        });
        *cache = Some(Arc::clone(&filtered));
        filtered
    }

    #[allow(clippy::too_many_lines)]
    fn build(db: &Database) -> Result<Self> {
        let started = Instant::now();
        let revision = SystemMetadataRepo::new(db.conn()).groups_revision()?;
        let groups = DuplicateGroupsRepo::new(db.conn()).list_all_with_members()?;
        let memberships: Vec<_> = groups
            .iter()
            .map(
                |(group, members)| dupesift_matcher::cluster::GroupMembership {
                    group_id: group.id,
                    trust: group.trust_level,
                    members: members.clone(),
                    non_transitive: group.non_transitive,
                },
            )
            .collect();
        let pairs = ReviewDecisionsRepo::new(db.conn()).list_valid()?;
        let clusters = crate::review::apply_review(
            dupesift_matcher::cluster::cluster_components(&memberships),
            &pairs,
        );
        let ids = stable_cluster_ids(&clusters);
        let group_map: HashMap<_, _> = groups.iter().map(|entry| (entry.0.id, entry)).collect();
        let file_ids: Vec<_> = clusters
            .iter()
            .flat_map(|(cluster, _)| cluster.members.iter().map(|m| m.file_id))
            .collect();
        let records: HashMap<_, _> = FilesRepo::new(db.conn())
            .list_active_by_ids(&file_ids)?
            .into_iter()
            .map(|record| (record.id, record))
            .collect();
        let group_ids: Vec<_> = groups.iter().map(|(group, _)| group.id).collect();
        let edges_repo = SimilarityEdgesRepo::new(db.conn());
        let tagged = edges_repo.all_tagged_intro_outro(&group_ids)?;
        let mut possible_rates_by_group: HashMap<i64, Vec<(FileId, FileId, MatchRate)>> =
            HashMap::new();
        for row in edges_repo.list_possible_match_rates()? {
            if let Some(rate) = MatchRate::new(row.matched_scenes, row.clip_scenes) {
                possible_rates_by_group
                    .entry(row.group_id)
                    .or_default()
                    .push((row.file_a, row.file_b, rate));
            }
        }
        let mut stats = [[ClusterStats::default(); 4]; 4];
        let rejected: std::collections::HashSet<_> = pairs
            .iter()
            .filter(|pair| pair.decision == dupesift_db::repo::ReviewDecision::NotDuplicate)
            .map(|pair| (pair.a.min(pair.b), pair.a.max(pair.b)))
            .collect();
        let mut near_peers: HashMap<FileId, std::collections::HashSet<FileId>> = HashMap::new();
        for (file_a, file_b) in edges_repo.list_active_near_peer_edges()? {
            if file_a == file_b || rejected.contains(&(file_a.min(file_b), file_a.max(file_b))) {
                continue;
            }
            near_peers.entry(file_a).or_default().insert(file_b);
            near_peers.entry(file_b).or_default().insert(file_a);
        }
        let mut graded = HashMap::<i64, Vec<_>>::new();
        for (a, b, confirmed) in
            dupesift_db::repo::LearnedRelationsRepo::new(db.conn()).graded_pairs()?
        {
            if rejected.contains(&(a, b)) {
                continue;
            }
            graded
                .entry(a.0)
                .or_default()
                .push(dupesift_ipc::LearnedPairGrade {
                    file_a: a.0,
                    file_b: b.0,
                    grade: if confirmed {
                        dupesift_ipc::LearnedGrade::Confirmed
                    } else {
                        dupesift_ipc::LearnedGrade::NeedsReview
                    },
                });
        }
        let mut summaries = Vec::with_capacity(clusters.len());
        let mut max_match_rates = Vec::with_capacity(clusters.len());
        for ((cluster, review_status), cluster_id) in clusters.into_iter().zip(ids) {
            let best = cluster
                .group_ids
                .iter()
                .filter_map(|id| group_map.get(id))
                .filter(|(group, _)| group.trust_level == cluster.representative_trust)
                .filter_map(|(group, _)| group.best_file_id.map(|best| (group.id, best.0)))
                .min_by_key(|(id, _)| *id)
                .map(|(_, best)| best);
            let groups_for_members = cluster
                .group_ids
                .iter()
                .filter_map(|id| group_map.get(id).copied())
                .map(|(group, members)| (group.id, group.trust_level, members.as_slice()));
            let active_member_ids: std::collections::HashSet<FileId> = cluster
                .members
                .iter()
                .filter(|m| records.contains_key(&m.file_id))
                .map(|m| m.file_id)
                .collect();
            let members: Vec<_> = cluster
                .members
                .iter()
                .zip(member_group_ids(&cluster.members, groups_for_members))
                .filter_map(|(member, group_id)| {
                    records.get(&member.file_id).map(|record| {
                        let extra_similar = near_peers.get(&member.file_id).map_or(0, |peers| {
                            peers
                                .iter()
                                .filter(|peer| !active_member_ids.contains(peer))
                                .count()
                        });
                        ClusterMemberDetail {
                            file: file_record_to_detail(
                                record,
                                best == Some(member.file_id.0),
                                None,
                            ),
                            trust: db_to_ipc_trust(member.trust),
                            group_id,
                            extra_similar_count: u32::try_from(extra_similar).unwrap_or(u32::MAX),
                        }
                    })
                })
                .collect();
            if members.len() < 2 {
                continue;
            }
            let max_match_rate = cluster
                .group_ids
                .iter()
                .filter_map(|gid| possible_rates_by_group.get(gid))
                .flat_map(|edges| edges.iter())
                .filter(|&&(a, b, _)| {
                    active_member_ids.contains(&a)
                        && active_member_ids.contains(&b)
                        && !rejected.contains(&(a.min(b), a.max(b)))
                })
                .map(|&(_, _, rate)| rate)
                .max();
            let reclaimable = members_size_stats(&members, best).0;
            let trust = db_to_ipc_trust(cluster.representative_trust);
            for t in [0, trust as usize] {
                for r in [0, review_status as usize] {
                    stats[t][r].cluster_count += 1;
                    stats[t][r].reclaimable_bytes += reclaimable;
                }
            }
            let origin = if cluster
                .group_ids
                .iter()
                .filter_map(|id| group_map.get(id))
                .any(|(g, _)| g.origin == "learned")
            {
                Some("learned".to_string())
            } else {
                None
            };
            let mut members_by_group: std::collections::BTreeMap<
                i64,
                (TrustLevel, Vec<dupesift_db::repo::GroupMemberRecord>),
            > = std::collections::BTreeMap::new();
            for member in &members {
                if let Some(record) = records.get(&FileId(member.file.file_id)) {
                    let group_trust = group_map.get(&member.group_id).map_or_else(
                        || match member.trust {
                            IpcTrust::Exact => TrustLevel::Exact,
                            IpcTrust::VeryLikely => TrustLevel::VeryLikely,
                            IpcTrust::Possible => TrustLevel::Possible,
                        },
                        |(g, _)| g.trust_level,
                    );
                    members_by_group
                        .entry(member.group_id)
                        .or_insert_with(|| (group_trust, Vec::new()))
                        .1
                        .push(dupesift_db::repo::GroupMemberRecord {
                            file_id: record.id,
                            resolution: record.resolution,
                            bitrate_bps: record.bitrate_bps,
                            codec: record.codec.clone(),
                            container: record.container.clone(),
                            size_bytes: record.size_bytes,
                            laplacian_variance: record.laplacian_variance,
                            dct_energy: record.dct_energy,
                            bpp: record.bpp,
                            encoder_tags: record.encoder_tags.clone(),
                        });
                }
            }
            let group_best: Vec<dupesift_ipc::GroupBest> = members_by_group
                .into_iter()
                .map(|(group_id, (group_trust, group_members))| {
                    dupesift_matcher::ranking::rank_group_all_modes(
                        group_id,
                        &group_members,
                        group_trust,
                    )
                })
                .collect();
            max_match_rates.push(max_match_rate);
            summaries.push(ClusterSummary {
                cluster_id,
                representative_trust: trust,
                best_file_id: best,
                intro_outro: cluster_all_tagged_intro_outro(&cluster, &tagged),
                learned_grades: {
                    let ids: std::collections::HashSet<_> =
                        members.iter().map(|m| m.file.file_id).collect();
                    members
                        .iter()
                        .flat_map(|m| graded.get(&m.file.file_id).into_iter().flatten())
                        .filter(|pair| ids.contains(&pair.file_b))
                        .copied()
                        .collect()
                },
                group_best,
                members,
                review_status,
                origin,
            });
        }
        tracing::debug!(
            revision,
            elapsed_ms = duration_ms(started.elapsed()),
            clusters = summaries.len(),
            "library view snapshot built"
        );
        Ok(Self {
            nonce: OnceLock::new(),
            revision,
            summaries,
            max_match_rates,
            stats,
            all_positions: empty_positions(),
            filtered: Mutex::new(None),
            searched: Mutex::new(None),
        })
    }
}

const PUBLISH_SAFETY_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Default)]
pub(super) struct PublishedView {
    inner: Arc<PublishedViewInner>,
}

#[derive(Default)]
pub(super) struct PublishedViewInner {
    build: Mutex<()>,
    snapshot: Mutex<Option<Arc<LibraryViewSnapshot>>>,
    previous: Mutex<Option<Arc<LibraryViewSnapshot>>>,
    changed: Condvar,
    /// Refreshes that checked the snapshot against the database (rebuilt or confirmed it),
    /// bumped under the `snapshot` lock. A snapshot newer than the awaited revision only counts
    /// once a check after the wait began has vouched for it: after the database file is replaced
    /// by an older copy, the cached snapshot is newer than the database and must not satisfy it.
    checks: AtomicU64,
}

impl PublishedView {
    pub fn get(&self) -> Result<Arc<LibraryViewSnapshot>> {
        self.inner
            .snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or(dupesift_core::Error::Busy(
                dupesift_core::BusyKind::LibraryViewNotReady,
            ))
    }

    pub fn wait_for_revision(
        &self,
        target_revision: u64,
        timeout: std::time::Duration,
        shutdown: &crate::bridge::ShutdownToken,
    ) {
        let deadline = std::time::Instant::now() + timeout;
        let mut guard = self
            .inner
            .snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let checks_at_start = self.inner.checks.load(Ordering::Relaxed);
        while !shutdown.is_triggered() {
            if guard.as_ref().is_some_and(|view| {
                view.revision == target_revision
                    || (view.revision > target_revision
                        && self.inner.checks.load(Ordering::Relaxed) != checks_at_start)
            }) {
                return;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                tracing::warn!(
                    target_revision,
                    "library view publication delayed after action"
                );
                return;
            }
            let remaining = deadline - now;
            let step = remaining.min(std::time::Duration::from_millis(100));
            let (next_guard, _) = self
                .inner
                .changed
                .wait_timeout(guard, step)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next_guard;
        }
    }

    #[cfg(test)]
    pub fn refresh(&self, pool: &ReadPool) -> Result<()> {
        refresh(pool, &self.inner)
    }
}

pub(super) struct LibraryPublisher {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl LibraryPublisher {
    pub fn wake(&self) {
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }
    pub fn thread(&self) -> Option<std::thread::Thread> {
        self.worker.as_ref().map(|worker| worker.thread().clone())
    }
    pub fn spawn(pool: &Arc<ReadPool>, view: &PublishedView) -> Result<Self> {
        // 시작 준비 동안 첫 스냅샷을 만든다. RPC는 계산을 기다리거나 직접 만들지 않는다.
        if let Err(error) = refresh(pool, &view.inner) {
            tracing::warn!(%error, "initial library view failed; background worker will retry");
        }
        let weak_pool = Arc::downgrade(pool);
        let weak_view = Arc::downgrade(&view.inner);
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let worker = std::thread::Builder::new().name("library-view".into()).spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                // 쓰기 사건은 coordinator_wake가 unpark로 알린다. 주기는 놓친 신호의 안전망이다.
                std::thread::park_timeout(PUBLISH_SAFETY_WAIT);
                if stopping.load(Ordering::Acquire) { break; }
                let (Some(pool), Some(view)) = (weak_pool.upgrade(), weak_view.upgrade()) else { break; };
                if let Err(error) = refresh(&pool, &view) {
                    tracing::warn!(%error, "library view refresh failed; retaining last snapshot");
                }
            }
        }).map_err(|error| dupesift_core::Error::Database(format!("library view worker: {error}")))?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

fn refresh(pool: &ReadPool, view: &PublishedViewInner) -> Result<()> {
    pool.with_snapshot(|db| refresh_db(db, view).map(|_| ()))
}

fn refresh_db(db: &Database, view: &PublishedViewInner) -> Result<Arc<LibraryViewSnapshot>> {
    refresh_with(db, view, LibraryViewSnapshot::build)
}

fn refresh_with(
    db: &Database,
    view: &PublishedViewInner,
    build_snapshot: impl FnOnce(&Database) -> Result<LibraryViewSnapshot>,
) -> Result<Arc<LibraryViewSnapshot>> {
    // Builds are serialized by `build`, so no older build can overwrite a newer one. The cache is
    // reused only for the same revision: a database whose revision went down (another file put in
    // place) must not keep serving the previous library.
    let _builder = view.build.lock().unwrap_or_else(PoisonError::into_inner);
    let revision = SystemMetadataRepo::new(db.conn()).groups_revision()?;
    let previous = {
        let guard = view.snapshot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cached) = guard.as_ref().filter(|cached| cached.revision == revision) {
            let cached = Arc::clone(cached);
            view.checks.fetch_add(1, Ordering::Relaxed);
            view.changed.notify_all();
            return Ok(cached);
        }
        guard.clone()
    };
    let built = Arc::new(build_snapshot(db)?);
    let previous = previous.filter(|old| old.retain_for(built.revision));
    let mut guard = view.snapshot.lock().unwrap_or_else(PoisonError::into_inner);
    view.checks.fetch_add(1, Ordering::Relaxed);
    view.changed.notify_all();
    if let Some(cached) = guard
        .as_ref()
        .filter(|cached| cached.revision == built.revision)
    {
        return Ok(Arc::clone(cached));
    }
    let expired = std::mem::replace(
        &mut *view.previous.lock().unwrap_or_else(PoisonError::into_inner),
        previous,
    );
    let replaced = guard.replace(Arc::clone(&built));
    drop(guard);
    drop((expired, replaced));
    Ok(built)
}

impl Drop for LibraryPublisher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            if worker.join().is_err() {
                tracing::warn!("library view worker panicked");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{
        ActionResult, DaemonRequestHandler, DbReviewDecision, DbTrust, NormalizedPath, Reply,
        Response, ReviewDecision, ShutdownToken,
    };

    #[test]
    fn publication_leaves_every_rpc_connection_free_during_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let pool = ReadPool::open(&path).unwrap();
        let view = PublishedView::default();
        assert!(matches!(
            view.get(),
            Err(dupesift_core::Error::Busy(
                dupesift_core::BusyKind::LibraryViewNotReady
            ))
        ));
        view.refresh(&pool).unwrap();
        let old = view.get().unwrap();
        SystemMetadataRepo::new(db.conn())
            .bump_groups_revision()
            .unwrap();
        std::thread::scope(|scope| {
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            let (resume_tx, resume_rx) = std::sync::mpsc::channel();
            let (pool, view) = (&pool, &view);
            let publisher = scope.spawn(move || {
                pool.with_snapshot(|reader| {
                    refresh_with(reader, &view.inner, |reader| {
                        started_tx.send(()).unwrap();
                        resume_rx
                            .recv_timeout(std::time::Duration::from_secs(10))
                            .unwrap();
                        LibraryViewSnapshot::build(reader)
                    })
                })
                .unwrap()
            });
            started_rx.recv().unwrap();
            let before = view.get().unwrap();
            let free = pool.conns.iter().all(|conn| conn.try_lock().is_ok());
            resume_tx.send(()).unwrap();
            let current = publisher.join().unwrap();
            assert!(free);
            assert!(Arc::ptr_eq(&before, &old));
            assert!(Arc::ptr_eq(&view.get().unwrap(), &current));
            assert!(current.revision() > old.revision());
        });
    }

    #[test]
    fn failed_or_cancelled_match_does_not_publish_a_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let mut db = dupesift_db::open_file(&path).unwrap();
        let pool = ReadPool::open(&path).unwrap();
        let view = PublishedView::default();
        view.refresh(&pool).unwrap();
        let old = view.get().unwrap();
        for error in [
            dupesift_core::Error::Cancelled,
            dupesift_core::Error::Database("synthetic match failure".into()),
        ] {
            let result: Result<()> = db.transaction(|conn| {
                SystemMetadataRepo::new(conn).bump_groups_revision()?;
                Err(error)
            });
            assert!(result.is_err());
            view.refresh(&pool).unwrap();
            assert!(Arc::ptr_eq(&old, &view.get().unwrap()));
        }
        SystemMetadataRepo::new(db.conn())
            .bump_groups_revision()
            .unwrap();
        assert!(refresh_with(&db, &view.inner, |_| Err(dupesift_core::Error::Cancelled)).is_err());
        assert!(Arc::ptr_eq(&old, &view.get().unwrap()));
    }

    #[test]
    fn snapshot_is_readable_during_build() {
        let db = dupesift_db::open_in_memory().unwrap();
        let view = PublishedView::default();
        let old = refresh_db(&db, &view.inner).unwrap();
        SystemMetadataRepo::new(db.conn())
            .bump_groups_revision()
            .unwrap();
        let new = refresh_with(&db, &view.inner, |db| {
            let guard = view
                .inner
                .snapshot
                .try_lock()
                .expect("snapshot locked during build");
            assert!(Arc::ptr_eq(guard.as_ref().unwrap(), &old));
            drop(guard);
            LibraryViewSnapshot::build(db)
        })
        .unwrap();
        assert!(new.revision > old.revision);
    }

    #[test]
    fn lower_revision_rebuilds_instead_of_serving_the_cache() {
        let db = dupesift_db::open_in_memory().unwrap();
        let view = PublishedView::default();
        for _ in 0..3 {
            SystemMetadataRepo::new(db.conn())
                .bump_groups_revision()
                .unwrap();
        }
        let newer = refresh_db(&db, &view.inner).unwrap();
        assert_eq!(newer.revision, 3);
        // An older library file put in place carries a smaller counter.
        db.conn()
            .execute(
                "UPDATE system_metadata SET value='1' WHERE key='groups_revision'",
                [],
            )
            .unwrap();
        let older = refresh_db(&db, &view.inner).unwrap();
        assert_eq!(older.revision, 1);
        assert!(!Arc::ptr_eq(&older, &newer));
        assert!(Arc::ptr_eq(&view.get().unwrap(), &older));
    }

    /// After the database is replaced by an older copy, an action's wait must not return on the
    /// newer cached snapshot; it returns once a refresh has published the database's revision.
    #[test]
    fn wait_after_revision_drop_holds_until_the_database_revision_is_published() {
        let db = dupesift_db::open_in_memory().unwrap();
        let view = PublishedView::default();
        for _ in 0..3 {
            SystemMetadataRepo::new(db.conn())
                .bump_groups_revision()
                .unwrap();
        }
        refresh_db(&db, &view.inner).unwrap();
        db.conn()
            .execute(
                "UPDATE system_metadata SET value='1' WHERE key='groups_revision'",
                [],
            )
            .unwrap();
        let shutdown = ShutdownToken::new();
        let start = Instant::now();
        view.wait_for_revision(1, std::time::Duration::from_millis(150), &shutdown);
        assert!(
            start.elapsed() >= std::time::Duration::from_millis(140),
            "the stale revision-3 snapshot must not satisfy a wait for revision 1"
        );
        refresh_db(&db, &view.inner).unwrap();
        let start = Instant::now();
        view.wait_for_revision(1, std::time::Duration::from_secs(30), &shutdown);
        // Far below the timeout: the exact revision returns at once.
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(view.get().unwrap().revision, 1);
    }

    /// A snapshot newer than the awaited revision satisfies the wait once a refresh after the
    /// wait began confirms it against the database (another action published first).
    #[test]
    fn wait_accepts_a_newer_snapshot_after_a_refresh_confirms_it() {
        let db = dupesift_db::open_in_memory().unwrap();
        let view = PublishedView::default();
        for _ in 0..3 {
            SystemMetadataRepo::new(db.conn())
                .bump_groups_revision()
                .unwrap();
        }
        refresh_db(&db, &view.inner).unwrap();
        let shutdown = ShutdownToken::new();
        let returned = Arc::new(AtomicBool::new(false));
        let confirm = {
            let view = view.clone();
            let returned = Arc::clone(&returned);
            // Keep confirming until the wait returns, so the outcome does not depend on whether
            // the first confirmation lands before or after the wait reads its starting count.
            std::thread::spawn(move || {
                let mut confirmations = 0_u32;
                while !returned.load(Ordering::Acquire) {
                    // What refresh_with does when the database still holds the cached revision.
                    let guard = view.inner.snapshot.lock().unwrap();
                    view.inner.checks.fetch_add(1, Ordering::Relaxed);
                    view.inner.changed.notify_all();
                    drop(guard);
                    confirmations += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                confirmations
            })
        };
        let start = Instant::now();
        view.wait_for_revision(2, std::time::Duration::from_secs(30), &shutdown);
        let elapsed = start.elapsed();
        returned.store(true, Ordering::Release);
        assert!(confirm.join().unwrap() >= 1);
        // Far below the 30 s timeout: the wait returned on a confirmation, not by giving up.
        assert!(elapsed < std::time::Duration::from_secs(10), "{elapsed:?}");
    }

    #[test]
    fn member_group_lookup_prefers_matching_trust_then_lowest_id_in_display_order() {
        let members = [3, 1, 2].map(|id| ClusterMember {
            file_id: FileId(id),
            trust: DbTrust::Exact,
        });
        let direct = [FileId(1)];
        let related = [FileId(1), FileId(3), FileId(99)];
        let groups = [
            (9, DbTrust::Exact, direct.as_slice()),
            (5, DbTrust::VeryLikely, related.as_slice()),
            (7, DbTrust::Exact, direct.as_slice()),
            (1, DbTrust::Possible, related.as_slice()),
        ];
        let expected = [1, 7, i64::MAX];
        assert!(member_group_ids(&members, groups.into_iter()).eq(expected));
        assert!(member_group_ids(&members, groups.into_iter().rev()).eq(expected));
    }

    fn cached_query_fixture(published: bool) -> (DaemonRequestHandler, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let root = NormalizedPath::new(dir.path().join("synthetic-a"));
        let other = NormalizedPath::new(dir.path().join("synthetic-b"));
        let settings = dupesift_ipc::DaemonSettings {
            scan_folders: vec![root.as_str().into(), other.as_str().into()],
            folder_match_mode: FolderMatchMode::AcrossRootsOnly,
            hwaccel_device: None,
            ..Default::default()
        };
        crate::settings::save(&db, &settings).unwrap();
        for cluster in 0..2 {
            let groups = DuplicateGroupsRepo::new(db.conn());
            let group = groups.create(DbTrust::Exact, 1).unwrap();
            for member in 0..2 {
                let folder = if cluster == 1 && member == 1 {
                    &other
                } else {
                    &root
                };
                let id = FilesRepo::new(db.conn())
                    .insert(&dupesift_db::repo::NewFile {
                        path: NormalizedPath::new(format!(
                            "{}/{cluster}-{member}.mp4",
                            folder.as_str()
                        )),
                        size_bytes: 10,
                        ..Default::default()
                    })
                    .unwrap();
                groups.add_member(group, id).unwrap();
            }
        }
        let mut handler = DaemonRequestHandler::new(
            Arc::new(Mutex::new(db)),
            ShutdownToken::new(),
            "scan".into(),
            Arc::new(crate::delete::OsFileRemover),
        );
        if published {
            handler = handler.with_read_pool(Arc::new(ReadPool::open(&path).unwrap()));
            drop(handler.library_publisher.take());
        }
        (handler, dir)
    }

    fn assert_query_count(handler: &DaemonRequestHandler, count: u64) {
        assert!(matches!(handler.cluster_stats(None, None),
            Reply(Response::ClusterStats(stats)) if stats.cluster_count == count));
        assert!(matches!(handler.cluster_summaries(None, 100, 0, None),
            Reply(Response::ClusterSummaries(summaries))
                if summaries.len() == usize::try_from(count).unwrap()));
    }

    #[test]
    fn library_queries_borrow_summaries_before_paging() {
        let (handler, _dir) = cached_query_fixture(true);
        let view = handler.published_library_view().unwrap();
        let first = view
            .filtered_summaries(FolderMatchMode::All, &[])
            .next()
            .unwrap();
        assert_eq!(
            first.members.as_ptr(),
            view.summaries[0].members.as_ptr(),
            "filtering must borrow member data until pagination selects the response"
        );
        let cached = view.filtered_view(FolderMatchMode::All, &[]);
        assert!(Arc::ptr_eq(
            &cached,
            &view.filtered_view(FolderMatchMode::All, &[])
        ));
        assert!(!Arc::ptr_eq(
            &cached,
            &view.filtered_view(FolderMatchMode::AcrossRootsOnly, &[])
        ));
    }

    #[test]
    fn library_queries_reuse_settings_until_generation_changes() {
        for published in [false, true] {
            let (handler, _dir) = cached_query_fixture(published);
            assert_query_count(&handler, 1);
            handler
                .with_db(|db| {
                    db.conn()
                        .execute_batch("ALTER TABLE daemon_settings RENAME TO hidden_settings")
                        .unwrap();
                    Ok(())
                })
                .unwrap();
            assert_query_count(&handler, 1);
            handler
                .throttle_control
                .queue_settings(dupesift_ipc::DaemonSettings::default());
            assert!(matches!(
                handler.cluster_stats(None, None),
                Reply(Response::Error(_))
            ));
            assert!(matches!(
                handler.cluster_summaries(None, 100, 0, None),
                Reply(Response::Error(_))
            ));
        }
    }

    #[test]
    fn library_queries_propagate_initial_settings_read_errors() {
        for published in [false, true] {
            let (handler, _dir) = cached_query_fixture(published);
            handler
                .with_db(|db| {
                    db.conn()
                        .execute_batch("ALTER TABLE daemon_settings RENAME TO hidden_settings")
                        .unwrap();
                    Ok(())
                })
                .unwrap();
            assert!(matches!(
                handler.cluster_stats(None, None),
                Reply(Response::Error(_))
            ));
            assert!(matches!(
                handler.cluster_summaries(None, 100, 0, None),
                Reply(Response::Error(_))
            ));
        }
    }

    #[test]
    fn library_queries_refresh_folder_mode_and_roots_without_revision_change() {
        for published in [false, true] {
            let (handler, dir) = cached_query_fixture(published);
            assert_query_count(&handler, 1);
            let mut settings = handler.with_db(|db| Ok(crate::settings::load(db))).unwrap();
            settings.scan_folders = vec![NormalizedPath::new(dir.path()).as_str().into()];
            handler
                .with_db(|db| crate::settings::save(db, &settings))
                .unwrap();
            handler.throttle_control.queue_settings(settings.clone());
            assert_query_count(&handler, 0);
            settings.folder_match_mode = FolderMatchMode::All;
            handler
                .with_db(|db| crate::settings::save(db, &settings))
                .unwrap();
            handler.throttle_control.queue_settings(settings);
            assert_query_count(&handler, 2);
            assert!(matches!(handler.cluster_summaries(None, 1, 1, None),
                Reply(Response::ClusterSummaries(summaries)) if summaries.len() == 1));
        }
    }

    #[test]
    fn library_queries_without_read_pool_reuse_snapshot_until_revision_changes() {
        let (handler, _dir) = cached_query_fixture(false);
        assert_query_count(&handler, 1);
        handler
            .with_db(|db| {
                db.conn()
                    .execute_batch("ALTER TABLE files RENAME TO hidden_files")
                    .unwrap();
                Ok(())
            })
            .unwrap();
        assert_query_count(&handler, 1);
        handler
            .with_db(|db| {
                db.conn()
                    .execute_batch(
                        "ALTER TABLE hidden_files RENAME TO files; UPDATE files SET size_bytes=30",
                    )
                    .unwrap();
                SystemMetadataRepo::new(db.conn()).bump_groups_revision()
            })
            .unwrap();
        assert!(matches!(handler.cluster_stats(None, None),
            Reply(Response::ClusterStats(stats)) if stats.reclaimable_bytes == 30));
    }

    fn check_review_publication(handler: &DaemonRequestHandler, ids: &[FileId]) {
        use crate::bridge::{Action, Request, RequestHandler};
        let initial_revision = handler.published_library_view().unwrap().revision();
        let file_ids: Vec<_> = ids.iter().map(|id| id.0).collect();
        let reply = handler.handle(Request::Action(Action::SetReviewDecision {
            file_ids: file_ids.clone(),
            decision: ReviewDecision::Hold,
        }));
        assert!(matches!(
            reply,
            Reply(Response::Action(ActionResult { accepted: true, .. }))
        ));
        let reviewed = handler.published_library_view().unwrap();
        assert!(reviewed.revision() > initial_revision);
        assert_eq!(reviewed.summaries[0].review_status, ReviewStatus::Hold);
        let reply = handler.handle(Request::Action(Action::ClearReviewDecision { file_ids }));
        assert!(matches!(
            reply,
            Reply(Response::Action(ActionResult { accepted: true, .. }))
        ));
        assert_eq!(
            handler.published_library_view().unwrap().summaries[0].review_status,
            ReviewStatus::Unreviewed
        );
    }

    #[test]
    fn published_reads_match_current_queries_and_refresh_after_review() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let files = FilesRepo::new(db.conn());
        let ids: Vec<_> = (0..3)
            .map(|i| {
                files
                    .insert(&dupesift_db::repo::NewFile {
                        path: NormalizedPath::new(format!("/synthetic/{i}.mp4")),
                        size_bytes: 100 + i,
                        content_hash: Some(dupesift_core::types::Blake3Hash::from_bytes([7; 32])),
                        ..Default::default()
                    })
                    .unwrap()
            })
            .collect();
        let groups = DuplicateGroupsRepo::new(db.conn());
        let group = groups.create(DbTrust::Exact, 1).unwrap();
        for &id in &ids {
            groups.add_member(group, id).unwrap();
        }
        groups.set_best(group, Some(ids[1]), 1).unwrap();
        let handler = DaemonRequestHandler::new(
            Arc::new(Mutex::new(db)),
            ShutdownToken::new(),
            "scan".into(),
            Arc::new(crate::delete::OsFileRemover),
        );
        let expected = handler.cluster_summaries(None, 100, 0, None);
        let expected_stats = handler.cluster_stats(None, None);
        let mut handler = handler.with_read_pool(Arc::new(ReadPool::open(&path).unwrap()));
        match (handler.cluster_summaries(None, 100, 0, None), expected) {
            (
                Reply(Response::ClusterSummaries(actual)),
                Reply(Response::ClusterSummaries(expected)),
            ) => assert_eq!(actual, expected),
            _ => panic!("묶음 목록 응답이 필요하다"),
        }
        match (handler.cluster_stats(None, None), expected_stats) {
            (Reply(Response::ClusterStats(actual)), Reply(Response::ClusterStats(expected))) => {
                assert_eq!(actual, expected);
            }
            _ => panic!("묶음 통계 응답이 필요하다"),
        }
        assert_eq!(
            handler
                .published_library_view()
                .unwrap()
                .stats(None, None, FolderMatchMode::All, &[])
                .reclaimable_bytes,
            202
        );
        // A successful review must already be visible when the IPC action returns.
        check_review_publication(&handler, &ids);
        drop(handler.library_publisher.take());
        let initial_revision = handler.published_library_view().unwrap().revision();
        // 오래된 화면이 남아 있어도 변경은 최신 파일 행으로 검증한다.
        handler
            .with_db_mut(|db| db.transaction(|conn| FilesRepo::new(conn).mark_deleted(ids[0], 2)))
            .unwrap();
        let reply = handler.review_decision(&[ids[0].0, ids[1].0], Some(ReviewDecision::KeepBoth));
        assert!(matches!(
            reply,
            Reply(
                Response::Error(_)
                    | Response::Action(ActionResult {
                        accepted: false,
                        ..
                    })
            )
        ));
        handler
            .with_db_mut(|db| {
                db.transaction(|conn| {
                    ReviewDecisionsRepo::new(conn).set_for_files(
                        &[ids[1], ids[2]],
                        DbReviewDecision::Hold,
                        3,
                    )?;
                    SystemMetadataRepo::new(conn).bump_groups_revision()
                })
            })
            .unwrap();
        assert!(
            matches!(handler.progress(), Reply(Response::Progress(snapshot)) if snapshot.groups_revision == initial_revision)
        );
        handler
            .library_view
            .refresh(handler.read_pool.as_ref().unwrap())
            .unwrap();
        assert!(
            matches!(handler.progress(), Reply(Response::Progress(snapshot)) if snapshot.groups_revision > initial_revision)
        );
        assert_eq!(
            handler.published_library_view().unwrap().summaries[0].review_status,
            ReviewStatus::Hold
        );
    }

    #[test]
    fn tab_counts_matches_individual_stats_for_all_and_filtered_modes() {
        let db = dupesift_db::open_in_memory().unwrap();
        let files = FilesRepo::new(db.conn());
        let groups = DuplicateGroupsRepo::new(db.conn());
        let insert = |path: &str| {
            files
                .insert(&dupesift_db::repo::NewFile {
                    path: NormalizedPath::new(path),
                    size_bytes: 100,
                    ..Default::default()
                })
                .unwrap()
        };
        // Group 1: Exact, Unreviewed, same root /a
        let a1 = insert("/a/one.mp4");
        let a2 = insert("/a/two.mp4");
        let g1 = groups.create(DbTrust::Exact, 1).unwrap();
        groups.add_member(g1, a1).unwrap();
        groups.add_member(g1, a2).unwrap();
        // Group 2: Exact, Hold, across roots /a and /b
        let a3 = insert("/a/three.mp4");
        let b1 = insert("/b/three.mp4");
        let g2 = groups.create(DbTrust::Exact, 1).unwrap();
        groups.add_member(g2, a3).unwrap();
        groups.add_member(g2, b1).unwrap();
        ReviewDecisionsRepo::new(db.conn())
            .set_for_files(&[a3, b1], DbReviewDecision::Hold, 2)
            .unwrap();
        // Group 3: VeryLikely, Done, across roots /a and /b
        let a4 = insert("/a/four.mp4");
        let b2 = insert("/b/four.mp4");
        let g3 = groups.create(DbTrust::VeryLikely, 1).unwrap();
        groups.add_member(g3, a4).unwrap();
        groups.add_member(g3, b2).unwrap();
        ReviewDecisionsRepo::new(db.conn())
            .set_for_files(&[a4, b2], DbReviewDecision::KeepBoth, 3)
            .unwrap();

        let handler = DaemonRequestHandler::new(
            Arc::new(Mutex::new(db)),
            ShutdownToken::new(),
            "scan".into(),
            Arc::new(crate::delete::OsFileRemover),
        );
        let (view, _) = handler.library_query_view().unwrap();

        let all_unreviewed =
            view.tab_counts(None, ReviewStatus::Unreviewed, FolderMatchMode::All, &[]);
        assert_eq!(all_unreviewed.all, 1);
        assert_eq!(all_unreviewed.exact, 1);
        assert_eq!(all_unreviewed.very_likely, 0);
        assert_eq!(all_unreviewed.possible, 0);
        assert_eq!(all_unreviewed.unreviewed, 1);
        assert_eq!(all_unreviewed.hold, 1);
        assert_eq!(all_unreviewed.done, 1);

        let exact_hold = view.tab_counts(
            Some(IpcTrust::Exact),
            ReviewStatus::Hold,
            FolderMatchMode::All,
            &[],
        );
        assert_eq!(exact_hold.all, 1);
        assert_eq!(exact_hold.exact, 1);
        assert_eq!(exact_hold.unreviewed, 1);
        assert_eq!(exact_hold.hold, 1);
        assert_eq!(exact_hold.done, 0);

        let roots = vec!["/a".to_owned(), "/b".to_owned()];
        let across = view.tab_counts(
            None,
            ReviewStatus::Hold,
            FolderMatchMode::AcrossRootsOnly,
            &roots,
        );
        // Group 1 (same root /a) is filtered out; only Group 2 (Hold) and Group 3 (Done) remain.
        assert_eq!(across.all, 1);
        assert_eq!(across.exact, 1);
        assert_eq!(across.unreviewed, 0);
        assert_eq!(across.hold, 1);
        assert_eq!(across.done, 1);
    }

    #[test]
    fn wait_for_revision_immediate_when_already_satisfied() {
        let view = PublishedView::default();
        let shutdown = ShutdownToken::new();
        *view.inner.snapshot.lock().unwrap() = Some(Arc::new(LibraryViewSnapshot {
            nonce: OnceLock::new(),
            revision: 5,
            summaries: vec![],
            max_match_rates: vec![],
            stats: [[ClusterStats::default(); 4]; 4],
            all_positions: empty_positions(),
            filtered: Mutex::new(None),
            searched: Mutex::new(None),
        }));
        let start = Instant::now();
        view.wait_for_revision(5, std::time::Duration::from_secs(5), &shutdown);
        assert!(start.elapsed() < std::time::Duration::from_millis(50));
    }

    #[test]
    fn wait_for_revision_wakes_immediately_on_publish() {
        let view = PublishedView::default();
        let shutdown = ShutdownToken::new();
        let view_clone = view.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            *view_clone.inner.snapshot.lock().unwrap() = Some(Arc::new(LibraryViewSnapshot {
                nonce: OnceLock::new(),
                revision: 10,
                summaries: vec![],
                max_match_rates: vec![],
                stats: [[ClusterStats::default(); 4]; 4],
                all_positions: empty_positions(),
                filtered: Mutex::new(None),
                searched: Mutex::new(None),
            }));
            view_clone.inner.changed.notify_all();
        });
        let start = Instant::now();
        view.wait_for_revision(10, std::time::Duration::from_secs(5), &shutdown);
        let elapsed = start.elapsed();
        handle.join().unwrap();
        assert!(elapsed >= std::time::Duration::from_millis(25));
        assert!(elapsed < std::time::Duration::from_millis(300));
        assert_eq!(view.get().unwrap().revision(), 10);
    }

    #[test]
    fn wait_for_revision_exits_promptly_on_shutdown() {
        let view = PublishedView::default();
        let shutdown = ShutdownToken::new();
        let shutdown_clone = shutdown.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            shutdown_clone.trigger();
        });
        let start = Instant::now();
        view.wait_for_revision(999, std::time::Duration::from_secs(5), &shutdown);
        let elapsed = start.elapsed();
        handle.join().unwrap();
        assert!(elapsed < std::time::Duration::from_millis(500));
    }

    pub(super) fn synthetic_snapshot(count: usize, revision: u64) -> LibraryViewSnapshot {
        let mut summaries = Vec::with_capacity(count);
        for i in 0..count {
            let trust = if i % 10 == 0 {
                IpcTrust::Possible
            } else if i % 3 == 0 {
                IpcTrust::VeryLikely
            } else {
                IpcTrust::Exact
            };
            let review_status = if i % 20 == 19 {
                ReviewStatus::Hold
            } else {
                ReviewStatus::Unreviewed
            };
            let id = i64::try_from(i + 1).expect("fixture index fits i64");
            let folder_b = if i % 2 == 0 { "/b" } else { "/a" };
            summaries.push(ClusterSummary {
                cluster_id: id,
                representative_trust: trust,
                best_file_id: Some(id * 10 + 1),
                intro_outro: false,
                learned_grades: vec![],
                group_best: vec![],
                review_status,
                origin: None,
                members: vec![
                    ClusterMemberDetail {
                        file: dupesift_ipc::FileDetail {
                            file_id: id * 10 + 1,
                            path: format!("/a/clip_{i:05}_best.mp4"),
                            size_bytes: 20_000_000 + id,
                            width: Some(1920),
                            height: Some(1080),
                            duration_ms: Some(120_000),
                            bitrate_bps: Some(4_500_000),
                            codec: Some("h264".into()),
                            container: Some("mp4".into()),
                            is_best: true,
                            thumbnail: None,
                            thumbnail_revision: "m3".into(),
                        },
                        trust,
                        group_id: id,
                        extra_similar_count: 0,
                    },
                    ClusterMemberDetail {
                        file: dupesift_ipc::FileDetail {
                            file_id: id * 10 + 2,
                            path: format!("{folder_b}/clip_{i:05}_dup.mp4"),
                            size_bytes: 12_000_000 + id,
                            width: Some(1280),
                            height: Some(720),
                            duration_ms: Some(120_000),
                            bitrate_bps: Some(2_200_000),
                            codec: Some("h264".into()),
                            container: Some("mp4".into()),
                            is_best: false,
                            thumbnail: None,
                            thumbnail_revision: "m3".into(),
                        },
                        trust,
                        group_id: id,
                        extra_similar_count: 0,
                    },
                ],
            });
        }
        let max_match_rates = vec![None; summaries.len()];
        LibraryViewSnapshot {
            nonce: OnceLock::new(),
            revision,
            summaries,
            max_match_rates,
            stats: [[ClusterStats::default(); 4]; 4],
            all_positions: empty_positions(),
            filtered: Mutex::new(None),
            searched: Mutex::new(None),
        }
    }

    #[test]
    fn page_summaries_reuses_prefix_position_across_pages_and_modes() {
        let snapshot = synthetic_snapshot(300, 1);
        let roots = vec!["/a".to_owned(), "/b".to_owned()];

        for (mode, active_roots) in [
            (FolderMatchMode::All, &[][..]),
            (FolderMatchMode::AcrossRootsOnly, roots.as_slice()),
        ] {
            for (trust, review) in [
                (None, Some(ReviewStatus::Unreviewed)),
                (Some(IpcTrust::Possible), Some(ReviewStatus::Unreviewed)),
                (Some(IpcTrust::Exact), Some(ReviewStatus::Hold)),
                (None, None),
            ] {
                let expected: Vec<i64> = snapshot
                    .filtered_summaries(mode, active_roots)
                    .filter(|summary| matches_summary_filter(summary, trust, review))
                    .map(|summary| summary.cluster_id)
                    .collect();

                let mut collected = Vec::new();
                let mut total_visits = 0usize;
                let mut offset = 0usize;
                loop {
                    let (page, visits) = snapshot.page_summaries_measured(
                        trust,
                        review,
                        mode,
                        active_roots,
                        offset,
                        30,
                    );
                    total_visits += visits;
                    if page.is_empty() {
                        break;
                    }
                    offset += page.len();
                    collected.extend(page.into_iter().map(|summary| summary.cluster_id));
                }
                assert_eq!(collected, expected);

                let raw_len = if mode == FolderMatchMode::All {
                    snapshot.summaries.len()
                } else {
                    snapshot.filtered_view(mode, active_roots).indices.len()
                };
                if trust.is_none() && review.is_none() {
                    assert_eq!(total_visits, 0, "unfiltered paging slices directly");
                } else {
                    assert!(
                        total_visits <= raw_len,
                        "prefix must be scanned at most once: visits={total_visits} raw_len={raw_len}"
                    );
                }

                // Re-reading any page on the same snapshot/filter does zero prefix visits.
                let (repeat_page, repeat_visits) =
                    snapshot.page_summaries_measured(trust, review, mode, active_roots, 0, 30);
                assert_eq!(repeat_visits, 0);
                let repeat_ids: Vec<i64> = repeat_page
                    .into_iter()
                    .map(|summary| summary.cluster_id)
                    .collect();
                assert_eq!(repeat_ids, expected[..expected.len().min(30)]);
            }
        }

        // Edge cases: limit == 0 and offset past end never panic or scan.
        let (zero_page, zero_visits) = snapshot.page_summaries_measured(
            None,
            Some(ReviewStatus::Unreviewed),
            FolderMatchMode::All,
            &[],
            0,
            0,
        );
        assert!(zero_page.is_empty());
        assert_eq!(zero_visits, 0);

        let (past_end, past_visits) = snapshot.page_summaries_measured(
            None,
            Some(ReviewStatus::Unreviewed),
            FolderMatchMode::All,
            &[],
            usize::MAX,
            30,
        );
        assert!(past_end.is_empty());
        assert_eq!(past_visits, 0);
    }

    #[test]
    fn page_summaries_resets_positions_when_revision_or_roots_change() {
        let (handler, dir) = cached_query_fixture(false);
        // Initial fixture has AcrossRootsOnly with 1 matching cluster (cluster 1).
        let Reply(Response::ClusterSummaries(initial)) =
            handler.cluster_summaries(Some(IpcTrust::Exact), 30, 0, Some(ReviewStatus::Unreviewed))
        else {
            panic!("expected ClusterSummaries");
        };
        assert_eq!(initial.len(), 1);

        // Switching folder_match_mode without bumping groups_revision yields both clusters.
        let mut settings = handler.with_db(|db| Ok(crate::settings::load(db))).unwrap();
        settings.folder_match_mode = FolderMatchMode::All;
        handler
            .with_db(|db| crate::settings::save(db, &settings))
            .unwrap();
        handler.throttle_control.queue_settings(settings.clone());

        let Reply(Response::ClusterSummaries(all_mode)) =
            handler.cluster_summaries(Some(IpcTrust::Exact), 30, 0, Some(ReviewStatus::Unreviewed))
        else {
            panic!("expected ClusterSummaries");
        };
        assert_eq!(all_mode.len(), 2);

        // Updating a cluster's review status + bumping groups_revision rebuilds the snapshot
        // so the cached Unreviewed positions do not leak the old cluster.
        let moved_ids: Vec<FileId> = all_mode[0]
            .members
            .iter()
            .map(|member| FileId(member.file.file_id))
            .collect();
        handler
            .with_db_mut(|db| {
                db.transaction(|conn| {
                    ReviewDecisionsRepo::new(conn).set_for_files(
                        &moved_ids,
                        DbReviewDecision::Hold,
                        10,
                    )?;
                    SystemMetadataRepo::new(conn).bump_groups_revision()
                })
            })
            .unwrap();

        let Reply(Response::ClusterSummaries(after_rev)) =
            handler.cluster_summaries(Some(IpcTrust::Exact), 30, 0, Some(ReviewStatus::Unreviewed))
        else {
            panic!("expected ClusterSummaries");
        };
        assert_eq!(after_rev.len(), 1);
        assert_eq!(after_rev[0].cluster_id, all_mode[1].cluster_id);

        let Reply(Response::ClusterSummaries(hold_rev)) =
            handler.cluster_summaries(Some(IpcTrust::Exact), 30, 0, Some(ReviewStatus::Hold))
        else {
            panic!("expected ClusterSummaries");
        };
        assert_eq!(hold_rev.len(), 1);
        assert_eq!(hold_rev[0].cluster_id, all_mode[0].cluster_id);

        // Changing roots under AcrossRootsOnly invalidates FilteredView positions as well.
        settings.folder_match_mode = FolderMatchMode::AcrossRootsOnly;
        settings.scan_folders = vec![NormalizedPath::new(dir.path()).as_str().into()];
        handler
            .with_db(|db| crate::settings::save(db, &settings))
            .unwrap();
        handler.throttle_control.queue_settings(settings);
        let Reply(Response::ClusterSummaries(after_roots)) =
            handler.cluster_summaries(Some(IpcTrust::Exact), 30, 0, Some(ReviewStatus::Unreviewed))
        else {
            panic!("expected ClusterSummaries");
        };
        assert!(after_roots.is_empty());
    }

    #[test]
    fn snapshot_skips_degenerate_clusters_before_counting_stats() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("degenerate.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let files = FilesRepo::new(db.conn());
        let groups = DuplicateGroupsRepo::new(db.conn());

        let f1 = files
            .insert(&dupesift_db::repo::NewFile {
                path: NormalizedPath::new("/lib/a1.mp4"),
                size_bytes: 100,
                ..Default::default()
            })
            .unwrap();
        let f2 = files
            .insert(&dupesift_db::repo::NewFile {
                path: NormalizedPath::new("/lib/a2.mp4"),
                size_bytes: 100,
                ..Default::default()
            })
            .unwrap();
        let f3 = files
            .insert(&dupesift_db::repo::NewFile {
                path: NormalizedPath::new("/lib/singleton.mp4"),
                size_bytes: 200,
                ..Default::default()
            })
            .unwrap();

        let valid_group = groups.create(DbTrust::Exact, 1).unwrap();
        groups.add_member(valid_group, f1).unwrap();
        groups.add_member(valid_group, f2).unwrap();

        let singleton_group = groups.create(DbTrust::Possible, 1).unwrap();
        groups.add_member(singleton_group, f3).unwrap();

        let _empty_group = groups.create(DbTrust::VeryLikely, 1).unwrap();

        let snapshot = LibraryViewSnapshot::build(&db).unwrap();
        assert_eq!(snapshot.summaries.len(), 1);
        assert_eq!(snapshot.stats[0][0].cluster_count, 1);
        assert_eq!(
            snapshot.stats[IpcTrust::Possible as usize][0].cluster_count,
            0
        );
        assert_eq!(
            snapshot.stats[IpcTrust::VeryLikely as usize][0].cluster_count,
            0
        );
    }

    fn summary_with_members(
        cluster_id: i64,
        best_file_id: Option<i64>,
        members: &[(i64, &str, i64)],
    ) -> ClusterSummary {
        ClusterSummary {
            cluster_id,
            representative_trust: IpcTrust::Exact,
            best_file_id,
            intro_outro: false,
            learned_grades: vec![],
            group_best: vec![],
            review_status: ReviewStatus::Unreviewed,
            origin: None,
            members: members
                .iter()
                .map(|&(file_id, path, size_bytes)| ClusterMemberDetail {
                    file: dupesift_ipc::FileDetail {
                        file_id,
                        path: path.to_owned(),
                        size_bytes,
                        width: None,
                        height: None,
                        duration_ms: None,
                        bitrate_bps: None,
                        codec: None,
                        container: None,
                        is_best: Some(file_id) == best_file_id,
                        thumbnail: None,
                        thumbnail_revision: String::new(),
                    },
                    trust: IpcTrust::Exact,
                    group_id: cluster_id,
                    extra_similar_count: 0,
                })
                .collect(),
        }
    }

    #[test]
    fn matches_search_preserves_unicode_and_ascii_semantics() {
        let paths = [
            "/Videos/Alpha/Clip_01.MP4",
            "/라이브러리/여름_휴가/Clip_ABC.MP4",
            "/Filme/STRAẞE_Übung/straße.mp4",
            "/Filme/Straße.mp4",
            "/Media/İstanbul_Işık.mp4",
            "/Media/Istanbul.mp4",
            "/temp/\u{212A}elvin.mp4",
            "/clips/ΟΔΥΣΣΕΥΣ.mp4",
        ];
        let queries = [
            "",
            "alpha",
            "CLIP_01.mp4",
            "videos/alpha/clip_01.mp4",
            "too_long_needle_longer_than_any_path_in_the_fixture_list",
            "여름",
            "휴가/CLIP",
            "겨울",
            "straße",
            "STRAẞE",
            "ß",
            "übung",
            "strasse",
            "İstanbul",
            "istanbul",
            "i",
            "ışık",
            "IŞIK",
            "isik",
            "kelvin",
            "k",
            "\u{212A}",
            "οδυσσευς",
            "ΟΔΥΣΣΕΥΣ",
        ];

        for path in paths {
            for query in queries {
                let needle = query.to_lowercase();
                let expected = path.to_lowercase().contains(&needle);
                assert_eq!(
                    path_contains_lowercased(path, &needle),
                    expected,
                    "path={path:?} query={query:?} needle={needle:?}"
                );
            }
            // Direct un-lowercased ASCII needle must also match `to_lowercase().contains(needle)`.
            assert_eq!(
                path_contains_lowercased(path, "CLIP"),
                path.to_lowercase().contains("CLIP"),
                "un-lowercased needle mismatch for path={path:?}"
            );
        }

        // Mixed ASCII + Unicode members and exact cluster ID matching.
        let mixed = summary_with_members(
            57,
            Some(1),
            &[
                (1, "/Videos/ASCII_Only.MP4", 100),
                (2, "/영상/STRAẞE_İstanbul.mp4", 100),
            ],
        );
        assert!(matches_search(&mixed, ""));
        assert!(matches_search(&mixed, "57"));
        assert!(!matches_search(&mixed, "+57"));
        assert!(!matches_search(&mixed, "057"));
        assert!(!matches_search(&mixed, "5"));
        assert!(matches_search(&mixed, "ascii_only"));
        assert!(matches_search(&mixed, &"STRAẞE".to_lowercase()));
        assert!(matches_search(&mixed, &"İstanbul".to_lowercase()));
        assert!(matches_search(&mixed, "영상"));
        assert!(!matches_search(&mixed, "없음"));

        // Pure ASCII cluster rejects non-ASCII queries without matching.
        let ascii_only = summary_with_members(
            7,
            Some(1),
            &[(1, "/Videos/One.MP4", 100), (2, "/Videos/Two.MP4", 100)],
        );
        assert!(matches_search(&ascii_only, "videos/two"));
        assert!(!matches_search(&ascii_only, "영상"));
        assert!(!matches_search(&ascii_only, "ß"));
        assert!(!matches_search(&ascii_only, &"İstanbul".to_lowercase()));
    }

    #[test]
    fn summary_reclaimable_matches_single_pass_semantics() {
        type MemberSpec<'a> = (i64, &'a str, i64);
        let cases: &[(&[MemberSpec<'_>], Option<i64>)] = &[
            (
                &[
                    (1, "/a/1.mp4", 100),
                    (2, "/a/2.mp4", 40),
                    (3, "/a/3.mp4", 10),
                ],
                Some(1),
            ),
            (
                &[
                    (1, "/a/1.mp4", 100),
                    (2, "/a/2.mp4", 40),
                    (3, "/a/3.mp4", 10),
                ],
                Some(2),
            ),
            (
                &[
                    (1, "/a/1.mp4", 100),
                    (2, "/a/2.mp4", 40),
                    (3, "/a/3.mp4", 10),
                ],
                None,
            ),
            (&[(1, "/a/1.mp4", 100), (2, "/a/2.mp4", 40)], Some(999)),
            (&[(1, "/a/1.mp4", 999)], None),
            (&[], None),
        ];
        for &(members, best) in cases {
            let summary = summary_with_members(1, best, members);
            let sizes: Vec<i64> = members.iter().map(|m| m.2).collect();
            let best_size = members.iter().find(|m| Some(m.0) == best).map(|m| m.2);
            let expected = crate::bridge::calculate_reclaimable(&sizes, best_size);
            assert_eq!(summary_reclaimable(&summary), expected);
            assert_eq!(
                members_size_stats(&summary.members, summary.best_file_id),
                (expected, sizes.iter().copied().max().unwrap_or(0))
            );
        }
    }

    #[test]
    fn search_sorting_preserves_tie_order_and_stats() {
        // Verify sorting (including tie stability) and stats consistency across all sort modes.
        let snapshot = LibraryViewSnapshot {
            nonce: OnceLock::new(),
            revision: 1,
            summaries: vec![
                // id 10: 2 members, max 500, best 500 -> reclaimable 100 (across /a and /b)
                summary_with_members(
                    10,
                    Some(1),
                    &[(1, "/a/first.mp4", 500), (2, "/b/first_dup.mp4", 100)],
                ),
                // id 20: 3 members, max 500 (tie with 10!), best 200 -> reclaimable 600 (same /a)
                summary_with_members(
                    20,
                    Some(4),
                    &[
                        (3, "/a/second_a.mp4", 500),
                        (4, "/a/second_b.mp4", 200),
                        (5, "/a/second_c.mp4", 100),
                    ],
                ),
                // id 30: 2 members, max 700, best None -> reclaimable 200 (across /a and /b)
                summary_with_members(
                    30,
                    None,
                    &[(6, "/a/third.mp4", 700), (7, "/b/third_dup.mp4", 200)],
                ),
            ],
            max_match_rates: vec![None; 3],
            stats: [[ClusterStats::default(); 4]; 4],
            all_positions: empty_positions(),
            filtered: Mutex::new(None),
            searched: Mutex::new(None),
        };

        let run = |mode, roots: Vec<String>, search: &str, sort| {
            let key = SearchKey {
                trust: None,
                review: None,
                mode,
                roots,
                search: search.to_owned(),
                sort,
            };
            let page = snapshot.search_page(&key, 0, 10);
            let ids: Vec<i64> = page.into_iter().map(|s| s.cluster_id).collect();
            (ids, snapshot.search_stats(&key))
        };

        for (sort, expected_ids) in [
            (None, vec![10, 20, 30]),
            (Some(ClusterSort::Members), vec![20, 10, 30]),
            // 10 and 20 tie at max 500 -> default order [10, 20] preserved.
            (Some(ClusterSort::MaxSize), vec![30, 10, 20]),
            (Some(ClusterSort::Reclaimable), vec![20, 30, 10]),
        ] {
            let (ids, stats) = run(FolderMatchMode::All, vec![], "", sort);
            assert_eq!(ids, expected_ids, "sort={sort:?}");
            assert_eq!(stats.cluster_count, 3);
            assert_eq!(stats.reclaimable_bytes, 900);
        }

        // Single-match search still reports exact reclaimable stats for every sort mode.
        for sort in [
            None,
            Some(ClusterSort::Members),
            Some(ClusterSort::MaxSize),
            Some(ClusterSort::Reclaimable),
        ] {
            let (ids, stats) = run(FolderMatchMode::All, vec![], "third", sort);
            assert_eq!(ids, vec![30]);
            assert_eq!(stats.cluster_count, 1);
            assert_eq!(stats.reclaimable_bytes, 200);
        }

        // AcrossRootsOnly filters out cluster 20 while keeping sorting and stats exact.
        let roots = vec!["/a".to_owned(), "/b".to_owned()];
        let (ids, stats) = run(
            FolderMatchMode::AcrossRootsOnly,
            roots,
            "",
            Some(ClusterSort::MaxSize),
        );
        assert_eq!(ids, vec![30, 10]);
        assert_eq!(stats.cluster_count, 2);
        assert_eq!(stats.reclaimable_bytes, 300);
    }

    #[test]
    fn search_match_rate_sort_orders_desc_asc_puts_none_last_and_keeps_tie_order() {
        let snapshot = LibraryViewSnapshot {
            nonce: OnceLock::new(),
            revision: 1,
            summaries: vec![
                // id 10: no clip match rate -> must sort last in both desc and asc
                summary_with_members(
                    10,
                    Some(1),
                    &[(1, "/a/none1.mp4", 500), (2, "/a/none2.mp4", 100)],
                ),
                // id 20: 50% (5/10), tie with id 40 (10/20) -> default order [20, 40] preserved
                summary_with_members(
                    20,
                    Some(3),
                    &[(3, "/a/mid1.mp4", 400), (4, "/a/mid2.mp4", 100)],
                ),
                // id 30: 90% (9/10)
                summary_with_members(
                    30,
                    Some(5),
                    &[(5, "/a/hi1.mp4", 300), (6, "/a/hi2.mp4", 100)],
                ),
                // id 40: 50% (10/20), tie with id 20
                summary_with_members(
                    40,
                    Some(7),
                    &[(7, "/a/tie1.mp4", 200), (8, "/a/tie2.mp4", 100)],
                ),
                // id 50: 20% (2/10)
                summary_with_members(
                    50,
                    Some(9),
                    &[(9, "/a/lo1.mp4", 200), (10, "/a/lo2.mp4", 100)],
                ),
                // id 60: no clip match rate -> must stay after 10 in both desc and asc
                summary_with_members(
                    60,
                    Some(11),
                    &[(11, "/a/none3.mp4", 200), (12, "/a/none4.mp4", 100)],
                ),
            ],
            max_match_rates: vec![
                None,
                MatchRate::new(5, 10),
                MatchRate::new(9, 10),
                MatchRate::new(10, 20),
                MatchRate::new(2, 10),
                None,
            ],
            stats: [[ClusterStats::default(); 4]; 4],
            all_positions: empty_positions(),
            filtered: Mutex::new(None),
            searched: Mutex::new(None),
        };

        let ids_for = |sort| {
            let key = SearchKey {
                trust: None,
                review: None,
                mode: FolderMatchMode::All,
                roots: vec![],
                search: String::new(),
                sort,
            };
            snapshot
                .search_page(&key, 0, 20)
                .into_iter()
                .map(|s| s.cluster_id)
                .collect::<Vec<_>>()
        };

        assert_eq!(ids_for(None), vec![10, 20, 30, 40, 50, 60]);
        assert_eq!(
            ids_for(Some(ClusterSort::MatchRateDesc)),
            vec![30, 20, 40, 50, 10, 60]
        );
        assert_eq!(
            ids_for(Some(ClusterSort::MatchRateAsc)),
            vec![50, 20, 40, 30, 10, 60]
        );
    }

    #[test]
    fn build_computes_extra_similar_peer_counts_from_db() {
        use dupesift_core::types::NormalizedPath;
        use dupesift_db::repo::{NewFile, ReviewDecision, SimilarityEdge};

        let db = dupesift_db::open_in_memory().unwrap();
        let files = FilesRepo::new(db.conn());
        let insert_file = |path: &str| {
            files
                .insert(&NewFile {
                    path: NormalizedPath::new(path),
                    size_bytes: 1_000,
                    mtime_ns: 1,
                    ..Default::default()
                })
                .unwrap()
        };
        let fa = insert_file("/synthetic/a.mp4");
        let fb = insert_file("/synthetic/b.mp4");
        let fc = insert_file("/synthetic/c.mp4");
        let fd = insert_file("/synthetic/d.mp4");
        let f_deleted = insert_file("/synthetic/deleted.mp4");
        let f_rejected = insert_file("/synthetic/rejected.mp4");

        // Soft-delete `f_deleted` and reject `B <-> f_rejected` so neither counts as an extra peer.
        files.mark_deleted(f_deleted, 100).unwrap();
        ReviewDecisionsRepo::new(db.conn())
            .set_for_files(&[fb, f_rejected], ReviewDecision::NotDuplicate, 1)
            .unwrap();

        let groups = DuplicateGroupsRepo::new(db.conn());
        let edges = SimilarityEdgesRepo::new(db.conn());

        // P3-2 bridge layout: near group [A, B] carries direct edges A<->B, B<->C, B<->deleted,
        // and B<->rejected. Plus a separate POSSIBLE group [B, C] so C also appears on a card.
        let g_near = groups.create(TrustLevel::VeryLikely, 1).unwrap();
        groups.add_member(g_near, fa).unwrap();
        groups.add_member(g_near, fb).unwrap();
        for (x, y) in [(fa, fb), (fb, fc), (fb, f_deleted), (fb, f_rejected)] {
            edges
                .insert(&SimilarityEdge {
                    group_id: g_near,
                    file_a: x,
                    file_b: y,
                    score_x1000: 950,
                    partial_span: None,
                    intro_outro: false,
                })
                .unwrap();
        }

        // Whole-file (non_transitive=1) VERY_LIKELY group [A, D] must NOT be counted as an
        // outside near peer on A's card in [A, B] because whole-file groups surface as their own cluster.
        let g_whole = groups
            .create_non_transitive(TrustLevel::VeryLikely, 1)
            .unwrap();
        groups.add_member(g_whole, fa).unwrap();
        groups.add_member(g_whole, fd).unwrap();
        edges
            .insert(&SimilarityEdge {
                group_id: g_whole,
                file_a: fa,
                file_b: fd,
                score_x1000: 900,
                partial_span: None,
                intro_outro: false,
            })
            .unwrap();

        let g_bc_possible = groups.create(TrustLevel::Possible, 1).unwrap();
        groups.add_member(g_bc_possible, fb).unwrap();
        groups.add_member(g_bc_possible, fc).unwrap();

        let snapshot = LibraryViewSnapshot::build(&db).unwrap();
        let count_in = |trust: IpcTrust, x: FileId, y: FileId, target: FileId| {
            let cluster = snapshot
                .summaries
                .iter()
                .find(|s| {
                    s.representative_trust == trust
                        && s.members.iter().any(|m| m.file.file_id == x.0)
                        && s.members.iter().any(|m| m.file.file_id == y.0)
                })
                .expect("expected cluster present");
            cluster
                .members
                .iter()
                .find(|m| m.file.file_id == target.0)
                .unwrap()
                .extra_similar_count
        };

        // [A, B] near cluster: A = 0 (whole-file D excluded), B = 1 (C only; deleted & rejected excluded).
        assert_eq!(count_in(IpcTrust::VeryLikely, fa, fb, fa), 0);
        assert_eq!(count_in(IpcTrust::VeryLikely, fa, fb, fb), 1);
        // [B, C] possible cluster: B = 1 (A), C = 0 (B is already inside [B, C]).
        assert_eq!(count_in(IpcTrust::Possible, fb, fc, fb), 1);
        assert_eq!(count_in(IpcTrust::Possible, fb, fc, fc), 0);
    }

    #[test]
    fn build_computes_max_match_rate_for_possible_sort_from_db() {
        use dupesift_core::types::NormalizedPath;
        use dupesift_db::repo::{NewFile, PartialEdgeSpan, SimilarityEdge};

        let db = dupesift_db::open_in_memory().unwrap();
        let files = FilesRepo::new(db.conn());
        let insert_file = |path: &str| {
            files
                .insert(&NewFile {
                    path: NormalizedPath::new(path),
                    size_bytes: 1_000,
                    mtime_ns: 1,
                    ..Default::default()
                })
                .unwrap()
        };
        let f_none_1 = insert_file("/synthetic/none_1.mp4");
        let f_none_2 = insert_file("/synthetic/none_2.mp4");
        let f_clip_low_src = insert_file("/synthetic/clip_low_src.mp4");
        let f_clip_low = insert_file("/synthetic/clip_low.mp4");
        let f_clip_hi_src = insert_file("/synthetic/clip_hi_src.mp4");
        let f_clip_hi_1 = insert_file("/synthetic/clip_hi_1.mp4");
        let f_clip_hi_2 = insert_file("/synthetic/clip_hi_2.mp4");

        let groups = DuplicateGroupsRepo::new(db.conn());
        let edges = SimilarityEdgesRepo::new(db.conn());
        let insert_clip_edge = |group_id, file_a, file_b, matched_scenes, clip_scenes| {
            edges
                .insert(&SimilarityEdge {
                    group_id,
                    file_a,
                    file_b,
                    score_x1000: 500,
                    partial_span: Some(PartialEdgeSpan {
                        clip_start_ms: 0,
                        clip_end_ms: 10_000,
                        source_start_ms: 0,
                        source_end_ms: 10_000,
                        matched_scenes,
                        clip_scenes,
                    }),
                    intro_outro: false,
                })
                .unwrap();
        };

        // No clip edges -> None match rate (must sort last in both desc and asc).
        let g_none = groups.create(TrustLevel::Possible, 1).unwrap();
        groups.add_member(g_none, f_none_1).unwrap();
        groups.add_member(g_none, f_none_2).unwrap();

        // 40% (4/10)
        let g_low = groups.create(TrustLevel::Possible, 1).unwrap();
        groups.add_member(g_low, f_clip_low_src).unwrap();
        groups.add_member(g_low, f_clip_low).unwrap();
        insert_clip_edge(g_low, f_clip_low_src, f_clip_low, 4, 10);

        // Two edges (30% and 90%) -> max match rate = 90%.
        let g_hi = groups.create(TrustLevel::Possible, 1).unwrap();
        groups.add_member(g_hi, f_clip_hi_src).unwrap();
        groups.add_member(g_hi, f_clip_hi_1).unwrap();
        groups.add_member(g_hi, f_clip_hi_2).unwrap();
        insert_clip_edge(g_hi, f_clip_hi_src, f_clip_hi_1, 3, 10);
        insert_clip_edge(g_hi, f_clip_hi_src, f_clip_hi_2, 9, 10);

        let snapshot = LibraryViewSnapshot::build(&db).unwrap();
        let possible_sorted = |sort| {
            let key = SearchKey {
                trust: Some(IpcTrust::Possible),
                review: None,
                mode: FolderMatchMode::All,
                roots: vec![],
                search: String::new(),
                sort,
            };
            snapshot
                .search_page(&key, 0, 10)
                .into_iter()
                .map(|s| {
                    if s.members.iter().any(|m| m.file.file_id == f_clip_hi_src.0) {
                        "hi"
                    } else if s.members.iter().any(|m| m.file.file_id == f_clip_low_src.0) {
                        "low"
                    } else {
                        "none"
                    }
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            possible_sorted(Some(ClusterSort::MatchRateDesc)),
            vec!["hi", "low", "none"]
        );
        assert_eq!(
            possible_sorted(Some(ClusterSort::MatchRateAsc)),
            vec!["low", "hi", "none"]
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn snapshot_populates_group_best_for_every_subgroup_in_multi_group_cluster() {
        use dupesift_core::types::{Codec, Resolution};
        use dupesift_ipc::BestCopyReason;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multi_group_best.db");
        let mut db = dupesift_db::open_file(&path).unwrap();
        let (g_exact, g_near, f_exact_1, f_near_sharp, f_near_blur) = {
            let files = FilesRepo::new(db.conn());
            let groups = DuplicateGroupsRepo::new(db.conn());

            let f_exact_1 = files
                .insert(&dupesift_db::repo::NewFile {
                    path: NormalizedPath::new("/lib/exact1.mp4"),
                    size_bytes: 5_000_000,
                    resolution: Some(Resolution::new(1920, 1080)),
                    bitrate_bps: Some(5_000_000),
                    codec: Some(Codec::H264),
                    container: Some("mp4".into()),
                    ..Default::default()
                })
                .unwrap();
            let f_exact_2 = files
                .insert(&dupesift_db::repo::NewFile {
                    path: NormalizedPath::new("/lib/exact2.mp4"),
                    size_bytes: 5_000_000,
                    resolution: Some(Resolution::new(1920, 1080)),
                    bitrate_bps: Some(5_000_000),
                    codec: Some(Codec::H264),
                    container: Some("mp4".into()),
                    ..Default::default()
                })
                .unwrap();
            // Two VERY_LIKELY copies with identical resolution/codec, where the sharper one has
            // LOWER bitrate and SMALLER file size — only Rust's laplacian_variance ranking picks it.
            let f_near_blur = files
                .insert(&dupesift_db::repo::NewFile {
                    path: NormalizedPath::new("/lib/near_blur.mp4"),
                    size_bytes: 4_000_000,
                    resolution: Some(Resolution::new(1920, 1080)),
                    bitrate_bps: Some(6_000_000),
                    codec: Some(Codec::H264),
                    container: Some("mp4".into()),
                    laplacian_variance: Some(40.0),
                    dct_energy: Some(50.0),
                    bpp: Some(0.10),
                    ..Default::default()
                })
                .unwrap();
            let f_near_sharp = files
                .insert(&dupesift_db::repo::NewFile {
                    path: NormalizedPath::new("/lib/near_sharp.mp4"),
                    size_bytes: 2_500_000,
                    resolution: Some(Resolution::new(1920, 1080)),
                    bitrate_bps: Some(3_000_000),
                    codec: Some(Codec::H264),
                    container: Some("mp4".into()),
                    laplacian_variance: Some(120.0),
                    dct_energy: Some(50.0),
                    bpp: Some(0.10),
                    ..Default::default()
                })
                .unwrap();

            let g_exact = groups.create(DbTrust::Exact, 1).unwrap();
            groups.add_member(g_exact, f_exact_1).unwrap();
            groups.add_member(g_exact, f_exact_2).unwrap();

            // Links exact twin into VERY_LIKELY group so cluster_components merges them into one
            // cluster with two subgroups: g_exact ([f_exact_1, f_exact_2]) and g_near ([f_near_blur, f_near_sharp]).
            let g_near = groups.create(DbTrust::VeryLikely, 1).unwrap();
            groups.add_member(g_near, f_exact_1).unwrap();
            groups.add_member(g_near, f_near_blur).unwrap();
            groups.add_member(g_near, f_near_sharp).unwrap();

            (g_exact, g_near, f_exact_1, f_near_sharp, f_near_blur)
        };

        dupesift_matcher::ranking::assign_best_copies(&mut db, 10).unwrap();
        let db_exact_best = DuplicateGroupsRepo::new(db.conn())
            .get(g_exact)
            .unwrap()
            .unwrap()
            .best_file_id
            .map(|id| id.0);

        let snapshot = LibraryViewSnapshot::build(&db).unwrap();
        assert_eq!(snapshot.summaries.len(), 1);
        let summary = &snapshot.summaries[0];
        assert_eq!(summary.best_file_id, db_exact_best);
        assert_eq!(summary.group_best.len(), 2);

        let exact_gb = summary
            .group_best
            .iter()
            .find(|g| g.group_id == g_exact)
            .expect("exact subgroup entry");
        assert_eq!(exact_gb.by_mode.archival, Some(f_exact_1.0));
        assert_eq!(exact_gb.by_mode.archival, summary.best_file_id);
        assert_eq!(exact_gb.reason_by_mode.archival, Some(BestCopyReason::Id));

        let near_gb = summary
            .group_best
            .iter()
            .find(|g| g.group_id == g_near)
            .expect("near subgroup entry");
        assert_eq!(near_gb.by_mode.archival, Some(f_near_sharp.0));
        assert_eq!(
            near_gb.reason_by_mode.archival,
            Some(BestCopyReason::Sharpness)
        );
        assert_eq!(near_gb.by_mode.min_size, Some(f_near_sharp.0));
        assert_eq!(near_gb.reason_by_mode.min_size, Some(BestCopyReason::Size));
        assert_ne!(near_gb.by_mode.archival, Some(f_near_blur.0));
    }
}
