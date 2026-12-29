use std::collections::BTreeSet;

use dupesift_db::{Database, LATEST_VERSION, MIGRATIONS, open_file, open_in_memory};
use rusqlite::OptionalExtension;
use tempfile::tempdir;

const REQUIRED_TABLES: &[&str] = &[
    "missing_holds",
    "files",
    "file_analysis_state",
    "analysis_requirements",
    // v025부터 지문 바이트는 공유 blob과 파일별 참조로 나뉜다. `fingerprints`는 읽기 호환용 view다.
    "fingerprint_blobs",
    "fingerprint_refs",
    "duplicate_groups",
    "similarity_edges",
    "scan_state",
    "task_queue",
    "progress_root_totals",
    "whole_index_files",
    "near_band_postings",
    "near_index_files",
    "review_decisions",
    "staging_review_decisions",
    // v002: precise-scan learned embeddings.
    "learned_embeddings",
    // v003: precise-scan verification.
    "learned_relations",
    "learned_verified",
    // v004: re-downloaded files the user kept.
    "redownload_dismissals",
];

fn user_tables(db: &Database) -> BTreeSet<String> {
    let conn = db.conn();
    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_schema \
             WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name <> 'schema_migrations'",
        )
        .expect("prepare table list");
    stmt.query_map([], |row| row.get::<_, String>(0))
        .expect("query tables")
        .collect::<Result<BTreeSet<_>, _>>()
        .expect("collect tables")
}

fn pragma_string(db: &Database, name: &str) -> String {
    db.conn()
        .query_row(&format!("PRAGMA {name}"), [], |row| row.get::<_, String>(0))
        .unwrap_or_else(|err| panic!("pragma {name} failed: {err}"))
}

fn pragma_int(db: &Database, name: &str) -> i64 {
    db.conn()
        .query_row(&format!("PRAGMA {name}"), [], |row| row.get::<_, i64>(0))
        .unwrap_or_else(|err| panic!("pragma {name} failed: {err}"))
}

fn explain_plan(db: &Database, sql: &str, params: &[&dyn rusqlite::ToSql]) -> String {
    let mut stmt = db
        .conn()
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .expect("prepare explain");
    stmt.query_map(params, |row| row.get::<_, String>(3))
        .expect("explain query")
        .collect::<rusqlite::Result<Vec<String>>>()
        .expect("collect explain")
        .join(" | ")
}

#[test]
fn open_in_memory_applies_all_migrations() {
    let db = open_in_memory().expect("open in-memory");

    assert_eq!(
        db.schema_version().expect("read schema version"),
        LATEST_VERSION,
        "open_in_memory must leave the schema at the latest version",
    );

    let tables = user_tables(&db);
    for required in REQUIRED_TABLES {
        assert!(
            tables.contains(*required),
            "missing required table `{required}`; got {tables:?}"
        );
    }
    let fingerprints_view: Option<String> = db
        .conn()
        .query_row(
            "SELECT name FROM sqlite_schema WHERE type='view' AND name='fingerprints'",
            [],
            |row| row.get(0),
        )
        .ok();
    assert!(
        fingerprints_view.is_some(),
        "legacy `fingerprints` read interface must remain as a view"
    );
}

#[test]
fn open_in_memory_sets_recommended_pragmas() {
    let db = open_in_memory().expect("open in-memory");

    assert_eq!(pragma_string(&db, "journal_mode").to_lowercase(), "memory");
    assert_eq!(
        pragma_int(&db, "synchronous"),
        1,
        "synchronous must be NORMAL (1)"
    );
    assert_eq!(
        pragma_int(&db, "foreign_keys"),
        1,
        "foreign_keys must be ON"
    );
    assert!(
        pragma_int(&db, "busy_timeout") >= 30_000,
        "busy_timeout must be >= 30s",
    );
    assert_eq!(
        pragma_int(&db, "cache_size"),
        -65_536,
        "cache_size must be -64 MiB (negative ⇒ KiB)",
    );
    assert_eq!(
        pragma_int(&db, "temp_store"),
        2,
        "temp_store must be MEMORY (2)"
    );
}

