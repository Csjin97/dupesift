use std::collections::HashMap;

use dupesift_core::types::FileId;
use dupesift_db::repo::{ReviewDecision, ReviewPair};
use dupesift_ipc::protocol::ReviewStatus;
use dupesift_matcher::cluster::Cluster;

fn key(a: FileId, b: FileId) -> (FileId, FileId) {
    if a < b { (a, b) } else { (b, a) }
}

#[must_use]
pub fn apply_review(clusters: Vec<Cluster>, pairs: &[ReviewPair]) -> Vec<(Cluster, ReviewStatus)> {
    let decisions: HashMap<(FileId, FileId), ReviewDecision> =
        pairs.iter().map(|p| (key(p.a, p.b), p.decision)).collect();
    let decision = |a: FileId, b: FileId| decisions.get(&key(a, b)).copied();
    let mut out = Vec::with_capacity(clusters.len());
    for mut cluster in clusters {
        if !decisions.is_empty() {
            let ids = cluster.member_ids();
            cluster.members.retain(|m| {
                ids.iter().any(|&other| {
                    other != m.file_id
                        && decision(m.file_id, other) != Some(ReviewDecision::NotDuplicate)
                })
            });
            if cluster.members.len() < 2 {
                continue;
            }
        }
        let mut status = ReviewStatus::Done;
        'pairs: for (i, a) in cluster.members.iter().enumerate() {
            for b in &cluster.members[i + 1..] {
                match decision(a.file_id, b.file_id) {
                    None => {
                        status = ReviewStatus::Unreviewed;
                        break 'pairs;
                    }
                    Some(ReviewDecision::Hold) => status = ReviewStatus::Hold,
                    Some(_) => {}
                }
            }
        }
        out.push((cluster, status));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use dupesift_db::repo::TrustLevel;
    use dupesift_matcher::cluster::ClusterMember;

    fn cluster(ids: &[i64]) -> Cluster {
        Cluster {
            members: ids
                .iter()
                .map(|&id| ClusterMember {
                    file_id: FileId(id),
                    trust: TrustLevel::VeryLikely,
                })
                .collect(),
            representative_trust: TrustLevel::VeryLikely,
            group_ids: vec![ids[0]],
        }
    }

    fn pair(a: i64, b: i64, decision: ReviewDecision) -> ReviewPair {
        ReviewPair {
            a: FileId(a),
            b: FileId(b),
            decision,
        }
    }

    #[test]
    fn not_duplicate_removes_only_the_unrelated_member() {

        let out = apply_review(
            vec![cluster(&[1, 2, 3]), cluster(&[4, 5])],
            &[
                pair(1, 2, ReviewDecision::NotDuplicate),
                pair(4, 5, ReviewDecision::NotDuplicate),
            ],
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0.member_ids(), vec![FileId(1), FileId(2), FileId(3)]);

        let out = apply_review(
            vec![cluster(&[1, 2, 3])],
            &[
                pair(1, 3, ReviewDecision::NotDuplicate),
                pair(2, 3, ReviewDecision::NotDuplicate),
            ],
        );
        assert_eq!(out[0].0.member_ids(), vec![FileId(1), FileId(2)]);
    }

    #[test]
    fn status_follows_the_pair_decisions() {
        let status = |pairs: &[ReviewPair]| apply_review(vec![cluster(&[1, 2, 3])], pairs)[0].1;
        assert_eq!(status(&[]), ReviewStatus::Unreviewed);
        assert_eq!(
            status(&[pair(1, 2, ReviewDecision::Hold)]),
            ReviewStatus::Unreviewed
        );
        assert_eq!(
            status(&[
                pair(1, 2, ReviewDecision::KeepBoth),
                pair(1, 3, ReviewDecision::KeepBoth)
            ]),
            ReviewStatus::Unreviewed,
            "2–3 is still undecided"
        );
        let all = |d| [pair(1, 2, d), pair(1, 3, d), pair(2, 3, d)];
        assert_eq!(status(&all(ReviewDecision::KeepBoth)), ReviewStatus::Done);
        let mut held = all(ReviewDecision::KeepBoth);
        held[2] = pair(2, 3, ReviewDecision::Hold);
        assert_eq!(status(&held), ReviewStatus::Hold);
    }
}
