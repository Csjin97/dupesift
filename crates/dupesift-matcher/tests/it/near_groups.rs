use crate::common;
use common::{FileSeed, flip_low_bits, fresh_db};
use dupesift_core::Result;
use dupesift_core::types::{Blake3Hash, Codec, FileId, HASH_LEN};
use dupesift_db::Database;
use dupesift_db::repo::{
    DuplicateGroupsRepo, FilesRepo, Fingerprint, FingerprintsRepo, SimilarityEdgesRepo, TrustLevel,
};
use dupesift_fingerprint::format::{self, FORMAT_VERSION};
use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
use dupesift_matcher::cluster::build_clusters;
use dupesift_matcher::exact::rebuild_exact_groups;
use dupesift_matcher::near::{
    LshParams, rebuild_near_duplicate_groups, rebuild_near_duplicate_groups_incremental,
};

const T0: i64 = 1_700_000_000;

fn seed_with_phash(db: &Database, path: &str, phash: u64) -> FileId {
    let id = FileSeed::new(path).insert(db);
    let fp = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash: phash,
    };
    let blob = format::encode_tier1(&fp).expect("encode tier1 envelope");
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id: id,
            tier1_global: blob,
            tier2_temporal: None,
            format_version: u32::from(FORMAT_VERSION),
            created_at: T0,
        })
        .expect("upsert fingerprint");
    id
}

const BASE_A: u64 = 0x0F0F_0F0F_0F0F_0F0F;
const BASE_B: u64 = 0xF0F0_F0F0_F0F0_F0F0;

#[test]
fn resize_and_reencode_variants_land_in_one_very_likely_group() -> Result<()> {
    let mut db = fresh_db();
    let original = seed_with_phash(&db, "/v/original.mp4", BASE_A);
    let resized = seed_with_phash(&db, "/v/resized.mp4", flip_low_bits(BASE_A, 2));
    let reencoded = seed_with_phash(&db, "/v/reencoded.mkv", flip_low_bits(BASE_A, 4));

    let out = rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_eq!(out.groups_created, 1, "one near-duplicate component");
    assert_eq!(out.members_added, 3);
    assert_eq!(out.skipped_uninformative, 0);

    let repo = DuplicateGroupsRepo::new(db.conn());
    let group = repo.get(1)?.expect("the one new group");
    assert_eq!(group.trust_level, TrustLevel::VeryLikely);
    assert_eq!(group.created_at, T0);

    let mut members = repo.list_members(group.id)?;
    members.sort_unstable();
    let mut expected = vec![original, resized, reencoded];
    expected.sort_unstable();
    assert_eq!(members, expected);
    Ok(())
}

#[test]
fn distinct_videos_are_not_grouped() -> Result<()> {
    let mut db = fresh_db();
    seed_with_phash(&db, "/v/a.mp4", BASE_A);
    seed_with_phash(&db, "/v/b.mp4", BASE_B);

    let out = rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_eq!(out.groups_created, 0, "far-apart hashes form no group");
    assert_eq!(out.members_added, 0);
    Ok(())
}

#[test]
fn exact_identical_phash_pair_scores_full() -> Result<()> {
    let mut db = fresh_db();
    let f1 = seed_with_phash(&db, "/v/1.mp4", BASE_A);
    let f2 = seed_with_phash(&db, "/v/2.mp4", BASE_A);

    let out = rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_eq!(out.groups_created, 1);
    assert_eq!(out.edges_added, 1);

    let groups = DuplicateGroupsRepo::new(db.conn());
    let gid = groups.find_exact_group_containing(f1)?;
    assert_eq!(gid, None, "near grouping does not create EXACT rows");

    let group = groups.get(1)?.expect("group");
    let edges = SimilarityEdgesRepo::new(db.conn()).list_for_group(group.id)?;
    assert_eq!(edges.len(), 1);
    assert_eq!(
        edges[0].score_x1000, 1000,
        "distance 0 ⇒ perfect similarity"
    );
    assert_eq!(edges[0].file_a, f1.min(f2));
    assert_eq!(edges[0].file_b, f1.max(f2));
    Ok(())
}

