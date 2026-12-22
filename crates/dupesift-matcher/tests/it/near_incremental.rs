use crate::common;
use common::{FileSeed, flip_low_bits};
use std::collections::BTreeSet;

use dupesift_core::Result;
use dupesift_core::types::{Codec, FileId};
use dupesift_db::repo::{
    DuplicateGroupsRepo, FilesRepo, Fingerprint, FingerprintsRepo, SimilarityEdge,
    SimilarityEdgesRepo, TrustLevel,
};
use dupesift_db::{Database, open_in_memory};
use dupesift_fingerprint::format::{self, FORMAT_VERSION};
use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
use dupesift_matcher::near::{
    LshParams, rebuild_near_duplicate_groups, rebuild_near_duplicate_groups_incremental,
};

const T0: i64 = 1_700_000_000;

const BASE_A: u64 = 0x0F0F_0F0F_0F0F_0F0F;
const BASE_B: u64 = 0xF0F0_F0F0_F0F0_F0F0;

fn set_phash(db: &Database, file_id: FileId, phash: u64) {
    let fp = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash: phash,
    };
    let blob = format::encode_tier1_with_crops(&fp, None).expect("encode tier1 envelope");
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: blob,
            tier2_temporal: None,
            format_version: u32::from(FORMAT_VERSION),
            created_at: T0,
        })
        .expect("upsert fingerprint");
}

fn seed_with_phash(db: &Database, path: &str, phash: u64) -> FileId {
    let id = FileSeed::new(path).insert(db);
    set_phash(db, id, phash);
    id
}

fn members_snapshot(db: &Database) -> Vec<Vec<i64>> {
    let repo = DuplicateGroupsRepo::new(db.conn());
    let mut snapshots = Vec::new();
    for gid in 1..=256 {
        match repo.get(gid).expect("get group") {
            Some(group) if group.trust_level == TrustLevel::VeryLikely => {
                let mut members: Vec<i64> = repo
                    .list_members(gid)
                    .expect("members")
                    .into_iter()
                    .map(|f| f.0)
                    .collect();
                members.sort_unstable();
                snapshots.push(members);
            }
            _ => {}
        }
    }
    snapshots.sort();
    snapshots
}

#[test]
fn incremental_after_additions_matches_full_rebuild() -> Result<()> {
    let mut db = open_in_memory()?;
    let _f1 = seed_with_phash(&db, "/v/a1.mp4", BASE_A);
    let _f2 = seed_with_phash(&db, "/v/a2.mp4", flip_low_bits(BASE_A, 2));
    let _f3 = seed_with_phash(&db, "/v/b1.mp4", BASE_B);
    rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;

    let f4 = seed_with_phash(&db, "/v/a3.mkv", flip_low_bits(BASE_A, 4));
    let f5 = seed_with_phash(&db, "/v/b2.mkv", flip_low_bits(BASE_B, 3));
    let changed: BTreeSet<FileId> = [f4, f5].into_iter().collect();

    let out =
        rebuild_near_duplicate_groups_incremental(&mut db, LshParams::default(), T0, &changed)?;
    assert_eq!(out.groups_cleared, 1, "the prior A group is cleared");
    assert_eq!(out.groups_created, 2, "A-cluster and B-cluster");

    let mut reference = open_in_memory()?;
    seed_with_phash(&reference, "/v/a1.mp4", BASE_A);
    seed_with_phash(&reference, "/v/a2.mp4", flip_low_bits(BASE_A, 2));
    seed_with_phash(&reference, "/v/b1.mp4", BASE_B);
    seed_with_phash(&reference, "/v/a3.mkv", flip_low_bits(BASE_A, 4));
    seed_with_phash(&reference, "/v/b2.mkv", flip_low_bits(BASE_B, 3));
    rebuild_near_duplicate_groups(&mut reference, LshParams::default(), T0)?;

    assert_eq!(
        members_snapshot(&db),
        members_snapshot(&reference),
        "incremental grouping must equal a full rebuild of the final corpus",
    );
    Ok(())
}

#[test]
fn incremental_after_mutating_a_member_drops_its_stale_edges() -> Result<()> {
    let mut db = open_in_memory()?;
    let f1 = seed_with_phash(&db, "/v/a1.mp4", BASE_A);
    let f2 = seed_with_phash(&db, "/v/a2.mp4", flip_low_bits(BASE_A, 2));
    let f3 = seed_with_phash(&db, "/v/a3.mp4", flip_low_bits(BASE_A, 4));
    rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_eq!(members_snapshot(&db), vec![vec![f1.0, f2.0, f3.0]]);

    set_phash(&db, f2, BASE_B);
    let changed: BTreeSet<FileId> = [f2].into_iter().collect();
    rebuild_near_duplicate_groups_incremental(&mut db, LshParams::default(), T0, &changed)?;

    let mut reference = open_in_memory()?;
    seed_with_phash(&reference, "/v/a1.mp4", BASE_A);
    seed_with_phash(&reference, "/v/a2.mp4", BASE_B);
    seed_with_phash(&reference, "/v/a3.mp4", flip_low_bits(BASE_A, 4));
    rebuild_near_duplicate_groups(&mut reference, LshParams::default(), T0)?;

    assert_eq!(members_snapshot(&db), members_snapshot(&reference));
    assert_eq!(
        members_snapshot(&db),
        vec![vec![f1.0, f3.0]],
        "f2 left the cluster; f1 and a3 remain grouped",
    );
    Ok(())
}

