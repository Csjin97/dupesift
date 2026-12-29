use dupesift_core::types::{FileId, NormalizedPath};
use dupesift_db::open_in_memory;
use dupesift_db::repo::{FilesRepo, NewFile, ReviewDecision, ReviewDecisionsRepo, ReviewPair};

fn seed(db: &dupesift_db::Database, name: &str) -> FileId {
    FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(format!("/synthetic/{name}.mp4")),
            size_bytes: 1_000,
            mtime_ns: 7,
            first_seen_at: 1,
            last_seen_at: 1,
            ..Default::default()
        })
        .expect("insert file")
}

fn preserved_pair() -> dupesift_db::repo::StagingReviewDecision {
    dupesift_db::repo::StagingReviewDecision {
        path_a: "/synthetic/file_a.mp4".to_owned(),
        path_b: "/synthetic/file_b.mp4".to_owned(),
        decision: ReviewDecision::Hold,
        a_size_bytes: 1_000,
        a_mtime_ns: 7,
        b_size_bytes: 1_000,
        b_mtime_ns: 7,
        a_hash: None,
        b_hash: None,
        decided_at: 10,
        status: "pending".to_owned(),
        applied_at: None,
    }
}

#[test]
fn preserved_staging_verification_checks_normalized_reversed_payload_and_promotion() {
    let db = open_in_memory().unwrap();
    seed(&db, "file_a");
    seed(&db, "file_b");
    let repo = ReviewDecisionsRepo::new(db.conn());
    let mut entry = preserved_pair();
    std::mem::swap(&mut entry.path_a, &mut entry.path_b);
    assert!(!repo.contains_preserved_staging(&[entry.clone()]).unwrap());
    repo.insert_staging(&[entry.clone()]).unwrap();
    assert!(
        repo.contains_preserved_staging(std::slice::from_ref(&entry))
            .unwrap()
    );
    assert_eq!(repo.promote_pending_staging(20).unwrap(), 1);
    assert!(
        repo.contains_preserved_staging(std::slice::from_ref(&entry))
            .unwrap()
    );
    for field in ["decision", "hash", "size", "time", "invalidated"] {
        let mut different = entry.clone();
        match field {
            "decision" => different.decision = ReviewDecision::NotDuplicate,
            "hash" => different.a_hash = Some(vec![1; 32]),
            "size" => different.a_size_bytes += 1,
            "time" => different.decided_at += 1,
            _ => different.status = "invalidated".to_owned(),
        }
        assert!(
            !repo.contains_preserved_staging(&[different]).unwrap(),
            "{field}"
        );
    }
}

#[test]
fn preserved_pending_staging_does_not_match_invalidated_target_row() {
    let db = open_in_memory().unwrap();
    seed(&db, "file_a");
    seed(&db, "file_b");
    let repo = ReviewDecisionsRepo::new(db.conn());
    let entry = preserved_pair();
    repo.insert_staging(std::slice::from_ref(&entry)).unwrap();
    assert!(
        repo.contains_preserved_staging(std::slice::from_ref(&entry))
            .unwrap()
    );
    db.conn()
        .execute(
            "UPDATE staging_review_decisions SET status = 'invalidated'",
            [],
        )
        .unwrap();
    assert!(!repo.contains_preserved_staging(&[entry]).unwrap());
}

