use dupesift_core::Result;
use dupesift_core::types::{FileId, NormalizedPath};
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};

use crate::connection::map_err;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    pub file_id: FileId,
    pub tier1_global: Vec<u8>,
    pub tier2_temporal: Option<Vec<u8>>,
    pub format_version: u32,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialSkipMarker {
    pub reason: String,
    pub size_bytes: i64,
    pub mtime_ns: i64,
}

pub struct FingerprintsRepo<'a> {
    conn: &'a Connection,
}

impl<'a> FingerprintsRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// 같은 내용의 blob은 하나만 저장한다. 고유 키는 내용 대신 BLAKE3 해시다(내용 고유 색인은 blob을
    /// 색인에 한 번 더 복사했다).
    fn intern_blob(&self, bytes: &[u8]) -> Result<i64> {
        let hash = crate::connection::blob_hash(bytes);
        self.conn
            .prepare_cached("INSERT OR IGNORE INTO fingerprint_blobs(hash, data) VALUES(?1, ?2)")
            .map_err(map_err)?
            .execute(params![hash.as_slice(), bytes])
            .map_err(map_err)?;
        self.conn
            .prepare_cached("SELECT id FROM fingerprint_blobs WHERE hash=?1")
            .map_err(map_err)?
            .query_row([hash.as_slice()], |r| r.get(0))
            .map_err(map_err)
    }

    pub fn upsert(&self, fp: &Fingerprint) -> Result<()> {
        let tier1 = self.intern_blob(&fp.tier1_global)?;
        let tier2 = fp
            .tier2_temporal
            .as_deref()
            .map(|bytes| self.intern_blob(bytes))
            .transpose()?;
        self.conn.prepare_cached("INSERT INTO fingerprint_refs(file_id,tier1_id,tier2_id,format_version,created_at) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(file_id) DO UPDATE SET tier1_id=excluded.tier1_id,tier2_id=excluded.tier2_id,format_version=excluded.format_version,created_at=excluded.created_at")
            .map_err(map_err)?.execute(params![fp.file_id.0,tier1,tier2,fp.format_version,fp.created_at]).map_err(map_err)?;
        Ok(())
    }

    pub fn list_active_tier1(&self) -> Result<Vec<(FileId, Vec<u8>)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT fp.file_id, fp.tier1_global FROM fingerprints fp \
                 INNER JOIN files fi ON fi.id = fp.file_id \
                 WHERE fi.deleted_at IS NULL \
                 ORDER BY fp.file_id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((FileId(row.get::<_, i64>(0)?), row.get::<_, Vec<u8>>(1)?))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn get_active_tier1_by_ids(&self, ids: &[FileId]) -> Result<Vec<(FileId, Vec<u8>)>> {
        self.get_active_blobs_by_ids(ids, "fp.tier1_global")
    }

    pub fn list_active_tier2(&self) -> Result<Vec<(FileId, Vec<u8>)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT fp.file_id, fp.tier2_temporal FROM fingerprints fp \
                 INNER JOIN files fi ON fi.id = fp.file_id \
                 WHERE fi.deleted_at IS NULL AND fp.tier2_temporal IS NOT NULL \
                 ORDER BY fp.file_id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((FileId(row.get::<_, i64>(0)?), row.get::<_, Vec<u8>>(1)?))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn list_active_tier2_ids(&self) -> Result<Vec<FileId>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT fp.file_id FROM fingerprint_refs fp \
                 INNER JOIN files fi ON fi.id = fp.file_id \
                 WHERE fi.deleted_at IS NULL AND fp.tier2_id IS NOT NULL \
                 ORDER BY fp.file_id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| Ok(FileId(row.get::<_, i64>(0)?)))
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    /// Counts all active Tier2 files and the subset in the change set.
    pub fn active_tier2_counts(
        &self,
        changed: &std::collections::BTreeSet<FileId>,
    ) -> Result<(usize, usize)> {
        const COUNT: &str = "SELECT COUNT(*) FROM fingerprint_refs fp \
            INNER JOIN files fi ON fi.id = fp.file_id \
            WHERE fi.deleted_at IS NULL AND fp.tier2_id IS NOT NULL";
        let total = self
            .conn
            .query_row(COUNT, [], |row| row.get::<_, i64>(0))
            .map_err(map_err)?;
        let ids: Vec<_> = changed.iter().map(|id| id.0).collect();
        let mut active = 0;
        crate::for_each_in_chunk(&ids, |batch, placeholders| {
            let sql = format!("{COUNT} AND fp.file_id IN ({placeholders})");
            active += self
                .conn
                .query_row(&sql, params_from_iter(batch), |row| row.get::<_, i64>(0))
                .map_err(map_err)?;
            Ok(())
        })?;
        Ok((
            usize::try_from(total).unwrap_or(usize::MAX),
            usize::try_from(active).unwrap_or(usize::MAX),
        ))
    }

    pub fn get_active_tier2(&self, file_id: FileId) -> Result<Option<Vec<u8>>> {
        self.conn
            .prepare_cached(
                "SELECT fp.tier2_temporal FROM fingerprints fp \
                 INNER JOIN files fi ON fi.id = fp.file_id \
                 WHERE fp.file_id = ?1 AND fi.deleted_at IS NULL \
                 AND fp.tier2_temporal IS NOT NULL",
            )
            .map_err(map_err)?
            .query_row(params![file_id.0], |row| row.get::<_, Vec<u8>>(0))
            .optional()
            .map_err(map_err)
    }

    pub fn get_active_tier2_by_ids(&self, file_ids: &[FileId]) -> Result<Vec<(FileId, Vec<u8>)>> {
        self.get_active_blobs_by_ids(file_ids, "fp.tier2_temporal")
    }

    pub fn set_partial(&self, file_id: FileId, partial_temporal: &[u8]) -> Result<usize> {
        self.conn
            .prepare_cached(
                "UPDATE fingerprint_refs SET \
                    partial_id              = ?2, \
                    partial_skip_reason     = NULL, \
                    partial_skip_size_bytes = NULL, \
                    partial_skip_mtime_ns   = NULL \
                 WHERE file_id = ?1",
            )
            .map_err(map_err)?
            .execute(params![file_id.0, self.intern_blob(partial_temporal)?])
            .map_err(map_err)
    }

    pub fn list_active_partial(&self) -> Result<Vec<(FileId, Vec<u8>)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT fp.file_id, fp.partial_temporal FROM fingerprints fp \
                 INNER JOIN files fi ON fi.id = fp.file_id \
                 WHERE fi.deleted_at IS NULL AND fp.partial_temporal IS NOT NULL \
                 ORDER BY fp.file_id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((FileId(row.get::<_, i64>(0)?), row.get::<_, Vec<u8>>(1)?))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn list_active_partial_ids(&self) -> Result<Vec<FileId>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT fp.file_id FROM fingerprint_refs fp \
                 INNER JOIN files fi ON fi.id = fp.file_id \
                 WHERE fi.deleted_at IS NULL AND fp.partial_id IS NOT NULL \
                 ORDER BY fp.file_id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| Ok(FileId(row.get::<_, i64>(0)?)))
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn list_active_partial_or_skipped(&self) -> Result<Vec<FileId>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT fp.file_id FROM fingerprints fp \
                 INNER JOIN files fi ON fi.id = fp.file_id \
                 WHERE fi.deleted_at IS NULL \
                 AND (fp.partial_temporal IS NOT NULL OR fp.partial_skip_reason IS NOT NULL) \
                 ORDER BY fp.file_id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| Ok(FileId(row.get::<_, i64>(0)?)))
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    /// 부분 지문이나 건너뜀 표시가 있는 활성 파일. `exclude_skip_reasons`의 표시는 없는 것으로 본다.
    pub fn list_active_partial_or_skipped_excluding_reasons(
        &self,
        exclude_skip_reasons: &[&str],
    ) -> Result<Vec<FileId>> {
        let placeholders = crate::placeholders(exclude_skip_reasons.len());
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT fp.file_id FROM fingerprints fp \
                 INNER JOIN files fi ON fi.id = fp.file_id \
                 WHERE fi.deleted_at IS NULL \
                 AND (fp.partial_temporal IS NOT NULL \
                      OR (fp.partial_skip_reason IS NOT NULL \
                          AND fp.partial_skip_reason NOT IN ({placeholders}))) \
                 ORDER BY fp.file_id ASC",
            ))
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params_from_iter(exclude_skip_reasons), |row| {
                Ok(FileId(row.get::<_, i64>(0)?))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn count_partial_skip_by_reason(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT fp.partial_skip_reason, COUNT(*) \
                 FROM fingerprint_refs fp \
                 INNER JOIN files fi ON fi.id = fp.file_id \
                 WHERE fi.deleted_at IS NULL AND fp.partial_skip_reason IS NOT NULL \
                 GROUP BY fp.partial_skip_reason \
                 ORDER BY fp.partial_skip_reason ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn get_active_partial(&self, file_id: FileId) -> Result<Option<Vec<u8>>> {
        self.conn
            .prepare_cached(
                "SELECT fp.partial_temporal FROM fingerprints fp \
                 INNER JOIN files fi ON fi.id = fp.file_id \
                 WHERE fp.file_id = ?1 AND fi.deleted_at IS NULL \
                 AND fp.partial_temporal IS NOT NULL",
            )
            .map_err(map_err)?
            .query_row(params![file_id.0], |row| row.get::<_, Vec<u8>>(0))
            .optional()
            .map_err(map_err)
    }

    /// Whether [`Self::get_active_partial`] would return a blob, without reading the blob (its
    /// overflow pages): the same joins as the `fingerprints` view, selecting only row ids.
    pub fn has_active_partial(&self, file_id: FileId) -> Result<bool> {
        self.conn
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM fingerprint_refs r \
                 INNER JOIN fingerprint_blobs t1 ON t1.id = r.tier1_id \
                 INNER JOIN fingerprint_blobs p ON p.id = r.partial_id \
                 INNER JOIN files fi ON fi.id = r.file_id \
                 WHERE r.file_id = ?1 AND fi.deleted_at IS NULL)",
            )
            .map_err(map_err)?
            .query_row(params![file_id.0], |row| row.get::<_, bool>(0))
            .map_err(map_err)
    }

    pub fn get_active_partial_by_ids(&self, file_ids: &[FileId]) -> Result<Vec<(FileId, Vec<u8>)>> {
        self.get_active_blobs_by_ids(file_ids, "fp.partial_temporal")
    }

    fn get_active_blobs_by_ids(
        &self,
        file_ids: &[FileId],
        column: &'static str,
    ) -> Result<Vec<(FileId, Vec<u8>)>> {
        let mut ids = file_ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut blobs = Vec::with_capacity(ids.len());
        crate::for_each_in_chunk_of(&ids, 250, |batch, placeholders| {
            let sql = format!(
                "SELECT fp.file_id, {column} FROM fingerprints fp \
                 INNER JOIN files fi ON fi.id = fp.file_id \
                 WHERE fi.deleted_at IS NULL AND {column} IS NOT NULL \
                 AND fp.file_id IN ({placeholders}) ORDER BY fp.file_id ASC",
            );
            let mut stmt = self.conn.prepare_cached(&sql).map_err(map_err)?;
            blobs.extend(
                stmt.query_map(params_from_iter(batch.iter().map(|id| id.0)), |row| {
                    Ok((FileId(row.get::<_, i64>(0)?), row.get::<_, Vec<u8>>(1)?))
                })
                .map_err(map_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(map_err)?,
            );
            Ok(())
        })?;
        Ok(blobs)
    }

    pub fn set_partial_skip(&self, file_id: FileId, marker: &PartialSkipMarker) -> Result<usize> {
        self.conn
            .prepare_cached(
                "UPDATE fingerprint_refs SET \
                    partial_skip_reason     = ?2, \
                    partial_skip_size_bytes = ?3, \
                    partial_skip_mtime_ns   = ?4 \
                 WHERE file_id = ?1",
            )
            .map_err(map_err)?
            .execute(params![
                file_id.0,
                marker.reason,
                marker.size_bytes,
                marker.mtime_ns,
            ])
            .map_err(map_err)
    }

    pub fn get_partial_skip(&self, file_id: FileId) -> Result<Option<PartialSkipMarker>> {
        self.conn
            .query_row(
                "SELECT partial_skip_reason, partial_skip_size_bytes, partial_skip_mtime_ns \
                 FROM fingerprints \
                 WHERE file_id = ?1 AND partial_skip_reason IS NOT NULL",
                params![file_id.0],
                |row| {
                    Ok(PartialSkipMarker {
                        reason: row.get(0)?,
                        size_bytes: row.get(1)?,
                        mtime_ns: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(map_err)
    }

    pub fn clear_partial_skip(&self, file_id: FileId) -> Result<usize> {
        self.conn
            .prepare_cached(
                "UPDATE fingerprint_refs SET \
                    partial_skip_reason     = NULL, \
                    partial_skip_size_bytes = NULL, \
                    partial_skip_mtime_ns   = NULL \
                 WHERE file_id = ?1",
            )
            .map_err(map_err)?
            .execute(params![file_id.0])
            .map_err(map_err)
    }

    pub fn list_partial_migration_fast_path(&self) -> Result<Vec<(FileId, NormalizedPath)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT fp.file_id, fi.path FROM fingerprints fp \
                 INNER JOIN files fi ON fi.id = fp.file_id \
                 WHERE fi.deleted_at IS NULL AND fp.partial_temporal IS NOT NULL \
                 AND (fi.codec IN ('h264', 'hevc', 'h265') OR fi.codec IS NULL) \
                 ORDER BY fp.file_id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    FileId(row.get::<_, i64>(0)?),
                    NormalizedPath::from_storage(row.get::<_, String>(1)?),
                ))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn get(&self, file_id: FileId) -> Result<Option<Fingerprint>> {
        self.conn
            .prepare_cached(
                "SELECT file_id, tier1_global, tier2_temporal, format_version, created_at \
                 FROM fingerprints WHERE file_id = ?1",
            )
            .map_err(map_err)?
            .query_row(params![file_id.0], row_to_fingerprint)
            .optional()
            .map_err(map_err)
    }

    pub fn delete(&self, file_id: FileId) -> Result<()> {
        self.conn
            .prepare_cached("DELETE FROM fingerprint_refs WHERE file_id = ?1")
            .map_err(map_err)?
            .execute(params![file_id.0])
            .map_err(map_err)?;
        Ok(())
    }
}

fn row_to_fingerprint(row: &Row<'_>) -> rusqlite::Result<Fingerprint> {
    Ok(Fingerprint {
        file_id: FileId(row.get("file_id")?),
        tier1_global: row.get("tier1_global")?,
        tier2_temporal: row.get("tier2_temporal")?,
        format_version: row.get("format_version")?,
        created_at: row.get("created_at")?,
    })
}
