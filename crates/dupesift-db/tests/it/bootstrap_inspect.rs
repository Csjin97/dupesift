use dupesift_db::{BootstrapCompatibility, LATEST_VERSION, inspect_compatibility, open_file};
use rusqlite::Connection;

#[test]
fn inspect_nonexistent_db_returns_db_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("missing.db");
    let status = inspect_compatibility(&db_path).unwrap();
    assert_eq!(status, BootstrapCompatibility::DbNotFound);
    assert!(!db_path.exists(), "검사 과정에서 파일이 생성되면 안 된다");
}

#[test]
fn ready_probe_does_not_create_or_migrate_db() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("probe.db");

    // 존재하지 않는 DB에 대해 100회 inspect를 반복해도 파일이 생기지 않아야 함
    for _ in 0..100 {
        let status = inspect_compatibility(&db_path).unwrap();
        assert_eq!(status, BootstrapCompatibility::DbNotFound);
    }
    assert!(!db_path.exists());
}

#[test]
fn compatible_start_runs_without_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("ready.db");
    {
        let db = open_file(&db_path).unwrap();
        assert_eq!(db.schema_version().unwrap(), LATEST_VERSION);
    }

    let status = inspect_compatibility(&db_path).unwrap();
    assert_eq!(status, BootstrapCompatibility::Compatible);
}

#[test]
fn incompatible_start_waits_without_db_writes() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("old.db");

    // 구버전 DB (v1만 적용된 상태)를 원시 생성
    {
        dupesift_db::test_support::create_file_with_migrations(
            &db_path,
            &dupesift_db::MIGRATIONS[..1],
        )
        .unwrap();
    }

    let before_bytes = std::fs::read(&db_path).unwrap();
    let status = inspect_compatibility(&db_path).unwrap();

    match status {
        BootstrapCompatibility::RequiresDecision {
            current_version,
            target_version,
        } => {
            assert_eq!(current_version, 1);
            assert_eq!(target_version, LATEST_VERSION);
        }
        other => panic!("expected RequiresDecision, got {other:?}"),
    }

    let after_bytes = std::fs::read(&db_path).unwrap();
    assert_eq!(
        before_bytes, after_bytes,
        "검사 후 DB 파일이 1바이트도 수정되면 안 된다"
    );
}

#[test]
fn readonly_inspect_leaves_shm_wal_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("wal_test.db");

    // 정상 마이그레이션이 적용된 WAL 모드 DB 생성
    let writer = open_file(&db_path).unwrap();
    writer
        .conn()
        .execute_batch(
            "PRAGMA journal_mode = WAL;\
         CREATE TABLE test_data (id INTEGER PRIMARY KEY);\
         INSERT INTO test_data VALUES (1);",
        )
        .unwrap();

    let wal_path = dir.path().join("wal_test.db-wal");
    assert!(wal_path.exists(), "WAL 파일이 생성되어 있어야 한다");
    let wal_before = std::fs::read(&wal_path).unwrap();
    let main_before = std::fs::read(&db_path).unwrap();

    // inspect 실행
    let status = inspect_compatibility(&db_path).unwrap();
    assert_eq!(status, BootstrapCompatibility::Compatible);

    let main_after = std::fs::read(&db_path).unwrap();
    assert_eq!(main_before, main_after, "main DB 파일이 변경되면 안 된다");

    let wal_after = std::fs::read(&wal_path).unwrap();
    assert_eq!(wal_before, wal_after, "WAL 파일 내용이 변경되면 안 된다");
    drop(writer);
}

#[test]
fn review_inspect_rejects_incomplete_latest_migration_history() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("synthetic.db");
    let db = open_file(&path).unwrap();
    db.conn()
        .execute(
            "DELETE FROM schema_migrations WHERE version <> ?1",
            [LATEST_VERSION],
        )
        .unwrap();
    drop(db);
    let result = inspect_compatibility(&path);
    assert!(
        !matches!(result, Ok(BootstrapCompatibility::Compatible)),
        "MAX(version)이 최신이어도 중간 이력이 없으면 호환으로 인정하면 안 된다"
    );
}

