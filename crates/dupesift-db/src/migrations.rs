use dupesift_core::{Error, Result};
use rusqlite::Connection;

use crate::connection::map_err;

#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

/// Schema history. v001 is the dupesift baseline and shipped in a release, so it is immutable: every
/// change appends a new version (see the db-migration skill for the procedure, including rebuilding
/// referenced tables with foreign keys switched off outside the transaction). Upgrade, decision and
/// crash tests start from `MIGRATIONS[..1]` (the released v001 schema).
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "dupesift_baseline",
        sql: include_str!("schema/v001.sql"),
    },
    Migration {
        version: 2,
        name: "learned_embeddings",
        sql: include_str!("schema/v002.sql"),
    },
    Migration {
        version: 3,
        name: "precise_verification",
        sql: include_str!("schema/v003.sql"),
    },
    Migration {
        version: 4,
        name: "redownload_dismissals",
        sql: include_str!("schema/v004.sql"),
    },
    Migration {
        version: 5,
        name: "clear_legacy_audio",
        sql: include_str!("schema/v005.sql"),
    },
    Migration {
        version: 6,
        name: "delete_disposed_at",
        sql: include_str!("schema/v006.sql"),
    },
    Migration {
        version: 7,
        name: "reset_audio_for_aud3",
        sql: include_str!("schema/v007.sql"),
    },
    Migration {
        version: 8,
        name: "review_decision_recheck",
        sql: include_str!("schema/v008.sql"),
    },
];

pub const LATEST_VERSION: u32 = latest_version_const();

const fn latest_version_const() -> u32 {
    let mut max = 0u32;
    let mut i = 0;
    while i < MIGRATIONS.len() {
        if MIGRATIONS[i].version > max {
            max = MIGRATIONS[i].version;
        }
        i += 1;
    }
    max
}

pub fn run_pending_migrations(conn: &mut Connection, set: &[Migration]) -> Result<usize> {
    crate::connection::register_functions(conn)?;
    ensure_migration_table(conn)?;
    validate_sequence(set)?;

    let current: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )
        .map_err(map_err)?;

    let mut applied = 0usize;
    for migration in set {
        if i64::from(migration.version) <= current {
            continue;
        }
        apply_one(conn, migration)?;
        applied += 1;
    }
    Ok(applied)
}

fn ensure_migration_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (\
             version    INTEGER PRIMARY KEY,\
             name       TEXT    NOT NULL,\
             applied_at INTEGER NOT NULL\
         ) STRICT;",
    )
    .map_err(map_err)
}

fn validate_sequence(set: &[Migration]) -> Result<()> {
    let mut expected: u32 = 1;
    for migration in set {
        if migration.version != expected {
            return Err(Error::Database(format!(
                "migration sequence broken at V{:03}: expected V{:03}",
                migration.version, expected,
            )));
        }
        expected = expected
            .checked_add(1)
            .ok_or_else(|| Error::Database("migration version overflow".into()))?;
    }
    Ok(())
}

fn apply_one(conn: &mut Connection, migration: &Migration) -> Result<()> {
    let tx = conn.transaction().map_err(map_err)?;
    tx.execute_batch(migration.sql).map_err(map_err)?;
    tx.execute(
        "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, strftime('%s','now'))",
        rusqlite::params![migration.version, migration.name],
    )
    .map_err(map_err)?;
    tx.commit().map_err(map_err)?;
    tracing::info!(
        version = migration.version,
        name = migration.name,
        "applied migration",
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress_indexed_bytes(conn: &Connection) -> u64 {
        crate::repo::ProgressRepo::new(conn)
            .totals()
            .unwrap()
            .indexed_bytes
    }

    #[test]
    fn progress_counts_fingerprinted_files_without_hash() {
        let mut conn = Connection::open_in_memory().unwrap();
        run_pending_migrations(&mut conn, MIGRATIONS).unwrap();
        conn.execute("INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at) VALUES('/s/a.mp4','/s/a.mp4',100,1,1,1)", []).unwrap();
        assert_eq!(progress_indexed_bytes(&conn), 0, "지문 전에는 미완료");
        let fingerprints = crate::repo::FingerprintsRepo::new(&conn);
        fingerprints
            .upsert(&crate::repo::Fingerprint {
                file_id: dupesift_core::FileId(1),
                tier1_global: vec![1, 2],
                tier2_temporal: None,
                format_version: 1,
                created_at: 1,
            })
            .unwrap();
        let files = crate::repo::FilesRepo::new(&conn);
        assert_eq!(files.count_active_indexed().unwrap(), 1);
        assert_eq!(progress_indexed_bytes(&conn), 100);
        fingerprints.delete(dupesift_core::FileId(1)).unwrap();
        assert_eq!(files.count_active_indexed().unwrap(), 0);
        assert_eq!(
            progress_indexed_bytes(&conn),
            0,
            "ForceUpsert 해체는 완료에서 뺀다"
        );
    }

    #[test]
    fn latest_version_matches_listed_migrations() {
        let max = MIGRATIONS.iter().map(|m| m.version).max().unwrap_or(0);
        assert_eq!(LATEST_VERSION, max);
    }

    #[test]
    fn migrations_are_sequenced_from_one() {
        validate_sequence(MIGRATIONS).expect("shipped migrations must be dense from V001");
    }

    #[test]
    fn validate_sequence_rejects_gap() {
        let bad = [Migration {
            version: 2,
            name: "skips_v1",
            sql: "",
        }];
        let err = validate_sequence(&bad).expect_err("gap must be rejected");
        let msg = err.to_string();
        assert!(msg.contains("V002") && msg.contains("V001"), "got: {msg}");
    }

    #[test]
    fn progress_revision_tracks_all_progress_writes() {
        let mut conn = Connection::open_in_memory().unwrap();
        run_pending_migrations(&mut conn, MIGRATIONS).unwrap();
        conn.execute_batch("INSERT INTO task_queue(kind,state,priority,enqueued_at,path) VALUES('scan','PENDING',0,0,'/synthetic/a.mp4');").unwrap();
        let revision = || {
            conn.query_row(
                "SELECT CAST(value AS INTEGER) FROM system_metadata WHERE key='progress_revision'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
        };
        let mut previous = revision();
        assert_eq!(
            crate::repo::ProgressRepo::new(&conn)
                .totals()
                .unwrap()
                .pending,
            1
        );
        for sql in [
            "UPDATE task_queue SET state='RUNNING'",
            "UPDATE task_queue SET state='DONE'",
            "UPDATE task_queue SET state='FAILED'",
            "DELETE FROM task_queue",
            "INSERT INTO progress_paths(identity,indexed) VALUES('p:/synthetic/b.mp4',1)",
            "UPDATE progress_paths SET indexed=0",
            "DELETE FROM progress_paths",
        ] {
            conn.execute_batch(sql).unwrap();
            let current = revision();
            assert!(current > previous, "revision did not advance: {sql}");
            previous = current;
        }
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
            0
        );
    }
}