#[test]
fn rebuild_leaves_exact_groups_untouched() -> Result<()> {
    let mut db = fresh_db();
    let digest = Blake3Hash::from_bytes([0xAB; HASH_LEN]);
    let e1 = FileSeed::new("/v/exact1.mp4").hash(digest).insert(&db);
    let e2 = FileSeed::new("/v/exact2.mp4").hash(digest).insert(&db);
    seed_with_phash_for(&db, e1, BASE_A);
    seed_with_phash_for(&db, e2, BASE_A);
    seed_with_phash(&db, "/v/c.mp4", BASE_B);
    seed_with_phash(&db, "/v/d.mp4", flip_low_bits(BASE_B, 3));

    rebuild_exact_groups(&mut db, T0)?;
    let exact_gid = DuplicateGroupsRepo::new(db.conn())
        .find_exact_group_containing(e1)?
        .expect("exact group exists");

    let out = rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_eq!(out.groups_cleared, 0, "first near rebuild clears nothing");

    let repo = DuplicateGroupsRepo::new(db.conn());
    let exact = repo.get(exact_gid)?.expect("exact group survives");
    assert_eq!(exact.trust_level, TrustLevel::Exact);
    let mut exact_members = repo.list_members(exact_gid)?;
    exact_members.sort_unstable();
    let mut expected = vec![e1, e2];
    expected.sort_unstable();
    assert_eq!(exact_members, expected);

    assert_eq!(out.groups_created, 2);
    Ok(())
}

#[test]
fn idempotent_rerun_yields_same_membership() -> Result<()> {
    let mut db = fresh_db();
    seed_with_phash(&db, "/v/a.mp4", BASE_A);
    seed_with_phash(&db, "/v/b.mp4", flip_low_bits(BASE_A, 3));

    let first = rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_eq!(first.groups_cleared, 0);
    assert_eq!(first.groups_created, 1);
    let first_members = members_snapshot(&db);

    let second = rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0 + 100)?;
    assert_eq!(
        second.groups_cleared, 1,
        "second pass clears the prior group"
    );
    assert_eq!(second.groups_created, 1);
    let second_members = members_snapshot(&db);

    assert_eq!(
        first_members, second_members,
        "rebuild is logically idempotent on membership",
    );
    Ok(())
}

#[test]
fn soft_deleted_files_are_excluded() -> Result<()> {
    let mut db = fresh_db();
    let a = seed_with_phash(&db, "/v/a.mp4", BASE_A);
    let b = seed_with_phash(&db, "/v/b.mp4", flip_low_bits(BASE_A, 2));
    let c = seed_with_phash(&db, "/v/c.mp4", flip_low_bits(BASE_A, 4));

    FilesRepo::new(db.conn()).mark_deleted(c, T0 + 1)?;

    let out = rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0 + 2)?;
    assert_eq!(out.members_added, 2, "only the two live files are grouped");

    let repo = DuplicateGroupsRepo::new(db.conn());
    let mut members = repo.list_members(1)?;
    members.sort_unstable();
    let mut expected = vec![a, b];
    expected.sort_unstable();
    assert_eq!(members, expected);
    Ok(())
}

#[test]
fn uninformative_zero_phash_is_never_grouped() -> Result<()> {
    let mut db = fresh_db();
    seed_with_phash(&db, "/v/black1.mp4", 0);
    seed_with_phash(&db, "/v/black2.mp4", 0);

    let out = rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_eq!(
        out.groups_created, 0,
        "flat/black videos must not collapse together"
    );
    assert_eq!(out.skipped_uninformative, 2);
    Ok(())
}

fn seed_with_phash_for(db: &Database, file_id: FileId, phash: u64) {
    let fp = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash: phash,
    };
    let blob = format::encode_tier1(&fp).expect("encode tier1 envelope");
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