#[test]
fn open_file_sets_performance_pragmas() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("dupesift.db");
    let db = open_file(&path).expect("open file db");

    assert_eq!(
        pragma_int(&db, "cache_size"),
        -65_536,
        "cache_size must be -64 MiB",
    );
    assert_eq!(
        pragma_int(&db, "temp_store"),
        2,
        "temp_store must be MEMORY (2)"
    );
    assert_eq!(
        pragma_int(&db, "mmap_size"),
        1024 * 1024 * 1024,
        "mmap_size must be 1 GiB for a file-backed db",
    );
}

#[test]
fn v012_indexes_are_used_by_their_target_queries() {
    let db = open_in_memory().expect("open in-memory");
    assert_eq!(db.schema_version().expect("schema version"), LATEST_VERSION);

    let plan = explain_plan(
        &db,
        "SELECT id FROM task_queue \
         WHERE state = 'PENDING' AND kind = ?1 AND enqueued_at <= ?2 \
         ORDER BY priority DESC, enqueued_at ASC, id ASC LIMIT 1",
        &[&"scan", &100_i64],
    );
    assert!(
        plan.contains("idx_task_queue_dequeue"),
        "dequeue must use idx_task_queue_dequeue; got: {plan}",
    );

    let payload = vec![1u8, 2, 3];
    let plan = explain_plan(
        &db,
        "SELECT COUNT(1) FROM task_queue \
         WHERE kind = ?1 AND payload = ?2 AND state IN ('PENDING', 'RUNNING')",
        &[&"scan", &payload],
    );
    assert!(
        plan.contains("idx_task_queue_active_payload"),
        "existence probe must use idx_task_queue_active_payload; got: {plan}",
    );

    let plan = explain_plan(
        &db,
        "SELECT id, trust_level, best_file_id, created_at, updated_at \
         FROM duplicate_groups WHERE trust_level = ?1 ORDER BY id ASC LIMIT ?2 OFFSET ?3",
        &[&"EXACT", &10_i64, &0_i64],
    );
    assert!(
        plan.contains("idx_dup_groups_trust"),
        "trust paging must use idx_dup_groups_trust; got: {plan}",
    );
}

#[test]
fn count_failed_by_payload_query_uses_an_index() {
    // Either index answers this query without a table scan: v017's
    // `(payload, size_bytes) WHERE state = 'FAILED'` partial index or
    // idx_task_queue_dequeue `(state, kind, ...)`. Which one the planner picks on
    // an empty table without statistics changed with the bundled SQLite
    // (rusqlite 0.41, libsqlite3-sys 0.39 picks the dequeue index), so only the
    // scan is a regression.
    let db = open_in_memory().expect("open in-memory");
    let payload = vec![9u8, 8, 7];
    let plan = explain_plan(
        &db,
        "SELECT COUNT(1) FROM task_queue \
         WHERE state = 'FAILED' AND kind = ?1 AND payload = ?2",
        &[&"scan", &payload],
    );
    assert!(
        plan.contains("idx_task_queue_failed_payload") || plan.contains("idx_task_queue_dequeue"),
        "count_failed_by_payload must use an index; got: {plan}",
    );
}

#[test]
fn open_file_enables_wal_and_persists_schema() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("dupesift.db");

    let db = open_file(&path).expect("open file db");
    assert_eq!(
        pragma_string(&db, "journal_mode").to_lowercase(),
        "wal",
        "file-backed db must use WAL mode",
    );
    let initial_version = db.schema_version().expect("schema version");
    assert_eq!(initial_version, LATEST_VERSION);
    drop(db);

    let db2 = open_file(&path).expect("reopen file db");
    assert_eq!(
        db2.schema_version().expect("schema version after reopen"),
        LATEST_VERSION,
        "schema version should survive reopening",
    );
}

#[test]
fn migrations_are_idempotent_when_reapplied() {
    let mut db = open_in_memory().expect("open in-memory");
    let before = db.schema_version().expect("schema version pre");
    let applied = db.run_migrations().expect("re-run migrations");
    let after = db.schema_version().expect("schema version post");

    assert_eq!(before, after);
    assert_eq!(
        applied, 0,
        "no migrations should be re-applied on a fresh DB"
    );
}

#[test]
fn migration_table_records_each_applied_version() {
    let db = open_in_memory().expect("open in-memory");
    let mut stmt = db
        .conn()
        .prepare("SELECT version FROM schema_migrations ORDER BY version")
        .expect("prepare select migrations");
    let recorded: Vec<i64> = stmt
        .query_map([], |row| row.get::<_, i64>(0))
        .expect("query versions")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect versions");

    let expected: Vec<i64> = MIGRATIONS.iter().map(|m| i64::from(m.version)).collect();
    assert_eq!(recorded, expected);
}