#[test]
fn inspect_rejects_orphan_wal_without_main_db() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("orphan.db");
    let wal_path = temp.path().join("orphan.db-wal");
    std::fs::write(&wal_path, b"dummy orphan wal").unwrap();

    let result = inspect_compatibility(&db_path);
    assert!(
        result.is_err(),
        "메인 DB 없이 존재하는 고아 WAL은 신규 생성으로 오인하지 않고 에러여야 한다"
    );
    let err_msg = result.unwrap_err().to_string();
    assert!(
        !err_msg.contains(&*wal_path.to_string_lossy()),
        "고아 WAL 에러 메시지에 원본 파일 경로가 노출되지 않아야 한다: {err_msg}"
    );
}

fn file_state(path: &std::path::Path) -> Vec<Option<Vec<u8>>> {
    ["", "-wal", "-shm"]
        .map(|suffix| {
            let mut name = path.as_os_str().to_os_string();
            name.push(suffix);
            match std::fs::read(name) {
                Ok(bytes) => Some(bytes),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => panic!("read synthetic fixture: {e}"),
            }
        })
        .to_vec()
}

#[test]
fn foreign_files_are_rejected_by_every_entry_without_mutation() {
    for kind in [
        "vidcull42",
        "vidcull1",
        "renamed",
        "unrelated",
        "empty",
        "different-id",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        if kind == "empty" {
            std::fs::write(&path, []).unwrap();
        } else {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE unrelated(id INTEGER PRIMARY KEY);")
                .unwrap();
            if matches!(kind, "vidcull42" | "vidcull1" | "renamed") {
                conn.execute_batch("CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,applied_at INTEGER NOT NULL);").unwrap();
                for v in 1..=if kind == "vidcull42" { 42 } else { 1 } {
                    conn.execute(
                        "INSERT INTO schema_migrations VALUES (?1,'initial_schema',0)",
                        [v],
                    )
                    .unwrap();
                }
            }
            if kind == "different-id" {
                conn.execute_batch("PRAGMA application_id=123;").unwrap();
            }
            drop(conn);
            if kind == "renamed" {
                let old = dir.path().join("old.db");
                std::fs::rename(&path, &old).unwrap();
                std::fs::copy(old, &path).unwrap();
            }
        }
        let before = file_state(&path);
        let mut results = vec![inspect_compatibility(&path).map(|_| ())];
        results.push(dupesift_db::prepare_file(&path).map(|_| ()));
        results.push(dupesift_db::open_raw_readonly(&path).map(|_| ()));
        for role in [
            dupesift_db::ConnectionRole::Query,
            dupesift_db::ConnectionRole::Index,
        ] {
            results.push(dupesift_db::open_runtime(&path, role).map(|_| ()));
        }
        assert_eq!(file_state(&path), before, "{kind}: main and companions");
        for result in results {
            assert!(
                matches!(result, Err(dupesift_core::Error::ForeignDatabase)),
                "{kind}: rejection kind"
            );
        }
    }
}

#[test]
fn matching_identity_does_not_trust_missing_or_mismatched_history() {
    for sql in [
        "DROP TABLE schema_migrations",
        "DELETE FROM schema_migrations",
        "UPDATE schema_migrations SET name='initial_schema' WHERE version=1",
        "UPDATE schema_migrations SET name='wrong' WHERE version=2",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("invalid.db");
        let db = open_file(&path).unwrap();
        db.conn().execute_batch(sql).unwrap();
        drop(db);
        let before = file_state(&path);
        assert!(
            matches!(
                inspect_compatibility(&path),
                Err(dupesift_core::Error::Database(_))
            ),
            "{sql}"
        );
        assert!(dupesift_db::prepare_file(&path).is_err(), "{sql}");
        assert_eq!(file_state(&path), before);
    }
}