fn members_snapshot(db: &Database) -> Vec<Vec<i64>> {
    let repo = DuplicateGroupsRepo::new(db.conn());
    let mut snapshots = Vec::new();
    for gid in 1..=64 {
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

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn distinct_hashes(seed: u64, count: usize) -> Vec<u64> {
    let mut st = seed;
    (0..count).map(|_| splitmix64(&mut st) | 1).collect()
}

fn build_video_scenes(intro: &[u64; 2], body: &[u64; 6], outro: &[u64; 2]) -> Vec<SceneHash> {
    intro
        .iter()
        .chain(body.iter())
        .chain(outro.iter())
        .enumerate()
        .map(|(i, &phash)| SceneHash {
            timestamp_ms: (i as u64 + 1) * 1_000,
            phash,
        })
        .collect()
}

fn seed_with_tier1_and_tier2(
    db: &Database,
    path: &str,
    global_phash: u64,
    crops_t1: Option<[u64; 2]>,
    scenes: Vec<SceneHash>,
    crops_t2: &[[u64; 2]],
) -> FileId {
    let id = FileSeed::new(path).insert(db);
    let t1 = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash,
    };
    let tier1_global =
        format::encode_tier1_with_crops(&t1, crops_t1).expect("encode tier1 with crops");
    let (tier2_temporal, _) =
        format::encode_tier2_with_crops(&Tier2Fingerprint { scenes }, crops_t2)
            .expect("encode tier2 with crops");
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id: id,
            tier1_global,
            tier2_temporal: Some(tier2_temporal),
            format_version: u32::from(FORMAT_VERSION),
            created_at: T0,
        })
        .expect("upsert fingerprint");
    id
}

fn any_group_contains_both(db: &Database, a: FileId, b: FileId) -> bool {
    members_snapshot(db)
        .iter()
        .any(|ms| ms.contains(&a.0) && ms.contains(&b.0))
}

fn any_cluster_contains_both(db: &Database, a: FileId, b: FileId) -> Result<bool> {
    Ok(build_clusters(db)?.iter().any(|c| {
        let ids = c.member_ids();
        ids.contains(&a) && ids.contains(&b)
    }))
}

fn all_very_likely_edges(db: &Database) -> Result<std::collections::BTreeSet<(FileId, FileId)>> {
    Ok(SimilarityEdgesRepo::new(db.conn())
        .list_by_trust(TrustLevel::VeryLikely)?
        .into_iter()
        .map(|e| (e.file_a.min(e.file_b), e.file_a.max(e.file_b)))
        .collect())
}

fn assert_no_overlapping_near_groups(db: &Database) -> Result<()> {
    let mut seen_db = std::collections::BTreeSet::new();
    for members in members_snapshot(db) {
        assert!(
            members.len() >= 2,
            "singleton near group emitted: {members:?}"
        );
        for id in members {
            assert!(
                seen_db.insert(id),
                "file {id} appeared in multiple VERY_LIKELY DB groups: {:?}",
                members_snapshot(db)
            );
        }
    }
    let mut seen_ui = std::collections::BTreeSet::new();
    for cluster in build_clusters(db)? {
        if cluster.representative_trust != TrustLevel::Possible {
            for m in &cluster.members {
                assert!(
                    seen_ui.insert(m.file_id),
                    "file {:?} appeared in multiple transitive UI clusters",
                    m.file_id
                );
            }
        }
    }
    Ok(())
}