/// A released v001 database with files, fingerprints, groups, review decisions and settings is
/// promoted to the latest version: the data is kept, `learned_embeddings` appears, foreign keys stay
/// consistent, and the new table's write path, invalidation trigger and cascade work on the old rows.
#[test]
fn v001_database_promotes_to_latest_with_learned_embeddings() {
    use dupesift_core::types::FileId;
    use dupesift_db::repo::{
        DaemonSettingsRepo, Fingerprint, FingerprintsRepo, LearnedEmbedding, LearnedEmbeddingsRepo,
    };

    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("v001.db");
    {
        let mut conn = rusqlite::Connection::open(&path).expect("open raw");
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        dupesift_db::test_support::run_migrations_set(&mut conn, &MIGRATIONS[..1]).expect("v001");
        conn.execute_batch(
            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,content_hash,duration_ms) \
                VALUES('/synthetic/a.mp4','/synthetic/a.mp4',100,1,1,1,zeroblob(32),300000), \
                      ('/synthetic/b.mp4','/synthetic/b.mp4',100,1,1,1,zeroblob(32),300000); \
             INSERT INTO duplicate_groups(id,trust_level,best_file_id,created_at,updated_at) VALUES(1,'EXACT',1,1,1); \
             INSERT INTO duplicate_group_members(group_id,file_id) VALUES(1,1),(1,2); \
             INSERT INTO review_decisions(file_a,file_b,decision,a_size_bytes,a_mtime_ns,b_size_bytes,b_mtime_ns,decided_at) \
                VALUES(1,2,'keep_both',100,1,100,1,1);",
        )
        .expect("seed v001 rows");
        let fingerprints = FingerprintsRepo::new(&conn);
        for id in [1, 2] {
            fingerprints
                .upsert(&Fingerprint {
                    file_id: FileId(id),
                    tier1_global: vec![7, 7],
                    tier2_temporal: None,
                    format_version: 1,
                    created_at: 1,
                })
                .expect("seed fingerprint");
        }
        DaemonSettingsRepo::new(&conn)
            .save(b"DSET\x02settings")
            .expect("seed settings");
        let version: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(version, 1);
    }

    let db = open_file(&path).expect("promote to latest");
    assert_eq!(db.schema_version().unwrap(), LATEST_VERSION);
    let conn = db.conn();
    let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(count("SELECT COUNT(*) FROM files"), 2);
    assert_eq!(count("SELECT COUNT(*) FROM fingerprint_refs"), 2);
    assert_eq!(count("SELECT COUNT(*) FROM duplicate_group_members"), 2);
    assert_eq!(
        count("SELECT COUNT(*) FROM duplicate_groups WHERE origin = 'phash'"),
        1,
        "promoted groups get origin = 'phash' by default",
    );
    assert_eq!(count("SELECT COUNT(*) FROM review_decisions"), 1);
    assert_eq!(
        DaemonSettingsRepo::new(conn).load().unwrap().as_deref(),
        Some(&b"DSET\x02settings"[..])
    );
    assert_eq!(count("SELECT COUNT(*) FROM learned_embeddings"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);

    let repo = LearnedEmbeddingsRepo::new(conn);
    assert_eq!(repo.counts("m").unwrap().pending, 2);
    let row = LearnedEmbedding {
        file_id: FileId(1),
        model_id: "m".into(),
        content_hash: Some(vec![0; 32]),
        sample_count: 1,
        dims: 2,
        scale: 0.5,
        blob: vec![1, 255],
        reused: 0,
        phashes: None,
    };
    let pending = repo.pending("m", 10).unwrap();
    assert_eq!(pending[0].file_id, FileId(1));
    assert!(repo.store_done(&row, pending[0].source, 2).unwrap());
    assert_eq!(repo.get(FileId(1), "m").unwrap(), Some(row));
    conn.execute("UPDATE files SET mtime_ns = 2 WHERE id = 1", [])
        .unwrap();
    assert!(repo.get(FileId(1), "m").unwrap().is_none());
    assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
}

