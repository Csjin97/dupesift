use std::collections::BTreeSet;

use dupesift_core::Result;
use dupesift_core::types::FileId;
use rusqlite::Connection;

use crate::connection::map_err;

const ACTIVE_TIER2_DIFFERENCE_SQL: &str = "SELECT fp.file_id FROM fingerprint_refs fp \
     INNER JOIN files f ON f.id = fp.file_id \
     LEFT JOIN whole_index_files i ON i.file_id = fp.file_id \
     WHERE f.deleted_at IS NULL AND fp.tier2_id IS NOT NULL AND i.file_id IS NULL \
     UNION ALL \
     SELECT i.file_id FROM whole_index_files i \
     LEFT JOIN fingerprint_refs fp ON fp.file_id = i.file_id \
     LEFT JOIN files f ON f.id = i.file_id \
     WHERE fp.tier2_id IS NULL \
        OR f.id IS NULL OR f.deleted_at IS NOT NULL";

pub struct WholeIndexRepo<'a> {
    conn: &'a Connection,
}

impl<'a> WholeIndexRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn add_files(&self, files: impl IntoIterator<Item = FileId>) -> Result<()> {
        let mut insert = self
            .conn
            .prepare_cached("INSERT OR IGNORE INTO whole_index_files (file_id) VALUES (?1)")
            .map_err(map_err)?;
        for file_id in files {
            insert.execute([file_id.0]).map_err(map_err)?;
        }
        Ok(())
    }

    pub fn remove_file(&self, file_id: FileId) -> Result<()> {
        self.conn
            .execute(
                "DELETE FROM whole_index_files WHERE file_id = ?1",
                [file_id.0],
            )
            .map_err(map_err)?;
        Ok(())
    }

    pub fn clear(&self) -> Result<()> {
        self.conn
            .execute("DELETE FROM whole_index_files", [])
            .map_err(map_err)?;
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn difference_from_active_tier2(&self) -> Result<Vec<FileId>> {
        let mut stmt = self
            .conn
            .prepare_cached(ACTIVE_TIER2_DIFFERENCE_SQL)
            .map_err(map_err)?;
        let mut ids = stmt
            .query_map([], |row| Ok(FileId(row.get::<_, i64>(0)?)))
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        ids.sort_unstable();
        Ok(ids)
    }

    pub fn difference_is_within(&self, changed: &BTreeSet<FileId>) -> Result<bool> {
        let mut stmt = self
            .conn
            .prepare_cached(ACTIVE_TIER2_DIFFERENCE_SQL)
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| Ok(FileId(row.get::<_, i64>(0)?)))
            .map_err(map_err)?;

        for row in rows {
            if !changed.contains(&row.map_err(map_err)?) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn file_count(&self) -> Result<usize> {
        self.conn
            .query_row("SELECT COUNT(*) FROM whole_index_files", [], |row| {
                row.get::<_, i64>(0)
            })
            .map_err(map_err)
            .map(|n| usize::try_from(n).unwrap_or(0))
    }

    pub fn has_files(&self) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM whole_index_files)",
                [],
                |row| row.get(0),
            )
            .map_err(map_err)
    }
}