#[test]
fn near_transitive_chain_of_three_shared_intro_does_not_merge_unrelated_ends() -> Result<()> {
    let mut db = fresh_db();
    let shared = distinct_hashes(0x1010_0001, 4);
    let intro = [shared[0], shared[1]];
    let outro = [shared[2], shared[3]];
    let body_a: [u64; 6] = distinct_hashes(0x2020_0002, 6).try_into().unwrap();
    let body_c: [u64; 6] = distinct_hashes(0x3030_0003, 6).try_into().unwrap();
    // Bridge B shares 50% of body with A and 50% with C, while A and C share 0% body scenes.
    let body_b = [
        body_a[0], body_a[1], body_a[2], body_c[0], body_c[1], body_c[2],
    ];

    let h_a = 0x5555_5555_5555_5555u64;
    let h_b = h_a ^ 0x001F; // dist 5 from A
    let h_c = h_b ^ (0x0007 << 5); // dist 3 from B (< 5), dist 8 from A (> max_distance 6)

    let a = seed_with_tier1_and_tier2(
        &db,
        "/v/ep_a.mp4",
        h_a,
        None,
        build_video_scenes(&intro, &body_a, &outro),
        &[],
    );
    let b = seed_with_tier1_and_tier2(
        &db,
        "/v/bridge_b.mp4",
        h_b,
        None,
        build_video_scenes(&intro, &body_b, &outro),
        &[],
    );
    let c = seed_with_tier1_and_tier2(
        &db,
        "/v/ep_c.mp4",
        h_c,
        None,
        build_video_scenes(&intro, &body_c, &outro),
        &[],
    );

    rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_no_overlapping_near_groups(&db)?;

    // Bridge B is closer to C (dist 3) than to A (dist 5), so B is assigned only to [B, C],
    // leaving singleton A ungrouped while preserving both direct edges in similarity_edges.
    assert_eq!(members_snapshot(&db), vec![vec![b.0, c.0]]);
    assert!(
        !any_group_contains_both(&db, a, c),
        "A and C fail direct comparison and must not merge via bridge B: {:?}",
        members_snapshot(&db)
    );
    assert!(!any_cluster_contains_both(&db, a, c)?);
    let edges = all_very_likely_edges(&db)?;
    assert!(edges.contains(&(a.min(b), a.max(b))));
    assert!(edges.contains(&(b.min(c), b.max(c))));
    Ok(())
}

#[test]
fn near_transitive_chain_of_four_with_serial_bridges_breaks_false_links() -> Result<()> {
    let mut db = fresh_db();
    let shared = distinct_hashes(0x4040_0001, 4);
    let intro = [shared[0], shared[1]];
    let outro = [shared[2], shared[3]];
    let body_a: [u64; 6] = distinct_hashes(0x4040_0002, 6).try_into().unwrap();
    let body_mid: [u64; 6] = distinct_hashes(0x4040_0003, 6).try_into().unwrap();
    let body_d: [u64; 6] = distinct_hashes(0x4040_0004, 6).try_into().unwrap();
    let body_b = [
        body_a[0],
        body_a[1],
        body_a[2],
        body_mid[0],
        body_mid[1],
        body_mid[2],
    ];
    let body_c = [
        body_mid[0],
        body_mid[1],
        body_mid[2],
        body_d[0],
        body_d[1],
        body_d[2],
    ];

    let h_a = 0x5555_5555_5555_5555u64;
    let h_b = h_a ^ 0x001F;
    let h_c = h_b ^ (0x001F << 5);
    let h_d = h_c ^ (0x001F << 10);

    let a = seed_with_tier1_and_tier2(
        &db,
        "/v/chain_a.mp4",
        h_a,
        None,
        build_video_scenes(&intro, &body_a, &outro),
        &[],
    );
    let b = seed_with_tier1_and_tier2(
        &db,
        "/v/chain_b.mp4",
        h_b,
        None,
        build_video_scenes(&intro, &body_b, &outro),
        &[],
    );
    let c = seed_with_tier1_and_tier2(
        &db,
        "/v/chain_c.mp4",
        h_c,
        None,
        build_video_scenes(&intro, &body_c, &outro),
        &[],
    );
    let d = seed_with_tier1_and_tier2(
        &db,
        "/v/chain_d.mp4",
        h_d,
        None,
        build_video_scenes(&intro, &body_d, &outro),
        &[],
    );

    rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_no_overlapping_near_groups(&db)?;

    // All edge distances tie at 5 and sizes tie at 2: B goes to [A, B] (min other A < C),
    // dropping singleton C from (B, C), so C stays in [C, D].
    assert_eq!(members_snapshot(&db), vec![vec![a.0, b.0], vec![c.0, d.0]]);
    for &(u, v) in &[(a, c), (b, d), (a, d)] {
        assert!(
            !any_group_contains_both(&db, u, v),
            "unverified transitive pair ({u:?}, {v:?}) must not be grouped: {:?}",
            members_snapshot(&db)
        );
        assert!(!any_cluster_contains_both(&db, u, v)?);
    }
    let edges = all_very_likely_edges(&db)?;
    for &(u, v) in &[(a, b), (b, c), (c, d)] {
        assert!(
            edges.contains(&(u.min(v), u.max(v))),
            "direct edge ({u:?}, {v:?}) must remain in similarity_edges"
        );
    }
    Ok(())
}

