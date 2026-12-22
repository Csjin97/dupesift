use crate::common;
use common::{FileSeed, clip_of, sorted_pair, source_embedding, source_seq};
use std::collections::BTreeSet;

use dupesift_core::Result;
use dupesift_core::types::{Codec, FileId};
use dupesift_db::repo::{
    DuplicateGroupsRepo, FilesRepo, Fingerprint, FingerprintsRepo, TrustLevel,
};
use dupesift_db::{Database, open_in_memory};
use dupesift_fingerprint::format::{self, FORMAT_VERSION};
use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
use dupesift_fingerprint::tier2::Tier2Fingerprint;
use dupesift_matcher::partial::{
    AnchorParams, rebuild_partial_clip_groups, rebuild_partial_clip_groups_incremental,
};

const T0: i64 = 1_700_000_000;

fn set_tier2(db: &Database, file_id: FileId, tier2: &Tier2Fingerprint) {
    let t1 = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash: tier2.scenes.first().map_or(0, |s| s.phash),
    };
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: format::encode_tier1_with_crops(&t1, None).expect("encode tier1"),
            tier2_temporal: Some(format::encode_tier2(tier2).expect("encode tier2")),
            format_version: u32::from(FORMAT_VERSION),
            created_at: T0,
        })
        .expect("upsert fingerprint");
}

fn seed_with_tier2(db: &Database, path: &str, tier2: &Tier2Fingerprint) -> FileId {
    let id = FileSeed::new(path).insert(db);
    set_tier2(db, id, tier2);
    id
}

fn members_snapshot(db: &Database) -> Vec<Vec<i64>> {
    let repo = DuplicateGroupsRepo::new(db.conn());
    let mut snapshots = Vec::new();
    for gid in 1..=256 {
        match repo.get(gid).expect("get group") {
            Some(group) if group.trust_level == TrustLevel::Possible => {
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
    let source = source_seq(0x1234, 40);
    let clip1 = clip_of(&source, 10, 6, 3);
    let long_id = seed_with_tier2(&db, "/v/source.mp4", &source);
    let c1_id = seed_with_tier2(&db, "/v/clip1.mp4", &clip1);
    rebuild_partial_clip_groups(&mut db, AnchorParams::default(), T0)?;

    let clip2 = clip_of(&source, 25, 6, 2);
    let c2_id = seed_with_tier2(&db, "/v/clip2.mp4", &clip2);
    let source2 = source_embedding(0xBEEF, 40, 14, &clip1);
    let embed_id = seed_with_tier2(&db, "/v/source2.mp4", &source2);
    let changed: BTreeSet<FileId> = [c2_id, embed_id].into_iter().collect();

    let out =
        rebuild_partial_clip_groups_incremental(&mut db, AnchorParams::default(), T0, &changed)?;
    assert_eq!(
        out.groups_cleared, 1,
        "the prior clip1→source group is cleared"
    );
    assert_eq!(
        out.groups_created, 3,
        "clip1→source (carried), clip2→source (B), clip1→source2 (C)",
    );

    let mut reference = open_in_memory()?;
    seed_with_tier2(&reference, "/v/source.mp4", &source);
    seed_with_tier2(&reference, "/v/clip1.mp4", &clip1);
    seed_with_tier2(&reference, "/v/clip2.mp4", &clip2);
    seed_with_tier2(&reference, "/v/source2.mp4", &source2);
    rebuild_partial_clip_groups(&mut reference, AnchorParams::default(), T0)?;

    assert_eq!(
        members_snapshot(&db),
        members_snapshot(&reference),
        "incremental grouping must equal a full rebuild of the final corpus",
    );
    let mut expected = vec![
        sorted_pair(long_id, c1_id),
        sorted_pair(long_id, c2_id),
        sorted_pair(embed_id, c1_id),
    ];
    expected.sort();
    assert_eq!(members_snapshot(&db), expected);
    Ok(())
}

#[test]
fn incremental_after_mutating_a_source_matches_full() -> Result<()> {
    let mut db = open_in_memory()?;
    let source = source_seq(0x2222, 40);
    let clip = clip_of(&source, 8, 6, 2);
    let s_id = seed_with_tier2(&db, "/v/source.mp4", &source);
    let c_id = seed_with_tier2(&db, "/v/clip.mp4", &clip);
    rebuild_partial_clip_groups(&mut db, AnchorParams::default(), T0)?;
    assert_eq!(members_snapshot(&db), vec![sorted_pair(s_id, c_id)]);

    let mutated = source_seq(0x9999, 40);
    set_tier2(&db, s_id, &mutated);
    let changed: BTreeSet<FileId> = [s_id].into_iter().collect();
    rebuild_partial_clip_groups_incremental(&mut db, AnchorParams::default(), T0, &changed)?;

    let mut reference = open_in_memory()?;
    seed_with_tier2(&reference, "/v/source.mp4", &mutated);
    seed_with_tier2(&reference, "/v/clip.mp4", &clip);
    rebuild_partial_clip_groups(&mut reference, AnchorParams::default(), T0)?;

    assert_eq!(members_snapshot(&db), members_snapshot(&reference));
    assert!(
        members_snapshot(&db).is_empty(),
        "the clip's source changed out from under it; the match is gone",
    );
    Ok(())
}

#[test]
fn incremental_cold_start_equals_full_when_all_changed() -> Result<()> {
    let mut db = open_in_memory()?;
    let source = source_seq(0x3333, 40);
    let clip = clip_of(&source, 12, 6, 3);
    let s_id = seed_with_tier2(&db, "/v/source.mp4", &source);
    let c_id = seed_with_tier2(&db, "/v/clip.mp4", &clip);
    let changed: BTreeSet<FileId> = [s_id, c_id].into_iter().collect();

    let out =
        rebuild_partial_clip_groups_incremental(&mut db, AnchorParams::default(), T0, &changed)?;
    assert_eq!(out.groups_cleared, 0, "cold start clears nothing");
    assert_eq!(out.groups_created, 1);
    assert_eq!(members_snapshot(&db), vec![sorted_pair(s_id, c_id)]);
    Ok(())
}

#[test]
fn incremental_excludes_soft_deleted_without_changed_entry() -> Result<()> {
    let mut db = open_in_memory()?;
    let source = source_seq(0x4444, 40);
    let clip = clip_of(&source, 5, 6, 2);
    let s_id = seed_with_tier2(&db, "/v/source.mp4", &source);
    let c_id = seed_with_tier2(&db, "/v/clip.mp4", &clip);
    rebuild_partial_clip_groups(&mut db, AnchorParams::default(), T0)?;
    assert_eq!(members_snapshot(&db), vec![sorted_pair(s_id, c_id)]);

    FilesRepo::new(db.conn()).mark_deleted(c_id, T0 + 1)?;
    let changed: BTreeSet<FileId> = BTreeSet::new();
    rebuild_partial_clip_groups_incremental(&mut db, AnchorParams::default(), T0 + 2, &changed)?;

    assert!(
        members_snapshot(&db).is_empty(),
        "the soft-deleted clip drops out without any `changed` entry",
    );
    Ok(())
}
