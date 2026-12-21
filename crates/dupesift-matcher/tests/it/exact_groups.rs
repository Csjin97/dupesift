use crate::common;
use common::{FileSeed, fresh_db};
use dupesift_core::Result;
use dupesift_core::types::{Blake3Hash, HASH_LEN};
use dupesift_db::repo::{DuplicateGroupsRepo, FilesRepo, TrustLevel};
use std::collections::BTreeSet;

use dupesift_matcher::exact::{rebuild_exact_groups, rebuild_exact_groups_incremental};

const T0: i64 = 1_700_000_000;

fn hash(byte: u8) -> Blake3Hash {
    Blake3Hash::from_bytes([byte; HASH_LEN])
}

#[test]
fn three_identical_hashes_form_one_exact_group() -> Result<()> {
    let mut db = fresh_db();
    let digest = hash(0xab);
    let f1 = FileSeed::new("/a/one.mp4").hash(digest).insert(&db);
    let f2 = FileSeed::new("/a/two.mp4").hash(digest).insert(&db);
    let f3 = FileSeed::new("/a/three.mp4").hash(digest).insert(&db);

    let out = rebuild_exact_groups(&mut db, T0)?;
    assert_eq!(out.groups_created, 1, "single bucket → single group");
    assert_eq!(out.members_added, 3);
    assert_eq!(out.groups_extended, 0);
    assert_eq!(out.buckets_skipped_ambiguous, 0);

    let repo = DuplicateGroupsRepo::new(db.conn());
    let gid = repo
        .find_exact_group_containing(f1)?
        .expect("f1 belongs to a group");
    assert_eq!(repo.find_exact_group_containing(f2)?, Some(gid));
    assert_eq!(repo.find_exact_group_containing(f3)?, Some(gid));

    let group = repo.get(gid)?.expect("group row");
    assert_eq!(group.trust_level, TrustLevel::Exact);
    assert_eq!(group.created_at, T0);
    assert_eq!(group.updated_at, T0);

    let mut members = repo.list_members(gid)?;
    members.sort_unstable();
    assert_eq!(members, vec![f1, f2, f3]);
    Ok(())
}

#[test]
fn different_hashes_form_separate_groups() -> Result<()> {
    let mut db = fresh_db();
    let hash_a = hash(0xaa);
    let hash_b = hash(0xbb);
    let a1 = FileSeed::new("/a/1.mp4").hash(hash_a).insert(&db);
    let a2 = FileSeed::new("/a/2.mp4").hash(hash_a).insert(&db);
    let b1 = FileSeed::new("/b/1.mp4").hash(hash_b).insert(&db);
    let b2 = FileSeed::new("/b/2.mp4").hash(hash_b).insert(&db);

    let out = rebuild_exact_groups(&mut db, T0)?;
    assert_eq!(out.groups_created, 2);
    assert_eq!(out.members_added, 4);

    let repo = DuplicateGroupsRepo::new(db.conn());
    let gid_a = repo
        .find_exact_group_containing(a1)?
        .expect("group containing a1");
    let gid_b = repo
        .find_exact_group_containing(b1)?
        .expect("group containing b1");
    assert_ne!(
        gid_a, gid_b,
        "different content hashes must be in different groups",
    );
    assert_eq!(repo.find_exact_group_containing(a2)?, Some(gid_a));
    assert_eq!(repo.find_exact_group_containing(b2)?, Some(gid_b));
    Ok(())
}

#[test]
fn singleton_hash_buckets_are_not_grouped() -> Result<()> {
    let mut db = fresh_db();
    let unique = FileSeed::new("/a/only.mp4").hash(hash(0xcc)).insert(&db);

    let out = rebuild_exact_groups(&mut db, T0)?;
    assert_eq!(out.groups_created, 0);
    assert_eq!(out.members_added, 0);

    let repo = DuplicateGroupsRepo::new(db.conn());
    assert_eq!(
        repo.find_exact_group_containing(unique)?,
        None,
        "a lone hash must not produce a duplicate group",
    );
    Ok(())
}

#[test]
fn files_without_hash_are_excluded() -> Result<()> {
    let mut db = fresh_db();
    let _unhashed1 = FileSeed::new("/a/1.mp4").insert(&db);
    let _unhashed2 = FileSeed::new("/a/2.mp4").insert(&db);

    let out = rebuild_exact_groups(&mut db, T0)?;
    assert_eq!(out.groups_created, 0);
    assert_eq!(out.members_added, 0);
    Ok(())
}