#[test]
fn list_valid_among_returns_only_pairs_inside_the_set() {
    let db = open_in_memory().unwrap();
    let (a, b, c, d) = (
        seed(&db, "file_a"),
        seed(&db, "file_b"),
        seed(&db, "file_c"),
        seed(&db, "file_d"),
    );
    let repo = ReviewDecisionsRepo::new(db.conn());
    repo.set_for_files(&[a, b], ReviewDecision::Hold, 1)
        .unwrap();
    repo.set_for_files(&[c, d], ReviewDecision::KeepBoth, 1)
        .unwrap();
    repo.set_for_files(&[a, c], ReviewDecision::NotDuplicate, 1)
        .unwrap();
    assert_eq!(
        repo.list_valid_among(&[c, b, a]).unwrap(),
        vec![
            ReviewPair {
                a,
                b,
                decision: ReviewDecision::Hold
            },
            ReviewPair {
                a,
                b: c,
                decision: ReviewDecision::NotDuplicate
            },
        ]
    );
    // 판단 뒤 파일이 바뀌면 그 판단은 유효하지 않아 돌려주지 않는다.
    db.conn()
        .execute("UPDATE files SET size_bytes = 2000 WHERE id = ?1", [d.0])
        .unwrap();
    assert!(repo.list_valid_among(&[c, d]).unwrap().is_empty());
    assert!(repo.list_valid_among(&[a]).unwrap().is_empty());
}

#[test]
fn restored_staging_never_overwrites_current_decision() {
    let db = open_in_memory().unwrap();
    let (a, b) = (seed(&db, "file_a"), seed(&db, "file_b"));
    let repo = ReviewDecisionsRepo::new(db.conn());
    repo.set_for_files(&[a, b], ReviewDecision::KeepBoth, 100)
        .unwrap();
    repo.insert_staging(&[preserved_pair()]).unwrap();
    repo.promote_pending_staging(200).unwrap();
    assert_eq!(
        repo.list_valid().unwrap()[0].decision,
        ReviewDecision::KeepBoth
    );
}

#[test]
fn staging_promotion_rolls_back_if_completion_marker_fails() {
    let db = open_in_memory().unwrap();
    seed(&db, "file_a");
    seed(&db, "file_b");
    let repo = ReviewDecisionsRepo::new(db.conn());
    repo.insert_staging(&[preserved_pair()]).unwrap();
    db.conn().execute_batch("CREATE TRIGGER reject_stage_marker BEFORE UPDATE ON staging_review_decisions WHEN NEW.status = 'applied' BEGIN SELECT RAISE(ABORT, 'synthetic marker failure'); END;").unwrap();
    assert!(repo.promote_pending_staging(200).is_err());
    let path = NormalizedPath::new("/synthetic/file_b.mp4");
    assert!(repo.restore_staging_for_path(&path, 200).is_err());
    assert!(
        repo.list_valid().unwrap().is_empty(),
        "적용 표시 실패 시 판단도 함께 롤백한다"
    );
    assert_eq!(repo.list_pending_staging().unwrap().len(), 1);
    db.conn()
        .execute_batch("DROP TRIGGER reject_stage_marker")
        .unwrap();
    assert_eq!(repo.restore_staging_for_path(&path, 201).unwrap(), 1);
}

#[test]
fn per_file_restore_preserves_decision_time_and_leaves_hash_mismatch_pending() {
    let db = open_in_memory().unwrap();
    let a = seed(&db, "file_a");
    let b = seed(&db, "file_b");
    seed(&db, "file_c");
    let repo = ReviewDecisionsRepo::new(db.conn());
    let mut mismatch = preserved_pair();
    mismatch.path_b = "/synthetic/file_c.mp4".into();
    mismatch.b_hash = Some(vec![3; 32]);
    repo.insert_staging(&[preserved_pair(), mismatch]).unwrap();
    assert_eq!(
        repo.restore_staging_for_path(&NormalizedPath::new("/synthetic/file_a.mp4"), 200)
            .unwrap(),
        1
    );
    assert_eq!(
        repo.list_valid().unwrap(),
        vec![ReviewPair {
            a,
            b,
            decision: ReviewDecision::Hold
        }]
    );
    assert_eq!(
        repo.list_pending_staging().unwrap()[0].path_b,
        NormalizedPath::new("/synthetic/file_c.mp4").compare_key()
    );
    let decided_at: i64 = db
        .conn()
        .query_row("SELECT decided_at FROM review_decisions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(decided_at, 10);
}

#[test]
fn per_file_restore_only_applies_touching_pairs_and_full_restore_drains_the_rest() {
    let db = open_in_memory().unwrap();
    for name in ["file_a", "file_b", "file_c", "file_d"] {
        seed(&db, name);
    }
    let repo = ReviewDecisionsRepo::new(db.conn());
    let other = dupesift_db::repo::StagingReviewDecision {
        path_a: "/synthetic/file_c.mp4".into(),
        path_b: "/synthetic/file_d.mp4".into(),
        ..preserved_pair()
    };
    repo.insert_staging(&[preserved_pair(), other]).unwrap();
    assert_eq!(
        repo.restore_staging_for_path(&NormalizedPath::new("/synthetic/file_b.mp4"), 20)
            .unwrap(),
        1
    );
    let pending = repo.list_pending_staging().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].path_a,
        NormalizedPath::new("/synthetic/file_c.mp4").compare_key()
    );
    assert_eq!(repo.promote_pending_staging(21).unwrap(), 1);
    assert_eq!(repo.list_valid().unwrap().len(), 2);
}

