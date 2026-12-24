use crate::disjoint_set::DisjointSet;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use dupesift_core::Result;
use dupesift_core::types::FileId;
use dupesift_db::Database;
use dupesift_db::repo::{DuplicateGroupsRepo, TrustLevel};

fn trust_strength(trust: TrustLevel) -> u8 {
    match trust {
        TrustLevel::Exact => 3,
        TrustLevel::VeryLikely => 2,
        TrustLevel::Possible => 1,
    }
}

fn stronger(a: TrustLevel, b: TrustLevel) -> TrustLevel {
    if trust_strength(b) > trust_strength(a) {
        b
    } else {
        a
    }
}

/// Deterministic tie-break key for assigning a contested bridge file (or exact-twin class) to a
/// single group. Smaller key wins:
/// 1. smaller direct edge distance (`verified_near_distance`),
/// 2. larger group size (`Reverse(group_size)`),
/// 3. smaller minimum `FileId` among the other members of that group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct BridgeAssignmentKey {
    pub distance: u32,
    pub group_size: std::cmp::Reverse<usize>,
    pub min_file_id: FileId,
}

fn is_exact_transitive(trust: TrustLevel, non_transitive: bool) -> bool {
    trust == TrustLevel::Exact && !non_transitive
}

fn is_very_likely_group(trust: TrustLevel, non_transitive: bool) -> bool {
    trust == TrustLevel::VeryLikely && !non_transitive
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMembership {
    pub group_id: i64,
    pub trust: TrustLevel,
    pub members: Vec<FileId>,
    pub non_transitive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterMember {
    pub file_id: FileId,
    pub trust: TrustLevel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cluster {
    pub members: Vec<ClusterMember>,
    pub representative_trust: TrustLevel,
    pub group_ids: Vec<i64>,
}

impl Cluster {
    #[must_use]
    pub fn member_ids(&self) -> Vec<FileId> {
        self.members.iter().map(|m| m.file_id).collect()
    }
}

fn push_cluster(
    clusters: &mut Vec<Cluster>,
    members: impl IntoIterator<Item = FileId>,
    trust: TrustLevel,
    mut group_ids: Vec<i64>,
) {
    let mut members: Vec<FileId> = members.into_iter().collect();
    members.sort_unstable();
    members.dedup();
    if members.len() < 2 {
        return;
    }
    group_ids.sort_unstable();
    group_ids.dedup();
    clusters.push(Cluster {
        members: members
            .into_iter()
            .map(|file_id| ClusterMember { file_id, trust })
            .collect(),
        representative_trust: trust,
        group_ids,
    });
}

fn expand_exact_twins(
    members: &[FileId],
    exact_clusters: &[Cluster],
    exact_twins: &HashMap<FileId, usize>,
) -> Vec<FileId> {
    members
        .iter()
        .flat_map(|id| {
            exact_twins
                .get(id)
                .map_or_else(|| vec![*id], |&index| exact_clusters[index].member_ids())
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

struct NearCandidate {
    members: BTreeSet<FileId>,
    group_ids: Vec<i64>,
}

fn unit_members_for(
    id: FileId,
    exact_clusters: &[Cluster],
    exact_twins: &HashMap<FileId, usize>,
) -> Vec<FileId> {
    exact_twins
        .get(&id)
        .map_or_else(|| vec![id], |&index| exact_clusters[index].member_ids())
}

fn resolve_overlapping_near_candidates(
    candidates: &mut [NearCandidate],
    exact_clusters: &[Cluster],
    exact_twins: &HashMap<FileId, usize>,
) {
    // Collect indivisible units (either an EXACT equivalence class or a single file) keyed by
    // their smallest member FileId so contested assignments are strictly deterministic.
    let mut unit_reps: BTreeSet<FileId> = BTreeSet::new();
    // Candidates holding each file, in ascending candidate order. Members only shrink below, so
    // re-checking the current membership of these is the same as scanning every candidate.
    let mut holders: HashMap<FileId, Vec<usize>> = HashMap::new();
    for (ci, cand) in candidates.iter().enumerate() {
        for &id in &cand.members {
            let rep = exact_twins
                .get(&id)
                .map_or(id, |&idx| exact_clusters[idx].members[0].file_id);
            unit_reps.insert(rep);
            holders.entry(id).or_default().push(ci);
        }
    }

    for rep in unit_reps {
        let unit = unit_members_for(rep, exact_clusters, exact_twins);
        let unit_set: BTreeSet<FileId> = unit.iter().copied().collect();
        let competing: Vec<usize> = holders
            .get(&rep)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&ci| {
                let cand = &candidates[ci];
                cand.members.len() >= 2 && cand.members.contains(&rep)
            })
            .collect();
        if competing.len() < 2 {
            continue;
        }
        let Some(&winner) = competing.iter().min_by_key(|&&ci| {
            let members = &candidates[ci].members;
            let min_other = members
                .iter()
                .copied()
                .find(|id| !unit_set.contains(id))
                .unwrap_or(rep);
            BridgeAssignmentKey {
                distance: 0,
                group_size: std::cmp::Reverse(members.len()),
                min_file_id: min_other,
            }
        }) else {
            continue;
        };
        for &ci in &competing {
            if ci == winner {
                continue;
            }
            for &id in &unit {
                candidates[ci].members.remove(&id);
            }
            if candidates[ci].members.len() < 2 {
                candidates[ci].members.clear();
            }
        }
    }
}

fn build_exact_and_near_clusters(
    groups: &[GroupMembership],
    exact_clusters: &[Cluster],
    exact_twins: &HashMap<FileId, usize>,
) -> Vec<Cluster> {
    // EXACT is byte-for-byte equivalence (truly transitive), so exact twins expand as an
    // indivisible unit into VERY_LIKELY groups. Distinct VERY_LIKELY groups are NOT blindly
    // chained across shared members, and every file belongs to at most one transitive cluster.
    let mut deduped: BTreeMap<Vec<FileId>, Vec<i64>> = BTreeMap::new();
    for group in groups
        .iter()
        .filter(|g| is_very_likely_group(g.trust, g.non_transitive) && g.members.len() >= 2)
    {
        let expanded = expand_exact_twins(&group.members, exact_clusters, exact_twins);
        if expanded.len() < 2 {
            continue;
        }
        deduped.entry(expanded).or_default().push(group.group_id);
    }

    let mut candidates: Vec<NearCandidate> = deduped
        .into_iter()
        .map(|(members, mut group_ids)| {
            group_ids.sort_unstable();
            group_ids.dedup();
            NearCandidate {
                members: members.into_iter().collect(),
                group_ids,
            }
        })
        .collect();
    resolve_overlapping_near_candidates(&mut candidates, exact_clusters, exact_twins);

    let mut absorbed_exact = vec![false; exact_clusters.len()];
    let mut near_clusters = Vec::new();
    for cand in candidates {
        if cand.members.len() < 2 {
            continue;
        }
        let mut touched_exact: Vec<usize> = cand
            .members
            .iter()
            .filter_map(|id| exact_twins.get(id).copied())
            .collect();
        touched_exact.sort_unstable();
        touched_exact.dedup();
        let mut group_ids = cand.group_ids;
        for &idx in &touched_exact {
            absorbed_exact[idx] = true;
            group_ids.extend(exact_clusters[idx].group_ids.iter().copied());
        }
        group_ids.sort_unstable();
        group_ids.dedup();
        let representative_trust = if touched_exact.is_empty() {
            TrustLevel::VeryLikely
        } else {
            TrustLevel::Exact
        };
        near_clusters.push(Cluster {
            members: cand
                .members
                .into_iter()
                .map(|file_id| ClusterMember {
                    file_id,
                    trust: if exact_twins.contains_key(&file_id) {
                        TrustLevel::Exact
                    } else {
                        TrustLevel::VeryLikely
                    },
                })
                .collect(),
            representative_trust,
            group_ids,
        });
    }

    exact_clusters
        .iter()
        .enumerate()
        .filter(|(idx, _)| !absorbed_exact[*idx])
        .map(|(_, c)| c.clone())
        .chain(near_clusters)
        .collect()
}

#[must_use]
pub fn cluster_components(groups: &[GroupMembership]) -> Vec<Cluster> {
    let exact_groups: Vec<&GroupMembership> = groups
        .iter()
        .filter(|g| is_exact_transitive(g.trust, g.non_transitive) && g.members.len() >= 2)
        .collect();
    let exact_clusters = merge_transitive(&exact_groups);
    let exact_twins: HashMap<_, _> = exact_clusters
        .iter()
        .enumerate()
        .flat_map(|(index, c)| c.members.iter().map(move |m| (m.file_id, index)))
        .collect();

    let mut clusters = build_exact_and_near_clusters(groups, &exact_clusters, &exact_twins);

    let transitive_cluster_of: HashMap<FileId, usize> = clusters
        .iter()
        .enumerate()
        .flat_map(|(idx, c)| c.members.iter().map(move |m| (m.file_id, idx)))
        .collect();

    let mut fanout: BTreeMap<FanoutKey, FanoutCard> = BTreeMap::new();
    for group in groups
        .iter()
        .filter(|g| g.trust == TrustLevel::Possible && !g.non_transitive && g.members.len() >= 2)
    {
        if fully_inside_one_transitive_cluster(&group.members, &transitive_cluster_of) {
            continue;
        }
        if let Some(key) = fanout_key(&group.members, &transitive_cluster_of) {
            let entry = fanout.entry(key).or_default();
            entry.0.extend(expand_exact_twins(
                &group.members,
                &exact_clusters,
                &exact_twins,
            ));
            entry.1.push(group.group_id);
            continue;
        }
        push_cluster(
            &mut clusters,
            expand_exact_twins(&group.members, &exact_clusters, &exact_twins),
            group.trust,
            vec![group.group_id],
        );
    }

    for (_key, (members, group_ids)) in fanout {
        push_cluster(&mut clusters, members, TrustLevel::Possible, group_ids);
    }

    for group in groups
        .iter()
        .filter(|g| g.non_transitive && g.members.len() >= 2)
    {
        push_cluster(
            &mut clusters,
            expand_exact_twins(&group.members, &exact_clusters, &exact_twins),
            group.trust,
            vec![group.group_id],
        );
    }

    clusters.sort_by(|a, b| {
        a.members
            .first()
            .map_or(FileId(i64::MAX), |m| m.file_id)
            .cmp(&b.members.first().map_or(FileId(i64::MAX), |m| m.file_id))
            .then_with(|| {
                a.members
                    .iter()
                    .map(|m| m.file_id)
                    .cmp(b.members.iter().map(|m| m.file_id))
            })
            .then_with(|| a.group_ids.cmp(&b.group_ids))
    });
    clusters
}

fn fully_inside_one_transitive_cluster(
    members: &[FileId],
    cluster_of: &HashMap<FileId, usize>,
) -> bool {
    let mut shared: Option<usize> = None;
    for member in members {
        let Some(&idx) = cluster_of.get(member) else {
            return false;
        };
        match shared {
            Some(prev) if prev != idx => return false,
            _ => shared = Some(idx),
        }
    }
    shared.is_some()
}

type FanoutKey = (Vec<FileId>, usize);

type FanoutCard = (BTreeSet<FileId>, Vec<i64>);

fn fanout_key(members: &[FileId], cluster_of: &HashMap<FileId, usize>) -> Option<FanoutKey> {
    let mut cluster_idx: Option<usize> = None;
    let mut clip_ends: Vec<FileId> = Vec::new();
    for member in members {
        match cluster_of.get(member) {
            Some(&idx) => match cluster_idx {
                Some(prev) if prev != idx => return None,
                _ => cluster_idx = Some(idx),
            },
            None => clip_ends.push(*member),
        }
    }
    let cluster_idx = cluster_idx?;
    if clip_ends.is_empty() {
        return None;
    }
    clip_ends.sort_unstable();
    clip_ends.dedup();
    Some((clip_ends, cluster_idx))
}

fn merge_transitive(transitive: &[&GroupMembership]) -> Vec<Cluster> {
    let mut id_set: BTreeSet<FileId> = BTreeSet::new();
    for group in transitive {
        id_set.extend(group.members.iter().copied());
    }
    let ids: Vec<FileId> = id_set.into_iter().collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let position: HashMap<FileId, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();

    let mut dsu = DisjointSet::new(ids.len());
    for group in transitive {
        if let Some((first, rest)) = group.members.split_first() {
            for member in rest {
                dsu.union(position[first], position[member]);
            }
        }
    }

    let mut member_trust: HashMap<FileId, TrustLevel> = HashMap::new();
    for group in transitive {
        for member in &group.members {
            member_trust
                .entry(*member)
                .and_modify(|t| *t = stronger(*t, group.trust))
                .or_insert(group.trust);
        }
    }

    let mut members_by_root: BTreeMap<usize, Vec<FileId>> = BTreeMap::new();
    for &id in &ids {
        members_by_root
            .entry(dsu.find(position[&id]))
            .or_default()
            .push(id);
    }
    let mut groups_by_root: BTreeMap<usize, Vec<i64>> = BTreeMap::new();
    let mut rep_by_root: BTreeMap<usize, TrustLevel> = BTreeMap::new();
    for group in transitive {
        let root = dsu.find(position[&group.members[0]]);
        groups_by_root.entry(root).or_default().push(group.group_id);
        rep_by_root
            .entry(root)
            .and_modify(|t| *t = stronger(*t, group.trust))
            .or_insert(group.trust);
    }

    members_by_root
        .into_iter()
        .filter(|(_, members)| members.len() >= 2)
        .map(|(root, mut members)| {
            members.sort_unstable();
            let representative_trust = rep_by_root[&root];
            let mut group_ids = groups_by_root.remove(&root).unwrap_or_default();
            group_ids.sort_unstable();
            Cluster {
                members: members
                    .into_iter()
                    .map(|file_id| ClusterMember {
                        file_id,
                        trust: member_trust[&file_id],
                    })
                    .collect(),
                representative_trust,
                group_ids,
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClusterReport {
    pub clusters: usize,
    pub members_total: usize,
    pub exact_clusters: usize,
    pub very_likely_clusters: usize,
    pub possible_clusters: usize,
    pub largest_cluster: usize,
    pub cross_trust_clusters: usize,
    pub multi_group_clusters: usize,
}

#[must_use]
pub fn summarize_clusters(clusters: &[Cluster]) -> ClusterReport {
    let mut report = ClusterReport {
        clusters: clusters.len(),
        ..ClusterReport::default()
    };
    for cluster in clusters {
        report.members_total += cluster.members.len();
        match cluster.representative_trust {
            TrustLevel::Exact => report.exact_clusters += 1,
            TrustLevel::VeryLikely => report.very_likely_clusters += 1,
            TrustLevel::Possible => report.possible_clusters += 1,
        }
        report.largest_cluster = report.largest_cluster.max(cluster.members.len());

        let mut seen = [false; 3];
        for member in &cluster.members {
            seen[(trust_strength(member.trust) - 1) as usize] = true;
        }
        if seen.iter().filter(|&&s| s).count() > 1 {
            report.cross_trust_clusters += 1;
        }
        if cluster.group_ids.len() > 1 {
            report.multi_group_clusters += 1;
        }
    }
    report
}

impl std::fmt::Display for ClusterReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} clusters ({} members; exact={} very_likely={} possible={}); \
             largest={} cross_trust={} multi_group={}",
            self.clusters,
            self.members_total,
            self.exact_clusters,
            self.very_likely_clusters,
            self.possible_clusters,
            self.largest_cluster,
            self.cross_trust_clusters,
            self.multi_group_clusters,
        )
    }
}

pub fn build_clusters(db: &Database) -> Result<Vec<Cluster>> {
    let memberships: Vec<GroupMembership> = DuplicateGroupsRepo::new(db.conn())
        .list_all_with_members()?
        .into_iter()
        .map(|(group, members)| GroupMembership {
            group_id: group.id,
            trust: group.trust_level,
            members,
            non_transitive: group.non_transitive,
        })
        .collect();
    Ok(cluster_components(&memberships))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn membership(group_id: i64, trust: TrustLevel, members: &[i64]) -> GroupMembership {
        GroupMembership {
            group_id,
            trust,
            members: members.iter().map(|&i| FileId(i)).collect(),
            non_transitive: false,
        }
    }

    fn membership_non_transitive(
        group_id: i64,
        trust: TrustLevel,
        members: &[i64],
    ) -> GroupMembership {
        GroupMembership {
            group_id,
            trust,
            members: members.iter().map(|&i| FileId(i)).collect(),
            non_transitive: true,
        }
    }

    fn member(cluster: &Cluster, file_id: i64) -> ClusterMember {
        *cluster
            .members
            .iter()
            .find(|m| m.file_id == FileId(file_id))
            .expect("member present")
    }

    #[test]
    fn empty_input_yields_no_clusters() {
        assert!(cluster_components(&[]).is_empty());
    }

    #[test]
    fn trust_strength_orders_exact_over_very_likely_over_possible() {
        assert!(trust_strength(TrustLevel::Exact) > trust_strength(TrustLevel::VeryLikely));
        assert!(trust_strength(TrustLevel::VeryLikely) > trust_strength(TrustLevel::Possible));
        assert_eq!(
            stronger(TrustLevel::Possible, TrustLevel::Exact),
            TrustLevel::Exact
        );
        assert_eq!(
            stronger(TrustLevel::Exact, TrustLevel::Possible),
            TrustLevel::Exact
        );
    }

    #[test]
    fn transitive_chain_merges_across_trust_levels() {
        let groups = [
            membership(1, TrustLevel::Exact, &[1, 2]),
            membership(2, TrustLevel::VeryLikely, &[2, 3]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(clusters.len(), 1);
        let c = &clusters[0];
        assert_eq!(c.member_ids(), vec![FileId(1), FileId(2), FileId(3)]);
        assert_eq!(c.representative_trust, TrustLevel::Exact);
        assert_eq!(member(c, 1).trust, TrustLevel::Exact);
        assert_eq!(member(c, 2).trust, TrustLevel::Exact);
        assert_eq!(member(c, 3).trust, TrustLevel::VeryLikely);
        assert_eq!(c.group_ids, vec![1, 2]);
    }

    #[test]
    fn member_retains_strongest_whole_file_trust() {
        let groups = [
            membership(1, TrustLevel::VeryLikely, &[2, 9]),
            membership(2, TrustLevel::Exact, &[1, 2]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(clusters.len(), 1);
        assert_eq!(member(&clusters[0], 2).trust, TrustLevel::Exact);
        assert_eq!(member(&clusters[0], 9).trust, TrustLevel::VeryLikely);
    }

    #[test]
    fn exact_twins_inherit_possible_relations_without_near_transitivity() {
        let groups = [
            membership(1, TrustLevel::Exact, &[1, 2]),
            membership(2, TrustLevel::VeryLikely, &[2, 3]),
            membership(3, TrustLevel::Exact, &[4, 5]),
            membership(4, TrustLevel::Possible, &[2, 4]),
        ];
        let clusters = cluster_components(&groups);
        let partial = clusters
            .iter()
            .find(|c| c.representative_trust == TrustLevel::Possible)
            .unwrap();
        assert_eq!(
            partial.member_ids(),
            vec![FileId(1), FileId(2), FileId(4), FileId(5)]
        );
    }

    #[test]
    fn disjoint_exact_groups_stay_separate() {
        let groups = [
            membership(1, TrustLevel::Exact, &[1, 2]),
            membership(2, TrustLevel::Exact, &[3, 4]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(clusters.len(), 2);
        assert_eq!(clusters[0].member_ids(), vec![FileId(1), FileId(2)]);
        assert_eq!(clusters[1].member_ids(), vec![FileId(3), FileId(4)]);
    }

    #[test]
    fn possible_group_is_not_transitive() {
        let groups = [
            membership(1, TrustLevel::VeryLikely, &[1, 2]),
            membership(2, TrustLevel::Possible, &[2, 3]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(clusters.len(), 2);
        let whole = clusters
            .iter()
            .find(|c| c.member_ids() == vec![FileId(1), FileId(2)]);
        let whole = whole.expect("whole-file cluster present");
        assert_eq!(whole.representative_trust, TrustLevel::VeryLikely);
        let clip = clusters
            .iter()
            .find(|c| c.member_ids() == vec![FileId(2), FileId(3)]);
        let clip = clip.expect("clip cluster present");
        assert_eq!(clip.representative_trust, TrustLevel::Possible);
        assert_eq!(member(clip, 3).trust, TrustLevel::Possible);
    }

    #[test]
    fn possible_group_duplicating_a_transitive_pair_is_dropped() {
        let groups = [
            membership(1, TrustLevel::VeryLikely, &[1, 2]),
            membership(2, TrustLevel::Possible, &[1, 2]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(clusters.len(), 1, "duplicate POSSIBLE pair adds no cluster");
        let c = &clusters[0];
        assert_eq!(c.member_ids(), vec![FileId(1), FileId(2)]);
        assert_eq!(c.representative_trust, TrustLevel::VeryLikely);
        assert_eq!(c.group_ids, vec![1]);
        let report = summarize_clusters(&clusters);
        assert_eq!(report.possible_clusters, 0);
    }

    #[test]
    fn possible_group_not_fully_inside_a_transitive_cluster_is_kept() {
        let groups = [
            membership(1, TrustLevel::VeryLikely, &[1, 2]),
            membership(2, TrustLevel::Possible, &[2, 3]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(clusters.len(), 2, "partial-only clip cluster preserved");
        let report = summarize_clusters(&clusters);
        assert_eq!(report.possible_clusters, 1);
    }

    #[test]
    fn non_transitive_very_likely_group_stays_its_own_cluster() {
        let groups = [
            membership_non_transitive(1, TrustLevel::VeryLikely, &[1, 2]),
            membership(2, TrustLevel::VeryLikely, &[2, 3]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(
            clusters.len(),
            2,
            "flagged group must not cascade-merge via shared member 2"
        );
        let flagged = clusters
            .iter()
            .find(|c| c.member_ids() == vec![FileId(1), FileId(2)])
            .expect("flagged pair stands alone");
        assert_eq!(flagged.representative_trust, TrustLevel::VeryLikely);
        assert_eq!(flagged.group_ids, vec![1]);
        let transitive = clusters
            .iter()
            .find(|c| c.member_ids() == vec![FileId(2), FileId(3)])
            .expect("unrelated transitive pair stands alone too");
        assert_eq!(transitive.group_ids, vec![2]);
    }

    #[test]
    fn non_transitive_group_is_not_deduped_by_128_containment() {
        let groups = [
            membership(1, TrustLevel::Exact, &[1, 2]),
            membership_non_transitive(2, TrustLevel::VeryLikely, &[1, 2]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(
            clusters.len(),
            2,
            "flagged group survives even though {{1,2}} is already EXACT"
        );
        let flagged = clusters
            .iter()
            .find(|c| c.group_ids == vec![2])
            .expect("flagged group present as its own card");
        assert_eq!(flagged.member_ids(), vec![FileId(1), FileId(2)]);
    }

    #[test]
    fn non_transitive_group_is_not_absorbed_by_167_fanout() {
        let groups = [
            membership(1, TrustLevel::Exact, &[4, 5]),
            membership(2, TrustLevel::Possible, &[2, 4]),
            membership(3, TrustLevel::Possible, &[2, 5]),
            membership_non_transitive(4, TrustLevel::VeryLikely, &[4, 9]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(clusters.len(), 3);
        let flagged = clusters
            .iter()
            .find(|c| c.group_ids == vec![4])
            .expect("flagged group is its own card, not folded into the fan-out");
        assert_eq!(flagged.member_ids(), vec![FileId(4), FileId(5), FileId(9)]);
        let fanout = clusters
            .iter()
            .find(|c| c.representative_trust == TrustLevel::Possible)
            .expect("possible fan-out card present");
        assert_eq!(fanout.member_ids(), vec![FileId(2), FileId(4), FileId(5)]);
    }

    #[test]
    fn two_possible_clips_into_unrelated_sources_stay_separate() {
        let groups = [
            membership(1, TrustLevel::Possible, &[1, 2]),
            membership(2, TrustLevel::Possible, &[1, 3]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(clusters.len(), 2, "shared clip must not merge two sources");
    }

    #[test]
    fn possible_fanout_over_one_near_dup_cluster_collapses_to_single_card() {
        let groups = [
            membership(1, TrustLevel::Exact, &[4, 5]),
            membership(2, TrustLevel::VeryLikely, &[4, 6]),
            membership(3, TrustLevel::Possible, &[2, 4]),
            membership(4, TrustLevel::Possible, &[2, 5]),
            membership(5, TrustLevel::Possible, &[2, 6]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(clusters.len(), 2);
        let report = summarize_clusters(&clusters);
        assert_eq!(report.possible_clusters, 1);
        let clip = clusters
            .iter()
            .find(|c| c.representative_trust == TrustLevel::Possible)
            .expect("collapsed clip card present");
        assert_eq!(
            clip.member_ids(),
            vec![FileId(2), FileId(4), FileId(5), FileId(6)]
        );
        assert_eq!(clip.group_ids, vec![3, 4, 5]);
    }

    #[test]
    fn two_distinct_clips_over_one_cluster_stay_two_cards() {
        let groups = [
            membership(1, TrustLevel::VeryLikely, &[4, 5, 6]),
            membership(2, TrustLevel::Possible, &[2, 4]),
            membership(3, TrustLevel::Possible, &[2, 5]),
            membership(4, TrustLevel::Possible, &[2, 6]),
            membership(5, TrustLevel::Possible, &[10, 4]),
            membership(6, TrustLevel::Possible, &[10, 5]),
            membership(7, TrustLevel::Possible, &[10, 6]),
        ];
        let clusters = cluster_components(&groups);
        let report = summarize_clusters(&clusters);
        assert_eq!(clusters.len(), 3);
        assert_eq!(report.possible_clusters, 2);
        let clip2 = clusters
            .iter()
            .find(|c| c.member_ids() == vec![FileId(2), FileId(4), FileId(5), FileId(6)])
            .expect("clip-2 card present");
        assert_eq!(clip2.group_ids, vec![2, 3, 4]);
        let clip10 = clusters
            .iter()
            .find(|c| c.member_ids() == vec![FileId(4), FileId(5), FileId(6), FileId(10)])
            .expect("clip-10 card present");
        assert_eq!(clip10.group_ids, vec![5, 6, 7]);
    }

    #[test]
    fn clusters_sorted_by_smallest_member_and_group_ids_sorted() {
        let groups = [
            membership(5, TrustLevel::Exact, &[10, 11]),
            membership(1, TrustLevel::Exact, &[1, 2]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(clusters[0].member_ids()[0], FileId(1));
        assert_eq!(clusters[1].member_ids()[0], FileId(10));
    }

    #[test]
    fn group_ids_are_collected_and_sorted() {
        let groups = [
            membership(7, TrustLevel::Exact, &[2, 3]),
            membership(3, TrustLevel::Exact, &[1, 2]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].group_ids, vec![3, 7]);
    }

    #[test]
    fn summarize_empty_is_all_zero() {
        let report = summarize_clusters(&[]);
        assert_eq!(report, ClusterReport::default());
        assert_eq!(report.clusters, 0);
    }

    #[test]
    fn summarize_counts_trust_mix_and_fp_signals() {
        let groups = [
            membership(1, TrustLevel::Exact, &[1, 2]),
            membership(2, TrustLevel::VeryLikely, &[2, 3]),
            membership(3, TrustLevel::Possible, &[10, 11]),
        ];
        let clusters = cluster_components(&groups);
        let report = summarize_clusters(&clusters);

        assert_eq!(report.clusters, 2);
        assert_eq!(report.members_total, 5);
        assert_eq!(report.exact_clusters, 1);
        assert_eq!(report.very_likely_clusters, 0);
        assert_eq!(report.possible_clusters, 1);
        assert_eq!(report.largest_cluster, 3);
        assert_eq!(report.cross_trust_clusters, 1);
        assert_eq!(report.multi_group_clusters, 1);
    }

    #[test]
    fn summarize_single_trust_cluster_is_not_cross_trust() {
        let clusters = cluster_components(&[membership(1, TrustLevel::Exact, &[1, 2, 3])]);
        let report = summarize_clusters(&clusters);
        assert_eq!(report.clusters, 1);
        assert_eq!(report.cross_trust_clusters, 0);
        assert_eq!(report.multi_group_clusters, 0);
        assert_eq!(report.largest_cluster, 3);
    }

    #[test]
    fn deterministic_across_runs() {
        let groups = [
            membership(2, TrustLevel::VeryLikely, &[3, 7]),
            membership(1, TrustLevel::Exact, &[1, 3]),
            membership(9, TrustLevel::Possible, &[7, 20]),
        ];
        assert_eq!(cluster_components(&groups), cluster_components(&groups));
    }

    #[test]
    fn singleton_groups_never_emit_single_member_clusters() {
        let degenerate = [
            membership(1, TrustLevel::Exact, &[1]),
            membership(2, TrustLevel::VeryLikely, &[2]),
            membership(3, TrustLevel::Possible, &[3]),
            membership_non_transitive(4, TrustLevel::VeryLikely, &[4]),
            membership(5, TrustLevel::Exact, &[5, 5]),
            membership(6, TrustLevel::Possible, &[6, 6]),
            membership_non_transitive(7, TrustLevel::VeryLikely, &[7, 7]),
        ];
        assert!(
            cluster_components(&degenerate).is_empty(),
            "groups with fewer than 2 distinct members must never emit clusters"
        );

        let mixed = [
            membership(1, TrustLevel::Exact, &[10, 11]),
            membership(2, TrustLevel::VeryLikely, &[10]),
            membership(3, TrustLevel::Possible, &[10]),
            membership_non_transitive(4, TrustLevel::VeryLikely, &[10]),
        ];
        let clusters = cluster_components(&mixed);
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].member_ids(), vec![FileId(10), FileId(11)]);
        assert_eq!(clusters[0].group_ids, vec![1]);
    }

    #[test]
    fn very_likely_chain_of_three_does_not_transitively_merge_unrelated_ends() {
        let groups = [
            membership(1, TrustLevel::VeryLikely, &[1, 2]),
            membership(2, TrustLevel::VeryLikely, &[2, 3]),
        ];
        let clusters = cluster_components(&groups);
        assert!(
            !clusters
                .iter()
                .any(|c| c.member_ids().contains(&FileId(1)) && c.member_ids().contains(&FileId(3))),
            "A~B and B~C VERY_LIKELY groups must not transitively merge A and C: {clusters:?}"
        );
        // Contested bridge file 2 goes only to the winning side ([1, 2], smaller min_file_id);
        // singleton [3] is not emitted, so no file appears in two transitive clusters.
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].member_ids(), vec![FileId(1), FileId(2)]);
    }

    #[test]
    fn very_likely_chain_of_four_with_multiple_bridges_stays_separate() {
        let groups = [
            membership(1, TrustLevel::VeryLikely, &[1, 2]),
            membership(2, TrustLevel::VeryLikely, &[2, 3]),
            membership(3, TrustLevel::VeryLikely, &[3, 4]),
        ];
        let clusters = cluster_components(&groups);
        // 2 goes to [1, 2] (min other 1 < 3), dropping singleton [3] from group 2, so [3, 4] stays intact.
        assert_eq!(
            clusters.len(),
            2,
            "bridge assignment yields disjoint pairs [1,2] and [3,4]: {clusters:?}"
        );
        assert_eq!(clusters[0].member_ids(), vec![FileId(1), FileId(2)]);
        assert_eq!(clusters[1].member_ids(), vec![FileId(3), FileId(4)]);
        for &(a, b) in &[(1, 3), (2, 4), (1, 4)] {
            assert!(
                !clusters.iter().any(|c| {
                    let ids = c.member_ids();
                    ids.contains(&FileId(a)) && ids.contains(&FileId(b))
                }),
                "non-adjacent pair ({a}, {b}) must not merge transitively: {clusters:?}"
            );
        }
    }

    #[test]
    fn very_likely_groups_bridged_through_exact_twins_do_not_merge_unrelated_ends() {
        // 2 and 3 are byte-identical (EXACT), 1~2 and 3~4 are separate VERY_LIKELY matches.
        // The exact-twin unit {2, 3} is assigned to one side only ([1, 2, 3], smaller min_file_id),
        // leaving singleton [4] unemitted so no file appears in two clusters and 1/4 never merge.
        let groups = [
            membership(1, TrustLevel::VeryLikely, &[1, 2]),
            membership(2, TrustLevel::Exact, &[2, 3]),
            membership(3, TrustLevel::VeryLikely, &[3, 4]),
        ];
        let clusters = cluster_components(&groups);
        assert!(
            !clusters
                .iter()
                .any(|c| c.member_ids().contains(&FileId(1)) && c.member_ids().contains(&FileId(4))),
            "EXACT bridge between two distinct VERY_LIKELY groups must not merge 1 and 4: {clusters:?}"
        );
        assert_eq!(clusters.len(), 1);
        assert_eq!(
            clusters[0].member_ids(),
            vec![FileId(1), FileId(2), FileId(3)]
        );
    }

    #[test]
    fn contested_bridge_prefers_larger_group_then_smaller_min_file_id() {
        // File 5 is shared by size-2 [1, 5] and size-3 [5, 10, 11]: larger group wins.
        let groups = [
            membership(1, TrustLevel::VeryLikely, &[1, 5]),
            membership(2, TrustLevel::VeryLikely, &[5, 10, 11]),
        ];
        let clusters = cluster_components(&groups);
        assert_eq!(clusters.len(), 1);
        assert_eq!(
            clusters[0].member_ids(),
            vec![FileId(5), FileId(10), FileId(11)]
        );
    }

    #[test]
    fn randomized_cluster_components_keeps_transitive_clusters_disjoint_and_deterministic() {
        fn next_u64(state: &mut u64) -> u64 {
            *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = *state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        let mut rng = 0xC1A5_7E20_2026_1214u64;
        for case in 0..250 {
            let n_files = 4 + (next_u64(&mut rng) % 10);
            let n_groups = 3 + usize::try_from(next_u64(&mut rng) % 14).unwrap();
            let mut groups = Vec::with_capacity(n_groups);
            for gid in 1..=i64::try_from(n_groups).unwrap() {
                let kind_roll = next_u64(&mut rng) % 10;
                let (trust, non_transitive) = match kind_roll {
                    0..=1 => (TrustLevel::Exact, false),
                    2..=5 => (TrustLevel::VeryLikely, false),
                    6..=8 => (TrustLevel::Possible, false),
                    _ => (TrustLevel::VeryLikely, true),
                };
                let size = if trust == TrustLevel::Possible || non_transitive {
                    2
                } else {
                    2 + usize::try_from(next_u64(&mut rng) % 3).unwrap()
                };
                let mut members = Vec::with_capacity(size);
                for _ in 0..size {
                    let fid = 1 + i64::try_from(next_u64(&mut rng) % n_files).unwrap();
                    members.push(FileId(fid));
                }
                groups.push(GroupMembership {
                    group_id: gid,
                    trust,
                    members,
                    non_transitive,
                });
            }

            let clusters = cluster_components(&groups);

            // Identify non-transitive (Whole) group IDs so we separate transitive (Exact/Near)
            // clusters from non-transitive Whole cards and Possible clip cards.
            let non_trans_gids: BTreeSet<i64> = groups
                .iter()
                .filter(|g| g.non_transitive)
                .map(|g| g.group_id)
                .collect();

            // Invariant 1: Every FileId appears in AT MOST ONE transitive (Exact/Near) cluster.
            let mut seen_in_transitive: BTreeSet<FileId> = BTreeSet::new();
            let mut transitive_member_sets: Vec<BTreeSet<FileId>> = Vec::new();
            for cluster in &clusters {
                assert!(
                    cluster.members.len() >= 2,
                    "case {case}: cluster must have >= 2 members: {cluster:?}"
                );
                let is_whole_non_trans =
                    cluster.group_ids.len() == 1 && non_trans_gids.contains(&cluster.group_ids[0]);
                if cluster.representative_trust != TrustLevel::Possible && !is_whole_non_trans {
                    let mut set = BTreeSet::new();
                    for m in &cluster.members {
                        assert!(
                            seen_in_transitive.insert(m.file_id),
                            "case {case}: file {:?} appeared in multiple transitive clusters: {clusters:?}",
                            m.file_id
                        );
                        set.insert(m.file_id);
                    }
                    transitive_member_sets.push(set);
                }
            }

            // Invariant 2: Every EXACT pair remains intact inside one transitive cluster.
            for g in groups
                .iter()
                .filter(|g| g.trust == TrustLevel::Exact && !g.non_transitive)
            {
                let uniq: BTreeSet<FileId> = g.members.iter().copied().collect();
                if uniq.len() >= 2 {
                    assert!(
                        transitive_member_sets.iter().any(|s| uniq.is_subset(s)),
                        "case {case}: EXACT group {uniq:?} split across clusters: {clusters:?}"
                    );
                }
            }

            // Invariant 3: No POSSIBLE cluster is a subset of a single transitive cluster.
            for cluster in clusters
                .iter()
                .filter(|c| c.representative_trust == TrustLevel::Possible)
            {
                let pset: BTreeSet<FileId> = cluster.member_ids().into_iter().collect();
                assert!(
                    !transitive_member_sets.iter().any(|s| pset.is_subset(s)),
                    "case {case}: POSSIBLE cluster {pset:?} duplicates a transitive cluster"
                );
            }

            // Invariant 4: Input order independence (determinism).
            let mut reversed = groups;
            reversed.reverse();
            assert_eq!(
                clusters,
                cluster_components(&reversed),
                "case {case}: cluster_components must be order-independent"
            );
        }
    }
}
