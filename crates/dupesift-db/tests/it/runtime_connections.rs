use dupesift_db::{ConnectionRole, open_runtime};

const ROLES: [ConnectionRole; 5] = [
    ConnectionRole::Query,
    ConnectionRole::Index,
    ConnectionRole::Match,
    ConnectionRole::VersionProbe,
    ConnectionRole::Maintenance,
];

#[test]
fn runtime_rejects_old_schema_without_migrating_or_recording_os() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    dupesift_db::test_support::create_file_with_migrations(&path, &dupesift_db::MIGRATIONS[..1])
        .unwrap();
    let before = std::fs::read(&path).unwrap();
    for role in ROLES {
        assert!(open_runtime(&path, role).is_err(), "{role:?}");
    }
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn runtime_rejects_missing_database_without_creating_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.db");
    for role in ROLES {
        assert!(open_runtime(&path, role).is_err(), "{role:?}");
        assert!(!path.exists());
    }
}

#[test]
fn roles_preserve_policy_and_sql_functions_without_updating_target_os() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("roles.db");
    let setup = dupesift_db::open_file(&path).unwrap();
    setup
        .conn()
        .execute_batch(
            "UPDATE system_metadata SET value='synthetic-other-os' WHERE key='target_os';
         CREATE TRIGGER reject_os_update BEFORE UPDATE ON system_metadata
         BEGIN SELECT RAISE(ABORT, 'runtime must not record OS'); END;",
        )
        .unwrap();
    for role in ROLES {
        let db = open_runtime(&path, role).unwrap();
        let hash: Vec<u8> = db
            .conn()
            .query_row("SELECT dupesift_blob_hash(x'616263')", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hash, blake3::hash(b"abc").as_bytes(), "{role:?}");
        for (pragma, expected) in [
            ("cache_size", -65_536),
            ("mmap_size", 1_073_741_824),
            ("threads", 4),
            ("busy_timeout", 30_000),
            ("synchronous", 1),
            ("foreign_keys", 1),
            ("temp_store", 2),
            ("wal_autocheckpoint", 4000),
        ] {
            let value: i64 = db
                .conn()
                .pragma_query_value(None, pragma, |r| r.get(0))
                .unwrap();
            assert_eq!(value, expected, "{role:?} {pragma}");
        }
        let os: String = db
            .conn()
            .query_row(
                "SELECT value FROM system_metadata WHERE key='target_os'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(os, "synthetic-other-os");
        let write = db.conn().execute(
            "INSERT INTO system_metadata(key,value) VALUES('runtime-test','value')",
            [],
        );
        if matches!(role, ConnectionRole::Query | ConnectionRole::VersionProbe) {
            assert!(
                matches!(write, Err(rusqlite::Error::SqliteFailure(error, _)) if error.code == rusqlite::ErrorCode::ReadOnly)
            );
        } else {
            write.unwrap();
            db.conn()
                .execute("DELETE FROM system_metadata WHERE key='runtime-test'", [])
                .unwrap();
        }
    }
}

#[test]
fn readonly_wal_snapshot_stays_consistent_while_writer_commits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("snapshot.db");
    let setup = dupesift_db::open_file(&path).unwrap();
    setup
        .conn()
        .execute(
            "INSERT INTO system_metadata(key,value) VALUES('snapshot-test','before')",
            [],
        )
        .unwrap();
    let reader = open_runtime(&path, ConnectionRole::Query).unwrap();
    let probe = open_runtime(&path, ConnectionRole::VersionProbe).unwrap();
    let writer = open_runtime(&path, ConnectionRole::Index).unwrap();
    let version = || {
        probe
            .conn()
            .pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before_version = version();
    let value = || {
        reader
            .conn()
            .query_row(
                "SELECT value FROM system_metadata WHERE key='snapshot-test'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
    };
    reader
        .read_transaction(|_| {
            assert_eq!(value(), "before");
            writer
                .conn()
                .execute(
                    "UPDATE system_metadata SET value='after' WHERE key='snapshot-test'",
                    [],
                )
                .unwrap();
            assert_eq!(value(), "before");
            Ok(())
        })
        .unwrap();
    assert_eq!(value(), "after");
    assert_ne!(version(), before_version);
}
