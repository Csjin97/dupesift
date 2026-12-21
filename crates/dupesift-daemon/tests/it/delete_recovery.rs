use std::fs;
use std::path::Path;

use dupesift_core::types::{FileId, NormalizedPath};
use dupesift_daemon::test_support::{prepare_delete_stage, reconcile_pending_deletes};
use dupesift_db::Database;
use dupesift_db::repo::{
    BatchFileRole, DeleteBatchMode, DeleteJournalRepo, DuplicateGroupsRepo, FilesRepo, NewFile,
    TrustLevel,
};
use tempfile::{TempDir, tempdir};

const NOW: i64 = 1_000;

#[test]
fn unavailable_parent_preserves_pending_delete_until_reconnected() {
    let (dir, mut db, _, _, _) = setup();
    let journal = DeleteJournalRepo::new(db.conn());
    for batch in journal.list_pending().unwrap() {
        journal.remove(batch.id).unwrap();
    }
    let volume = dir.path().join("volume");
    let offline = dir.path().join("offline");
    fs::create_dir(&volume).unwrap();
    let (id, path) = make_file(&db, &volume, "pending.mp4");
    journal
        .record_redownload_pending(DeleteBatchMode::Trash, &[(id, path)], NOW)
        .unwrap();
    fs::rename(&volume, &offline).unwrap();
    assert!(reconcile_pending_deletes(&mut db, NOW + 1).is_err());
    assert_eq!(
        DeleteJournalRepo::new(db.conn())
            .list_pending()
            .unwrap()
            .len(),
        1
    );
    fs::rename(&offline, &volume).unwrap();
    assert_eq!(reconcile_pending_deletes(&mut db, NOW + 2).unwrap(), 0);
    assert!(
        DeleteJournalRepo::new(db.conn())
            .list_pending()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn redownload_recovery_cleans_existing_groups_and_marks_regroup() {
    let (_dir, mut db, removed, path, group_id) = setup();
    let journal = DeleteJournalRepo::new(db.conn());
    for batch in journal.list_pending().unwrap() {
        journal.remove(batch.id).unwrap();
    }
    journal
        .record_redownload_pending(DeleteBatchMode::Trash, &[(removed, path.clone())], NOW)
        .unwrap();
    let before = dupesift_db::repo::SystemMetadataRepo::new(db.conn())
        .groups_revision()
        .unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(reconcile_pending_deletes(&mut db, NOW + 1).unwrap(), 1);
    let groups = DuplicateGroupsRepo::new(db.conn());
    assert!(!groups.list_members(group_id).unwrap().contains(&removed));
    assert!(
        dupesift_db::repo::SystemMetadataRepo::new(db.conn())
            .groups_revision()
            .unwrap()
            > before
    );
    let regrouped: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM regroup_queue WHERE file_id=?1",
            [removed.0],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(regrouped, 1);
}

/// 그룹에 없는 재다운로드 파일을 지워도 `groups_revision`을 올린다. 대시보드의 재다운로드 배너는
/// 이 값의 변화로만 목록을 다시 읽는다(실행 취소는 이미 무조건 올린다). 예전에는 그룹이 바뀔 때만 올렸다.
#[test]
fn redownload_recovery_of_an_ungrouped_file_bumps_groups_revision() {
    let (dir, mut db, _, _, _) = setup();
    let journal = DeleteJournalRepo::new(db.conn());
    for batch in journal.list_pending().unwrap() {
        journal.remove(batch.id).unwrap();
    }
    let (lone, path) = make_file(&db, dir.path(), "lone.mp4");
    journal
        .record_redownload_pending(DeleteBatchMode::Trash, &[(lone, path.clone())], NOW)
        .unwrap();
    let revision = |db: &Database| {
        dupesift_db::repo::SystemMetadataRepo::new(db.conn())
            .groups_revision()
            .unwrap()
    };
    let before = revision(&db);
    fs::remove_file(&path).unwrap();
    assert_eq!(reconcile_pending_deletes(&mut db, NOW + 1).unwrap(), 1);
    assert!(revision(&db) > before);
}

fn make_file(db: &Database, dir: &Path, name: &str) -> (FileId, String) {
    let path = dir.join(name);
    fs::write(&path, b"bytes").unwrap();
    let norm = path.to_string_lossy().replace('\\', "/");
    let id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(&norm),
            ..Default::default()
        })
        .unwrap();
    (id, norm)
}