#[test]
fn cleared_staging_cannot_be_reactivated_by_reimport() {
    let db = open_in_memory().unwrap();
    let (a, b) = (seed(&db, "file_a"), seed(&db, "file_b"));
    let repo = ReviewDecisionsRepo::new(db.conn());
    repo.insert_staging(&[preserved_pair()]).unwrap();
    repo.clear_for_files(&[a, b]).unwrap();
    repo.insert_staging(&[preserved_pair()]).unwrap();
    repo.promote_pending_staging(200).unwrap();
    assert!(
        repo.list_valid().unwrap().is_empty(),
        "해제한 옛 판단을 다시 살리지 않는다"
    );
}

#[cfg(windows)]
#[test]
fn staging_uses_windows_path_compare_keys() {
    let db = open_in_memory().unwrap();
    seed(&db, "file_a");
    seed(&db, "file_b");
    let repo = ReviewDecisionsRepo::new(db.conn());
    let mut entry = preserved_pair();
    entry.path_a = entry.path_a.to_uppercase();
    entry.path_b = entry.path_b.to_uppercase();
    repo.insert_staging(&[entry]).unwrap();
    assert_eq!(repo.promote_pending_staging(200).unwrap(), 1);
}

#[test]
fn decisions_cover_every_pair_and_can_be_replaced_or_cleared() {
    let db = open_in_memory().expect("db");
    let (a, b, c) = (seed(&db, "a"), seed(&db, "b"), seed(&db, "c"));
    let repo = ReviewDecisionsRepo::new(db.conn());

    assert_eq!(
        repo.set_for_files(&[c, a, b], ReviewDecision::KeepBoth, 10)
            .unwrap(),
        3
    );
    assert_eq!(repo.list_valid().unwrap().len(), 3);

    repo.set_for_files(&[a, b], ReviewDecision::NotDuplicate, 11)
        .unwrap();
    let pairs = repo.list_valid().unwrap();
    assert!(pairs.contains(&ReviewPair {
        a,
        b,
        decision: ReviewDecision::NotDuplicate
    }));
    assert!(pairs.contains(&ReviewPair {
        a,
        b: c,
        decision: ReviewDecision::KeepBoth
    }));

    assert_eq!(repo.clear_for_files(&[a, b, c]).unwrap(), 3);
    assert!(repo.list_valid().unwrap().is_empty());
}