#[test]
fn soft_deleted_files_are_excluded() -> Result<()> {
    let mut db = fresh_db();
    let digest = hash(0xdd);
    let f1 = FileSeed::new("/a/1.mp4").hash(digest).insert(&db);
    let f2 = FileSeed::new("/a/2.mp4").hash(digest).insert(&db);
    let f3 = FileSeed::new("/a/3.mp4").hash(digest).insert(&db);

    FilesRepo::new(db.conn()).mark_deleted(f3, T0 + 1)?;

    let out = rebuild_exact_groups(&mut db, T0 + 2)?;
    assert_eq!(out.groups_created, 1);
    assert_eq!(out.members_added, 2);

    let repo = DuplicateGroupsRepo::new(db.conn());
    let gid = repo
        .find_exact_group_containing(f1)?
        .expect("group containing f1");
    let mut members = repo.list_members(gid)?;
    members.sort_unstable();
    assert_eq!(members, vec![f1, f2]);
    assert_eq!(
        repo.find_exact_group_containing(f3)?,
        None,
        "soft-deleted files must not join any group",
    );
    Ok(())
}

#[test]
fn idempotent_rerun_yields_no_changes() -> Result<()> {
    let mut db = fresh_db();
    let digest = hash(0xee);
    FileSeed::new("/a/1.mp4").hash(digest).insert(&db);
    FileSeed::new("/a/2.mp4").hash(digest).insert(&db);

    let first = rebuild_exact_groups(&mut db, T0)?;
    assert_eq!(first.groups_created, 1);
    assert_eq!(first.members_added, 2);

    let second = rebuild_exact_groups(&mut db, T0 + 100)?;
    assert_eq!(
        second.groups_created, 0,
        "second pass over an unchanged DB must not create new groups",
    );
    assert_eq!(second.groups_extended, 0);
    assert_eq!(second.members_added, 0);
    assert_eq!(second.buckets_skipped_ambiguous, 0);
    Ok(())
}

#[test]
fn new_member_extends_existing_group() -> Result<()> {
    let mut db = fresh_db();
    let digest = hash(0xff);
    let f1 = FileSeed::new("/a/1.mp4").hash(digest).insert(&db);
    let f2 = FileSeed::new("/a/2.mp4").hash(digest).insert(&db);
    rebuild_exact_groups(&mut db, T0)?;

    let f3 = FileSeed::new("/a/3.mp4").hash(digest).insert(&db);
    let out = rebuild_exact_groups(&mut db, T0 + 60)?;
    assert_eq!(out.groups_created, 0);
    assert_eq!(out.groups_extended, 1);
    assert_eq!(out.members_added, 1);

    let repo = DuplicateGroupsRepo::new(db.conn());
    let gid = repo
        .find_exact_group_containing(f1)?
        .expect("original group");
    assert_eq!(repo.find_exact_group_containing(f2)?, Some(gid));
    assert_eq!(
        repo.find_exact_group_containing(f3)?,
        Some(gid),
        "newly arrived duplicate must join the existing group",
    );
    let mut members = repo.list_members(gid)?;
    members.sort_unstable();
    assert_eq!(members, vec![f1, f2, f3]);
    Ok(())
}

#[test]
fn soft_deleted_member_marks_extension_ambiguous() -> Result<()> {
    let mut db = fresh_db();
    let digest = hash(0x77);
    let f1 = FileSeed::new("/a/1.mp4").hash(digest).insert(&db);
    let f2 = FileSeed::new("/a/2.mp4").hash(digest).insert(&db);
    rebuild_exact_groups(&mut db, T0)?;

    FilesRepo::new(db.conn()).mark_deleted(f2, T0 + 1)?;

    let f3 = FileSeed::new("/a/3.mp4").hash(digest).insert(&db);
    let out = rebuild_exact_groups(&mut db, T0 + 2)?;
    assert_eq!(out.groups_created, 0);
    assert_eq!(out.groups_extended, 0);
    assert_eq!(
        out.buckets_skipped_ambiguous, 1,
        "foreign (soft-deleted) member must trip the ambiguity guard",
    );

    let repo = DuplicateGroupsRepo::new(db.conn());
    let gid = repo
        .find_exact_group_containing(f1)?
        .expect("original group");
    let mut members = repo.list_members(gid)?;
    members.sort_unstable();
    assert_eq!(members, vec![f1, f2]);
    assert_eq!(
        repo.find_exact_group_containing(f3)?,
        None,
        "f3 is left ungrouped pending rebalance",
    );
    Ok(())
}

