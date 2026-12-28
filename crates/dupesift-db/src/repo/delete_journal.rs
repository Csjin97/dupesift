use dupesift_core::Result;
use dupesift_core::types::{FileId, NormalizedPath};
use rusqlite::{Connection, OptionalExtension, params};

use crate::connection::map_err;
use crate::repo::duplicate_groups::TrustLevel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteBatchMode {
    Trash,
    Permanent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteBatchKind {
    Group,
    Redownload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteBatchLinkKind {
    Hard,
    Symbolic,
}

impl DeleteBatchLinkKind {
    fn from_text(value: Option<&str>) -> Result<Option<Self>> {
        match value {
            None => Ok(None),
            Some("HARD") => Ok(Some(Self::Hard)),
            Some("SYMBOLIC") => Ok(Some(Self::Symbolic)),
            Some(other) => Err(dupesift_core::Error::Database(format!(
                "unknown delete link kind `{other}`"
            ))),
        }
    }
    fn as_text(self) -> &'static str {
        match self {
            Self::Hard => "HARD",
            Self::Symbolic => "SYMBOLIC",
        }
    }
}

impl DeleteBatchKind {
    fn from_text(value: &str) -> Result<Self> {
        match value {
            "GROUP" => Ok(Self::Group),
            "REDOWNLOAD" => Ok(Self::Redownload),
            other => Err(dupesift_core::Error::Database(format!(
                "unknown delete_batch kind `{other}`"
            ))),
        }
    }
}

impl DeleteBatchMode {
    pub(super) fn as_text(self) -> &'static str {
        match self {
            Self::Trash => "TRASH",
            Self::Permanent => "PERMANENT",
        }
    }

    pub(super) fn from_text(s: &str) -> Result<Self> {
        match s {
            "TRASH" => Ok(Self::Trash),
            "PERMANENT" => Ok(Self::Permanent),
            other => Err(dupesift_core::Error::Database(format!(
                "unknown delete_batch mode `{other}`; expected TRASH/PERMANENT",
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchFileRole {
    Deleted,
    Survivor,
}

impl BatchFileRole {
    pub(super) fn as_text(self) -> &'static str {
        match self {
            Self::Deleted => "DELETED",
            Self::Survivor => "SURVIVOR",
        }
    }

    pub(super) fn from_text(s: &str) -> Result<Self> {
        match s {
            "DELETED" => Ok(Self::Deleted),
            "SURVIVOR" => Ok(Self::Survivor),
            other => Err(dupesift_core::Error::Database(format!(
                "unknown batch_file role `{other}`; expected DELETED/SURVIVOR",
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteBatchFile {
    pub file_id: FileId,
    pub path: String,
    pub role: BatchFileRole,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteBatch {
    pub id: i64,
    pub kind: DeleteBatchKind,
    pub group_id: i64,
    pub trust_level: TrustLevel,
    pub non_transitive: bool,
    pub best_file_id: Option<FileId>,
    pub group_dropped: bool,
    pub mode: DeleteBatchMode,
    pub link_kind: Option<DeleteBatchLinkKind>,
    pub created_at: i64,
    pub files: Vec<DeleteBatchFile>,
}

#[cfg(any(test, feature = "test-support"))]
pub struct NewDeleteBatch<'x> {
    pub group_id: i64,
    pub trust_level: TrustLevel,
    pub non_transitive: bool,
    pub best_file_id: Option<FileId>,
    pub group_dropped: bool,
    pub mode: DeleteBatchMode,
    pub files: &'x [(FileId, String, BatchFileRole)],
    pub created_at: i64,
}

pub struct DeleteJournalRepo<'a> {
    conn: &'a Connection,
}

impl<'a> DeleteJournalRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn record(&self, batch: &NewDeleteBatch<'_>) -> Result<i64> {
        self.conn
            .prepare_cached(
                "INSERT INTO delete_batches \
                     (group_id, trust_level, non_transitive, best_file_id, group_dropped, \
                      mode, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )
            .map_err(map_err)?
            .execute(params![
                batch.group_id,
                batch.trust_level.as_text(),
                i64::from(batch.non_transitive),
                batch.best_file_id.map(|f| f.0),
                i64::from(batch.group_dropped),
                batch.mode.as_text(),
                batch.created_at,
            ])
            .map_err(map_err)?;
        let batch_id = self.conn.last_insert_rowid();

        for (file_id, path, role) in batch.files {
            self.conn
                .prepare_cached(
                    "INSERT INTO delete_batch_files (batch_id, file_id, path, role) \
                     VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(map_err)?
                .execute(params![batch_id, file_id.0, path, role.as_text()])
                .map_err(map_err)?;
        }

        Ok(batch_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_pending(
        &self,
        group_id: i64,
        trust_level: TrustLevel,
        non_transitive: bool,
        best_file_id: Option<FileId>,
        mode: DeleteBatchMode,
        deleted: &[(FileId, String)],
        created_at: i64,
    ) -> Result<i64> {
        self.conn
            .prepare_cached(
                "INSERT INTO delete_batches \
                     (group_id, trust_level, non_transitive, best_file_id, group_dropped, \
                      mode, created_at, status) \
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, 'PENDING')",
            )
            .map_err(map_err)?
            .execute(params![
                group_id,
                trust_level.as_text(),
                i64::from(non_transitive),
                best_file_id.map(|f| f.0),
                mode.as_text(),
                created_at,
            ])
            .map_err(map_err)?;
        let batch_id = self.conn.last_insert_rowid();
        for (file_id, path) in deleted {
            self.conn
                .prepare_cached(
                    "INSERT INTO delete_batch_files (batch_id, file_id, path, role) \
                     VALUES (?1, ?2, ?3, 'DELETED')",
                )
                .map_err(map_err)?
                .execute(params![batch_id, file_id.0, path])
                .map_err(map_err)?;
        }
        Ok(batch_id)
    }

    pub fn record_redownload_pending(
        &self,
        mode: DeleteBatchMode,
        deleted: &[(FileId, String)],
        created_at: i64,
    ) -> Result<i64> {
        self.conn.prepare_cached(
            "INSERT INTO delete_batches \
             (group_id, trust_level, non_transitive, best_file_id, group_dropped, mode, created_at, status, batch_kind) \
             VALUES (0, 'EXACT', 0, NULL, 1, ?1, ?2, 'PENDING', 'REDOWNLOAD')",
        ).map_err(map_err)?.execute(params![mode.as_text(), created_at]).map_err(map_err)?;
        let batch_id = self.conn.last_insert_rowid();
        for (file_id, path) in deleted {
            self.conn.prepare_cached(
                "INSERT INTO delete_batch_files (batch_id, file_id, path, role) VALUES (?1, ?2, ?3, 'DELETED')",
            ).map_err(map_err)?.execute(params![batch_id, file_id.0, path]).map_err(map_err)?;
        }
        Ok(batch_id)
    }

    /// Records that a pending batch's file was actually disposed of. Recovery treats a vanished
    /// original as deleted only after this (see v006): absence alone can be an offline pool disk.
    pub fn mark_disposed(&self, batch_id: i64, file_id: FileId, at: i64) -> Result<()> {
        self.conn
            .prepare_cached(
                "UPDATE delete_batch_files SET disposed_at = ?3 \
                 WHERE batch_id = ?1 AND file_id = ?2 AND role = 'DELETED'",
            )
            .map_err(map_err)?
            .execute(params![batch_id, file_id.0, at])
            .map_err(map_err)?;
        Ok(())
    }

    /// Files of `batch_id` whose disposal was recorded.
    pub fn disposed_files(&self, batch_id: i64) -> Result<std::collections::BTreeSet<FileId>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT file_id FROM delete_batch_files \
                 WHERE batch_id = ?1 AND role = 'DELETED' AND disposed_at IS NOT NULL",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![batch_id], |row| row.get::<_, i64>(0).map(FileId))
            .map_err(map_err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(map_err)
    }

    pub fn mark_undone(&self, batch_id: i64, undone_at: i64) -> Result<()> {
        self.conn.prepare_cached(
            "UPDATE delete_batches SET undone_at = ?1 WHERE id = ?2 AND batch_kind = 'REDOWNLOAD'",
        ).map_err(map_err)?.execute(params![undone_at, batch_id]).map_err(map_err)?;
        Ok(())
    }

    pub fn set_link_kind(&self, batch_id: i64, kind: DeleteBatchLinkKind) -> Result<()> {
        self.conn
            .prepare_cached("UPDATE delete_batches SET link_kind = ?1 WHERE id = ?2")
            .map_err(map_err)?
            .execute(params![kind.as_text(), batch_id])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn finalize_committed(
        &self,
        batch_id: i64,
        group_dropped: bool,
        files: &[(FileId, String, BatchFileRole)],
    ) -> Result<()> {
        self.conn
            .prepare_cached("DELETE FROM delete_batch_files WHERE batch_id = ?1")
            .map_err(map_err)?
            .execute(params![batch_id])
            .map_err(map_err)?;
        for (file_id, path, role) in files {
            self.conn
                .prepare_cached(
                    "INSERT INTO delete_batch_files (batch_id, file_id, path, role) \
                     VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(map_err)?
                .execute(params![batch_id, file_id.0, path, role.as_text()])
                .map_err(map_err)?;
        }
        self.conn
            .prepare_cached(
                "UPDATE delete_batches SET status = 'COMMITTED', group_dropped = ?2 WHERE id = ?1",
            )
            .map_err(map_err)?
            .execute(params![batch_id, i64::from(group_dropped)])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn list_pending(&self) -> Result<Vec<DeleteBatch>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, group_id, trust_level, non_transitive, best_file_id, group_dropped, \
                        mode, created_at, batch_kind, link_kind \
                 FROM delete_batches WHERE status = 'PENDING' ORDER BY id ASC",
            )
            .map_err(map_err)?;
        let metas = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>("id")?,
                    row.get::<_, i64>("group_id")?,
                    row.get::<_, String>("trust_level")?,
                    row.get::<_, i64>("non_transitive")?,
                    row.get::<_, Option<i64>>("best_file_id")?,
                    row.get::<_, i64>("group_dropped")?,
                    row.get::<_, String>("mode")?,
                    row.get::<_, i64>("created_at")?,
                    row.get::<_, String>("batch_kind")?,
                    row.get::<_, Option<String>>("link_kind")?,
                ))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        let mut out = Vec::with_capacity(metas.len());
        for (
            id,
            group_id,
            trust_text,
            non_transitive_int,
            best_raw,
            group_dropped_int,
            mode_text,
            created_at,
            kind_text,
            link_kind_text,
        ) in metas
        {
            out.push(DeleteBatch {
                id,
                kind: DeleteBatchKind::from_text(&kind_text)?,
                group_id,
                trust_level: TrustLevel::from_text(&trust_text)?,
                non_transitive: non_transitive_int != 0,
                best_file_id: best_raw.map(FileId),
                group_dropped: group_dropped_int != 0,
                mode: DeleteBatchMode::from_text(&mode_text)?,
                link_kind: DeleteBatchLinkKind::from_text(link_kind_text.as_deref())?,
                created_at,
                files: self.load_files(id)?,
            });
        }
        Ok(out)
    }

    pub fn last(&self) -> Result<Option<DeleteBatch>> {
        let row = self
            .conn
            .prepare_cached(
                "SELECT id, group_id, trust_level, non_transitive, best_file_id, group_dropped, \
                        mode, created_at, batch_kind, link_kind \
                 FROM delete_batches WHERE status = 'COMMITTED' AND undone_at IS NULL ORDER BY id DESC LIMIT 1",
            )
            .map_err(map_err)?
            .query_row([], |row| {
                Ok((
                    row.get::<_, i64>("id")?,
                    row.get::<_, i64>("group_id")?,
                    row.get::<_, String>("trust_level")?,
                    row.get::<_, i64>("non_transitive")?,
                    row.get::<_, Option<i64>>("best_file_id")?,
                    row.get::<_, i64>("group_dropped")?,
                    row.get::<_, String>("mode")?,
                    row.get::<_, i64>("created_at")?,
                    row.get::<_, String>("batch_kind")?,
                    row.get::<_, Option<String>>("link_kind")?,
                ))
            })
            .optional()
            .map_err(map_err)?;

        let Some((
            id,
            group_id,
            trust_text,
            non_transitive_int,
            best_raw,
            group_dropped_int,
            mode_text,
            created_at,
            kind_text,
            link_kind_text,
        )) = row
        else {
            return Ok(None);
        };

        let trust_level = TrustLevel::from_text(&trust_text)?;
        let mode = DeleteBatchMode::from_text(&mode_text)?;
        let best_file_id = best_raw.map(FileId);
        let group_dropped = group_dropped_int != 0;
        let non_transitive = non_transitive_int != 0;
        let kind = DeleteBatchKind::from_text(&kind_text)?;

        let files = self.load_files(id)?;

        Ok(Some(DeleteBatch {
            id,
            kind,
            group_id,
            trust_level,
            non_transitive,
            best_file_id,
            group_dropped,
            mode,
            link_kind: DeleteBatchLinkKind::from_text(link_kind_text.as_deref())?,
            created_at,
            files,
        }))
    }

    pub fn remove(&self, batch_id: i64) -> Result<()> {
        self.conn
            .prepare_cached("DELETE FROM delete_batches WHERE id = ?1")
            .map_err(map_err)?
            .execute(params![batch_id])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn next_delete_started_at(
        &self,
        batch_id: i64,
        path: &NormalizedPath,
    ) -> Result<Option<i64>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT b.created_at, dbf.path \
                 FROM delete_batches b \
                 JOIN delete_batch_files dbf ON dbf.batch_id = b.id \
                 WHERE b.id > ?1 AND dbf.role = 'DELETED' \
                 ORDER BY b.id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![batch_id], |row| {
                Ok((
                    row.get::<_, i64>("created_at")?,
                    row.get::<_, String>("path")?,
                ))
            })
            .map_err(map_err)?;
        for row in rows {
            let (created_at, candidate) = row.map_err(map_err)?;
            if NormalizedPath::from_storage(candidate).compare_key() == path.compare_key() {
                return Ok(Some(created_at));
            }
        }
        Ok(None)
    }

    pub fn retain_unrestored(&self, batch_id: i64, restored: &[FileId]) -> Result<()> {
        for id in restored {
            self.conn.prepare_cached("DELETE FROM delete_batch_files WHERE batch_id = ?1 AND file_id = ?2 AND role = 'DELETED'")
                .map_err(map_err)?.execute(params![batch_id, id.0]).map_err(map_err)?;
        }
        Ok(())
    }

    fn load_files(&self, batch_id: i64) -> Result<Vec<DeleteBatchFile>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT file_id, path, role FROM delete_batch_files \
                 WHERE batch_id = ?1 ORDER BY file_id ASC",
            )
            .map_err(map_err)?;

        let rows = stmt
            .query_map(params![batch_id], |row| {
                Ok((
                    row.get::<_, i64>("file_id")?,
                    row.get::<_, String>("path")?,
                    row.get::<_, String>("role")?,
                ))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;

        rows.into_iter()
            .map(|(fid, path, role_text)| {
                BatchFileRole::from_text(&role_text).map(|role| DeleteBatchFile {
                    file_id: FileId(fid),
                    path,
                    role,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_in_memory;
    use crate::repo::{FilesRepo, NewFile};
    use dupesift_core::types::NormalizedPath;

    fn insert_file(conn: &Connection, path: &str) -> FileId {
        FilesRepo::new(conn)
            .insert(&NewFile {
                path: NormalizedPath::new(path),
                ..Default::default()
            })
            .unwrap()
    }

    #[test]
    fn record_writes_a_committed_batch_directly() {
        let db = open_in_memory().unwrap();
        let repo = DeleteJournalRepo::new(db.conn());
        let f1 = insert_file(db.conn(), "a.mp4");
        let id = repo
            .record(&NewDeleteBatch {
                group_id: 1,
                trust_level: TrustLevel::Exact,
                non_transitive: false,
                best_file_id: None,
                group_dropped: false,
                mode: DeleteBatchMode::Trash,
                files: &[(f1, "a.mp4".to_owned(), BatchFileRole::Deleted)],
                created_at: 1,
            })
            .unwrap();
        assert_eq!(repo.last().unwrap().unwrap().id, id);
        assert!(repo.list_pending().unwrap().is_empty());
    }

    #[test]
    fn next_delete_started_at_finds_only_a_later_batch_for_the_same_path() {
        let db = open_in_memory().unwrap();
        let repo = DeleteJournalRepo::new(db.conn());
        let reused = insert_file(db.conn(), "/synthetic/reused.mp4");
        let other = insert_file(db.conn(), "/synthetic/other.mp4");
        let first = repo
            .record(&NewDeleteBatch {
                group_id: 1,
                trust_level: TrustLevel::Exact,
                non_transitive: false,
                best_file_id: None,
                group_dropped: false,
                mode: DeleteBatchMode::Trash,
                files: &[(
                    reused,
                    "/synthetic/reused.mp4".to_owned(),
                    BatchFileRole::Deleted,
                )],
                created_at: 10,
            })
            .unwrap();
        repo.record(&NewDeleteBatch {
            group_id: 2,
            trust_level: TrustLevel::Exact,
            non_transitive: false,
            best_file_id: None,
            group_dropped: false,
            mode: DeleteBatchMode::Trash,
            files: &[(
                other,
                "/synthetic/other.mp4".to_owned(),
                BatchFileRole::Deleted,
            )],
            created_at: 15,
        })
        .unwrap();
        repo.record(&NewDeleteBatch {
            group_id: 3,
            trust_level: TrustLevel::Exact,
            non_transitive: false,
            best_file_id: None,
            group_dropped: false,
            mode: DeleteBatchMode::Trash,
            files: &[(
                reused,
                "/synthetic/reused.mp4".to_owned(),
                BatchFileRole::Deleted,
            )],
            created_at: 20,
        })
        .unwrap();

        assert_eq!(
            repo.next_delete_started_at(first, &NormalizedPath::new("/synthetic/reused.mp4"),)
                .unwrap(),
            Some(20)
        );
    }

    #[test]
    fn partial_link_undo_retains_only_unrestored_deleted_entries() {
        let db = open_in_memory().unwrap();
        let repo = DeleteJournalRepo::new(db.conn());
        let first = insert_file(db.conn(), "/synthetic/first.mp4");
        let second = insert_file(db.conn(), "/synthetic/second.mp4");
        let keeper = insert_file(db.conn(), "/synthetic/keeper.mp4");
        let id = repo
            .record(&NewDeleteBatch {
                group_id: 1,
                trust_level: TrustLevel::Exact,
                non_transitive: false,
                best_file_id: Some(keeper),
                group_dropped: false,
                mode: DeleteBatchMode::Trash,
                files: &[
                    (
                        first,
                        "/synthetic/first.mp4".to_owned(),
                        BatchFileRole::Deleted,
                    ),
                    (
                        second,
                        "/synthetic/second.mp4".to_owned(),
                        BatchFileRole::Deleted,
                    ),
                    (
                        keeper,
                        "/synthetic/keeper.mp4".to_owned(),
                        BatchFileRole::Survivor,
                    ),
                ],
                created_at: 1,
            })
            .unwrap();
        repo.set_link_kind(id, DeleteBatchLinkKind::Hard).unwrap();
        repo.retain_unrestored(id, &[first]).unwrap();
        let remaining = repo.last().unwrap().unwrap();
        assert_eq!(remaining.link_kind, Some(DeleteBatchLinkKind::Hard));
        assert_eq!(remaining.best_file_id, Some(keeper));
        assert_eq!(
            remaining
                .files
                .iter()
                .filter(|file| file.role == BatchFileRole::Deleted)
                .map(|file| file.file_id)
                .collect::<Vec<_>>(),
            vec![second]
        );
    }
}