#[test]
fn a_changed_or_removed_file_invalidates_its_decisions() {
    let db = open_in_memory().expect("db");
    let (a, b, c) = (seed(&db, "a"), seed(&db, "b"), seed(&db, "c"));
    let repo = ReviewDecisionsRepo::new(db.conn());
    repo.set_for_files(&[a, b, c], ReviewDecision::Hold, 10)
        .unwrap();

    // 파일 내용이 바뀌면(크기·mtime) 그 파일이 낀 판단은 다시 미검토다.
    db.conn()
        .execute("UPDATE files SET size_bytes = 2000 WHERE id = ?1", [a.0])
        .unwrap();
    assert_eq!(
        repo.list_valid().unwrap(),
        vec![ReviewPair {
            a: b,
            b: c,
            decision: ReviewDecision::Hold
        }]
    );

    // 삭제 표시된 파일의 판단도 쓰지 않는다.
    FilesRepo::new(db.conn()).mark_deleted(b, 20).unwrap();
    assert!(repo.list_valid().unwrap().is_empty());

    // 파일 행이 지워지면 판단 행도 함께 지워진다.
    db.conn()
        .execute("DELETE FROM files WHERE id = ?1", [c.0])
        .unwrap();
    let left: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM review_decisions WHERE file_a = ?1 OR file_b = ?1",
            [c.0],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}

#[test]
fn unknown_files_are_skipped_and_decisions_round_trip() {
    let db = open_in_memory().expect("db");
    let a = seed(&db, "a");
    let repo = ReviewDecisionsRepo::new(db.conn());
    assert_eq!(
        repo.set_for_files(&[a, FileId(9_999)], ReviewDecision::Hold, 1)
            .unwrap(),
        0
    );
    for d in [
        ReviewDecision::NotDuplicate,
        ReviewDecision::KeepBoth,
        ReviewDecision::Hold,
    ] {
        assert_eq!(ReviewDecision::parse(d.as_str()).unwrap(), d);
    }
    assert!(ReviewDecision::parse("maybe").is_err());
}

#[test]
fn staging_lifecycle_and_invalidation_on_set_and_clear() {
    use dupesift_db::repo::StagingReviewDecision;

    let db = open_in_memory().expect("db");
    let (a, b) = (seed(&db, "file_a"), seed(&db, "file_b"));
    let repo = ReviewDecisionsRepo::new(db.conn());

    let staging_entry = StagingReviewDecision {
        path_a: "/synthetic/file_a.mp4".to_owned(),
        path_b: "/synthetic/file_b.mp4".to_owned(),
        decision: ReviewDecision::Hold,
        a_size_bytes: 1_000,
        a_mtime_ns: 7,
        b_size_bytes: 1_000,
        b_mtime_ns: 7,
        a_hash: None,
        b_hash: None,
        decided_at: 10,
        status: "pending".to_owned(),
        applied_at: None,
    };

    assert_eq!(
        repo.insert_staging(std::slice::from_ref(&staging_entry))
            .unwrap(),
        1
    );
    let pending = repo.list_pending_staging().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].path_a,
        NormalizedPath::new(&staging_entry.path_a).compare_key()
    );

    // clear_for_files 호출 시 같은 트랜잭션에서 해당 파일 쌍의 staging이 무효화되어야 한다.
    repo.clear_for_files(&[a, b]).unwrap();
    let pending_after_clear = repo.list_pending_staging().unwrap();
    assert!(
        pending_after_clear.is_empty(),
        "clear_for_files must invalidate pending staging entries"
    );

    // 다른 파일 쌍에서도 판단 작성 시 staging이 무효화되어야 한다.
    let (c, d) = (seed(&db, "file_c"), seed(&db, "file_d"));
    let mut second_entry = staging_entry;
    second_entry.path_a = "/synthetic/file_c.mp4".to_owned();
    second_entry.path_b = "/synthetic/file_d.mp4".to_owned();
    repo.insert_staging(&[second_entry]).unwrap();
    assert_eq!(repo.list_pending_staging().unwrap().len(), 1);

    repo.set_for_files(&[c, d], ReviewDecision::KeepBoth, 20)
        .unwrap();
    let pending_after_set = repo.list_pending_staging().unwrap();
    assert!(
        pending_after_set.is_empty(),
        "set_for_files must invalidate pending staging entries"
    );
}

