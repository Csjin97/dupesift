//! Learned (SSCD) per-second embeddings for precise scan (schema v002).
//!
//! A file is pending for a model when it is active, visually indexed (has a fingerprint and a
//! duration) and has no row for that model. A content hash is not required: indexing hashes only files
//! that share their size with another file. Rows are DONE (int8 blob) or FAILED (error text). Content
//! changes delete the row through the `learned_embeddings_invalidate` trigger, and file deletion
//! cascades.

use dupesift_core::Result;
use dupesift_core::types::FileId;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use crate::connection::map_err;

/// One extracted embedding sequence: `sample_count` samples of `dims` int8 values, value = int8 * scale.
#[derive(Debug, Clone, PartialEq)]
pub struct LearnedEmbedding {
    pub file_id: FileId,
    pub model_id: String,
    pub content_hash: Option<Vec<u8>>,
    pub sample_count: u32,
    pub dims: u32,
    pub scale: f32,
    pub blob: Vec<u8>,
    /// Samples whose embedding was copied from the previous sample (equal pHash).
    pub reused: u32,
    /// pHash of every sample (`sample_count` values), when known (rows from before v003 have none).
    pub phashes: Option<Vec<u64>>,
}

/// The int8 vectors of a DONE row without its pHashes ([`LearnedEmbeddingsRepo::get_vectors_by_ids`]).
#[derive(Debug, Clone, PartialEq)]
pub struct LearnedVectors {
    pub file_id: FileId,
    pub dims: u32,
    pub scale: f32,
    pub blob: Vec<u8>,
}

/// pHashes as stored: little-endian u64 per sample.
#[must_use]
pub fn encode_phashes(phashes: &[u64]) -> Vec<u8> {
    phashes.iter().flat_map(|p| p.to_le_bytes()).collect()
}

/// Inverse of [`encode_phashes`]; `None` for a blob that is not a whole number of values.
#[must_use]
pub fn decode_phashes(blob: &[u8]) -> Option<Vec<u64>> {
    if !blob.len().is_multiple_of(8) {
        return None;
    }
    Some(
        blob.chunks_exact(8)
            .map(|c| u64::from_le_bytes(c.try_into().expect("8-byte chunk")))
            .collect(),
    )
}

/// A file waiting for extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingEmbeddingFile {
    pub file_id: FileId,
    pub path: String,
    /// `None` for a file whose size no other file shares (indexing does not hash it).
    pub content_hash: Option<Vec<u8>>,
    pub duration_ms: u64,
    pub source: SourceVersion,
}

/// Size and modification time of a file when its extraction started. A DONE row is stored only while
/// the file still has them, which also covers files without a content hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceVersion {
    pub size_bytes: i64,
    pub mtime_ns: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LearnedEmbeddingCounts {
    pub pending: u64,
    pub done: u64,
    pub failed: u64,
}

/// Identity of a stored DONE row: a different marker for the same file means new embeddings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnedEmbeddingMarker {
    pub file_id: FileId,
    pub created_at: i64,
    pub content_hash: Option<Vec<u8>>,
}

pub struct LearnedEmbeddingsRepo<'a> {
    conn: &'a Connection,
}

/// Eligible files: active, with a duration and a pHash fingerprint (hashed or not).
const ELIGIBLE: &str = "f.deleted_at IS NULL \
     AND COALESCE(f.duration_ms, 0) > 0 \
     AND EXISTS (SELECT 1 FROM fingerprint_refs r WHERE r.file_id = f.id)";

impl<'a> LearnedEmbeddingsRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Search windows over every DONE row of `model_id`: one per file shorter than 8 samples,
    /// otherwise 8-sample windows with stride 4 (the matcher's window split).
    pub fn window_count(&self, model_id: &str) -> Result<usize> {
        self.conn
            .query_row(
                "SELECT COALESCE(SUM(CASE WHEN sample_count < 8 THEN 1 ELSE (sample_count - 8) / 4 + 1 END), 0) \
                 FROM learned_embeddings WHERE model_id = ?1 AND status = 'DONE' AND sample_count > 0",
                [model_id],
                |row| row.get::<_, i64>(0),
            )
            .map_err(map_err)
            .map(|n| usize::try_from(n).unwrap_or(0))
    }

    /// Writes a DONE row. The row is only written while the file still has the content hash, size and
    /// modification time it was extracted from, so an extraction that raced a content change does not
    /// store stale data. Returns whether the row was written.
    pub fn store_done(
        &self,
        embedding: &LearnedEmbedding,
        source: SourceVersion,
        now: i64,
    ) -> Result<bool> {
        if embedding
            .phashes
            .as_ref()
            .is_some_and(|p| p.len() != embedding.sample_count as usize)
        {
            return Err(dupesift_core::Error::Database(
                "learned embedding pHash count differs from the sample count".into(),
            ));
        }
        let expected = embedding.sample_count as usize * embedding.dims as usize;
        if embedding.blob.len() != expected {
            return Err(dupesift_core::Error::Database(format!(
                "learned embedding blob is {} bytes, expected {expected}",
                embedding.blob.len()
            )));
        }
        let written = self
            .conn
            .prepare_cached(
                "INSERT INTO learned_embeddings \
                    (file_id, model_id, status, content_hash, sample_count, dims, scale, blob, \
                     reused, attempts, error, created_at, phashes) \
                 SELECT ?1, ?2, 'DONE', ?3, ?4, ?5, ?6, ?7, ?8, 0, NULL, ?9, ?10 \
                 FROM files WHERE id = ?1 AND content_hash IS ?3 \
                    AND size_bytes = ?11 AND mtime_ns = ?12 \
                 ON CONFLICT(file_id, model_id) DO UPDATE SET \
                    status = 'DONE', content_hash = excluded.content_hash, \
                    sample_count = excluded.sample_count, dims = excluded.dims, \
                    scale = excluded.scale, blob = excluded.blob, reused = excluded.reused, \
                    error = NULL, created_at = excluded.created_at, phashes = excluded.phashes",
            )
            .map_err(map_err)?
            .execute(params![
                embedding.file_id.0,
                embedding.model_id,
                embedding.content_hash,
                embedding.sample_count,
                embedding.dims,
                f64::from(embedding.scale),
                embedding.blob,
                embedding.reused,
                now,
                embedding.phashes.as_deref().map(encode_phashes),
                source.size_bytes,
                source.mtime_ns,
            ])
            .map_err(map_err)?;
        Ok(written > 0)
    }

    /// Records a failed extraction if the file still has the source used by that extraction. A stale
    /// failure leaves the file pending. Returns whether the row was written.
    pub fn store_failed(
        &self,
        file_id: FileId,
        model_id: &str,
        content_hash: Option<&[u8]>,
        source: SourceVersion,
        error: &str,
        now: i64,
    ) -> Result<bool> {
        let written = self
            .conn
            .prepare_cached(
                "INSERT INTO learned_embeddings \
                    (file_id, model_id, status, content_hash, attempts, error, created_at) \
                 SELECT ?1, ?2, 'FAILED', ?3, 1, ?4, ?5 FROM files \
                 WHERE id = ?1 AND content_hash IS ?3 \
                    AND size_bytes = ?6 AND mtime_ns = ?7 \
                 ON CONFLICT(file_id, model_id) DO UPDATE SET \
                    status = 'FAILED', content_hash = excluded.content_hash, sample_count = 0, \
                    dims = 0, scale = 0, blob = NULL, reused = 0, \
                    attempts = learned_embeddings.attempts + 1, error = excluded.error, \
                    created_at = excluded.created_at",
            )
            .map_err(map_err)?
            .execute(params![
                file_id.0,
                model_id,
                content_hash,
                error,
                now,
                source.size_bytes,
                source.mtime_ns
            ])
            .map_err(map_err)?;
        Ok(written > 0)
    }

    pub fn get(&self, file_id: FileId, model_id: &str) -> Result<Option<LearnedEmbedding>> {
        self.conn
            .prepare_cached(
                "SELECT file_id, model_id, content_hash, sample_count, dims, scale, blob, reused, \
                    phashes \
                 FROM learned_embeddings \
                 WHERE file_id = ?1 AND model_id = ?2 AND status = 'DONE'",
            )
            .map_err(map_err)?
            .query_row(params![file_id.0, model_id], row_to_embedding)
            .optional()
            .map_err(map_err)
    }

    /// DONE embeddings for a bounded set of files, in file-id order.
    pub fn get_by_ids(&self, file_ids: &[FileId], model_id: &str) -> Result<Vec<LearnedEmbedding>> {
        let mut ids = file_ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut rows = Vec::with_capacity(ids.len());
        crate::for_each_in_chunk_of(&ids, 250, |batch, placeholders| {
            let sql = format!(
                "SELECT file_id, model_id, content_hash, sample_count, dims, scale, blob, reused, \
                    phashes FROM learned_embeddings \
                 WHERE model_id = ?1 AND status = 'DONE' AND file_id IN ({placeholders}) \
                 ORDER BY file_id"
            );
            let mut statement = self.conn.prepare_cached(&sql).map_err(map_err)?;
            // file_id binds as INTEGER (not text) so the lookup uses the integer key directly.
            let values = std::iter::once(rusqlite::types::Value::Text(model_id.to_owned()))
                .chain(batch.iter().map(|id| rusqlite::types::Value::Integer(id.0)));
            let mapped = statement
                .query_map(params_from_iter(values), row_to_embedding)
                .map_err(map_err)?;
            rows.extend(
                mapped
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(map_err)?,
            );
            Ok(())
        })?;
        Ok(rows)
    }

    /// Vector part of DONE rows (no pHashes) for a bounded set of files, in file-id order: what the
    /// level-1 window index needs, read in one query per chunk instead of one per file.
    pub fn get_vectors_by_ids(
        &self,
        file_ids: &[FileId],
        model_id: &str,
    ) -> Result<Vec<LearnedVectors>> {
        let mut ids = file_ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut rows = Vec::with_capacity(ids.len());
        crate::for_each_in_chunk_of(&ids, 250, |batch, placeholders| {
            let sql = format!(
                "SELECT file_id, dims, scale, blob FROM learned_embeddings \
                 WHERE model_id = ?1 AND status = 'DONE' AND file_id IN ({placeholders}) \
                 ORDER BY file_id"
            );
            let mut statement = self.conn.prepare_cached(&sql).map_err(map_err)?;
            let values = std::iter::once(rusqlite::types::Value::Text(model_id.to_owned()))
                .chain(batch.iter().map(|id| rusqlite::types::Value::Integer(id.0)));
            let mapped = statement
                .query_map(params_from_iter(values), |row| {
                    #[allow(clippy::cast_possible_truncation)]
                    let scale = row.get::<_, f64>(2)? as f32;
                    Ok(LearnedVectors {
                        file_id: FileId(row.get(0)?),
                        dims: row.get(1)?,
                        scale,
                        blob: row.get(3)?,
                    })
                })
                .map_err(map_err)?;
            rows.extend(
                mapped
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(map_err)?,
            );
            Ok(())
        })?;
        Ok(rows)
    }

    /// Deletes FAILED rows left by a hardware decoder that broke partway through a file (VAAPI
    /// `Failed to sync surface`, `hwdownload` `Failed to download frame`), and every row of the
    /// file's exact copies, which may have copied its fingerprint. Indexing now continues such a
    /// file in software, so these files become pending and the learned backfill indexes them
    /// again, replacing the fingerprint built from the frames read before the failure. Returns
    /// the rows deleted.
    pub fn clear_hardware_decode_failures(&self) -> Result<usize> {
        self.conn
            .execute(
                "WITH broken AS ( \
                    SELECT e.file_id FROM learned_embeddings e \
                    WHERE e.status = 'FAILED' \
                      AND e.error LIKE 'split-noref FFmpeg exited non-zero after %' \
                      AND (e.error LIKE '%Failed to sync surface%' \
                           OR e.error LIKE '%Failed to download frame%')) \
                 DELETE FROM learned_embeddings \
                 WHERE file_id IN (SELECT file_id FROM broken) \
                    OR file_id IN ( \
                        SELECT copy.id FROM files copy JOIN files f \
                          ON f.content_hash = copy.content_hash \
                        WHERE f.id IN (SELECT file_id FROM broken))",
                [],
            )
            .map_err(map_err)
    }

    /// Error text of a FAILED row, if any.
    pub fn failure(&self, file_id: FileId, model_id: &str) -> Result<Option<String>> {
        self.conn
            .prepare_cached(
                "SELECT error FROM learned_embeddings \
                 WHERE file_id = ?1 AND model_id = ?2 AND status = 'FAILED'",
            )
            .map_err(map_err)?
            .query_row(params![file_id.0, model_id], |row| row.get(0))
            .optional()
            .map_err(map_err)
    }

    /// Status-only existence check for any row (DONE or FAILED) without reading `blob` or `phashes`.
    pub fn has_any_row(&self, file_id: FileId, model_id: &str) -> Result<bool> {
        self.conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM learned_embeddings \
                 WHERE file_id = ?1 AND model_id = ?2)",
            )
            .map_err(map_err)?
            .query_row(params![file_id.0, model_id], |row| row.get(0))
            .map_err(map_err)
    }

    /// Status-only existence check for a DONE row without reading `blob` or `phashes`.
    pub fn has_done(&self, file_id: FileId, model_id: &str) -> Result<bool> {
        self.conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM learned_embeddings \
                 WHERE file_id = ?1 AND model_id = ?2 AND status = 'DONE')",
            )
            .map_err(map_err)?
            .query_row(params![file_id.0, model_id], |row| row.get(0))
            .map_err(map_err)
    }

    /// A DONE row of another file with the same content (an exact copy), to reuse instead of
    /// extracting again.
    pub fn find_done_by_content(
        &self,
        model_id: &str,
        content_hash: &[u8],
    ) -> Result<Option<LearnedEmbedding>> {
        self.conn
            .prepare_cached(
                "SELECT file_id, model_id, content_hash, sample_count, dims, scale, blob, reused, \
                    phashes \
                 FROM learned_embeddings \
                 WHERE model_id = ?1 AND content_hash = ?2 AND status = 'DONE' LIMIT 1",
            )
            .map_err(map_err)?
            .query_row(params![model_id, content_hash], row_to_embedding)
            .optional()
            .map_err(map_err)
    }

    /// Up to `limit` pending files, oldest file id first so a restart resumes in the same order.
    pub fn pending(&self, model_id: &str, limit: usize) -> Result<Vec<PendingEmbeddingFile>> {
        self.pending_after(model_id, FileId(0), limit)
    }

    /// Pending files strictly after a stable `file_id` cursor, oldest first.
    pub fn pending_after(
        &self,
        model_id: &str,
        after_file_id: FileId,
        limit: usize,
    ) -> Result<Vec<PendingEmbeddingFile>> {
        let sql = format!(
            "SELECT f.id, f.path, f.content_hash, f.duration_ms, f.size_bytes, f.mtime_ns \
             FROM files f \
             WHERE {ELIGIBLE} \
               AND f.id > ?2 \
               AND NOT EXISTS (SELECT 1 FROM learned_embeddings e \
                WHERE e.file_id = f.id AND e.model_id = ?1) \
             ORDER BY f.id LIMIT ?3"
        );
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut statement = self.conn.prepare_cached(&sql).map_err(map_err)?;
        statement
            .query_map(params![model_id, after_file_id.0, limit], |row| {
                Ok(PendingEmbeddingFile {
                    file_id: FileId(row.get(0)?),
                    path: row.get(1)?,
                    content_hash: row.get(2)?,
                    duration_ms: u64::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                    source: SourceVersion {
                        size_bytes: row.get(4)?,
                        mtime_ns: row.get(5)?,
                    },
                })
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)
    }

    /// Progress over eligible files for one model.
    pub fn counts(&self, model_id: &str) -> Result<LearnedEmbeddingCounts> {
        self.counts_with_audio(model_id, false)
    }

    /// Progress over eligible files for one model with a strict 1-per-file denominator
    /// (`done + pending + failed == eligible_files`). When `require_audio` is true, a file with a
    /// `DONE` embedding whose `fingerprint_signals.audio_fingerprint` is still `NULL` stays in
    /// `pending` rather than double-counting pending files.
    ///
    /// The progress poll runs this, so it never reads a `learned_embeddings` row: those rows hold
    /// the embedding blobs, and a per-file lookup into them (or a scan of them) touches one wide
    /// leaf page per file and evicts the page cache. Instead it counts from narrow structures and
    /// combines the parts:
    /// - eligible files and those with a row of the model (primary-key index, covering);
    /// - FAILED = rows of the model whose rowid is not in the DONE partial index
    ///   `idx_learned_embeddings_content` (status is `DONE` or `FAILED` only);
    /// - with audio, DONE files still missing audio, driven by the (sequential) signals scan.
    ///
    /// `files` is scanned in rowid order (`NOT INDEXED`): through `idx_files_active_size` every
    /// lookup lands in random order. `CROSS JOIN` fixes the join order so the planner does not
    /// drive the subqueries from `files` into wide rows.
    pub fn counts_with_audio(
        &self,
        model_id: &str,
        require_audio: bool,
    ) -> Result<LearnedEmbeddingCounts> {
        let (eligible, with_row, failed, audio_pending) = self
            .conn
            .prepare_cached(&counts_sql(require_audio))
            .map_err(map_err)?
            .query_row(params![model_id], |row| {
                let count = |i: usize| -> rusqlite::Result<u64> {
                    Ok(u64::try_from(row.get::<_, i64>(i)?).unwrap_or(0))
                };
                Ok((count(0)?, count(1)?, count(2)?, count(3)?))
            })
            .map_err(map_err)?;
        let done = with_row
            .saturating_sub(failed)
            .saturating_sub(audio_pending);
        Ok(LearnedEmbeddingCounts {
            pending: eligible.saturating_sub(done).saturating_sub(failed),
            done,
            failed,
        })
    }

    /// Change markers of the DONE rows of active files, in file id order, without blobs. Each
    /// level-1 pass rebuilds its window index from all of these files (no index outlives a pass)
    /// and marks dirty files verified against the `created_at` it read here.
    pub fn done_markers(&self, model_id: &str) -> Result<Vec<LearnedEmbeddingMarker>> {
        self.conn
            .prepare_cached(
                "SELECT e.file_id, e.created_at, e.content_hash FROM learned_embeddings e \
                 JOIN files f ON f.id = e.file_id \
                 WHERE e.model_id = ?1 AND e.status = 'DONE' AND f.deleted_at IS NULL \
                 ORDER BY e.file_id",
            )
            .map_err(map_err)?
            .query_map(params![model_id], |row| {
                Ok(LearnedEmbeddingMarker {
                    file_id: FileId(row.get(0)?),
                    created_at: row.get(1)?,
                    content_hash: row.get(2)?,
                })
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)
    }

    /// Remove stale vectors and their dependent relations when only sampled bytes changed.
    pub fn delete_for_file(&self, id: FileId) -> Result<usize> {
        self.conn
            .execute("DELETE FROM learned_embeddings WHERE file_id = ?1", [id.0])
            .map_err(map_err)
    }

    /// Removes rows of other models (a model change invalidates by `model_id`).
    pub fn delete_other_models(&self, model_id: &str) -> Result<usize> {
        self.conn
            .execute(
                "DELETE FROM learned_embeddings WHERE model_id <> ?1",
                params![model_id],
            )
            .map_err(map_err)
    }

    /// Removes every row (user cleanup of precise-scan data).
    pub fn delete_all(&self) -> Result<usize> {
        self.conn
            .execute("DELETE FROM learned_embeddings", [])
            .map_err(map_err)
    }
}

/// `SELECT eligible, with_row, failed, audio_pending` for [`LearnedEmbeddingsRepo::counts_with_audio`]
/// (`?1` = model id).
fn counts_sql(require_audio: bool) -> String {
    const DONE_ROWIDS: &str = "(SELECT rowid FROM learned_embeddings \
         WHERE model_id = ?1 AND status = 'DONE')";
    let audio_pending = if require_audio {
        format!(
            "(SELECT COUNT(*) FROM fingerprint_signals s CROSS JOIN files f ON f.id = s.file_id \
              WHERE s.audio_fingerprint IS NULL AND {ELIGIBLE} \
                AND EXISTS (SELECT 1 FROM learned_embeddings e \
                  WHERE e.file_id = s.file_id AND e.model_id = ?1 AND +e.rowid IN {DONE_ROWIDS}))"
        )
    } else {
        "0".to_owned()
    };
    format!(
        "SELECT eligible, with_row, \
            (SELECT COUNT(*) FROM learned_embeddings e CROSS JOIN files f ON f.id = e.file_id \
              WHERE e.model_id = ?1 AND +e.rowid NOT IN {DONE_ROWIDS} AND {ELIGIBLE}), \
            {audio_pending} \
         FROM (SELECT COUNT(*) AS eligible, \
                 COALESCE(SUM(EXISTS (SELECT 1 FROM learned_embeddings e \
                   WHERE e.file_id = f.id AND e.model_id = ?1)), 0) AS with_row \
               FROM files f NOT INDEXED WHERE {ELIGIBLE})"
    )
}

fn row_to_embedding(row: &rusqlite::Row<'_>) -> rusqlite::Result<LearnedEmbedding> {
    #[allow(clippy::cast_possible_truncation)]
    let scale = row.get::<_, f64>(5)? as f32;
    Ok(LearnedEmbedding {
        file_id: FileId(row.get(0)?),
        model_id: row.get(1)?,
        content_hash: row.get(2)?,
        sample_count: row.get(3)?,
        dims: row.get(4)?,
        scale,
        blob: row.get(6)?,
        reused: row.get(7)?,
        phashes: row
            .get::<_, Option<Vec<u8>>>(8)?
            .and_then(|blob| decode_phashes(&blob)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrations::{MIGRATIONS, run_pending_migrations};

    const MODEL: &str = "model-a";
    /// Size and modification time of every `indexed_file`.
    const SRC: SourceVersion = SourceVersion {
        size_bytes: 100,
        mtime_ns: 1,
    };

    fn db() -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        run_pending_migrations(&mut conn, MIGRATIONS).unwrap();
        conn
    }

    /// An indexed file: hashed, with a duration and a fingerprint row.
    fn indexed_file(conn: &Connection, path: &str, hash: u8) -> FileId {
        conn.execute(
            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,content_hash,duration_ms) \
             VALUES(?1,?1,100,1,1,1,?2,5000)",
            params![path, vec![hash; 32]],
        )
        .unwrap();
        let id = FileId(conn.last_insert_rowid());
        crate::repo::FingerprintsRepo::new(conn)
            .upsert(&crate::repo::Fingerprint {
                file_id: id,
                tier1_global: vec![1, 2],
                tier2_temporal: None,
                format_version: 1,
                created_at: 1,
            })
            .unwrap();
        id
    }

    fn embedding(file_id: FileId, hash: u8) -> LearnedEmbedding {
        LearnedEmbedding {
            file_id,
            model_id: MODEL.into(),
            content_hash: Some(vec![hash; 32]),
            sample_count: 2,
            dims: 3,
            scale: 1.0 / 127.0,
            blob: vec![1, 2, 3, 4, 5, 6],
            reused: 1,
            phashes: Some(vec![u64::MAX, 7]),
        }
    }

    #[test]
    fn phashes_round_trip_and_must_match_the_sample_count() {
        assert_eq!(
            decode_phashes(&encode_phashes(&[1, u64::MAX])),
            Some(vec![1, u64::MAX])
        );
        assert_eq!(decode_phashes(&[1, 2, 3]), None);
        let conn = db();
        let id = indexed_file(&conn, "/s/p.mp4", 4);
        let repo = LearnedEmbeddingsRepo::new(&conn);
        let mut row = embedding(id, 4);
        assert!(repo.store_done(&row, SRC, 1).unwrap());
        assert_eq!(repo.get(id, MODEL).unwrap().unwrap().phashes, row.phashes);
        row.phashes = Some(vec![1]);
        assert!(repo.store_done(&row, SRC, 2).is_err());
    }

    #[test]
    fn pending_done_failed_counts_follow_rows() {
        let conn = db();
        let repo = LearnedEmbeddingsRepo::new(&conn);
        let a = indexed_file(&conn, "/s/a.mp4", 1);
        let b = indexed_file(&conn, "/s/b.mp4", 2);
        let c = indexed_file(&conn, "/s/c.mp4", 3);
        // Not eligible: no fingerprint.
        conn.execute(
            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,content_hash,duration_ms) \
             VALUES('/s/d.mp4','/s/d.mp4',1,1,1,1,x'00',1000)",
            [],
        )
        .unwrap();
        assert_eq!(
            repo.counts(MODEL).unwrap(),
            LearnedEmbeddingCounts {
                pending: 3,
                done: 0,
                failed: 0
            }
        );
        assert!(repo.store_done(&embedding(a, 1), SRC, 10).unwrap());
        repo.store_failed(b, MODEL, Some(&[2; 32]), SRC, "decode failed", 10)
            .unwrap();
        assert_eq!(
            repo.counts(MODEL).unwrap(),
            LearnedEmbeddingCounts {
                pending: 1,
                done: 1,
                failed: 1
            }
        );
        let pending = repo.pending(MODEL, 10).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].file_id, c);
        assert_eq!(pending[0].duration_ms, 5000);
        assert_eq!(repo.get(a, MODEL).unwrap(), Some(embedding(a, 1)));
        assert_eq!(
            repo.failure(b, MODEL).unwrap().as_deref(),
            Some("decode failed")
        );
        // Another model sees every file as pending.
        assert_eq!(repo.counts("model-b").unwrap().pending, 3);

        // A hardware decoder failure becomes pending again, with the exact copy that may have
        // copied its fingerprint; other failures stay.
        let copy = indexed_file(&conn, "/s/c-copy.mp4", 3);
        assert!(repo.store_done(&embedding(copy, 3), SRC, 11).unwrap());
        repo.store_failed(
            c,
            MODEL,
            Some(&[3; 32]),
            SRC,
            "split-noref FFmpeg exited non-zero after 99 gray frames: [AVHWFramesContext] [error] \
             Failed to sync surface 0x2: 1 (operation failed). | [hwdownload] [error] Failed to \
             download frame: -5.",
            11,
        )
        .unwrap();
        assert_eq!(repo.counts(MODEL).unwrap().failed, 2);
        assert_eq!(repo.clear_hardware_decode_failures().unwrap(), 2);
        assert_eq!(repo.failure(c, MODEL).unwrap(), None);
        assert!(!repo.has_any_row(copy, MODEL).unwrap());
        assert!(
            repo.has_done(a, MODEL).unwrap(),
            "a different file keeps its row"
        );
        assert_eq!(
            repo.failure(b, MODEL).unwrap().as_deref(),
            Some("decode failed")
        );
        assert_eq!(repo.pending(MODEL, 10).unwrap()[0].file_id, c);
    }

    #[test]
    fn pending_after_resumes_strictly_after_the_file_cursor() {
        let conn = db();
        let repo = LearnedEmbeddingsRepo::new(&conn);
        let a = indexed_file(&conn, "/s/cursor-a.mp4", 1);
        let b = indexed_file(&conn, "/s/cursor-b.mp4", 2);
        let c = indexed_file(&conn, "/s/cursor-c.mp4", 3);

        let first = repo.pending_after(MODEL, FileId(0), 2).unwrap();
        assert_eq!(
            first.iter().map(|file| file.file_id).collect::<Vec<_>>(),
            vec![a, b]
        );
        let second = repo.pending_after(MODEL, b, 2).unwrap();
        assert_eq!(
            second.iter().map(|file| file.file_id).collect::<Vec<_>>(),
            vec![c]
        );
    }

    #[test]
    fn get_by_ids_returns_done_rows_in_file_order() {
        let conn = db();
        let repo = LearnedEmbeddingsRepo::new(&conn);
        let a = indexed_file(&conn, "/s/batch-a.mp4", 1);
        let b = indexed_file(&conn, "/s/batch-b.mp4", 2);
        let c = indexed_file(&conn, "/s/batch-c.mp4", 3);
        assert!(repo.store_done(&embedding(c, 3), SRC, 1).unwrap());
        assert!(repo.store_done(&embedding(a, 1), SRC, 1).unwrap());

        let rows = repo.get_by_ids(&[c, b, a], MODEL).unwrap();
        assert_eq!(
            rows.iter().map(|row| row.file_id).collect::<Vec<_>>(),
            vec![a, c]
        );
    }

    #[test]
    fn content_change_invalidates_and_delete_cascades() {
        let conn = db();
        let repo = LearnedEmbeddingsRepo::new(&conn);
        let a = indexed_file(&conn, "/s/a.mp4", 1);
        assert!(repo.store_done(&embedding(a, 1), SRC, 10).unwrap());
        conn.execute("UPDATE files SET last_seen_at = 5 WHERE id = ?1", [a.0])
            .unwrap();
        assert!(
            repo.get(a, MODEL).unwrap().is_some(),
            "unrelated update keeps the row"
        );
        conn.execute(
            "UPDATE files SET content_hash = ?2 WHERE id = ?1",
            params![a.0, vec![9u8; 32]],
        )
        .unwrap();
        assert!(
            repo.get(a, MODEL).unwrap().is_none(),
            "content change drops the row"
        );

        assert!(repo.store_done(&embedding(a, 9), SRC, 11).unwrap());
        crate::repo::FingerprintsRepo::new(&conn).delete(a).unwrap();
        conn.execute("DELETE FROM files WHERE id = ?1", [a.0])
            .unwrap();
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM learned_embeddings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn store_done_refuses_rows_for_changed_content_and_bad_blobs() {
        let conn = db();
        let repo = LearnedEmbeddingsRepo::new(&conn);
        let a = indexed_file(&conn, "/s/a.mp4", 1);
        // Extracted from content 7, but the file now holds content 1.
        assert!(!repo.store_done(&embedding(a, 7), SRC, 10).unwrap());
        assert!(repo.get(a, MODEL).unwrap().is_none());
        // Same hash, but the file's size or modification time moved on.
        let newer = SourceVersion {
            size_bytes: 100,
            mtime_ns: 2,
        };
        assert!(!repo.store_done(&embedding(a, 1), newer, 10).unwrap());
        assert!(repo.get(a, MODEL).unwrap().is_none());
        let mut bad = embedding(a, 1);
        bad.blob.pop();
        assert!(repo.store_done(&bad, SRC, 10).is_err());
    }

    #[test]
    fn store_failed_refuses_rows_for_changed_content_or_source_version() {
        let conn = db();
        let repo = LearnedEmbeddingsRepo::new(&conn);
        let a = indexed_file(&conn, "/s/a.mp4", 1);
        let b = indexed_file(&conn, "/s/b.mp4", 2);

        conn.execute("UPDATE files SET mtime_ns = 2 WHERE id = ?1", [a.0])
            .unwrap();
        repo.store_failed(a, MODEL, Some(&[1; 32]), SRC, "decode failed", 10)
            .unwrap();
        conn.execute(
            "UPDATE files SET content_hash = ?2 WHERE id = ?1",
            params![b.0, vec![9u8; 32]],
        )
        .unwrap();
        repo.store_failed(b, MODEL, Some(&[2; 32]), SRC, "decode failed", 10)
            .unwrap();

        assert!(repo.failure(a, MODEL).unwrap().is_none());
        assert!(repo.failure(b, MODEL).unwrap().is_none());
        assert_eq!(repo.counts(MODEL).unwrap().pending, 2);
    }

    /// Indexing hashes only files that share their size with another file, so most files have no
    /// content hash. They must still be extracted, and a hash computed later (a same-size file
    /// appeared) must not throw their embeddings away.
    #[test]
    fn unhashed_files_are_pending_and_keep_rows_when_hashed_later() {
        let conn = db();
        let repo = LearnedEmbeddingsRepo::new(&conn);
        let a = indexed_file(&conn, "/s/a.mp4", 1);
        conn.execute("UPDATE files SET content_hash = NULL WHERE id = ?1", [a.0])
            .unwrap();
        let pending = repo.pending(MODEL, 10).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].content_hash, None);
        assert_eq!(pending[0].source, SRC);
        assert_eq!(repo.counts(MODEL).unwrap().pending, 1);

        let mut row = embedding(a, 1);
        row.content_hash = None;
        assert!(repo.store_done(&row, pending[0].source, 10).unwrap());
        assert!(repo.pending(MODEL, 10).unwrap().is_empty());

        conn.execute(
            "UPDATE files SET content_hash = ?2 WHERE id = ?1",
            params![a.0, vec![1u8; 32]],
        )
        .unwrap();
        assert!(
            repo.get(a, MODEL).unwrap().is_some(),
            "first hash of unchanged content keeps the row"
        );
        conn.execute("UPDATE files SET mtime_ns = 9 WHERE id = ?1", [a.0])
            .unwrap();
        assert!(
            repo.get(a, MODEL).unwrap().is_none(),
            "a real change still drops the row"
        );
    }

    #[test]
    fn exact_copy_is_found_by_content_and_other_models_are_cleaned() {
        let conn = db();
        let repo = LearnedEmbeddingsRepo::new(&conn);
        let a = indexed_file(&conn, "/s/a.mp4", 1);
        let _b = indexed_file(&conn, "/s/b.mp4", 1);
        assert!(repo.store_done(&embedding(a, 1), SRC, 10).unwrap());
        let found = repo.find_done_by_content(MODEL, &[1; 32]).unwrap().unwrap();
        assert_eq!(found.file_id, a);
        assert!(
            repo.find_done_by_content(MODEL, &[2; 32])
                .unwrap()
                .is_none()
        );

        let mut old = embedding(a, 1);
        old.model_id = "old-model".into();
        assert!(repo.store_done(&old, SRC, 10).unwrap());
        assert_eq!(repo.delete_other_models(MODEL).unwrap(), 1);
        assert!(repo.get(a, MODEL).unwrap().is_some());
        assert_eq!(repo.delete_all().unwrap(), 1);
    }

    #[test]
    fn done_markers_list_active_done_rows_only() {
        let conn = db();
        let repo = LearnedEmbeddingsRepo::new(&conn);
        let a = indexed_file(&conn, "/s/a.mp4", 1);
        let b = indexed_file(&conn, "/s/b.mp4", 2);
        let c = indexed_file(&conn, "/s/c.mp4", 3);
        assert!(repo.store_done(&embedding(a, 1), SRC, 10).unwrap());
        assert!(repo.store_done(&embedding(c, 3), SRC, 12).unwrap());
        repo.store_failed(b, MODEL, Some(&[2; 32]), SRC, "x", 10)
            .unwrap();
        conn.execute("UPDATE files SET deleted_at = 20 WHERE id = ?1", [c.0])
            .unwrap();
        let markers = repo.done_markers(MODEL).unwrap();
        assert_eq!(
            markers,
            vec![LearnedEmbeddingMarker {
                file_id: a,
                created_at: 10,
                content_hash: Some(vec![1; 32]),
            }]
        );
        assert!(repo.done_markers("model-b").unwrap().is_empty());
    }

    #[test]
    fn repeated_failure_counts_attempts() {
        let conn = db();
        let repo = LearnedEmbeddingsRepo::new(&conn);
        let a = indexed_file(&conn, "/s/a.mp4", 1);
        assert!(
            repo.store_failed(a, MODEL, Some(&[1; 32]), SRC, "first", 1)
                .unwrap()
        );
        assert!(
            repo.store_failed(a, MODEL, Some(&[1; 32]), SRC, "second", 2)
                .unwrap()
        );
        let attempts: i64 = conn
            .query_row("SELECT attempts FROM learned_embeddings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(repo.failure(a, MODEL).unwrap().as_deref(), Some("second"));
    }

    #[test]
    fn status_only_exists_queries_do_not_require_blob_decoding() {
        let conn = db();
        let repo = LearnedEmbeddingsRepo::new(&conn);
        let a = indexed_file(&conn, "/s/a.mp4", 1);
        let b = indexed_file(&conn, "/s/b.mp4", 2);
        let c = indexed_file(&conn, "/s/c.mp4", 3);

        assert!(!repo.has_any_row(a, MODEL).unwrap());
        assert!(!repo.has_done(a, MODEL).unwrap());

        assert!(repo.store_done(&embedding(a, 1), SRC, 10).unwrap());
        assert!(
            repo.store_failed(b, MODEL, Some(&[2; 32]), SRC, "err", 10)
                .unwrap()
        );

        assert!(repo.has_any_row(a, MODEL).unwrap());
        assert!(repo.has_done(a, MODEL).unwrap());

        assert!(repo.has_any_row(b, MODEL).unwrap());
        assert!(!repo.has_done(b, MODEL).unwrap());

        assert!(!repo.has_any_row(c, MODEL).unwrap());
        assert!(!repo.has_any_row(a, "other-model").unwrap());

        // EXPLAIN QUERY PLAN verifies covering-index lookup (no table/blob read).
        let mut stmt = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT EXISTS(SELECT 1 FROM learned_embeddings WHERE file_id = ?1 AND model_id = ?2)",
            )
            .unwrap();
        let plan: Vec<String> = stmt
            .query_map(params![a.0, MODEL], |row| row.get::<_, String>(3))
            .unwrap()
            .map(std::result::Result::unwrap)
            .collect();
        assert!(
            plan.iter().any(
                |line| line.contains("SEARCH learned_embeddings USING COVERING INDEX")
                    || line.contains("SEARCH learned_embeddings USING PRIMARY KEY")
            ),
            "expected covering index lookup for has_any_row, got: {plan:?}"
        );
    }

    /// The per-file join `counts_with_audio` used before it was split into narrow counts; the
    /// reference for the equivalence test.
    fn reference_counts(
        conn: &Connection,
        model_id: &str,
        require_audio: bool,
    ) -> LearnedEmbeddingCounts {
        let sql = if require_audio {
            format!(
                "SELECT \
                    COALESCE(SUM(e.status IS NULL OR (e.status = 'DONE' AND s.file_id IS NOT NULL AND s.audio_fingerprint IS NULL)), 0), \
                    COALESCE(SUM(e.status = 'DONE' AND (s.file_id IS NULL OR s.audio_fingerprint IS NOT NULL)), 0), \
                    COALESCE(SUM(e.status = 'FAILED'), 0) \
                 FROM files f \
                 LEFT JOIN learned_embeddings e ON e.file_id = f.id AND e.model_id = ?1 \
                 LEFT JOIN fingerprint_signals s ON s.file_id = f.id \
                 WHERE {ELIGIBLE}"
            )
        } else {
            format!(
                "SELECT \
                    COALESCE(SUM(e.status IS NULL), 0), \
                    COALESCE(SUM(e.status = 'DONE'), 0), \
                    COALESCE(SUM(e.status = 'FAILED'), 0) \
                 FROM files f LEFT JOIN learned_embeddings e \
                    ON e.file_id = f.id AND e.model_id = ?1 \
                 WHERE {ELIGIBLE}"
            )
        };
        conn.query_row(&sql, params![model_id], |row| {
            let count = |i: usize| -> rusqlite::Result<u64> {
                Ok(u64::try_from(row.get::<_, i64>(i)?).unwrap())
            };
            Ok(LearnedEmbeddingCounts {
                pending: count(0)?,
                done: count(1)?,
                failed: count(2)?,
            })
        })
        .unwrap()
    }

    #[test]
    fn counts_match_the_per_file_join_on_every_row_combination() {
        let conn = db();
        let insert_embedding = |file: FileId, model: &str, done: bool| {
            if done {
                conn.execute(
                    "INSERT INTO learned_embeddings(file_id,model_id,status,sample_count,dims,blob,created_at) \
                     VALUES(?1,?2,'DONE',1,3,x'010203',1)",
                    params![file.0, model],
                )
            } else {
                conn.execute(
                    "INSERT INTO learned_embeddings(file_id,model_id,status,error,created_at) \
                     VALUES(?1,?2,'FAILED','decode failed',1)",
                    params![file.0, model],
                )
            }
            .unwrap();
        };
        let mut n = 0u8;
        // Eligibility: eligible, deleted, zero duration, no duration, no fingerprint.
        for eligibility in 0..5 {
            // Row of MODEL: none, DONE, FAILED.
            for row in 0..3 {
                // Signals: none, audio NULL, audio present, empty audio blob.
                for signals in 0..4 {
                    n += 1;
                    let path = format!("/s/combo-{n}.mp4");
                    let id = if eligibility == 4 {
                        conn.execute(
                            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,duration_ms) \
                             VALUES(?1,?1,100,1,1,1,5000)",
                            params![path],
                        )
                        .unwrap();
                        FileId(conn.last_insert_rowid())
                    } else {
                        indexed_file(&conn, &path, n)
                    };
                    let ineligible = match eligibility {
                        1 => Some("UPDATE files SET deleted_at = 1 WHERE id = ?1"),
                        2 => Some("UPDATE files SET duration_ms = 0 WHERE id = ?1"),
                        3 => Some("UPDATE files SET duration_ms = NULL WHERE id = ?1"),
                        _ => None,
                    };
                    if let Some(sql) = ineligible {
                        conn.execute(sql, [id.0]).unwrap();
                    }
                    match row {
                        1 => insert_embedding(id, MODEL, true),
                        2 => insert_embedding(id, MODEL, false),
                        _ => {}
                    }
                    // Rows of another model must not count for MODEL, whatever their status.
                    if !n.is_multiple_of(3) {
                        insert_embedding(id, "model-b", n % 3 == 1);
                    }
                    let audio: Option<Vec<u8>> = match signals {
                        0 => continue,
                        1 => None,
                        2 => Some(vec![7; 64]),
                        _ => Some(Vec::new()),
                    };
                    conn.execute(
                        "INSERT INTO fingerprint_signals(file_id,edge_hash,center_crop_phash,audio_fingerprint) \
                         VALUES(?1,1,2,?2)",
                        params![id.0, audio],
                    )
                    .unwrap();
                }
            }
        }
        let repo = LearnedEmbeddingsRepo::new(&conn);
        for model in [MODEL, "model-b", "model-c"] {
            for audio in [false, true] {
                let counts = repo.counts_with_audio(model, audio).unwrap();
                assert_eq!(
                    counts,
                    reference_counts(&conn, model, audio),
                    "{model} audio={audio}"
                );
                assert_eq!(counts.pending + counts.done + counts.failed, 12, "{model}");
            }
        }
        // Eligible: 4 without a row, 4 DONE (one with NULL audio), 4 FAILED.
        assert_eq!(
            repo.counts_with_audio(MODEL, true).unwrap(),
            LearnedEmbeddingCounts {
                pending: 5,
                done: 3,
                failed: 4
            }
        );
    }

    /// The poll reads no wide `learned_embeddings` row and looks up no signals row by file.
    #[test]
    fn counts_plan_reads_no_wide_rows() {
        let conn = db();
        for audio in [false, true] {
            let plan: Vec<String> = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {}", counts_sql(audio)))
                .unwrap()
                .query_map(params![MODEL], |row| row.get::<_, String>(3))
                .unwrap()
                .map(std::result::Result::unwrap)
                .collect();
            for line in &plan {
                let wide_embeddings = (line.starts_with("SCAN e")
                    || line.starts_with("SEARCH e")
                    || line.contains("learned_embeddings"))
                    && !line.contains("COVERING INDEX");
                assert!(
                    !wide_embeddings && !line.starts_with("SEARCH s"),
                    "{line} in {plan:?}"
                );
            }
            assert!(
                plan.iter().any(|line| line == "SCAN f"),
                "files is scanned in rowid order: {plan:?}"
            );
        }
    }
}