#[test]
fn near_single_connection_bridge_leaf_does_not_contaminate_true_duplicate_clique() -> Result<()> {
    // Models the Dennis Jennings same-background FP: a 4-copy clique of video A has a single
    // crop bridge edge from A4 to unrelated video X (same background). A4 stays in the stronger
    // A1..A4 clique (smaller distance + larger size); singleton X is excluded from groups while
    // the direct (A4, X) edge remains recorded in similarity_edges.
    let mut db = fresh_db();
    let shared = distinct_hashes(0x5050_0001, 4);
    let intro = [shared[0], shared[1]];
    let outro = [shared[2], shared[3]];
    let body_a: [u64; 6] = distinct_hashes(0x5050_0002, 6).try_into().unwrap();
    let body_x: [u64; 6] = distinct_hashes(0x5050_0003, 6).try_into().unwrap();

    let h_a = 0x5555_5555_5555_5555u64;
    let h_x = !h_a; // Hamming distance 64 from A1..A4

    let scenes_a = build_video_scenes(&intro, &body_a, &outro);
    let scenes_x = build_video_scenes(&intro, &body_x, &outro);
    let crops_a4: Vec<[u64; 2]> = scenes_x.iter().map(|s| [s.phash, 0]).collect();

    let a1 = seed_with_tier1_and_tier2(&db, "/v/a1.mp4", h_a, None, scenes_a.clone(), &[]);
    let a2 = seed_with_tier1_and_tier2(&db, "/v/a2.mp4", h_a ^ 1, None, scenes_a.clone(), &[]);
    let a3 = seed_with_tier1_and_tier2(&db, "/v/a3.mp4", h_a ^ 2, None, scenes_a.clone(), &[]);
    let a4 = seed_with_tier1_and_tier2(
        &db,
        "/v/a4_crop.mp4",
        h_a ^ 3,
        Some([h_x ^ 0x001F, 0]), // crop dist 5 to X (> dist 1 to A2/A3)
        scenes_a,
        &crops_a4,
    );
    let x = seed_with_tier1_and_tier2(&db, "/v/part_b_same_bg.mp4", h_x, None, scenes_x, &[]);

    rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_no_overlapping_near_groups(&db)?;

    let groups = members_snapshot(&db);
    assert_eq!(
        groups,
        vec![vec![a1.0, a2.0, a3.0, a4.0]],
        "true duplicate clique A1..A4 must remain intact and singleton X excluded: {groups:?}"
    );
    for &member in &[a1, a2, a3, a4] {
        assert!(!any_cluster_contains_both(&db, member, x)?);
    }
    let edges = all_very_likely_edges(&db)?;
    assert!(
        edges.contains(&(a4.min(x), a4.max(x))),
        "direct bridge edge (A4, X) must remain in similarity_edges"
    );
    Ok(())
}

