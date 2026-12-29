//! Moves a registered folder's index rows from an old root to a new root after the user confirms
//! the folder was relocated (drive letter or mount path change). Original files are never touched.
//!
//! Only active `files` rows move. Soft-deleted rows keep their old path because delete undo
//! rebuilds its restore and staging locations from `files.path` and the batch history; moving them
//! would point an undo at the new volume. Checkpoints of both roots are dropped so the next scan
//! of the new root is a full, reconciling scan that re-checks every moved file.

use dupesift_core::{NormalizedPath, Result, path_compare_key};
use rusqlite::{Connection, params};

use crate::connection::map_err;

/// Why a relocation was refused. Nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelocationRefusal {
    /// The roots are the same folder or one contains the other.
    Overlapping,
    /// An index row (active or deleted) already uses a path under the new root.
    TargetInUse { path: String },
    /// A task under the old root is running; the caller must drain work first.
    TaskRunning,
    /// A delete batch touching the old root has not finished.
    DeletePending,
    /// Moving a staged review decision would collide with another staged decision.
    StagingConflict,
}

/// Counts of what a relocation changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelocationOutcome {
    pub files: usize,
    pub staging: usize,
    pub tasks_dropped: usize,
    pub holds_dropped: usize,
}

/// `(path, size_bytes, mtime_ns)` of one sampled index row.
pub type SampledFile = (String, i64, i64);

pub struct RelocationRepo<'a> {
    conn: &'a Connection,
}

/// Path components of a storage string, ignoring trailing separators.
fn components(storage: &str) -> Vec<&str> {
    storage.trim_end_matches('/').split('/').collect()
}

/// `path` under `old` rebuilt under `new`, comparing components with [`path_compare_key`] so
/// Windows case differences match and component boundaries are respected. `None` when `path` is
/// not `old` or below it.
#[must_use]
pub fn rebase_storage(path: &str, old: &str, new: &str) -> Option<String> {
    let parts = components(path);
    let root = components(old);
    if parts.len() < root.len()
        || parts
            .iter()
            .zip(&root)
            .any(|(a, b)| path_compare_key(a) != path_compare_key(b))
    {
        return None;
    }
    let mut out = new.trim_end_matches('/').to_owned();
    for part in &parts[root.len()..] {
        out.push('/');
        out.push_str(part);
    }
    if out.is_empty() {
        out.push('/');
    }
    Some(out)
}

fn subtree(root: &str) -> (String, String, String) {
    let key = path_compare_key(root.trim_end_matches('/'));
    (key.clone(), format!("{key}/"), format!("{key}0"))
}

