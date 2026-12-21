//! Directories the reconcile probe listed as empty while active files are recorded under them
//! (`docs/design/missing-hold.md`). Removal of those files waits for the user.

use dupesift_core::{NormalizedPath, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::connection::map_err;
use crate::repo::FilesRepo;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingHoldRecord {
    pub dir_key: String,
    pub dir_path: String,
    pub root_key: String,
    pub file_count: u32,
    pub files_digest: Vec<u8>,
    pub revision: i64,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    pub last_online_at: Option<i64>,
}

/// Active files under a held directory and the digest that identifies that exact set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldFiles {
    pub paths: Vec<NormalizedPath>,
    pub digest: Vec<u8>,
    pub last_seen_at: Option<i64>,
}

pub struct MissingHoldsRepo<'a> {
    conn: &'a Connection,
}

const COLUMNS: &str = "dir_key, dir_path, root_key, file_count, files_digest, revision, \
                       first_seen_at, last_seen_at, last_online_at";

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<MissingHoldRecord> {
    Ok(MissingHoldRecord {
        dir_key: row.get(0)?,
        dir_path: row.get(1)?,
        root_key: row.get(2)?,
        file_count: row.get(3)?,
        files_digest: row.get(4)?,
        revision: row.get(5)?,
        first_seen_at: row.get(6)?,
        last_seen_at: row.get(7)?,
        last_online_at: row.get(8)?,
    })
}