/// A v002 database (stage 3 precise scan) promotes to v003: stored embeddings stay (without pHashes),
/// existing groups become pHash groups, and the new relation tables cascade and invalidate.
#[test]
fn v002_database_promotes_to_v003_keeping_embeddings() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("v002.db");
    {
        let mut conn = rusqlite::Connection::open(&path).expect("open raw");
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        dupesift_db::test_support::run_migrations_set(&mut conn, &MIGRATIONS[..2]).expect("v002");
        conn.execute_batch(
            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,content_hash,duration_ms) \
                VALUES('/synthetic/a.mp4','/synthetic/a.mp4',100,1,1,1,zeroblob(32),300000), \
                      ('/synthetic/b.mp4','/synthetic/b.mp4',100,1,1,1,zeroblob(32),300000); \
             INSERT INTO duplicate_groups(id,trust_level,best_file_id,created_at,updated_at) VALUES(1,'POSSIBLE',1,1,1); \
             INSERT INTO duplicate_group_members(group_id,file_id) VALUES(1,1),(1,2); \
             INSERT INTO learned_embeddings(file_id,model_id,status,content_hash,sample_count,dims,scale,blob,created_at) \
                VALUES(1,'m','DONE',zeroblob(32),1,2,0.5,x'01ff',5);",
        )
        .expect("seed v002 rows");
    }

    let db = open_file(&path).expect("promote to latest");
    assert_eq!(db.schema_version().unwrap(), LATEST_VERSION);
    let conn = db.conn();
    let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(
        count("SELECT COUNT(*) FROM learned_embeddings WHERE phashes IS NULL"),
        1
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM duplicate_groups WHERE origin = 'phash'"),
        1
    );
    conn.execute_batch(
        "INSERT INTO learned_relations(file_a,file_b,version,matched,created_at) VALUES(1,2,'v',1,1); \
         INSERT INTO learned_verified(file_id,version,embedding_created_at) VALUES(1,'v',5);",
    )
    .unwrap();
    assert!(
        conn.execute(
            "INSERT INTO duplicate_groups(trust_level,created_at,updated_at,origin) VALUES('POSSIBLE',1,1,'other')",
            [],
        )
        .is_err(),
        "origin is checked"
    );
    // Content change: the embedding row goes, and with it the relations and the verified marker.
    conn.execute("UPDATE files SET mtime_ns = 2 WHERE id = 1", [])
        .unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM learned_relations"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM learned_verified"), 0);

    // In-place embedding update (e.g. store_done ON CONFLICT DO UPDATE):
    // updating embedding content (blob, content_hash, phashes) invalidates relations and verified marker.
    conn.execute_batch(
        "INSERT INTO learned_embeddings(file_id,model_id,status,content_hash,sample_count,dims,scale,blob,created_at) \
            VALUES(1,'m','DONE',zeroblob(32),1,2,0.5,x'01ff',5); \
         INSERT INTO learned_relations(file_a,file_b,version,matched,created_at) VALUES(1,2,'v',1,1); \
         INSERT INTO learned_verified(file_id,version,embedding_created_at) VALUES(1,'v',5);",
    )
    .unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM learned_relations"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM learned_verified"), 1);

    // Updating a non-embedding metadata column (e.g. reused) does NOT invalidate.
    conn.execute(
        "UPDATE learned_embeddings SET reused = reused + 1 WHERE file_id = 1",
        [],
    )
    .unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM learned_relations"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM learned_verified"), 1);

    // Updating an embedding column (blob) DOES invalidate.
    conn.execute(
        "UPDATE learned_embeddings SET blob = x'02fe' WHERE file_id = 1",
        [],
    )
    .unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM learned_relations"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM learned_verified"), 0);

    conn.execute_batch(
        "INSERT INTO learned_relations(file_a,file_b,version,matched,created_at) VALUES(1,2,'v',1,1);",
    )
    .unwrap();
    conn.execute("DELETE FROM files WHERE id = 2", []).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM learned_relations"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
}