fn setup() -> (TempDir, Database, FileId, String, i64) {
    let dir = tempdir().unwrap();
    let db = dupesift_db::open_file(&dir.path().join("av.db")).unwrap();
    let (f1, p1) = make_file(&db, dir.path(), "f1.mp4");
    let (f2, _) = make_file(&db, dir.path(), "f2.mp4");
    let (f3, _) = make_file(&db, dir.path(), "f3.mp4");

    let groups = DuplicateGroupsRepo::new(db.conn());
    let gid = groups.create(TrustLevel::Exact, NOW).unwrap();
    groups.add_member(gid, f1).unwrap();
    groups.add_member(gid, f2).unwrap();
    groups.add_member(gid, f3).unwrap();
    groups.set_best(gid, Some(f2), NOW).unwrap();

    DeleteJournalRepo::new(db.conn())
        .record_pending(
            gid,
            TrustLevel::Exact,
            false,
            Some(f2),
            DeleteBatchMode::Trash,
            &[(f1, p1.clone())],
            NOW,
        )
        .unwrap();

    (dir, db, f1, p1, gid)
}

#[test]
fn finalizes_a_pending_batch_whose_file_left_disk() {
    let (_dir, mut db, f1, p1, gid) = setup();
    fs::remove_file(&p1).unwrap();

    let finalized = reconcile_pending_deletes(&mut db, NOW + 1).unwrap();
    assert_eq!(finalized, 1);

    let deleted_at = FilesRepo::new(db.conn())
        .get(f1)
        .unwrap()
        .unwrap()
        .deleted_at;
    assert!(deleted_at.is_some(), "f1 must be soft-deleted");
    let members = DuplicateGroupsRepo::new(db.conn())
        .list_members(gid)
        .unwrap();
    assert!(!members.contains(&f1), "f1 must be un-grouped");

    let journal = DeleteJournalRepo::new(db.conn());
    assert!(
        journal.list_pending().unwrap().is_empty(),
        "no longer pending"
    );
    let last = journal.last().unwrap().expect("batch is now committed");
    let deleted: Vec<FileId> = last
        .files
        .iter()
        .filter(|f| f.role == BatchFileRole::Deleted)
        .map(|f| f.file_id)
        .collect();
    assert_eq!(deleted, vec![f1], "f1 recorded as the deleted member");
}

#[test]
fn rolls_back_a_pending_batch_whose_file_is_still_present() {
    let (_dir, mut db, f1, _p1, gid) = setup();

    let finalized = reconcile_pending_deletes(&mut db, NOW + 1).unwrap();
    assert_eq!(finalized, 0);

    let deleted_at = FilesRepo::new(db.conn())
        .get(f1)
        .unwrap()
        .unwrap()
        .deleted_at;
    assert!(deleted_at.is_none(), "f1 must stay active");
    let members = DuplicateGroupsRepo::new(db.conn())
        .list_members(gid)
        .unwrap();
    assert!(members.contains(&f1), "f1 must stay grouped");

    let journal = DeleteJournalRepo::new(db.conn());
    assert!(
        journal.list_pending().unwrap().is_empty(),
        "intent rolled back"
    );
    assert!(journal.last().unwrap().is_none(), "nothing committed");
}

#[test]
fn reconcile_is_idempotent_on_a_second_run() {
    let (_dir, mut db, _f1, p1, _gid) = setup();
    fs::remove_file(&p1).unwrap();

    assert_eq!(reconcile_pending_deletes(&mut db, NOW + 1).unwrap(), 1);
    assert_eq!(reconcile_pending_deletes(&mut db, NOW + 2).unwrap(), 0);
}

#[test]
fn staged_pending_delete_rolls_back_before_journal_finalization() {
    let (_dir, mut db, f1, original, gid) = setup();
    let batch_id = DeleteJournalRepo::new(db.conn())
        .list_pending()
        .unwrap()
        .remove(0)
        .id;
    let staged = prepare_delete_stage(std::path::Path::new(&original), batch_id).unwrap();
    fs::rename(&original, &staged).unwrap();

    assert_eq!(reconcile_pending_deletes(&mut db, NOW + 1).unwrap(), 0);
    assert!(std::path::Path::new(&original).exists());
    assert!(!staged.exists());
    assert!(
        FilesRepo::new(db.conn())
            .get(f1)
            .unwrap()
            .unwrap()
            .deleted_at
            .is_none()
    );
    assert!(
        DuplicateGroupsRepo::new(db.conn())
            .list_members(gid)
            .unwrap()
            .contains(&f1)
    );
}