impl<'a> RelocationRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Up to `limit` active rows under `root`, spread evenly over the subtree in id order, as
    /// `(path, size_bytes, mtime_ns)`, and the subtree's active row count.
    pub fn sample(&self, root: &NormalizedPath, limit: usize) -> Result<(u64, Vec<SampledFile>)> {
        let (key, lo, hi) = subtree(root.as_str());
        let under = "deleted_at IS NULL AND (path_key = ?1 OR (path_key >= ?2 AND path_key < ?3))";
        let total: i64 = self
            .conn
            .query_row(
                &format!("SELECT COUNT(*) FROM files WHERE {under}"),
                params![key, lo, hi],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        let total = u64::try_from(total).unwrap_or(0);
        let take = u64::try_from(limit).unwrap_or(u64::MAX).min(total);
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT path, size_bytes, mtime_ns FROM files WHERE {under} \
                 ORDER BY id LIMIT 1 OFFSET ?4"
            ))
            .map_err(map_err)?;
        let mut rows = Vec::new();
        for i in 0..take {
            let offset = i64::try_from(i * total / take).unwrap_or(i64::MAX);
            rows.push(
                stmt.query_row(params![key, lo, hi, offset], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })
                .map_err(map_err)?,
            );
        }
        Ok((total, rows))
    }

    /// Rewrites the index from `old` to `new` inside a savepoint: on a refusal or error nothing is
    /// changed. Run it inside the caller's transaction together with the settings change.
    pub fn relocate(
        &self,
        old: &NormalizedPath,
        new: &NormalizedPath,
    ) -> Result<std::result::Result<RelocationOutcome, RelocationRefusal>> {
        self.conn
            .execute_batch("SAVEPOINT relocate_root")
            .map_err(map_err)?;
        let result = self.relocate_inner(old.as_str(), new.as_str());
        let keep = matches!(result, Ok(Ok(_)));
        let end = if keep {
            "RELEASE relocate_root"
        } else {
            "ROLLBACK TO relocate_root; RELEASE relocate_root"
        };
        self.conn.execute_batch(end).map_err(map_err)?;
        result
    }

    fn relocate_inner(
        &self,
        old: &str,
        new: &str,
    ) -> Result<std::result::Result<RelocationOutcome, RelocationRefusal>> {
        if rebase_storage(old, new, new).is_some() || rebase_storage(new, old, old).is_some() {
            return Ok(Err(RelocationRefusal::Overlapping));
        }
        let (old_key, old_lo, old_hi) = subtree(old);
        let (new_key, new_lo, new_hi) = subtree(new);
        let under = "(path_key = ?1 OR (path_key >= ?2 AND path_key < ?3))";

        let taken: Option<String> = self
            .conn
            .query_row(
                &format!("SELECT path FROM files WHERE {under} LIMIT 1"),
                params![new_key, new_lo, new_hi],
                |row| row.get(0),
            )
            .ok();
        if let Some(path) = taken {
            return Ok(Err(RelocationRefusal::TargetInUse { path }));
        }
        let task_under = "(path = ?1 OR (path >= ?2 AND path < ?3))";
        let running: bool = self
            .conn
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM task_queue WHERE state = 'RUNNING' AND {task_under})"
                ),
                params![old_key, old_lo, old_hi],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        if running {
            return Ok(Err(RelocationRefusal::TaskRunning));
        }
        let pending: bool = self
            .conn
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM delete_batches b \
                     JOIN delete_batch_files f ON f.batch_id = b.id \
                     JOIN files ON files.id = f.file_id \
                     WHERE b.status = 'PENDING' AND {under})"
                ),
                params![old_key, old_lo, old_hi],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        if pending {
            return Ok(Err(RelocationRefusal::DeletePending));
        }

        let mut outcome = RelocationOutcome::default();
        let moved: Vec<(i64, String)> = {
            let mut stmt = self
                .conn
                .prepare(&format!(
                    "SELECT id, path FROM files WHERE deleted_at IS NULL AND {under}"
                ))
                .map_err(map_err)?;
            stmt.query_map(params![old_key, old_lo, old_hi], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(map_err)?
        };
        {
            let mut update = self
                .conn
                .prepare("UPDATE files SET path = ?1, path_key = ?2 WHERE id = ?3")
                .map_err(map_err)?;
            for (id, path) in &moved {
                let Some(rebased) = rebase_storage(path, old, new) else {
                    continue;
                };
                let key = NormalizedPath::from_storage(rebased.clone()).compare_key();
                update.execute(params![rebased, key, id]).map_err(map_err)?;
                outcome.files += 1;
            }
        }

        if let Err(refusal) = self.move_staging(old, new, &mut outcome)? {
            return Ok(Err(refusal));
        }

        outcome.tasks_dropped = self
            .conn
            .execute(
                &format!(
                    "DELETE FROM task_queue WHERE state IN ('PENDING', 'FAILED') AND {task_under}"
                ),
                params![old_key, old_lo, old_hi],
            )
            .map_err(map_err)?;
        outcome.holds_dropped = self
            .conn
            .execute(
                "DELETE FROM missing_holds WHERE root_key = ?1 OR dir_key = ?1 \
                 OR (dir_key >= ?2 AND dir_key < ?3)",
                params![old_key, old_lo, old_hi],
            )
            .map_err(map_err)?;
        self.drop_checkpoints(&[&old_key, &new_key])?;
        Ok(Ok(outcome))
    }

    /// Drops scan checkpoints and stats of the given root keys so the next scan starts over.
    fn drop_checkpoints(&self, keys: &[&String]) -> Result<()> {
        for (table, column) in [
            ("scan_directories", "root"),
            ("scan_runs", "root"),
            ("scan_state", "root_path"),
        ] {
            let roots: Vec<String> = {
                let mut stmt = self
                    .conn
                    .prepare(&format!("SELECT DISTINCT {column} FROM {table}"))
                    .map_err(map_err)?;
                stmt.query_map([], |row| row.get(0))
                    .map_err(map_err)?
                    .collect::<rusqlite::Result<_>>()
                    .map_err(map_err)?
            };
            for root in roots {
                let key = path_compare_key(root.trim_end_matches('/'));
                if keys.iter().any(|k| **k == key) {
                    self.conn
                        .execute(&format!("DELETE FROM {table} WHERE {column} = ?1"), [&root])
                        .map_err(map_err)?;
                }
            }
        }
        Ok(())
    }

    /// Staging keys are compare keys with `path_a < path_b`; a rewrite can flip the order, so the
    /// a/b values are swapped with it.
    fn move_staging(
        &self,
        old: &str,
        new: &str,
        outcome: &mut RelocationOutcome,
    ) -> Result<std::result::Result<(), RelocationRefusal>> {
        type Row = (
            String,
            String,
            String,
            i64,
            i64,
            i64,
            i64,
            Option<Vec<u8>>,
            Option<Vec<u8>>,
            i64,
            String,
            Option<i64>,
        );
        let old_key = path_compare_key(old);
        let new_key = path_compare_key(new);
        let rows: Vec<Row> = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT path_a, path_b, decision, a_size_bytes, a_mtime_ns, b_size_bytes, \
                     b_mtime_ns, a_hash, b_hash, decided_at, status, applied_at \
                     FROM staging_review_decisions",
                )
                .map_err(map_err)?;
            stmt.query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                ))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(map_err)?
        };
        for row in rows {
            let a = rebase_storage(&row.0, &old_key, &new_key).map(|p| path_compare_key(&p));
            let b = rebase_storage(&row.1, &old_key, &new_key).map(|p| path_compare_key(&p));
            if a.is_none() && b.is_none() {
                continue;
            }
            let mut next = row.clone();
            next.0 = a.unwrap_or_else(|| row.0.clone());
            next.1 = b.unwrap_or_else(|| row.1.clone());
            if next.0 > next.1 {
                next = (
                    next.1, next.0, next.2, next.5, next.6, next.3, next.4, next.8, next.7, next.9,
                    next.10, next.11,
                );
            }
            self.conn
                .execute(
                    "DELETE FROM staging_review_decisions WHERE path_a = ?1 AND path_b = ?2",
                    params![row.0, row.1],
                )
                .map_err(map_err)?;
            let inserted = self.conn.execute(
                "INSERT INTO staging_review_decisions \
                 (path_a, path_b, decision, a_size_bytes, a_mtime_ns, b_size_bytes, b_mtime_ns, \
                  a_hash, b_hash, decided_at, status, applied_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    next.0, next.1, next.2, next.3, next.4, next.5, next.6, next.7, next.8, next.9,
                    next.10, next.11
                ],
            );
            match inserted {
                Ok(_) => outcome.staging += 1,
                Err(rusqlite::Error::SqliteFailure(e, _))
                    if e.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    return Ok(Err(RelocationRefusal::StagingConflict));
                }
                Err(e) => return Err(map_err(e)),
            }
        }
        Ok(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::{FilesRepo, NewFile, ReviewDecision, ReviewDecisionsRepo};
    use dupesift_core::FileId;

    fn file(db: &crate::Database, path: &str) -> FileId {
        FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new(path),
                size_bytes: 10,
                mtime_ns: 20,
                ..NewFile::default()
            })
            .expect("insert file")
    }

    #[test]
    fn rebase_respects_component_boundaries_and_case_rules() {
        assert_eq!(
            rebase_storage("/mnt/a/x/y.mp4", "/mnt/a", "/media/b").as_deref(),
            Some("/media/b/x/y.mp4")
        );
        assert_eq!(rebase_storage("/mnt/ab/y.mp4", "/mnt/a", "/media/b"), None);
        assert_eq!(
            rebase_storage("/mnt/a", "/mnt/a/", "/media/b/").as_deref(),
            Some("/media/b")
        );
        assert_eq!(
            rebase_storage("D:/Videos/x.mp4", "d:/videos", "E:/Videos").is_some(),
            cfg!(windows)
        );
    }

    #[test]
    fn moves_active_rows_and_keeps_ids_decisions_and_deleted_rows() {
        let db = crate::open_in_memory().expect("open db");
        let a = file(&db, "/old/lib/a.mp4");
        let b = file(&db, "/old/lib/sub/b.mp4");
        let gone = file(&db, "/old/lib/gone.mp4");
        let outside = file(&db, "/other/c.mp4");
        let files = FilesRepo::new(db.conn());
        files.mark_deleted(gone, 5).expect("delete");
        let reviews = ReviewDecisionsRepo::new(db.conn());
        reviews
            .set_for_files(&[a, b], ReviewDecision::NotDuplicate, 30)
            .expect("decide");

        let outcome = RelocationRepo::new(db.conn())
            .relocate(
                &NormalizedPath::new("/old/lib"),
                &NormalizedPath::new("/new/lib"),
            )
            .expect("relocate")
            .expect("not refused");

        assert_eq!(outcome.files, 2);
        let path = |id| files.get(id).unwrap().unwrap().path.as_str().to_owned();
        assert_eq!(path(a), "/new/lib/a.mp4");
        assert_eq!(path(b), "/new/lib/sub/b.mp4");
        assert_eq!(
            path(gone),
            "/old/lib/gone.mp4",
            "deleted rows keep the undo location"
        );
        assert_eq!(path(outside), "/other/c.mp4");
        assert!(
            files
                .find_by_path(&NormalizedPath::new("/new/lib/a.mp4"))
                .unwrap()
                .is_some_and(|r| r.id == a)
        );
        assert_eq!(
            reviews.list_valid().unwrap().len(),
            1,
            "the decision survives"
        );
        let fk: i64 = db
            .conn()
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fk, 0);
    }

    #[test]
    fn refusals_change_nothing() {
        let db = crate::open_in_memory().expect("open db");
        let a = file(&db, "/old/lib/a.mp4");
        file(&db, "/new/lib/already.mp4");
        let repo = RelocationRepo::new(db.conn());
        let old = NormalizedPath::new("/old/lib");
        assert_eq!(
            repo.relocate(&old, &NormalizedPath::new("/new/lib"))
                .unwrap(),
            Err(RelocationRefusal::TargetInUse {
                path: "/new/lib/already.mp4".into()
            })
        );
        assert_eq!(
            repo.relocate(&old, &NormalizedPath::new("/old/lib/inner"))
                .unwrap(),
            Err(RelocationRefusal::Overlapping)
        );
        assert_eq!(
            repo.relocate(&old, &NormalizedPath::new("/old")).unwrap(),
            Err(RelocationRefusal::Overlapping)
        );
        let files = FilesRepo::new(db.conn());
        assert_eq!(
            files.get(a).unwrap().unwrap().path.as_str(),
            "/old/lib/a.mp4"
        );
    }

    #[test]
    fn running_task_refuses_and_pending_tasks_and_checkpoints_are_dropped() {
        let db = crate::open_in_memory().expect("open db");
        file(&db, "/old/lib/a.mp4");
        let conn = db.conn();
        conn.execute(
            "INSERT INTO task_queue(kind, state, enqueued_at, path) VALUES('index', 'RUNNING', 1, ?1)",
            [path_compare_key("/old/lib/a.mp4")],
        )
        .unwrap();
        let repo = RelocationRepo::new(conn);
        let old = NormalizedPath::new("/old/lib");
        let new = NormalizedPath::new("/new/lib");
        assert_eq!(
            repo.relocate(&old, &new).unwrap(),
            Err(RelocationRefusal::TaskRunning)
        );

        conn.execute("UPDATE task_queue SET state = 'PENDING'", [])
            .unwrap();
        crate::repo::ScanCheckpointRepo::new(conn)
            .begin("/old/lib", b"rules")
            .unwrap();
        crate::repo::ScanCheckpointRepo::new(conn)
            .begin("/new/lib", b"rules")
            .unwrap();
        let outcome = repo.relocate(&old, &new).unwrap().expect("not refused");
        assert_eq!(outcome.tasks_dropped, 1);
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM scan_runs"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM scan_directories"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM task_queue"), 0);
    }

    #[test]
    fn staging_keys_move_and_swap_when_the_order_flips() {
        let db = crate::open_in_memory().expect("open db");
        let conn = db.conn();
        conn.execute(
            "INSERT INTO staging_review_decisions(path_a, path_b, decision, a_size_bytes, a_mtime_ns, \
             b_size_bytes, b_mtime_ns, decided_at) VALUES(?1, ?2, 'keep_both', 1, 2, 3, 4, 9)",
            [path_compare_key("/b/keep.mp4"), path_compare_key("/z/lib/x.mp4")],
        )
        .unwrap();
        let outcome = RelocationRepo::new(conn)
            .relocate(
                &NormalizedPath::new("/z/lib"),
                &NormalizedPath::new("/a/lib"),
            )
            .unwrap()
            .expect("not refused");
        assert_eq!(outcome.staging, 1);
        let row: (String, String, i64, i64) = conn
            .query_row(
                "SELECT path_a, path_b, a_size_bytes, b_size_bytes FROM staging_review_decisions",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            row,
            (
                path_compare_key("/a/lib/x.mp4"),
                path_compare_key("/b/keep.mp4"),
                3,
                1
            )
        );
    }
}
