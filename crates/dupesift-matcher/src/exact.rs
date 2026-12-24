use std::collections::{BTreeMap, BTreeSet};

use dupesift_core::Result;
use dupesift_core::types::{Blake3Hash, FileId};
use dupesift_db::Database;
use dupesift_db::repo::{DuplicateGroupsRepo, FilesRepo, TrustLevel};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExactGroup {
    pub hash: Blake3Hash,
    pub members: Vec<FileId>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExactGroupingPlan {
    pub groups: Vec<ExactGroup>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RebuildOutcome {
    pub groups_created: usize,
    pub groups_extended: usize,
    pub members_added: usize,
    pub buckets_skipped_ambiguous: usize,
}

#[must_use]
pub fn plan_exact_groups<I>(hashed: I) -> ExactGroupingPlan
where
    I: IntoIterator<Item = (FileId, Blake3Hash)>,
{
    let mut by_hash: BTreeMap<Blake3Hash, Vec<FileId>> = BTreeMap::new();
    for (file_id, hash) in hashed {
        by_hash.entry(hash).or_default().push(file_id);
    }
    let mut groups: Vec<ExactGroup> = by_hash
        .into_iter()
        .filter_map(|(hash, mut members)| {
            members.sort_unstable();
            members.dedup();
            if members.len() < 2 {
                return None;
            }
            Some(ExactGroup { hash, members })
        })
        .collect();
    groups.sort_by_key(|g| g.members[0]);
    ExactGroupingPlan { groups }
}

#[cfg(any(test, feature = "test-support"))]
pub fn rebuild_exact_groups(db: &mut Database, now_unix_s: i64) -> Result<RebuildOutcome> {
    // 활성 파일 해시 로드+그룹핑 계산은 트랜잭션 밖에서 한다 — near/whole과 동일한
    // 이유. apply_group 자체는 duplicate_groups 조회·갱신이 얽혀 있어 트랜잭션 안에 둔다.
    let plan = plan_exact_groups(FilesRepo::new(db.conn()).list_hashed_active()?);

    db.transaction(|conn| {
        let groups = DuplicateGroupsRepo::new(conn);
        let mut outcome = RebuildOutcome::default();
        for group in plan.groups {
            apply_group(&groups, &group, now_unix_s, &mut outcome)?;
        }
        Ok(outcome)
    })
}

pub fn rebuild_exact_groups_incremental(
    db: &mut Database,
    now_unix_s: i64,
    changed: &BTreeSet<FileId>,
) -> Result<RebuildOutcome> {
    if changed.is_empty() {
        return Ok(RebuildOutcome::default());
    }

    let mut affected_groups = BTreeSet::new();
    let mut affected_hashes = BTreeSet::new();
    let mut visited_groups = BTreeSet::new();
    let mut visited_hashes = BTreeSet::new();
    let mut hash_members = BTreeMap::new();

    {
        let files = FilesRepo::new(db.conn());
        let groups = DuplicateGroupsRepo::new(db.conn());
        let changed_ids: Vec<_> = changed.iter().copied().collect();
        affected_groups.extend(groups.find_exact_groups_containing(&changed_ids)?);
        affected_hashes.extend(
            files
                .list_active_hashes_by_ids(&changed_ids)?
                .into_iter()
                .filter_map(|(_, hash)| hash),
        );

        loop {
            let pending_groups: Vec<i64> = affected_groups
                .difference(&visited_groups)
                .copied()
                .collect();
            let pending_hashes: Vec<Blake3Hash> = affected_hashes
                .difference(&visited_hashes)
                .copied()
                .collect();
            if pending_groups.is_empty() && pending_hashes.is_empty() {
                break;
            }

            let members = groups.list_member_ids_for_groups(&pending_groups)?;
            visited_groups.extend(pending_groups);
            affected_hashes.extend(
                files
                    .list_active_hashes_by_ids(&members)?
                    .into_iter()
                    .filter_map(|(_, hash)| hash),
            );
            // One batched query for every pending hash instead of one query per hash.
            let mut peers = Vec::new();
            for &hash in &pending_hashes {
                hash_members.insert(hash, Vec::new());
            }
            for (hash, id) in files.list_active_ids_by_hashes(&pending_hashes)? {
                peers.push(id);
                hash_members.entry(hash).or_default().push(id);
            }
            visited_hashes.extend(pending_hashes);
            affected_groups.extend(groups.find_exact_groups_containing(&peers)?);
        }
    }

    let affected_files = hash_members
        .into_iter()
        .flat_map(|(hash, ids)| ids.into_iter().map(move |id| (id, hash)));

    let plan = plan_exact_groups(affected_files);

    db.transaction(|conn| {
        let groups = DuplicateGroupsRepo::new(conn);
        for group_id in affected_groups {
            groups.delete(group_id)?;
        }
        let mut outcome = RebuildOutcome::default();
        for group in plan.groups {
            create_new(&groups, &group, now_unix_s, &mut outcome)?;
        }
        Ok(outcome)
    })
}

#[cfg(any(test, feature = "test-support"))]
fn apply_group(
    groups: &DuplicateGroupsRepo<'_>,
    group: &ExactGroup,
    now_unix_s: i64,
    outcome: &mut RebuildOutcome,
) -> Result<()> {
    let mut existing_groups: BTreeSet<i64> = BTreeSet::new();
    let mut unmapped: Vec<FileId> = Vec::new();
    for fid in &group.members {
        match groups.find_exact_group_containing(*fid)? {
            Some(gid) => {
                existing_groups.insert(gid);
            }
            None => unmapped.push(*fid),
        }
    }

    match existing_groups.len() {
        0 => create_new(groups, group, now_unix_s, outcome),
        1 => {
            let gid = existing_groups
                .into_iter()
                .next()
                .expect("len == 1 implies first() is Some");
            extend_existing(groups, gid, group, &unmapped, outcome)
        }
        _ => {
            tracing::warn!(
                hash = %group.hash.to_hex(),
                spans_existing_groups = existing_groups.len(),
                "skipping exact bucket — members span multiple EXACT groups",
            );
            outcome.buckets_skipped_ambiguous += 1;
            Ok(())
        }
    }
}

fn create_new(
    groups: &DuplicateGroupsRepo<'_>,
    group: &ExactGroup,
    now_unix_s: i64,
    outcome: &mut RebuildOutcome,
) -> Result<()> {
    let gid = groups.create(TrustLevel::Exact, now_unix_s)?;
    for fid in &group.members {
        groups.add_member(gid, *fid)?;
    }
    outcome.groups_created += 1;
    outcome.members_added += group.members.len();
    Ok(())
}

#[cfg(any(test, feature = "test-support"))]
fn extend_existing(
    groups: &DuplicateGroupsRepo<'_>,
    gid: i64,
    group: &ExactGroup,
    unmapped: &[FileId],
    outcome: &mut RebuildOutcome,
) -> Result<()> {
    let bucket_set: BTreeSet<FileId> = group.members.iter().copied().collect();
    let current = groups.list_members(gid)?;
    let has_foreign = current.iter().any(|m| !bucket_set.contains(m));
    if has_foreign {
        tracing::warn!(
            group_id = gid,
            hash = %group.hash.to_hex(),
            "skipping exact bucket — candidate group has members outside this bucket",
        );
        outcome.buckets_skipped_ambiguous += 1;
        return Ok(());
    }
    if unmapped.is_empty() {
        return Ok(());
    }
    for fid in unmapped {
        groups.add_member(gid, *fid)?;
    }
    outcome.groups_extended += 1;
    outcome.members_added += unmapped.len();
    Ok(())
}

#[cfg(test)]
mod tests {
    use dupesift_core::types::HASH_LEN;

    use super::*;

    fn h(byte: u8) -> Blake3Hash {
        Blake3Hash::from_bytes([byte; HASH_LEN])
    }

    #[test]
    fn plan_empty_input_yields_empty_plan() {
        let plan = plan_exact_groups(std::iter::empty());
        assert!(plan.groups.is_empty());
    }

    #[test]
    fn plan_singletons_are_excluded() {
        let plan = plan_exact_groups(vec![(FileId(1), h(0xaa))]);
        assert!(
            plan.groups.is_empty(),
            "single-member buckets are not duplicates",
        );
    }

    #[test]
    fn plan_three_identical_hashes_form_one_group() {
        let plan = plan_exact_groups(vec![
            (FileId(3), h(0x07)),
            (FileId(1), h(0x07)),
            (FileId(2), h(0x07)),
        ]);
        assert_eq!(plan.groups.len(), 1);
        assert_eq!(plan.groups[0].hash, h(0x07));
        assert_eq!(
            plan.groups[0].members,
            vec![FileId(1), FileId(2), FileId(3)],
        );
    }

    #[test]
    fn plan_two_distinct_hashes_yield_two_groups() {
        let plan = plan_exact_groups(vec![
            (FileId(10), h(0x10)),
            (FileId(11), h(0x10)),
            (FileId(20), h(0x20)),
            (FileId(21), h(0x20)),
        ]);
        assert_eq!(plan.groups.len(), 2);
    }

    #[test]
    fn plan_groups_sorted_by_smallest_member() {
        let plan = plan_exact_groups(vec![
            (FileId(10), h(0xee)),
            (FileId(11), h(0xee)),
            (FileId(1), h(0x11)),
            (FileId(2), h(0x11)),
        ]);
        assert_eq!(plan.groups.len(), 2);
        assert_eq!(plan.groups[0].members[0], FileId(1));
        assert_eq!(plan.groups[1].members[0], FileId(10));
    }

    #[test]
    fn plan_dedups_repeated_file_id_inputs() {
        let plan = plan_exact_groups(vec![
            (FileId(1), h(0x05)),
            (FileId(1), h(0x05)),
            (FileId(2), h(0x05)),
        ]);
        assert_eq!(plan.groups.len(), 1);
        assert_eq!(plan.groups[0].members, vec![FileId(1), FileId(2)]);
    }

    #[test]
    fn plan_self_duplicates_remain_singletons() {
        let plan = plan_exact_groups(vec![(FileId(1), h(0xab)), (FileId(1), h(0xab))]);
        assert!(
            plan.groups.is_empty(),
            "duplicated input for one file must not synthesise a group",
        );
    }
}
