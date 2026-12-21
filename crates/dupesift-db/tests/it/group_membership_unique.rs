use dupesift_core::types::{FileId, NormalizedPath};
use dupesift_db::open_in_memory;
use dupesift_db::repo::{DuplicateGroupsRepo, FilesRepo, NewFile, TrustLevel};

fn insert_file(db: &dupesift_db::Database, path: &str) -> FileId {
    FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(path),
            ..Default::default()
        })
        .expect("insert file")
}

#[test]
fn add_member_duplicate_returns_err() {
    let db = open_in_memory().unwrap();
    let groups = DuplicateGroupsRepo::new(db.conn());

    let gid = groups.create(TrustLevel::Exact, 0).unwrap();
    let file = insert_file(&db, "dup.mp4");

    groups
        .add_member(gid, file)
        .expect("AC7.1: first add_member must succeed");

    let result = groups.add_member(gid, file);
    assert!(
        result.is_err(),
        "AC7.1: duplicate add_member must return Err, got Ok"
    );
}