#[test]
fn staged_pending_delete_preserves_journal_when_destination_is_replaced() {
    let (_dir, mut db, _f1, original, _gid) = setup();
    let batch_id = DeleteJournalRepo::new(db.conn())
        .list_pending()
        .unwrap()
        .remove(0)
        .id;
    let staged = prepare_delete_stage(std::path::Path::new(&original), batch_id).unwrap();
    fs::rename(&original, &staged).unwrap();
    fs::write(&original, b"external replacement").unwrap();

    let error = reconcile_pending_deletes(&mut db, NOW + 1).unwrap_err();
    assert!(error.to_string().contains("occupied"));
    assert_eq!(fs::read(&original).unwrap(), b"external replacement");
    assert!(staged.exists(), "staged original remains recoverable");
    assert_eq!(
        DeleteJournalRepo::new(db.conn())
            .list_pending()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn reconciles_a_pending_batch_after_replacement_link_was_created() {
    let (_dir, mut db, f1, p1, _gid) = setup();
    let journal = DeleteJournalRepo::new(db.conn());
    let batch = journal.list_pending().unwrap().remove(0);
    journal
        .set_link_kind(batch.id, dupesift_db::repo::DeleteBatchLinkKind::Hard)
        .unwrap();
    let keeper = FilesRepo::new(db.conn())
        .get(batch.best_file_id.unwrap())
        .unwrap()
        .unwrap()
        .path
        .to_native_path();
    fs::remove_file(&p1).unwrap();
    fs::hard_link(keeper, &p1).unwrap();
    assert_eq!(reconcile_pending_deletes(&mut db, NOW + 1).unwrap(), 1);
    assert!(
        FilesRepo::new(db.conn())
            .get(f1)
            .unwrap()
            .unwrap()
            .deleted_at
            .is_some()
    );
    assert!(
        DeleteJournalRepo::new(db.conn())
            .last()
            .unwrap()
            .unwrap()
            .link_kind
            .is_some()
    );
}

#[test]
fn reconcile_cleans_all_groups_bumps_revision_and_reassigns_best() {
    let (dir, mut db, f1, p1, g1) = setup();
    let (f4, _) = make_file(&db, dir.path(), "f4.mp4");
    let (f5, _) = make_file(&db, dir.path(), "f5.mp4");
    let (f6, _) = make_file(&db, dir.path(), "f6.mp4");

    let groups = DuplicateGroupsRepo::new(db.conn());
    // Make f1 the best copy of g1, a 2-member group g2, and a 3-member group g3.
    groups.set_best(g1, Some(f1), NOW).unwrap();
    let g2 = groups.create(TrustLevel::Possible, NOW).unwrap();
    groups.add_member(g2, f1).unwrap();
    groups.add_member(g2, f4).unwrap();
    groups.set_best(g2, Some(f1), NOW).unwrap();

    let g3 = groups.create(TrustLevel::VeryLikely, NOW).unwrap();
    groups.add_member(g3, f1).unwrap();
    groups.add_member(g3, f5).unwrap();
    groups.add_member(g3, f6).unwrap();
    groups.set_best(g3, Some(f1), NOW).unwrap();

    let rev_before = dupesift_db::repo::SystemMetadataRepo::new(db.conn())
        .groups_revision()
        .unwrap();

    fs::remove_file(&p1).unwrap();
    assert_eq!(reconcile_pending_deletes(&mut db, NOW + 1).unwrap(), 1);

    let groups = DuplicateGroupsRepo::new(db.conn());
    let rev_after = dupesift_db::repo::SystemMetadataRepo::new(db.conn())
        .groups_revision()
        .unwrap();
    assert!(
        rev_after > rev_before,
        "reconcile must bump groups_revision"
    );

    let g1_row = groups.get(g1).unwrap().expect("g1 survives with 2 members");
    assert!(!groups.list_members(g1).unwrap().contains(&f1));
    assert!(
        g1_row.best_file_id.is_some() && g1_row.best_file_id != Some(f1),
        "g1 best_file_id must be reassigned away from deleted f1"
    );

    assert!(
        groups.get(g2).unwrap().is_none(),
        "2-member other group g2 must be dropped when f1 is reconciled"
    );

    let g3_row = groups.get(g3).unwrap().expect("g3 survives with 2 members");
    assert_eq!(groups.list_members(g3).unwrap(), vec![f5, f6]);
    assert!(
        g3_row.best_file_id == Some(f5) || g3_row.best_file_id == Some(f6),
        "g3 best_file_id must be reassigned to a surviving member"
    );

    let regrouped: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM regroup_queue WHERE file_id = ?1",
            [f1.0],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(regrouped, 1, "reconciled file must be queued for regroup");
}