#[test]
fn near_parallel_multiple_bridges_do_not_merge_unrelated_ends() -> Result<()> {
    // Diamond with TWO parallel bridges B1, B2 (even connected to each other) between unrelated
    // videos A and C: B1 and B2 are closer to C (dist 4) than to A (dist 6), so both bridges are
    // assigned solely to [B1, B2, C], excluding singleton A while retaining all 5 direct edges.
    let mut db = fresh_db();
    let shared = distinct_hashes(0x6060_0001, 4);
    let intro = [shared[0], shared[1]];
    let outro = [shared[2], shared[3]];
    let body_a: [u64; 6] = distinct_hashes(0x6060_0002, 6).try_into().unwrap();
    let body_c: [u64; 6] = distinct_hashes(0x6060_0003, 6).try_into().unwrap();
    let body_bridge = [
        body_a[0], body_a[1], body_a[2], body_c[0], body_c[1], body_c[2],
    ];

    let h_a = 0x5555_5555_5555_5555u64;
    let h_c = h_a ^ 0x03FF; // 10 bits flipped (0..10), dist 10 from A (> 6)
    let h_b1 = h_a ^ 0x003F; // bits 0..6: dist 6 from A, dist 4 from C
    let h_b2 = h_a ^ 0x007E; // bits 1..7: dist 6 from A, dist 4 from C, dist 2 from B1

    let a = seed_with_tier1_and_tier2(
        &db,
        "/v/diamond_a.mp4",
        h_a,
        None,
        build_video_scenes(&intro, &body_a, &outro),
        &[],
    );
    let b1 = seed_with_tier1_and_tier2(
        &db,
        "/v/diamond_b1.mp4",
        h_b1,
        None,
        build_video_scenes(&intro, &body_bridge, &outro),
        &[],
    );
    let b2 = seed_with_tier1_and_tier2(
        &db,
        "/v/diamond_b2.mp4",
        h_b2,
        None,
        build_video_scenes(&intro, &body_bridge, &outro),
        &[],
    );
    let c = seed_with_tier1_and_tier2(
        &db,
        "/v/diamond_c.mp4",
        h_c,
        None,
        build_video_scenes(&intro, &body_c, &outro),
        &[],
    );

    rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_no_overlapping_near_groups(&db)?;

    assert_eq!(members_snapshot(&db), vec![vec![b1.0, b2.0, c.0]]);
    assert!(
        !any_group_contains_both(&db, a, c),
        "A and C must not merge through parallel bridges B1/B2: {:?}",
        members_snapshot(&db)
    );
    assert!(!any_cluster_contains_both(&db, a, c)?);
    let edges = all_very_likely_edges(&db)?;
    for &(u, v) in &[(a, b1), (a, b2), (b1, b2), (b1, c), (b2, c)] {
        assert!(
            edges.contains(&(u.min(v), u.max(v))),
            "direct edge ({u:?}, {v:?}) must remain in similarity_edges"
        );
    }
    Ok(())
}

