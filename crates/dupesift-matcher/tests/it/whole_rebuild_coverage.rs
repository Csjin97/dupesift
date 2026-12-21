use crate::common;
use common::splitmix64;
use std::collections::BTreeSet;

use dupesift_core::Result;
use dupesift_core::types::{FileId, NormalizedPath};
use dupesift_db::repo::{
    DuplicateGroupsRepo, FilesRepo, Fingerprint, FingerprintsRepo, NewFile, TrustLevel,
    WholeIndexRepo,
};
use dupesift_db::{Database, open_file, open_in_memory};
use dupesift_fingerprint::format::{FORMAT_VERSION, encode_tier2};
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
use dupesift_matcher::whole::{WholeFileParams, rebuild_whole_file_groups_incremental};

const T0: i64 = 1_700_000_000;
const GRID_MS: u64 = dupesift_core::SPARSE_GRID_INTERVAL_MS;

/// 읽을 수 없는 지문이 있으면 증분 패스는 실패하고 기존 묶음을 그대로 둔다. 지문을 고친 뒤 다시 돌리면 같은
/// 묶음이 나온다(후보 색인을 저장하지 않으므로 따로 복구할 색인이 없다).
#[test]
fn unreadable_fingerprint_fails_the_pass_and_keeps_groups() -> Result<()> {
    let mut db = open_in_memory()?;
    let (a_fp, b_fp) = reencode_pair(0x5EED_CAFE, 120);
    let a = seed_file_with_tier2(&db, "/v/recovery-a.mp4", Some(&a_fp))?;
    let b = seed_file_with_tier2(&db, "/v/recovery-b.mp4", Some(&b_fp))?;
    let params = WholeFileParams::default();
    rebuild_whole_file_groups_incremental(&mut db, params, T0, &BTreeSet::new())?;
    let before = groups_at(&db, TrustLevel::VeryLikely);
    assert!(!before.is_empty());
    db.conn()
        .execute(
            "UPDATE fingerprints SET tier2_temporal = x'00' WHERE file_id = ?1",
            [b.0],
        )
        .expect("corrupt source");
    assert!(
        rebuild_whole_file_groups_incremental(&mut db, params, T0 + 1, &BTreeSet::from([a]))
            .is_err()
    );
    assert_eq!(groups_at(&db, TrustLevel::VeryLikely), before);
    set_tier2(&db, b, &b_fp)?;
    rebuild_whole_file_groups_incremental(&mut db, params, T0 + 2, &BTreeSet::from([a]))?;
    assert_eq!(groups_at(&db, TrustLevel::VeryLikely), before);
    Ok(())
}

fn reencode_pair(seed: u64, n: usize) -> (Tier2Fingerprint, Tier2Fingerprint) {
    let mut st = seed;
    let a: Vec<SceneHash> = (0..n)
        .map(|i| SceneHash {
            timestamp_ms: i as u64 * GRID_MS,
            phash: splitmix64(&mut st) | 1,
        })
        .collect();
    let b: Vec<SceneHash> = a
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let ph = if i % 4 == 0 {
                s.phash ^ 0b110
            } else {
                splitmix64(&mut st) | 1
            };
            SceneHash {
                timestamp_ms: s.timestamp_ms + GRID_MS,
                phash: ph,
            }
        })
        .collect();
    (
        Tier2Fingerprint { scenes: a },
        Tier2Fingerprint { scenes: b },
    )
}

/// 파일 행과 (선택적으로) tier2 지문을 함께 심는다.
///
/// 공용 `FileSeed`와 달리 크기·시각을 `Default`(0)로 두는 것이 이 테스트의 전제라
/// 빌더로 옮기지 않았다. 이름으로 역할을 구분한다.
fn seed_file_with_tier2(
    db: &Database,
    path: &str,
    tier2: Option<&Tier2Fingerprint>,
) -> Result<FileId> {
    let id = FilesRepo::new(db.conn()).insert(&NewFile {
        path: NormalizedPath::new(path),
        ..Default::default()
    })?;
    if let Some(tier2) = tier2 {
        FingerprintsRepo::new(db.conn()).upsert(&Fingerprint {
            file_id: id,
            tier1_global: vec![0],
            tier2_temporal: Some(encode_tier2(tier2)?),
            format_version: u32::from(FORMAT_VERSION),
            created_at: T0,
        })?;
    }
    Ok(id)
}

fn set_tier2(db: &Database, file_id: FileId, tier2: &Tier2Fingerprint) -> Result<()> {
    FingerprintsRepo::new(db.conn()).upsert(&Fingerprint {
        file_id,
        tier1_global: vec![0],
        tier2_temporal: Some(encode_tier2(tier2)?),
        format_version: u32::from(FORMAT_VERSION),
        created_at: T0,
    })
}

fn seed_group(db: &Database, trust: TrustLevel, members: &[FileId]) -> Result<i64> {
    let repo = DuplicateGroupsRepo::new(db.conn());
    let gid = repo.create(trust, T0)?;
    for &m in members {
        repo.add_member(gid, m)?;
    }
    Ok(gid)
}