#[test]
fn future_history_and_corrupt_files_remain_untouched() {
    for kind in ["future", "truncated", "corrupt"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("invalid.db");
        let db = open_file(&path).unwrap();
        if kind == "future" {
            db.conn()
                .execute(
                    "INSERT INTO schema_migrations VALUES (?1,'future',0)",
                    [LATEST_VERSION + 1],
                )
                .unwrap();
        }
        drop(db);
        if kind == "truncated" {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(110)
                .unwrap();
        }
        if kind == "corrupt" {
            std::fs::write(&path, b"not a sqlite database").unwrap();
        }
        let before = file_state(&path);
        let result = inspect_compatibility(&path);
        if kind == "future" {
            assert!(matches!(
                result,
                Ok(BootstrapCompatibility::IncompatibleNewer { .. })
            ));
        } else if kind == "corrupt" {
            // No SQLite header means no dupesift identity: rejected before any SQLite open.
            assert!(matches!(result, Err(dupesift_core::Error::ForeignDatabase)));
        } else {
            assert!(matches!(result, Err(dupesift_core::Error::Database(_))));
        }
        assert!(dupesift_db::prepare_file(&path).is_err());
        assert_eq!(file_state(&path), before);
    }
}

#[test]
fn foreign_header_is_rejected_before_opening_wal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("foreign.db");
    Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE unrelated(id)")
        .unwrap();
    // Access as a WAL file would fail with an I/O error.
    std::fs::create_dir(dir.path().join("foreign.db-wal")).unwrap();
    assert!(matches!(
        dupesift_db::open_raw_readonly(&path),
        Err(dupesift_core::Error::ForeignDatabase)
    ));
}

#[test]
fn foreign_active_wal_does_not_change_any_companion() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("foreign.db");
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode=WAL; CREATE TABLE unrelated(id); INSERT INTO unrelated VALUES(1);",
        )
        .unwrap();
    let before = file_state(&path);
    assert!(matches!(
        inspect_compatibility(&path),
        Err(dupesift_core::Error::ForeignDatabase)
    ));
    assert!(matches!(
        dupesift_db::prepare_file(&path),
        Err(dupesift_core::Error::ForeignDatabase)
    ));
    assert!(matches!(
        dupesift_db::open_raw_readonly(&path),
        Err(dupesift_core::Error::ForeignDatabase)
    ));
    assert!(matches!(
        dupesift_db::open_runtime(&path, dupesift_db::ConnectionRole::Index),
        Err(dupesift_core::Error::ForeignDatabase)
    ));
    assert_eq!(file_state(&path), before);
}

#[test]
fn wal_inspection_of_recognized_db_keeps_main_and_wal_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.db");
    let writer = open_file(&path).unwrap();
    writer
        .conn()
        .execute_batch("CREATE TABLE wal_canary(id); INSERT INTO wal_canary VALUES(1);")
        .unwrap();
    let before = file_state(&path);
    assert_eq!(
        inspect_compatibility(&path).unwrap(),
        BootstrapCompatibility::Compatible
    );
    // SQLite may maintain -shm of our own library; data files must stay byte-identical.
    assert_eq!(file_state(&path)[..2], before[..2]);

    let copy = dir.path().join("copied # 한글 %.db");
    std::fs::copy(&path, &copy).unwrap();
    std::fs::copy(
        dir.path().join("live.db-wal"),
        dir.path().join("copied # 한글 %.db-wal"),
    )
    .unwrap();
    let before = file_state(&copy);
    assert_eq!(
        inspect_compatibility(&copy).unwrap(),
        BootstrapCompatibility::Compatible
    );
    assert_eq!(file_state(&copy)[..2], before[..2]);
    // Once closed, the same escaped path also exercises the immutable (no WAL) open.
    let closed = dir.path().join("closed # 한글 %.db");
    drop(open_file(&closed).unwrap());
    let closed = std::fs::canonicalize(closed).unwrap();
    let before = file_state(&closed);
    assert_eq!(
        inspect_compatibility(&closed).unwrap(),
        BootstrapCompatibility::Compatible
    );
    assert_eq!(file_state(&closed), before);
}