/// A v003 database (released in v0.6.x) promotes to v004: files and delete batches stay, nothing
/// is kept yet so the re-download list is unchanged, and keep rows follow their file.
#[test]
fn v003_database_promotes_to_v004_with_empty_redownload_keeps() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("v003.db");
    {
        let mut conn = rusqlite::Connection::open(&path).expect("open raw");
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        dupesift_db::test_support::run_migrations_set(&mut conn, &MIGRATIONS[..3]).expect("v003");
        conn.execute_batch(
            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,content_hash,deleted_at) \
                VALUES('/synthetic/old.mp4','/synthetic/old.mp4',100,1,1,1,zeroblob(32),5); \
             INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,content_hash) \
                VALUES('/synthetic/back.mp4','/synthetic/back.mp4',100,1,1,1,zeroblob(32)); \
             INSERT INTO delete_batches(id,group_id,trust_level,group_dropped,mode,created_at,status) \
                VALUES(1,0,'EXACT',1,'TRASH',5,'COMMITTED'); \
             INSERT INTO delete_batch_files(batch_id,file_id,path,role) \
                VALUES(1,1,'/synthetic/old.mp4','DELETED');",
        )
        .expect("seed v003 rows");
    }

    let db = open_file(&path).expect("promote to latest");
    assert_eq!(db.schema_version().unwrap(), LATEST_VERSION);
    let conn = db.conn();
    let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(count("SELECT COUNT(*) FROM redownload_dismissals"), 0);
    let files = dupesift_db::repo::FilesRepo::new(conn);
    let listed = files.list_redownloads().unwrap();
    assert_eq!(
        listed.iter().map(|r| r.file_id.0).collect::<Vec<_>>(),
        vec![2]
    );
    assert_eq!(listed[0].batch_id, 1);

    files
        .keep_redownloads(&[dupesift_core::types::FileId(2)], 9)
        .unwrap();
    assert!(files.list_redownloads().unwrap().is_empty());
    conn.execute("DELETE FROM files WHERE id = 2", []).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM redownload_dismissals"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
}

/// A v004 database (released in v0.6.8) promotes to v005: audio fingerprints stored before the
/// AUD2 tagged format are cleared once (they were cleared on every start before), AUD2 rows stay.
#[test]
fn v004_database_promotes_to_v005_clearing_untagged_audio() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("v004.db");
    {
        let mut conn = rusqlite::Connection::open(&path).expect("open raw");
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        dupesift_db::test_support::run_migrations_set(&mut conn, &MIGRATIONS[..4]).expect("v004");
        conn.execute_batch(
            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,content_hash) \
                VALUES('/synthetic/a.mp4','/synthetic/a.mp4',100,1,1,1,zeroblob(32)), \
                      ('/synthetic/b.mp4','/synthetic/b.mp4',100,1,1,1,zeroblob(32)), \
                      ('/synthetic/c.mp4','/synthetic/c.mp4',100,1,1,1,zeroblob(32)); \
             INSERT INTO fingerprint_signals(file_id,edge_hash,center_crop_phash,audio_fingerprint) \
                VALUES(1,0,0,x'4155443201'),(2,0,0,x'01020304'),(3,0,0,NULL);",
        )
        .expect("seed v004 rows");
    }

    let mut conn = rusqlite::Connection::open(&path).unwrap();
    dupesift_db::test_support::run_migrations_set(&mut conn, &MIGRATIONS[..5]).unwrap();
    let audio = |id: i64| -> Option<Vec<u8>> {
        conn.query_row(
            "SELECT audio_fingerprint FROM fingerprint_signals WHERE file_id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        audio(1).as_deref(),
        Some(&b"AUD2\x01"[..]),
        "tagged audio kept"
    );
    assert_eq!(audio(2), None, "untagged audio cleared");
    assert_eq!(audio(3), None);
}

#[test]
fn v006_promotes_to_v007_resetting_only_audio_once() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("audio.db");
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        dupesift_db::test_support::run_migrations_set(&mut conn, &MIGRATIONS[..6]).unwrap();
        conn.execute_batch(
            "INSERT INTO files(id,path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at)
             VALUES(1,'/synthetic/a.mp4','/synthetic/a.mp4',100,1,1,1);
             INSERT INTO fingerprint_signals(file_id,edge_hash,center_crop_phash,audio_fingerprint)
             VALUES(1,17,23,x'41554432000000000000000000000000');",
        )
        .unwrap();
    }
    let db = open_file(&path).unwrap();
    let read = |conn: &rusqlite::Connection| {
        conn.query_row("SELECT edge_hash,center_crop_phash,audio_fingerprint FROM fingerprint_signals WHERE file_id=1", [],
            |r| Ok((r.get::<_,i64>(0)?, r.get::<_,i64>(1)?, r.get::<_,Option<Vec<u8>>>(2)?))).unwrap()
    };
    assert_eq!(read(db.conn()), (17, 23, None));
    assert_eq!(
        db.conn()
            .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
        0
    );
    db.conn()
        .execute(
            "UPDATE fingerprint_signals SET audio_fingerprint=?1",
            [b"AUD3U".as_slice()],
        )
        .unwrap();
    drop(db);
    assert_eq!(
        read(open_file(&path).unwrap().conn()),
        (17, 23, Some(b"AUD3U".to_vec()))
    );
}