fn groups_at(db: &Database, trust: TrustLevel) -> Vec<(Vec<i64>, bool)> {
    let repo = DuplicateGroupsRepo::new(db.conn());
    let mut out: Vec<(Vec<i64>, bool)> = repo
        .list_all()
        .expect("list groups")
        .into_iter()
        .filter(|g| g.trust_level == trust)
        .map(|g| {
            let mut members: Vec<i64> = repo
                .list_members(g.id)
                .expect("members")
                .into_iter()
                .map(|f| f.0)
                .collect();
            members.sort_unstable();
            (members, g.non_transitive)
        })
        .collect();
    out.sort();
    out
}

#[test]
fn pair_bridged_across_exact_and_near_groups_is_not_re_emitted() -> Result<()> {
    let mut db = open_in_memory()?;
    let (fa, fb) = reencode_pair(0xB21D_6E00, 400);
    let a = seed_file_with_tier2(&db, "/v/bridged_a.mp4", Some(&fa))?;
    let b = seed_file_with_tier2(&db, "/v/bridged_b.mp4", Some(&fb))?;
    let c = seed_file_with_tier2(&db, "/v/bridged_c.mp4", None)?;
    let initial = rebuild_whole_file_groups_incremental(
        &mut db,
        WholeFileParams::default(),
        T0,
        &BTreeSet::new(),
    )?;
    assert_eq!(initial.groups_created, 1);
    seed_group(&db, TrustLevel::Exact, &[a, c])?;
    seed_group(&db, TrustLevel::VeryLikely, &[b, c])?;

    let outcome = rebuild_whole_file_groups_incremental(
        &mut db,
        WholeFileParams::default(),
        T0 + 1,
        &BTreeSet::from([c]),
    )?;

    assert_eq!(
        outcome.groups_created, 0,
        "a pair already inside one transitive component must not be re-emitted"
    );
    let mut pre_existing = [b.0, c.0];
    pre_existing.sort_unstable();
    assert_eq!(
        groups_at(&db, TrustLevel::VeryLikely),
        vec![(pre_existing.to_vec(), false)],
        "the pre-existing transitive VERY_LIKELY group must be the only one left"
    );
    Ok(())
}

#[test]
fn possible_only_coverage_still_emits_the_whole_file_group() -> Result<()> {
    let mut db = open_in_memory()?;
    let (fa, fb) = reencode_pair(0x5EED_CAFE, 400);
    let a = seed_file_with_tier2(&db, "/v/possible_a.mp4", Some(&fa))?;
    let b = seed_file_with_tier2(&db, "/v/possible_b.mp4", Some(&fb))?;
    seed_group(&db, TrustLevel::Possible, &[a, b])?;

    let outcome = rebuild_whole_file_groups_incremental(
        &mut db,
        WholeFileParams::default(),
        T0,
        &BTreeSet::new(),
    )?;

    assert_eq!(
        outcome.groups_created, 1,
        "POSSIBLE-only coverage must not suppress the promotion"
    );
    let mut pair = [a.0, b.0];
    pair.sort_unstable();
    assert_eq!(
        groups_at(&db, TrustLevel::VeryLikely),
        vec![(pair.to_vec(), true)],
        "the pair must surface as the non_transitive VERY_LIKELY card"
    );
    Ok(())
}

#[test]
fn incremental_rebuild_adds_updates_and_removes_only_changed_pairs() -> Result<()> {
    let mut db = open_in_memory()?;
    let params = WholeFileParams::default();
    let (fa, fb) = reencode_pair(0x1AC0_0001, 120);
    seed_file_with_tier2(&db, "/v/incremental_a.mp4", Some(&fa))?;

    rebuild_whole_file_groups_incremental(&mut db, params, T0, &BTreeSet::new())?;
    assert_eq!(WholeIndexRepo::new(db.conn()).file_count()?, 1);

    let b = seed_file_with_tier2(&db, "/v/incremental_b.mp4", Some(&fb))?;
    let changed = BTreeSet::from([b]);
    let added = rebuild_whole_file_groups_incremental(&mut db, params, T0 + 1, &changed)?;
    assert_eq!(added.groups_created, 1);
    assert_eq!(groups_at(&db, TrustLevel::VeryLikely).len(), 1);

    let (unrelated, _) = reencode_pair(0x1AC0_0002, 120);
    set_tier2(&db, b, &unrelated)?;
    let updated = rebuild_whole_file_groups_incremental(&mut db, params, T0 + 2, &changed)?;
    assert_eq!(updated.groups_cleared, 1);
    assert!(groups_at(&db, TrustLevel::VeryLikely).is_empty());

    FilesRepo::new(db.conn()).mark_deleted(b, T0 + 3)?;
    rebuild_whole_file_groups_incremental(&mut db, params, T0 + 3, &changed)?;
    assert_eq!(WholeIndexRepo::new(db.conn()).file_count()?, 1);
    Ok(())
}