#[test]
fn set_and_clear_touch_only_pairs_inside_the_set() {
    let db = open_in_memory().expect("db");
    let names = ["file_a", "file_b", "file_c", "file_d"];
    let ids: Vec<FileId> = names.iter().map(|n| seed(&db, n)).collect();
    let repo = ReviewDecisionsRepo::new(db.conn());
    let staged = |a: &str, b: &str| dupesift_db::repo::StagingReviewDecision {
        path_a: format!("/synthetic/{a}.mp4"),
        path_b: format!("/synthetic/{b}.mp4"),
        ..preserved_pair()
    };
    // 집합 {a,b,c} 안의 쌍(a,b)(c,b 역순)과 밖에 걸친 쌍(a,d)(c,d).
    repo.insert_staging(&[
        staged("file_a", "file_b"),
        staged("file_c", "file_b"),
        staged("file_a", "file_d"),
        staged("file_c", "file_d"),
    ])
    .unwrap();
    repo.set_for_files(&[ids[3], ids[0]], ReviewDecision::Hold, 1)
        .unwrap();
    assert_eq!(repo.list_pending_staging().unwrap().len(), 3);

    assert_eq!(
        repo.set_for_files(
            &[ids[2], ids[0], ids[1], ids[0]],
            ReviewDecision::KeepBoth,
            2
        )
        .unwrap(),
        3
    );
    let left: Vec<(String, String)> = repo
        .list_pending_staging()
        .unwrap()
        .into_iter()
        .map(|s| (s.path_a, s.path_b))
        .collect();
    let key = |n: &str| NormalizedPath::new(format!("/synthetic/{n}.mp4")).compare_key();
    assert_eq!(left, vec![(key("file_c"), key("file_d"))]);

    // 지우기도 집합 안의 쌍만: (a,d) 판단은 남는다.
    assert_eq!(repo.clear_for_files(&ids[..3]).unwrap(), 3);
    assert_eq!(
        repo.list_valid().unwrap(),
        vec![ReviewPair {
            a: ids[0],
            b: ids[3],
            decision: ReviewDecision::Hold
        }]
    );
    assert_eq!(repo.clear_for_files(&[ids[0]]).unwrap(), 0);
}

#[test]
fn the_largest_review_set_is_written_in_one_call() {
    let db = open_in_memory().expect("db");
    let ids: Vec<FileId> = (0..256).map(|i| seed(&db, &format!("f{i:03}"))).collect();
    let repo = ReviewDecisionsRepo::new(db.conn());
    assert_eq!(
        repo.set_for_files(&ids, ReviewDecision::NotDuplicate, 1)
            .unwrap(),
        256 * 255 / 2
    );
    assert_eq!(repo.list_valid().unwrap().len(), 256 * 255 / 2);
    assert_eq!(repo.clear_for_files(&ids).unwrap(), 256 * 255 / 2);
}

#[test]
fn staging_promotion_to_live_decision() {
    use dupesift_db::repo::StagingReviewDecision;

    let db = open_in_memory().expect("db");
    let (a, b) = (seed(&db, "file_a"), seed(&db, "file_b"));
    let repo = ReviewDecisionsRepo::new(db.conn());

    let staging_entry = StagingReviewDecision {
        path_a: "/synthetic/file_a.mp4".to_owned(),
        path_b: "/synthetic/file_b.mp4".to_owned(),
        decision: ReviewDecision::Hold,
        a_size_bytes: 1_000,
        a_mtime_ns: 7,
        b_size_bytes: 1_000,
        b_mtime_ns: 7,
        a_hash: None,
        b_hash: None,
        decided_at: 10,
        status: "pending".to_owned(),
        applied_at: None,
    };

    repo.insert_staging(&[staging_entry]).unwrap();
    assert_eq!(repo.list_pending_staging().unwrap().len(), 1);
    assert_eq!(repo.list_valid().unwrap().len(), 0);

    // 승격 실행: 메타데이터가 일치하므로 review_decisions로 승격되어야 한다.
    let promoted = repo.promote_pending_staging(100).unwrap();
    assert_eq!(promoted, 1);

    // 이제 live review_decisions에 유효한 판단으로 잡힌다.
    let valid = repo.list_valid().unwrap();
    assert_eq!(valid.len(), 1);
    assert_eq!(valid[0].a, a);
    assert_eq!(valid[0].b, b);
    assert_eq!(valid[0].decision, ReviewDecision::Hold);

    // staging 상태는 applied로 변경되어 더 이상 pending이 아니다.
    assert_eq!(repo.list_pending_staging().unwrap().len(), 0);
}

