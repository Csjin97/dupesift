use crate::common::{mark_all_pending_partial_done, pending_partial_paths, seed_indexed_file};
use dupesift_daemon::enqueue_partial_backfill;
use dupesift_daemon::indexing::PARTIAL_PRIORITY;
use dupesift_db::repo::{
    DuplicateGroupsRepo, FilesRepo, FingerprintsRepo, TaskQueueRepo, TaskState, TrustLevel,
};
use dupesift_fingerprint::format::{self};

const KIND: &str = "scan";
const T0: i64 = 1_700_000_000;
const MTIME: i64 = 1_700_000_000_000_000_000;

/// A partial blob with the current format header. A placeholder such as `[1]` has no version byte, so
/// the backfill's outdated-partial upgrade would queue it again.
fn current_partial() -> Vec<u8> {
    format::encode_tier2(&dupesift_fingerprint::Tier2Fingerprint::default())
        .expect("encode partial")
}

#[test]
fn exact_full_dup_twins_no_longer_churn_through_backfill() {
    let mut db = dupesift_db::open_in_memory().unwrap();
    let a = seed_indexed_file(&db, "/synthetic/twin-a.mp4", 0xAA);
    let b = seed_indexed_file(&db, "/synthetic/twin-b.mp4", 0xAA);
    let groups = DuplicateGroupsRepo::new(db.conn());
    let gid = groups.create(TrustLevel::Exact, T0).unwrap();
    groups.add_member(gid, a).unwrap();
    groups.add_member(gid, b).unwrap();
    assert_eq!(enqueue_partial_backfill(&mut db, KIND, T0).unwrap(), 1);
    assert_eq!(pending_partial_paths(&db), vec!["/synthetic/twin-a.mp4"]);
    assert_eq!(enqueue_partial_backfill(&mut db, KIND, T0).unwrap(), 0);
    // 대표의 실제 partial 확보 뒤에만 사본을 면제한다.
    FingerprintsRepo::new(db.conn())
        .set_partial(a, &current_partial())
        .unwrap();
    assert_eq!(mark_all_pending_partial_done(&db, T0 + 1), 1);
    for when in [T0 + 2, T0 + 3] {
        assert_eq!(enqueue_partial_backfill(&mut db, KIND, when).unwrap(), 0);
        assert!(pending_partial_paths(&db).is_empty());
    }
    let marker = FingerprintsRepo::new(db.conn())
        .get_partial_skip(b)
        .unwrap()
        .unwrap();
    assert_eq!(marker.reason, "exact-full-dup");
}

#[test]
fn a_stamped_skip_marker_still_stops_backfill_churn() {
    use dupesift_db::repo::PartialSkipMarker;

    let dir = tempfile::tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("gate226_control.db")).expect("open");

    let a = seed_indexed_file(&db, "/lib/marked_twin.mp4", 0xBB);

    let n1 = enqueue_partial_backfill(&mut db, KIND, T0).expect("backfill #1");
    assert_eq!(n1, 1);
    mark_all_pending_partial_done(&db, T0 + 1);

    FingerprintsRepo::new(db.conn())
        .set_partial_skip(
            a,
            &PartialSkipMarker {
                reason: "duration-cap".to_owned(),
                size_bytes: 4096,
                mtime_ns: MTIME,
            },
        )
        .expect("stamp marker");

    let n2 = enqueue_partial_backfill(&mut db, KIND, T0 + 2).expect("backfill #2");
    assert_eq!(
        n2, 0,
        "a stamped marker still stops the churn (pre-existing mechanism, untouched)"
    );
}

#[test]
fn removing_one_exact_twin_lets_the_surviving_sibling_resume_partial_backfill() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("gate226_recall.db")).expect("open");

    let a = seed_indexed_file(&db, "/lib/twin_a.mp4", 0xCC);
    let b = seed_indexed_file(&db, "/lib/twin_b.mp4", 0xCC);

    let n1 = enqueue_partial_backfill(&mut db, KIND, T0).expect("backfill #1");
    assert_eq!(n1, 1);
    let group_id = DuplicateGroupsRepo::new(db.conn())
        .create(TrustLevel::Exact, T0)
        .expect("create EXACT group");
    DuplicateGroupsRepo::new(db.conn())
        .add_member(group_id, a)
        .expect("add a");
    DuplicateGroupsRepo::new(db.conn())
        .add_member(group_id, b)
        .expect("add b");
    mark_all_pending_partial_done(&db, T0 + 1);
    FingerprintsRepo::new(db.conn())
        .set_partial(a, &current_partial())
        .unwrap();

    let n2 = enqueue_partial_backfill(&mut db, KIND, T0 + 2).expect("backfill #2 (still twinned)");
    assert_eq!(
        n2, 0,
        "both twins remain EXACT-excluded while still grouped"
    );

    FilesRepo::new(db.conn())
        .mark_deleted(a, T0 + 3)
        .expect("soft-delete twin a");
    let groups = DuplicateGroupsRepo::new(db.conn());
    for group in groups
        .find_groups_containing(a)
        .expect("groups containing a")
    {
        groups
            .remove_member(group.id, a)
            .expect("remove a from group");
        if groups.list_members(group.id).expect("members").len() < 2 {
            groups.delete(group.id).expect("delete undersized group");
        }
    }

    let n3 = enqueue_partial_backfill(&mut db, KIND, T0 + 4).expect("backfill #3 (post-delete)");
    assert_eq!(
        n3, 1,
        "the surviving twin must be enqueued once its EXACT group is gone (relational recall)"
    );
    assert_eq!(
        pending_partial_paths(&db),
        vec!["/lib/twin_b.mp4".to_owned()]
    );
}

#[test]
fn very_likely_and_possible_group_members_are_still_enqueued_by_backfill() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("gate226_guard_a.db")).expect("open");

    let very_likely = seed_indexed_file(&db, "/lib/near_dup.mp4", 0xDD);
    let vl_gid = DuplicateGroupsRepo::new(db.conn())
        .create(TrustLevel::VeryLikely, T0)
        .expect("create VERY_LIKELY group");
    DuplicateGroupsRepo::new(db.conn())
        .add_member(vl_gid, very_likely)
        .expect("add VL member");

    let possible = seed_indexed_file(&db, "/lib/possible.mp4", 0xEE);
    let poss_gid = DuplicateGroupsRepo::new(db.conn())
        .create(TrustLevel::Possible, T0)
        .expect("create POSSIBLE group");
    DuplicateGroupsRepo::new(db.conn())
        .add_member(poss_gid, possible)
        .expect("add POSSIBLE member");

    let n = enqueue_partial_backfill(&mut db, KIND, T0).expect("backfill");
    assert_eq!(
        n, 2,
        "VERY_LIKELY and POSSIBLE members must still be enqueued (recall, guard A)"
    );
    assert_eq!(
        pending_partial_paths(&db),
        vec![
            "/lib/near_dup.mp4".to_owned(),
            "/lib/possible.mp4".to_owned()
        ]
    );

    let pending = TaskQueueRepo::new(db.conn())
        .list_by_state(TaskState::Pending)
        .expect("list pending for priority check");
    assert!(
        pending.iter().all(|t| t.priority == PARTIAL_PRIORITY),
        "backfilled tasks sit at PARTIAL_PRIORITY (-200)"
    );
}
