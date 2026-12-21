use dupesift_core::types::{Codec, FileId, NormalizedPath};
use dupesift_db::repo::{FilesRepo, NewFile, PartialMihRepo};
use dupesift_db::{Database, open_in_memory};

const T0: i64 = 1_700_000_000;

fn seed_file(db: &Database, path: &str) -> FileId {
    let new_file = NewFile {
        path: NormalizedPath::new(path),
        size_bytes: 1024,
        mtime_ns: 1_700_000_000_000_000_000,
        inode: None,
        content_hash: None,
        codec: Some(Codec::H264),
        container: None,
        duration: None,
        fps_x1000: None,
        bitrate_bps: None,
        resolution: None,
        first_seen_at: T0,
        last_seen_at: T0,
        ..Default::default()
    };
    FilesRepo::new(db.conn())
        .insert(&new_file)
        .expect("insert file")
}

#[test]
fn scene_counts_upsert_and_round_trip() {
    let db = open_in_memory().expect("open db");
    let f1 = seed_file(&db, "/v/a.mp4");
    let f2 = seed_file(&db, "/v/b.mp4");
    let repo = PartialMihRepo::new(db.conn());
    repo.set_scene_count(f1, 40).unwrap();
    repo.set_scene_count(f2, 6).unwrap();
    repo.set_scene_count(f1, 42).unwrap();

    assert_eq!(
        repo.load_all_scene_counts().expect("load"),
        vec![(f1, 42), (f2, 6)],
    );

    repo.delete_scene_count(f1).unwrap();
    assert_eq!(repo.load_all_scene_counts().expect("load"), vec![(f2, 6)]);
}

#[test]
fn clear_wipes_scene_counts() {
    let db = open_in_memory().expect("open db");
    let f1 = seed_file(&db, "/v/a.mp4");
    let repo = PartialMihRepo::new(db.conn());
    repo.set_scene_count(f1, 3).unwrap();

    repo.clear_scene_counts().expect("clear counts");
    assert!(repo.load_all_scene_counts().unwrap().is_empty());
}

#[test]
fn count_short_counts_files_below_min_scenes() {
    let db = open_in_memory().expect("open db");
    let f1 = seed_file(&db, "/v/a.mp4");
    let f2 = seed_file(&db, "/v/b.mp4");
    let f3 = seed_file(&db, "/v/c.mp4");
    let repo = PartialMihRepo::new(db.conn());
    repo.set_scene_count(f1, 40).unwrap();
    repo.set_scene_count(f2, 3).unwrap();
    repo.set_scene_count(f3, 5).unwrap();

    assert_eq!(repo.count_short(5).unwrap(), 1, "only f2 is < 5");
    assert_eq!(repo.count_short(6).unwrap(), 2, "f2 and f3 are < 6");
    assert_eq!(repo.count_short(1).unwrap(), 0);
}

#[test]
fn hard_deleting_a_file_cascades_to_scene_counts() {
    let db = open_in_memory().expect("open db");
    let f1 = seed_file(&db, "/v/a.mp4");
    let repo = PartialMihRepo::new(db.conn());
    repo.set_scene_count(f1, 3).unwrap();

    FilesRepo::new(db.conn())
        .delete(f1)
        .expect("hard delete file");

    assert!(
        repo.load_all_scene_counts().unwrap().is_empty(),
        "scene counts cascade",
    );
}