fn store_tier1(db: &dupesift_db::Database, file: FileId, tier1: &[u8], format_version: u32) {
    dupesift_db::repo::FingerprintsRepo::new(db.conn())
        .upsert(&dupesift_db::repo::Fingerprint {
            file_id: file,
            tier1_global: tier1.to_vec(),
            tier2_temporal: None,
            format_version,
            created_at: 1,
        })
        .unwrap();
}

/// Same size and mtime, new content: a re-analysis that stores a different tier-1 fingerprint at
/// the same format version takes the decision out of force. Identical bytes and a format change
/// do not, and a new decision on the pair puts it back.
#[test]
fn changed_tier1_at_the_same_format_puts_the_decision_under_recheck() {
    let db = open_in_memory().unwrap();
    let a = seed(&db, "recheck_a");
    let b = seed(&db, "recheck_b");
    let fingerprints = dupesift_db::repo::FingerprintsRepo::new(db.conn());
    let repo = ReviewDecisionsRepo::new(db.conn());
    store_tier1(&db, a, b"tier1-a", 9);
    store_tier1(&db, b, b"tier1-b", 9);
    repo.set_for_files(&[a, b], ReviewDecision::NotDuplicate, 10)
        .unwrap();
    let in_force = || repo.get_valid_for_pair(a, b).unwrap().is_some();
    let rows = || -> i64 {
        db.conn()
            .query_row("SELECT COUNT(*) FROM review_decisions", [], |r| r.get(0))
            .unwrap()
    };

    // Forced re-analysis of identical bytes: delete, then the same blob again.
    fingerprints.delete(a).unwrap();
    store_tier1(&db, a, b"tier1-a", 9);
    assert!(in_force(), "identical bytes keep the decision");

    // Rebuild at a new format version: different bytes, but not evidence.
    fingerprints.delete(b).unwrap();
    store_tier1(&db, b, b"tier1-b-v10", 10);
    store_tier1(&db, b, b"tier1-b-v11", 11);
    assert!(in_force(), "a format change keeps the decision");

    // Forced re-analysis of rewritten content (delete then insert).
    fingerprints.delete(a).unwrap();
    fingerprints.delete(a).unwrap();
    store_tier1(&db, a, b"tier1-a-rewritten", 9);
    assert!(
        !in_force(),
        "changed content takes the decision out of force"
    );
    assert!(repo.list_valid().unwrap().is_empty());
    assert_eq!(rows(), 1, "the row stays for audit");

    // A new decision clears the recheck.
    repo.set_for_files(&[a, b], ReviewDecision::KeepBoth, 20)
        .unwrap();
    assert_eq!(
        repo.get_valid_for_pair(a, b).unwrap(),
        Some(ReviewDecision::KeepBoth)
    );

    // In-place upsert (no delete) of rewritten content on the other side.
    store_tier1(&db, b, b"tier1-b-rewritten", 11);
    assert!(!in_force(), "an in-place change also takes it out of force");
    assert!(
        repo.list_valid_among(&[a, b]).unwrap().is_empty(),
        "every validity reader agrees"
    );
}