#[test]
fn near_incremental_after_mutating_one_end_of_split_bridge_preserves_other_pair() -> Result<()> {
    let mut db = fresh_db();
    let shared = distinct_hashes(0x7070_0001, 4);
    let intro = [shared[0], shared[1]];
    let outro = [shared[2], shared[3]];
    let body_a: [u64; 6] = distinct_hashes(0x7070_0002, 6).try_into().unwrap();
    let body_c: [u64; 6] = distinct_hashes(0x7070_0003, 6).try_into().unwrap();
    let body_b = [
        body_a[0], body_a[1], body_a[2], body_c[0], body_c[1], body_c[2],
    ];

    let h_a = 0x5555_5555_5555_5555u64;
    let h_b = h_a ^ 0x001F;
    let h_c = h_b ^ (0x001F << 5);

    let a = seed_with_tier1_and_tier2(
        &db,
        "/v/inc_a.mp4",
        h_a,
        None,
        build_video_scenes(&intro, &body_a, &outro),
        &[],
    );
    let b = seed_with_tier1_and_tier2(
        &db,
        "/v/inc_b.mp4",
        h_b,
        None,
        build_video_scenes(&intro, &body_b, &outro),
        &[],
    );
    let c = seed_with_tier1_and_tier2(
        &db,
        "/v/inc_c.mp4",
        h_c,
        None,
        build_video_scenes(&intro, &body_c, &outro),
        &[],
    );

    rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_no_overlapping_near_groups(&db)?;
    // Initially B goes to [A, B] (equal dist 5, min other A < C); (B, C) stays in similarity_edges.
    assert_eq!(members_snapshot(&db), vec![vec![a.0, b.0]]);
    assert!(!any_group_contains_both(&db, a, c));

    // Mutate A to an unrelated hash so (A, B) disappears; incremental rebuild must recover
    // [B, C] from the preserved direct edge (B, C) in similarity_edges.
    seed_with_phash_for(&db, a, !h_a);
    let changed: std::collections::BTreeSet<FileId> = [a].into_iter().collect();
    rebuild_near_duplicate_groups_incremental(&mut db, LshParams::default(), T0 + 1, &changed)?;
    assert_no_overlapping_near_groups(&db)?;

    assert_eq!(
        members_snapshot(&db),
        vec![vec![b.0, c.0]],
        "mutating A in a split A-B / B-C bridge must recover (B, C) from similarity_edges"
    );
    Ok(())
}

#[test]
fn near_incremental_after_deleting_a_regroups_b_and_c_without_redecode() -> Result<()> {
    let mut db = fresh_db();
    let shared = distinct_hashes(0x8080_0001, 4);
    let intro = [shared[0], shared[1]];
    let outro = [shared[2], shared[3]];
    let body_a: [u64; 6] = distinct_hashes(0x8080_0002, 6).try_into().unwrap();
    let body_c: [u64; 6] = distinct_hashes(0x8080_0003, 6).try_into().unwrap();
    let body_b = [
        body_a[0], body_a[1], body_a[2], body_c[0], body_c[1], body_c[2],
    ];

    let h_a = 0x5555_5555_5555_5555u64;
    let h_b = h_a ^ 0x001F; // dist 5 from A
    let h_c = h_b ^ (0x001F << 5); // dist 5 from B, dist 10 from A

    let a = seed_with_tier1_and_tier2(
        &db,
        "/v/del_a.mp4",
        h_a,
        None,
        build_video_scenes(&intro, &body_a, &outro),
        &[],
    );
    let b = seed_with_tier1_and_tier2(
        &db,
        "/v/del_b.mp4",
        h_b,
        None,
        build_video_scenes(&intro, &body_b, &outro),
        &[],
    );
    let c = seed_with_tier1_and_tier2(
        &db,
        "/v/del_c.mp4",
        h_c,
        None,
        build_video_scenes(&intro, &body_c, &outro),
        &[],
    );

    rebuild_near_duplicate_groups(&mut db, LshParams::default(), T0)?;
    assert_no_overlapping_near_groups(&db)?;
    assert_eq!(members_snapshot(&db), vec![vec![a.0, b.0]]);

    // Soft-delete A (no re-decode); incremental matching must recover [B, C] using stored
    // similarity_edges / fingerprints and keep B in a single cluster.
    FilesRepo::new(db.conn()).mark_deleted(a, T0 + 1)?;
    rebuild_near_duplicate_groups_incremental(
        &mut db,
        LshParams::default(),
        T0 + 2,
        &std::collections::BTreeSet::new(),
    )?;
    assert_no_overlapping_near_groups(&db)?;
    assert_eq!(members_snapshot(&db), vec![vec![b.0, c.0]]);
    let clusters = build_clusters(&db)?;
    assert_eq!(clusters.len(), 1);
    assert_eq!(clusters[0].member_ids(), vec![b, c]);
    Ok(())
}