impl<'a> MissingHoldsRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Active files under `dir` (subtree, compare-key bounds) and their digest over sorted
    /// `(id, size_bytes, mtime_ns)`.
    pub fn held_files(&self, dir: &NormalizedPath) -> Result<HeldFiles> {
        let mut files = FilesRepo::new(self.conn).list_active_under_root(dir)?;
        files.sort_by_key(|f| f.id.0);
        let mut hasher = blake3::Hasher::new();
        for f in &files {
            hasher.update(&f.id.0.to_le_bytes());
            hasher.update(&f.size_bytes.to_le_bytes());
            hasher.update(&f.mtime_ns.to_le_bytes());
        }
        Ok(HeldFiles {
            last_seen_at: files.iter().map(|f| f.last_seen_at).max(),
            paths: files.into_iter().map(|f| f.path).collect(),
            digest: hasher.finalize().as_bytes().to_vec(),
        })
    }

    /// Records one empty-listing observation of `dir`. No active files under it clears the hold.
    pub fn observe(&self, dir: &NormalizedPath, root: &NormalizedPath, now: i64) -> Result<()> {
        let key = dir.compare_key();
        let held = self.held_files(dir)?;
        if held.paths.is_empty() {
            return self.clear(&key);
        }
        let count = u32::try_from(held.paths.len()).unwrap_or(u32::MAX);
        self.conn
            .prepare_cached(
                "INSERT INTO missing_holds (dir_key, dir_path, root_key, file_count, files_digest, \
                 revision, first_seen_at, last_seen_at, last_online_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?6, ?7) \
                 ON CONFLICT(dir_key) DO UPDATE SET \
                   revision = revision + (files_digest IS NOT excluded.files_digest), \
                   file_count = excluded.file_count, \
                   files_digest = excluded.files_digest, \
                   root_key = excluded.root_key, \
                   last_seen_at = excluded.last_seen_at",
            )
            .map_err(map_err)?
            .execute(params![
                key,
                dir.as_str(),
                root.compare_key(),
                count,
                held.digest,
                now,
                held.last_seen_at
            ])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn get(&self, dir_key: &str) -> Result<Option<MissingHoldRecord>> {
        self.conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM missing_holds WHERE dir_key = ?1"),
                params![dir_key],
                row_to_record,
            )
            .optional()
            .map_err(map_err)
    }

    /// Holds not dismissed at their current revision, oldest first.
    pub fn list_visible(&self) -> Result<Vec<MissingHoldRecord>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT {COLUMNS} FROM missing_holds \
                 WHERE dismissed_rev IS NOT revision ORDER BY first_seen_at, dir_key"
            ))
            .map_err(map_err)?;
        stmt.query_map([], row_to_record)
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)
    }

    pub fn visible_count(&self) -> Result<u32> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM missing_holds WHERE dismissed_rev IS NOT revision",
                [],
                |row| row.get(0),
            )
            .map_err(map_err)
    }

    pub fn dismiss(&self, dir_key: &str, revision: i64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE missing_holds SET dismissed_rev = ?2 WHERE dir_key = ?1",
                params![dir_key, revision],
            )
            .map_err(map_err)?;
        Ok(())
    }

    pub fn clear(&self, dir_key: &str) -> Result<()> {
        self.conn
            .execute(
                "DELETE FROM missing_holds WHERE dir_key = ?1",
                params![dir_key],
            )
            .map_err(map_err)?;
        Ok(())
    }

    /// After a full pass over `root`, drops holds in its subtree that the pass did not observe empty.
    pub fn retain_under_root(&self, root: &NormalizedPath, observed: &[String]) -> Result<()> {
        let root_key = root.compare_key();
        let root_key = root_key.trim_end_matches('/');
        let prefix = format!("{root_key}/");
        let mut stmt = self
            .conn
            .prepare("SELECT dir_key FROM missing_holds")
            .map_err(map_err)?;
        let keys = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        for key in keys
            .iter()
            .filter(|k| (k.as_str() == root_key || k.starts_with(&prefix)) && !observed.contains(k))
        {
            self.clear(key)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::{FilesRepo, NewFile, ResetRepo};
    use dupesift_core::NormalizedPath;

    #[test]
    fn hold_revision_tracks_file_set_and_keep_hides_only_that_revision() {
        let db = crate::open_in_memory().unwrap();
        let dir = NormalizedPath::new("D:/library/empty");
        let root = NormalizedPath::new("D:/library");
        let files = FilesRepo::new(db.conn());
        files
            .insert(&NewFile {
                path: NormalizedPath::new("D:/library/empty/a.mp4"),
                size_bytes: 100,
                mtime_ns: 200,
                last_seen_at: 10,
                ..NewFile::default()
            })
            .unwrap();
        let repo = MissingHoldsRepo::new(db.conn());
        repo.observe(&dir, &root, 20).unwrap();
        let first = repo.get(&dir.compare_key()).unwrap().unwrap();
        assert_eq!(first.file_count, 1);
        assert_eq!(first.last_online_at, Some(10));
        assert_eq!(first.first_seen_at, 20);
        repo.dismiss(&first.dir_key, first.revision).unwrap();
        assert!(repo.list_visible().unwrap().is_empty());
        repo.observe(&dir, &root, 30).unwrap();
        assert_eq!(repo.visible_count().unwrap(), 0);
        assert_eq!(repo.get(&first.dir_key).unwrap().unwrap().last_seen_at, 30);
        files
            .insert(&NewFile {
                path: NormalizedPath::new("D:/library/empty/b.mp4"),
                ..NewFile::default()
            })
            .unwrap();
        repo.observe(&dir, &root, 40).unwrap();
        let changed = repo.list_visible().unwrap().remove(0);
        assert_eq!(changed.revision, first.revision + 1);
        assert_eq!(changed.file_count, 2);
        assert_eq!(changed.first_seen_at, 20);
        assert_ne!(changed.files_digest, first.files_digest);
        assert_eq!(repo.visible_count().unwrap(), 1);
    }

    #[test]
    fn hold_clears_when_no_active_files_remain_and_on_library_reset() {
        let mut db = crate::open_in_memory().unwrap();
        let dir = NormalizedPath::new("D:/library/empty");
        FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new("D:/library/empty/a.mp4"),
                ..NewFile::default()
            })
            .unwrap();
        let repo = MissingHoldsRepo::new(db.conn());
        repo.observe(&dir, &dir, 20).unwrap();
        db.conn()
            .execute("UPDATE files SET deleted_at = 21", [])
            .unwrap();
        repo.observe(&dir, &dir, 22).unwrap();
        assert!(repo.get(&dir.compare_key()).unwrap().is_none());
        db.conn()
            .execute("UPDATE files SET deleted_at = NULL", [])
            .unwrap();
        repo.observe(&dir, &dir, 23).unwrap();
        db.transaction(|conn| ResetRepo::new(conn).wipe_index_data())
            .unwrap();
        assert_eq!(MissingHoldsRepo::new(db.conn()).visible_count().unwrap(), 0);
    }
}