#[test]
fn incremental_preserves_an_unrelated_component_id() -> Result<()> {
    let mut db = open_in_memory()?;
    let a1 = seed_with_phash(&db, "/v/a1.mp4", BASE_A);
    let a2 = seed_with_phash(&db, "/v/a2.mp4", flip_low_bits(BASE_A, 2));
    let b1 = seed_with_phash(&db, "/v/b1.mp4", BASE_B);
    let b2 = seed_with_phash(&db, "/v/b2.mp4", flip_low_bits(BASE_B, 2));
    rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;

    let untouched_group = DuplicateGroupsRepo::new(db.conn())
        .find_groups_containing(b1)?
        .into_iter()
        .find(|group| !group.non_transitive)
        .expect("B component");

    set_phash(&db, a2, 0xAAAA_5555_AAAA_5555);
    rebuild_near_duplicate_groups_incremental(
        &mut db,
        LshParams::default(),
        T0 + 1,
        &BTreeSet::from([a2]),
    )?;

    let groups = DuplicateGroupsRepo::new(db.conn());
    assert!(
        groups.get(untouched_group.id)?.is_some(),
        "an unrelated near component must keep its group id",
    );
    assert_eq!(groups.list_members(untouched_group.id)?, vec![b1, b2]);
    assert_eq!(
        groups
            .find_groups_containing(a1)?
            .into_iter()
            .filter(|group| !group.non_transitive)
            .count(),
        0,
        "the affected A component is allowed to dissolve",
    );
    Ok(())
}

#[test]
fn incremental_cold_start_equals_full_when_all_changed() -> Result<()> {
    let mut db = open_in_memory()?;
    let a = seed_with_phash(&db, "/v/a.mp4", BASE_A);
    let b = seed_with_phash(&db, "/v/b.mp4", flip_low_bits(BASE_A, 3));
    let c = seed_with_phash(&db, "/v/c.mp4", BASE_B);
    let changed: BTreeSet<FileId> = [a, b, c].into_iter().collect();

    let out =
        rebuild_near_duplicate_groups_incremental(&mut db, LshParams::default(), T0, &changed)?;
    assert_eq!(out.groups_cleared, 0, "cold start clears nothing");
    assert_eq!(out.groups_created, 1);
    assert_eq!(members_snapshot(&db), vec![vec![a.0, b.0]]);
    Ok(())
}

#[test]
fn incremental_excludes_soft_deleted_without_changed_entry() -> Result<()> {
    let mut db = open_in_memory()?;
    let a = seed_with_phash(&db, "/v/a.mp4", BASE_A);
    let b = seed_with_phash(&db, "/v/b.mp4", flip_low_bits(BASE_A, 2));
    let c = seed_with_phash(&db, "/v/c.mp4", flip_low_bits(BASE_A, 4));
    rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_eq!(members_snapshot(&db), vec![vec![a.0, b.0, c.0]]);

    FilesRepo::new(db.conn()).mark_deleted(c, T0 + 1)?;
    let changed: BTreeSet<FileId> = BTreeSet::new();
    rebuild_near_duplicate_groups_incremental(&mut db, LshParams::default(), T0 + 2, &changed)?;

    assert_eq!(
        members_snapshot(&db),
        vec![vec![a.0, b.0]],
        "the soft-deleted file drops out without any `changed` entry",
    );
    Ok(())
}

#[test]
fn near_rebuild_preserves_non_transitive_whole_group() -> Result<()> {
    let mut db = open_in_memory()?;
    let whole_a = seed_with_phash(&db, "/v/whole-a.mp4", BASE_A);
    let whole_b = seed_with_phash(&db, "/v/whole-b.mp4", BASE_B);
    let changed = seed_with_phash(&db, "/v/changed.mp4", 0x1234_5678_9ABC_DEF0);

    let groups = DuplicateGroupsRepo::new(db.conn());
    let whole_group = groups.create_non_transitive(TrustLevel::VeryLikely, T0)?;
    groups.add_member(whole_group, whole_a)?;
    groups.add_member(whole_group, whole_b)?;
    SimilarityEdgesRepo::new(db.conn()).insert(&SimilarityEdge {
        group_id: whole_group,
        file_a: whole_a.min(whole_b),
        file_b: whole_a.max(whole_b),
        score_x1000: 900,
        partial_span: None,
        intro_outro: false,
    })?;

    rebuild_near_duplicate_groups_incremental(
        &mut db,
        LshParams::default(),
        T0 + 1,
        &[changed].into_iter().collect(),
    )?;

    let preserved = DuplicateGroupsRepo::new(db.conn())
        .get(whole_group)?
        .expect("whole-file group must survive an unrelated near rebuild");
    assert!(preserved.non_transitive);
    assert_eq!(
        DuplicateGroupsRepo::new(db.conn()).list_members(whole_group)?,
        vec![whole_a, whole_b],
    );
    Ok(())
}