/// A v007 database promotes to v008 with every existing decision still in force (no recheck, no
/// prior fingerprint) and intact foreign keys; the new triggers then mark a changed tier-1.
#[test]
fn v007_promotes_to_v008_keeping_decisions_in_force() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("recheck.db");
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON").unwrap();
        dupesift_db::test_support::run_migrations_set(&mut conn, &MIGRATIONS[..7]).unwrap();
        conn.execute_batch(
            "INSERT INTO files(id,path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at)
             VALUES(1,'/synthetic/a.mp4','/synthetic/a.mp4',100,1,1,1),
                   (2,'/synthetic/b.mp4','/synthetic/b.mp4',100,1,1,1);
             INSERT INTO fingerprint_blobs(id,hash,data) VALUES(1,x'01',x'aa'),(2,x'02',x'bb');
             INSERT INTO fingerprint_refs(file_id,tier1_id,format_version,created_at)
             VALUES(1,1,9,1),(2,2,9,1);
             INSERT INTO review_decisions(file_a,file_b,decision,a_size_bytes,a_mtime_ns,b_size_bytes,b_mtime_ns,decided_at)
             VALUES(1,2,'not_duplicate',100,1,100,1,5);",
        )
        .unwrap();
    }
    let db = open_file(&path).unwrap();
    let conn = db.conn();
    let row = || {
        conn.query_row(
            "SELECT decision,decided_at,recheck_since,a_prior_tier1,b_prior_tier1 FROM review_decisions",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<Vec<u8>>>(3)?,
                    r.get::<_, Option<Vec<u8>>>(4)?,
                ))
            },
        )
        .unwrap()
    };
    assert_eq!(row(), ("not_duplicate".to_owned(), 5, None, None, None));
    let repo = dupesift_db::repo::ReviewDecisionsRepo::new(conn);
    assert_eq!(repo.list_valid().unwrap().len(), 1);
    assert_eq!(
        conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        0
    );
    conn.execute("DELETE FROM fingerprint_refs WHERE file_id=2", [])
        .unwrap();
    assert_eq!(row().4.as_deref(), Some(&[2u8][..]), "old tier-1 hash kept");
    conn.execute_batch(
        "INSERT INTO fingerprint_blobs(id,hash,data) VALUES(3,x'03',x'cc');
         INSERT INTO fingerprint_refs(file_id,tier1_id,format_version,created_at) VALUES(2,3,9,2);",
    )
    .unwrap();
    let after = row();
    assert!(after.2.is_some() && after.4.is_none(), "{after:?}");
    assert!(repo.list_valid().unwrap().is_empty());
}

/// A released v004 database promotes through v006: delete journal rows written before v006 are
/// marked disposed (`disposed_at = 0`) so their recovery keeps the old absence-based inference,
/// while rows written afterwards start undisposed.
#[test]
fn v004_database_promotes_to_v006_marking_existing_delete_rows_disposed() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("v004-delete.db");
    {
        let mut conn = rusqlite::Connection::open(&path).expect("open raw");
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        dupesift_db::test_support::run_migrations_set(&mut conn, &MIGRATIONS[..4]).expect("v004");
        conn.execute_batch(
            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,content_hash) \
                VALUES('/synthetic/a.mp4','/synthetic/a.mp4',100,1,1,1,zeroblob(32)); \
             INSERT INTO delete_batches(group_id,trust_level,non_transitive,best_file_id,group_dropped,mode,created_at,status) \
                VALUES(0,'EXACT',0,NULL,0,'TRASH',1,'PENDING'); \
             INSERT INTO delete_batch_files(batch_id,file_id,path,role) \
                VALUES(1,1,'/synthetic/a.mp4','DELETED');",
        )
        .expect("seed v004 delete journal");
    }

    let db = open_file(&path).expect("promote to latest");
    assert_eq!(db.schema_version().unwrap(), LATEST_VERSION);
    let journal = dupesift_db::repo::DeleteJournalRepo::new(db.conn());
    assert!(
        journal
            .disposed_files(1)
            .unwrap()
            .contains(&dupesift_core::types::FileId(1)),
        "pre-v006 rows keep absence-based recovery"
    );
    let fresh = journal
        .record_redownload_pending(
            dupesift_db::repo::DeleteBatchMode::Trash,
            &[(dupesift_core::types::FileId(1), "/synthetic/a.mp4".into())],
            2,
        )
        .unwrap();
    assert!(journal.disposed_files(fresh).unwrap().is_empty());
    journal
        .mark_disposed(fresh, dupesift_core::types::FileId(1), 3)
        .unwrap();
    assert_eq!(journal.disposed_files(fresh).unwrap().len(), 1);
    let fk: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(fk, 0);
}

