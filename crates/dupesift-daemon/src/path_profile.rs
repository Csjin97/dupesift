use dupesift_core::Result;
#[cfg(not(windows))]
use dupesift_db::repo::SystemMetadataRepo;
#[cfg(not(windows))]
use dupesift_db::{map_err, table_exists};
use rusqlite::Connection;

pub const PROFILE_KEY: &str = "path_identity_format";
pub const FORMAT_VERSION: u32 = 1;
pub const PLAN_PREFIX: &str = "plan-path-rebuild-";

pub fn requires_rebuild(conn: &Connection) -> Result<bool> {
    #[cfg(windows)]
    {
        let _ = conn;
        Ok(false)
    }
    #[cfg(not(windows))]
    {
        // Backup extraction also reads old or partial databases, so every table may be missing.
        if table_exists(conn, "system_metadata")?
            && let Some(value) = SystemMetadataRepo::new(conn).get(PROFILE_KEY)?
        {
            return Ok(value.parse::<u32>().ok() != Some(FORMAT_VERSION));
        }
        for table in [
            "files",
            "task_queue",
            "scan_state",
            "scan_directories",
            "progress_paths",
            "staging_review_decisions",
            "delete_batch_files",
        ] {
            if table_exists(conn, table)? {
                let has_rows: bool = conn
                    .query_row(
                        &format!("SELECT EXISTS(SELECT 1 FROM {table})"),
                        [],
                        |row| row.get(0),
                    )
                    .map_err(map_err)?;
                if has_rows {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

#[must_use]
pub fn is_rebuild_plan(plan_id: &str) -> bool {
    plan_id.starts_with(PLAN_PREFIX)
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use dupesift_db::repo::{FilesRepo, NewFile};

    #[test]
    fn pre_change_path_rows_require_rebuild_but_empty_database_does_not() {
        let db = dupesift_db::open_in_memory().unwrap();
        assert!(!requires_rebuild(db.conn()).unwrap());

        FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: dupesift_core::NormalizedPath::new("/synthetic/a.mp4"),
                ..NewFile::default()
            })
            .unwrap();
        assert!(requires_rebuild(db.conn()).unwrap());

        SystemMetadataRepo::new(db.conn())
            .set(PROFILE_KEY, &FORMAT_VERSION.to_string())
            .unwrap();
        assert!(!requires_rebuild(db.conn()).unwrap());
    }

    #[test]
    fn legacy_database_without_metadata_tables_is_inspected_without_error() {
        let conn = Connection::open_in_memory().unwrap();
        assert!(!requires_rebuild(&conn).unwrap());
        conn.execute_batch("CREATE TABLE files (id INTEGER PRIMARY KEY, path TEXT NOT NULL);")
            .unwrap();
        assert!(!requires_rebuild(&conn).unwrap());
        conn.execute_batch("INSERT INTO files VALUES (1, '/synthetic/a.mp4');")
            .unwrap();
        assert!(requires_rebuild(&conn).unwrap());
    }

    #[test]
    fn unknown_path_identity_version_requires_rebuild() {
        let db = dupesift_db::open_in_memory().unwrap();
        SystemMetadataRepo::new(db.conn())
            .set(PROFILE_KEY, "unknown")
            .unwrap();
        assert!(requires_rebuild(db.conn()).unwrap());
    }
}
