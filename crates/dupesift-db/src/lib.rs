#![allow(missing_docs)]
#![forbid(unsafe_code)]

mod connection;
mod migrations;
pub mod repo;

/// Maximum bound parameters per `SQLite` `IN (…)` chunk (safely under the legacy 999 limit).
pub(crate) const SQLITE_IN_BATCH: usize = 900;

/// `?,?,…` for an `IN (…)` list of `n` bound parameters.
#[must_use]
pub fn placeholders(n: usize) -> String {
    vec!["?"; n].join(",")
}

/// Splits `items` into [`SQLITE_IN_BATCH`] chunks and invokes `f(chunk, placeholders)` for each.
pub(crate) fn for_each_in_chunk<T>(
    items: &[T],
    f: impl FnMut(&[T], &str) -> dupesift_core::Result<()>,
) -> dupesift_core::Result<()> {
    for_each_in_chunk_of(items, SQLITE_IN_BATCH, f)
}

/// [`for_each_in_chunk`] with an explicit chunk size, for queries whose batch size was chosen
/// separately (query plan or statement-cache reuse); `chunk_size` must stay under [`SQLITE_IN_BATCH`]
/// bound parameters per chunk.
pub(crate) fn for_each_in_chunk_of<T>(
    items: &[T],
    chunk_size: usize,
    mut f: impl FnMut(&[T], &str) -> dupesift_core::Result<()>,
) -> dupesift_core::Result<()> {
    for chunk in items.chunks(chunk_size) {
        let placeholders = placeholders(chunk.len());
        f(chunk, &placeholders)?;
    }
    Ok(())
}

/// Executes a statement once per [`SQLITE_IN_BATCH`] chunk of `items` and sums affected rows.
pub(crate) fn execute_in_chunks<T, P>(
    conn: &rusqlite::Connection,
    items: &[T],
    build_sql: impl Fn(&str) -> String,
    bind: impl Fn(&T) -> P,
) -> dupesift_core::Result<usize>
where
    P: rusqlite::ToSql,
{
    let mut total = 0usize;
    for_each_in_chunk(items, |chunk, ph| {
        let sql = build_sql(ph);
        total += conn
            .execute(&sql, rusqlite::params_from_iter(chunk.iter().map(&bind)))
            .map_err(map_err)?;
        Ok(())
    })?;
    Ok(total)
}

pub use connection::{
    BootstrapCompatibility, ConnectionRole, Database, ExitCheckpoint, ReadonlyConnection,
    checkpoint_on_exit, inspect_compatibility, map_err, open_in_memory, open_raw_readonly,
    open_runtime, prepare_file, quick_check_ok, table_exists, validate_migration_history,
    with_savepoint,
};
// 테스트·측정 도구의 기존 준비 진입점 호환.
pub use connection::prepare_file as open_file;
pub use migrations::{LATEST_VERSION, MIGRATIONS, Migration};

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    use dupesift_core::Result;
    use rusqlite::Connection;

    use crate::connection::map_err;
    use crate::migrations::{Migration, run_pending_migrations};

    pub fn run_migrations_set(conn: &mut Connection, set: &[Migration]) -> Result<usize> {
        run_pending_migrations(conn, set)
    }

    pub fn create_file_with_migrations(path: &std::path::Path, set: &[Migration]) -> Result<()> {
        let mut conn = Connection::open(path).map_err(map_err)?;
        run_pending_migrations(&mut conn, set).map(|_| ())
    }

    pub fn run_failing_migration(db: &mut crate::Database) -> Result<()> {
        let bad = [Migration {
            version: 999,
            name: "intentional_failure",
            sql: "CREATE TABLE rollback_canary (id INTEGER PRIMARY KEY);\n\
                  INSERT INTO no_such_table VALUES (1);",
        }];
        apply_unsequenced(db.conn_mut(), &bad)?;
        Ok(())
    }

    fn apply_unsequenced(conn: &mut Connection, set: &[Migration]) -> Result<()> {
        run_pending_migrations(conn, crate::MIGRATIONS)?;
        for m in set {
            let tx = conn.transaction().map_err(map_err)?;
            tx.execute_batch(m.sql).map_err(map_err)?;
            tx.commit().map_err(map_err)?;
        }
        Ok(())
    }
}