/// 예산을 넘는 긴 파일은 장면 일부만 표본 키로 쓰지만, 나중에 들어온 재인코딩본과 증분으로 맞는다.
#[test]
fn oversized_file_is_indexed_by_sampled_scenes_and_still_matches_incrementally() -> Result<()> {
    let mut db = open_in_memory()?;
    let params = WholeFileParams::default();
    let (fa, fb) = reencode_pair(0xFA11_BACC, 1200);
    seed_file_with_tier2(&db, "/v/long_a.mp4", Some(&fa))?;

    rebuild_whole_file_groups_incremental(&mut db, params, T0, &BTreeSet::new())?;

    let b = seed_file_with_tier2(&db, "/v/long_b.mp4", Some(&fb))?;
    let outcome =
        rebuild_whole_file_groups_incremental(&mut db, params, T0 + 1, &BTreeSet::from([b]))?;
    assert_eq!(outcome.groups_created, 1);
    Ok(())
}

#[test]
fn incremental_matches_after_database_reopen() -> Result<()> {
    let dir = tempfile::tempdir().expect("임시 디렉터리");
    let path = dir.path().join("whole-restart.db");
    let params = WholeFileParams::default();
    let (fa, fb) = reencode_pair(0xD00A_B1E0, 120);
    {
        let mut db = open_file(&path)?;
        seed_file_with_tier2(&db, "/v/restart_a.mp4", Some(&fa))?;
        rebuild_whole_file_groups_incremental(&mut db, params, T0, &BTreeSet::new())?;
        assert!(WholeIndexRepo::new(db.conn()).has_files()?);
    }

    let mut db = open_file(&path)?;
    let b = seed_file_with_tier2(&db, "/v/restart_b.mp4", Some(&fb))?;
    let outcome =
        rebuild_whole_file_groups_incremental(&mut db, params, T0 + 1, &BTreeSet::from([b]))?;
    assert_eq!(outcome.groups_created, 1);
    assert_eq!(groups_at(&db, TrustLevel::VeryLikely).len(), 1);
    Ok(())
}

/// 증분 결과 쓰기가 도중에 실패하면 그 패스는 통째로 되돌려지고, 같은 변경 집합으로 다시 돌리면 한 번에
/// 성공한 실행과 묶음 결과가 같다.
#[test]
fn incremental_index_failure_recovers_on_retry() -> Result<()> {
    let params = WholeFileParams::default();
    let seed = |db: &mut Database| -> Result<Vec<FileId>> {
        let (base, _) = reencode_pair(0xC4A0_0000, 60);
        seed_file_with_tier2(db, "/v/chunk-base.mp4", Some(&base))?;
        rebuild_whole_file_groups_incremental(db, params, T0, &BTreeSet::new())?;
        let mut ids = Vec::new();
        for i in 0..20u64 {
            let (a, b) = reencode_pair(0xC4A0_0100 + i, 60);
            ids.push(seed_file_with_tier2(
                db,
                &format!("/v/chunk-{i}-a.mp4"),
                Some(&a),
            )?);
            ids.push(seed_file_with_tier2(
                db,
                &format!("/v/chunk-{i}-b.mp4"),
                Some(&b),
            )?);
        }
        Ok(ids)
    };

    let mut clean = open_in_memory()?;
    let ids = seed(&mut clean)?;
    let changed: BTreeSet<FileId> = ids.iter().copied().collect();
    rebuild_whole_file_groups_incremental(&mut clean, params, T0 + 1, &changed)?;
    let expected = groups_at(&clean, TrustLevel::VeryLikely);
    assert_eq!(expected.len(), 20);

    let mut db = open_in_memory()?;
    assert_eq!(seed(&mut db)?, ids);
    // 변경 파일 40개 중 35번째의 파일 행 쓰기를 실패시킨다.
    let failing = ids[34];
    db.conn()
        .execute_batch(&format!(
            "CREATE TRIGGER fail_chunk BEFORE INSERT ON whole_index_files \
             WHEN NEW.file_id = {} BEGIN SELECT RAISE(ABORT, 'injected'); END;",
            failing.0
        ))
        .expect("trigger");
    assert!(rebuild_whole_file_groups_incremental(&mut db, params, T0 + 1, &changed).is_err());
    assert_eq!(
        WholeIndexRepo::new(db.conn()).file_count()?,
        1,
        "실패한 패스는 되돌려진다"
    );
    assert!(groups_at(&db, TrustLevel::VeryLikely).is_empty());

    db.conn()
        .execute_batch("DROP TRIGGER fail_chunk;")
        .expect("drop trigger");
    rebuild_whole_file_groups_incremental(&mut db, params, T0 + 2, &changed)?;
    assert_eq!(groups_at(&db, TrustLevel::VeryLikely), expected);
    assert_eq!(WholeIndexRepo::new(db.conn()).file_count()?, 41);
    Ok(())
}