#[test]
fn migrations_apply_in_a_single_transaction() {
    use dupesift_db::test_support::run_failing_migration;

    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("dupesift.db");
    let mut db = open_file(&path).expect("open file db");

    let err = run_failing_migration(&mut db).expect_err("failing migration must error");
    let msg = err.to_string();
    assert!(
        msg.contains("no such table"),
        "error must surface the underlying SQL failure: {msg}"
    );

    let canary_exists: Option<String> = db
        .conn()
        .query_row(
            "SELECT name FROM sqlite_schema WHERE type='table' AND name='rollback_canary'",
            [],
            |row| row.get(0),
        )
        .optional()
        .expect("query canary");
    assert!(
        canary_exists.is_none(),
        "rollback_canary must not exist after a failed migration",
    );
}

#[test]
fn schema_includes_expected_indexes() {
    let db = open_in_memory().expect("open in-memory");
    let mut stmt = db
        .conn()
        .prepare("SELECT name FROM sqlite_schema WHERE type='index' AND name NOT LIKE 'sqlite_%'")
        .expect("prepare index list");
    let indexes: BTreeSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .expect("query indexes")
        .collect::<Result<_, _>>()
        .expect("collect indexes");

    for required in [
        "idx_files_path_key",
        "idx_files_content_hash",
        "idx_fingerprint_refs_tier1_id",
        "idx_similarity_edges_group",
        "idx_task_queue_state",
    ] {
        assert!(
            indexes.contains(required),
            "missing required index `{required}`; got {indexes:?}",
        );
    }
}

#[test]
fn compact_if_fragmented_shrinks_only_past_threshold() {
    let dir = tempdir().expect("tempdir");
    let db = open_file(&dir.path().join("frag.db")).expect("open db");
    db.conn()
        .execute_batch(
            "CREATE TABLE scratch(x BLOB);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
             INSERT INTO scratch SELECT zeroblob(4000) FROM n;
             DELETE FROM scratch;",
        )
        .expect("fragment");
    // 빈 페이지가 기준보다 적으면 건드리지 않는다.
    assert_eq!(
        db.compact_if_fragmented(u64::MAX, 0.0).expect("check"),
        None
    );
    let (before, after) = db
        .compact_if_fragmented(1, 0.2)
        .expect("compact")
        .expect("fragmented db must be compacted");
    assert!(after * 2 < before, "before {before} after {after}");
    // 줄인 뒤에는 빈 페이지가 없어 다시 돌지 않는다.
    assert_eq!(db.compact_if_fragmented(1, 0.2).expect("recheck"), None);
}

#[test]
fn vacuum_into_produces_readable_snapshot() {
    let src_dir = tempdir().expect("src tempdir");
    let src_path = src_dir.path().join("source.db");
    let dest_path = src_dir.path().join("snapshot.db");

    let db = open_file(&src_path).expect("open source db");
    let expected_version = db.schema_version().expect("schema_version");

    db.vacuum_into(&dest_path).expect("vacuum_into");

    assert!(dest_path.exists(), "snapshot file must be created");

    let snap = open_file(&dest_path).expect("open snapshot db");
    assert_eq!(
        snap.schema_version().expect("schema_version on snapshot"),
        expected_version,
        "snapshot schema version must match the source",
    );
}

#[test]
fn vacuum_into_fails_when_dest_exists() {
    let dir = tempdir().expect("tempdir");
    let src_path = dir.path().join("source.db");
    let dest_path = dir.path().join("snapshot.db");

    let db = open_file(&src_path).expect("open source db");
    db.vacuum_into(&dest_path).expect("first vacuum_into");

    assert!(
        db.vacuum_into(&dest_path).is_err(),
        "vacuum_into must fail when destination already exists",
    );
}
