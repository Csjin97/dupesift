use std::collections::BTreeSet;

use dupesift_core::types::{FileId, NormalizedPath};
use dupesift_db::repo::{FilesRepo, Fingerprint, FingerprintsRepo, NewFile, WholeIndexRepo};
use dupesift_db::{Database, open_in_memory};

fn seed_file(db: &Database, path: &str) -> FileId {
    FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(path),
            ..NewFile::default()
        })
        .expect("파일 추가")
}

#[test]
fn reconciliation_keeps_missing_deleted_and_tier1_only_files_visible() {
    let db = open_in_memory().expect("DB 열기");
    let repo = WholeIndexRepo::new(db.conn());
    assert!(!repo.has_files().expect("빈 인덱스"));
    assert!(repo.difference_is_within(&BTreeSet::new()).expect("빈 DB"));
    let active = seed_file(&db, "/v/active.mp4");
    let missing = seed_file(&db, "/v/missing.mp4");
    let deleted = seed_file(&db, "/v/deleted.mp4");
    let tier1_only = seed_file(&db, "/v/tier1.mp4");
    let no_fingerprint = seed_file(&db, "/v/no-fingerprint.mp4");
    for file_id in [active, missing, deleted, tier1_only] {
        FingerprintsRepo::new(db.conn())
            .upsert(&Fingerprint {
                file_id,
                tier1_global: vec![1],
                tier2_temporal: (file_id != tier1_only).then(|| vec![2]),
                format_version: 1,
                created_at: 1,
            })
            .expect("지문 저장");
    }
    repo.add_files([active, deleted, tier1_only, no_fingerprint])
        .expect("인덱스 저장");
    db.conn()
        .execute("UPDATE files SET deleted_at = 1 WHERE id = ?1", [deleted.0])
        .expect("삭제 상태 반영");
    let expected = vec![missing, deleted, tier1_only, no_fingerprint];
    assert_eq!(
        repo.difference_from_active_tier2().expect("차이 조회"),
        expected
    );
    let changed: BTreeSet<_> = expected.into_iter().collect();
    assert!(repo.has_files().expect("인덱스 존재"));
    assert!(repo.difference_is_within(&changed).expect("변경 집합 확인"));
    for id in &changed {
        let mut incomplete = changed.clone();
        incomplete.remove(id);
        assert!(
            !repo
                .difference_is_within(&incomplete)
                .expect("복구 누락 감지")
        );
    }
}

#[test]
fn files_are_added_once_removed_and_cleared() {
    let db = open_in_memory().expect("DB 열기");
    let a = seed_file(&db, "/v/a.mp4");
    let b = seed_file(&db, "/v/b.mp4");
    let repo = WholeIndexRepo::new(db.conn());
    repo.add_files([a, b]).expect("추가");
    repo.add_files([a]).expect("다시 추가");
    assert_eq!(repo.file_count().expect("개수"), 2);
    repo.remove_file(a).expect("제거");
    repo.remove_file(a).expect("없는 파일 제거");
    assert_eq!(repo.file_count().expect("개수"), 1);
    repo.clear().expect("비우기");
    assert!(!repo.has_files().expect("빈 인덱스"));
}

#[test]
fn hard_delete_cascades_index_state() {
    let db = open_in_memory().expect("DB 열기");
    let file = seed_file(&db, "/v/a.mp4");
    let repo = WholeIndexRepo::new(db.conn());
    repo.add_files([file]).expect("인덱스");
    FilesRepo::new(db.conn()).delete(file).expect("파일 삭제");
    assert!(!repo.has_files().expect("빈 인덱스"));
}