#[test]
fn incremental_rebuild_preserves_unrelated_exact_group() -> Result<()> {
    let mut db = fresh_db();
    let hash_a = hash(0x31);
    let hash_b = hash(0x32);
    let a1 = FileSeed::new("/a/1.mp4").hash(hash_a).insert(&db);
    let a2 = FileSeed::new("/a/2.mp4").hash(hash_a).insert(&db);
    let b1 = FileSeed::new("/b/1.mp4").hash(hash_b).insert(&db);
    let b2 = FileSeed::new("/b/2.mp4").hash(hash_b).insert(&db);
    rebuild_exact_groups(&mut db, T0)?;

    let unrelated_group = DuplicateGroupsRepo::new(db.conn())
        .find_exact_group_containing(b1)?
        .expect("unrelated exact group");
    let a3 = FileSeed::new("/a/3.mp4").hash(hash_a).insert(&db);
    rebuild_exact_groups_incremental(&mut db, T0 + 1, &BTreeSet::from([a3]))?;

    let groups = DuplicateGroupsRepo::new(db.conn());
    let rebuilt_group = groups
        .find_exact_group_containing(a1)?
        .expect("rebuilt exact group");
    assert_eq!(groups.find_exact_group_containing(a2)?, Some(rebuilt_group));
    assert_eq!(groups.find_exact_group_containing(a3)?, Some(rebuilt_group));
    assert_eq!(
        groups.find_exact_group_containing(b1)?,
        Some(unrelated_group)
    );
    assert_eq!(
        groups.find_exact_group_containing(b2)?,
        Some(unrelated_group)
    );
    Ok(())
}

#[test]
fn incremental_rebuild_splits_a_changed_hash_bucket() -> Result<()> {
    let mut db = fresh_db();
    let old_hash = hash(0x41);
    let new_hash = hash(0x42);
    let f1 = FileSeed::new("/a/1.mp4").hash(old_hash).insert(&db);
    let f2 = FileSeed::new("/a/2.mp4").hash(old_hash).insert(&db);
    let f3 = FileSeed::new("/a/3.mp4").hash(old_hash).insert(&db);
    let f4 = FileSeed::new("/b/1.mp4").hash(new_hash).insert(&db);
    rebuild_exact_groups(&mut db, T0)?;

    FilesRepo::new(db.conn()).set_content_hash(f3, new_hash)?;
    rebuild_exact_groups_incremental(&mut db, T0 + 1, &BTreeSet::from([f3]))?;

    let groups = DuplicateGroupsRepo::new(db.conn());
    let old_group = groups
        .find_exact_group_containing(f1)?
        .expect("remaining old hash group");
    let new_group = groups
        .find_exact_group_containing(f3)?
        .expect("new hash group");
    assert_eq!(groups.find_exact_group_containing(f2)?, Some(old_group));
    assert_eq!(groups.find_exact_group_containing(f4)?, Some(new_group));
    assert_ne!(old_group, new_group);
    Ok(())
}

#[test]
fn incremental_many_changed_ids_preserve_hash_split_and_deleted_member() -> Result<()> {
    let mut db = fresh_db();
    let mut ids = Vec::new();
    for i in 0..503 {
        ids.push(
            FileSeed::new(&format!("/synthetic/exact/{i}.mp4"))
                .hash(hash(0x71))
                .insert(&db),
        );
    }
    rebuild_exact_groups(&mut db, T0)?;
    let files = FilesRepo::new(db.conn());
    files.set_content_hash(ids[0], hash(0x72))?;
    files.set_content_hash(ids[1], hash(0x72))?;
    files.mark_deleted(ids[2], T0 + 1)?;
    let changed = ids.iter().copied().collect();
    rebuild_exact_groups_incremental(&mut db, T0 + 1, &changed)?;
    let groups = DuplicateGroupsRepo::new(db.conn()).list_all_with_members()?;
    assert_eq!(groups.len(), 2);
    let mut sizes: Vec<_> = groups.iter().map(|(_, members)| members.len()).collect();
    sizes.sort_unstable();
    assert_eq!(sizes, [2, 500]);
    assert!(groups.iter().all(|(_, members)| !members.contains(&ids[2])));
    Ok(())
}
