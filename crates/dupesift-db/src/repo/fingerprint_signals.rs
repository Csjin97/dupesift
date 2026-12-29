use dupesift_core::Result;
use dupesift_core::types::FileId;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use super::u64_sql;
use crate::connection::map_err;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintSignals {
    pub file_id: FileId,
    pub edge_hash: u64,
    pub center_crop_phash: u64,
    pub audio_fingerprint: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAudioFile {
    pub file_id: FileId,
    pub path: String,
    pub duration_ms: u64,
    pub size_bytes: i64,
    pub mtime_ns: i64,
}

/// Files whose audio sidecar is still missing; shared by every pending-audio query.
macro_rules! pending_audio_from {
    () => {
        "FROM fingerprint_signals s \
         JOIN files f ON f.id = s.file_id \
         WHERE f.deleted_at IS NULL AND COALESCE(f.duration_ms, 0) > 0 \
           AND s.audio_fingerprint IS NULL \
           AND EXISTS (SELECT 1 FROM fingerprint_refs r WHERE r.file_id = f.id)"
    };
}

fn pending_audio_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PendingAudioFile> {
    let duration_ms: i64 = row.get(2)?;
    Ok(PendingAudioFile {
        file_id: FileId(row.get(0)?),
        path: row.get(1)?,
        duration_ms: u64::try_from(duration_ms).unwrap_or(0),
        size_bytes: row.get(3)?,
        mtime_ns: row.get(4)?,
    })
}

pub struct FingerprintSignalsRepo<'a> {
    conn: &'a Connection,
}

impl<'a> FingerprintSignalsRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn upsert(&self, signals: &FingerprintSignals) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO fingerprint_signals (file_id, edge_hash, center_crop_phash, audio_fingerprint) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(file_id) DO UPDATE SET \
                    edge_hash = excluded.edge_hash, \
                    center_crop_phash = excluded.center_crop_phash, \
                    audio_fingerprint = excluded.audio_fingerprint",
            )
            .map_err(map_err)?
            .execute(params![
                signals.file_id.0,
                u64_sql::to_i64(signals.edge_hash),
                u64_sql::to_i64(signals.center_crop_phash),
                signals.audio_fingerprint,
            ])
            .map_err(map_err)?;
        Ok(())
    }

    /// Replaces only the visual signals. The audio sidecar describes the same bytes and stays; a
    /// new row starts with audio pending (NULL). Use it where the content is known unchanged.
    pub fn upsert_visual(
        &self,
        file_id: FileId,
        edge_hash: u64,
        center_crop_phash: u64,
    ) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO fingerprint_signals (file_id, edge_hash, center_crop_phash, audio_fingerprint) \
                 VALUES (?1, ?2, ?3, NULL) \
                 ON CONFLICT(file_id) DO UPDATE SET \
                    edge_hash = excluded.edge_hash, \
                    center_crop_phash = excluded.center_crop_phash",
            )
            .map_err(map_err)?
            .execute(params![
                file_id.0,
                u64_sql::to_i64(edge_hash),
                u64_sql::to_i64(center_crop_phash),
            ])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn delete(&self, file_id: FileId) -> Result<()> {
        self.conn
            .execute(
                "DELETE FROM fingerprint_signals WHERE file_id=?1",
                [file_id.0],
            )
            .map_err(map_err)?;
        Ok(())
    }

    pub fn get(&self, file_id: FileId) -> Result<Option<FingerprintSignals>> {
        self.conn
            .prepare_cached(
                "SELECT file_id, edge_hash, center_crop_phash, audio_fingerprint \
                 FROM fingerprint_signals WHERE file_id = ?1",
            )
            .map_err(map_err)?
            .query_row(params![file_id.0], |row| {
                Ok(FingerprintSignals {
                    file_id: FileId(row.get(0)?),
                    edge_hash: u64_sql::from_i64(row.get(1)?),
                    center_crop_phash: u64_sql::from_i64(row.get(2)?),
                    audio_fingerprint: row.get(3)?,
                })
            })
            .optional()
            .map_err(map_err)
    }

    pub fn get_by_ids(&self, file_ids: &[FileId]) -> Result<Vec<FingerprintSignals>> {
        let mut ids = file_ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut signals = Vec::with_capacity(ids.len());
        crate::for_each_in_chunk_of(&ids, 250, |batch, placeholders| {
            let sql = format!(
                "SELECT file_id, edge_hash, center_crop_phash, audio_fingerprint \
                 FROM fingerprint_signals WHERE file_id IN ({placeholders}) ORDER BY file_id"
            );
            let mut statement = self.conn.prepare_cached(&sql).map_err(map_err)?;
            signals.extend(
                statement
                    .query_map(params_from_iter(batch.iter().map(|id| id.0)), |row| {
                        Ok(FingerprintSignals {
                            file_id: FileId(row.get(0)?),
                            edge_hash: u64_sql::from_i64(row.get(1)?),
                            center_crop_phash: u64_sql::from_i64(row.get(2)?),
                            audio_fingerprint: row.get(3)?,
                        })
                    })
                    .map_err(map_err)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(map_err)?,
            );
            Ok(())
        })?;
        Ok(signals)
    }

    pub fn clear_audio(&self) -> Result<usize> {
        self.conn
            .execute(
                "UPDATE fingerprint_signals SET audio_fingerprint = NULL \
                 WHERE audio_fingerprint IS NOT NULL",
                [],
            )
            .map_err(map_err)
    }

    pub fn pending_audio(&self, limit: usize) -> Result<Vec<PendingAudioFile>> {
        self.pending_audio_after(FileId(0), limit)
    }

    /// Pending audio files strictly after `after_file_id` (ascending by `file_id`), allowing
    /// catch-up loops to skip failed files and continue draining later files.
    pub fn pending_audio_after(
        &self,
        after_file_id: FileId,
        limit: usize,
    ) -> Result<Vec<PendingAudioFile>> {
        let mut statement = self
            .conn
            .prepare_cached(concat!(
                "SELECT f.id, f.path, f.duration_ms, f.size_bytes, f.mtime_ns ",
                pending_audio_from!(),
                " AND f.id > ?1 ORDER BY f.id LIMIT ?2"
            ))
            .map_err(map_err)?;
        statement
            .query_map(
                params![after_file_id.0, i64::try_from(limit).unwrap_or(i64::MAX)],
                pending_audio_row,
            )
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)
    }

    /// [`Self::pending_audio`] for one file: `Some` while its audio sidecar is still missing.
    pub fn pending_audio_for(&self, file_id: FileId) -> Result<Option<PendingAudioFile>> {
        self.conn
            .prepare_cached(concat!(
                "SELECT f.id, f.path, f.duration_ms, f.size_bytes, f.mtime_ns ",
                pending_audio_from!(),
                " AND f.id = ?1"
            ))
            .map_err(map_err)?
            .query_row([file_id.0], pending_audio_row)
            .optional()
            .map_err(map_err)
    }

    pub fn pending_audio_count(&self) -> Result<u64> {
        self.conn
            .query_row(
                concat!("SELECT COUNT(*) ", pending_audio_from!()),
                [],
                |row| row.get::<_, i64>(0),
            )
            .map_err(map_err)
            .map(|count| u64::try_from(count).unwrap_or(0))
    }

    pub fn set_audio_if_current(
        &self,
        file_id: FileId,
        blob: &[u8],
        size_bytes: i64,
        mtime_ns: i64,
    ) -> Result<bool> {
        let transaction = self.conn.unchecked_transaction().map_err(map_err)?;
        let changed = transaction
            .execute(
                "UPDATE fingerprint_signals SET audio_fingerprint = ?2 \
                 WHERE file_id = ?1 AND EXISTS ( \
                    SELECT 1 FROM files f WHERE f.id = ?1 AND f.deleted_at IS NULL \
                    AND f.size_bytes = ?3 AND f.mtime_ns = ?4 \
                 )",
                params![file_id.0, blob, size_bytes, mtime_ns],
            )
            .map_err(map_err)?;
        if changed == 1 {
            // pHash decisions also depend on audio. Keep this revision durable even if
            // catch-up is interrupted before the next matching snapshot.
            let now = transaction
                .query_row("SELECT unixepoch()", [], |row| row.get::<_, i64>(0))
                .map_err(map_err)?;
            super::RegroupQueueRepo::new(&transaction).mark(file_id, now)?;
            transaction
                .execute(
                    "DELETE FROM learned_relations WHERE file_a = ?1 OR file_b = ?1",
                    [file_id.0],
                )
                .map_err(map_err)?;
            transaction
                .execute(
                    "DELETE FROM learned_verified WHERE file_id = ?1",
                    [file_id.0],
                )
                .map_err(map_err)?;
        }
        transaction.commit().map_err(map_err)?;
        Ok(changed == 1)
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;
    use crate::migrations::{MIGRATIONS, run_pending_migrations};

    fn db() -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        run_pending_migrations(&mut conn, MIGRATIONS).unwrap();
        conn
    }

    fn indexed_file(conn: &Connection, path: &str) -> FileId {
        conn.execute(
            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,duration_ms) \
             VALUES(?1,?1,100,10,1,1,5000)",
            [path],
        )
        .unwrap();
        let file_id = FileId(conn.last_insert_rowid());
        crate::repo::FingerprintsRepo::new(conn)
            .upsert(&crate::repo::Fingerprint {
                file_id,
                tier1_global: vec![1],
                tier2_temporal: None,
                format_version: 2,
                created_at: 1,
            })
            .unwrap();
        conn.execute(
            "INSERT INTO fingerprint_signals(file_id,edge_hash,center_crop_phash) VALUES(?1,0,0)",
            [file_id.0],
        )
        .unwrap();
        file_id
    }

    #[test]
    fn audio_pending_and_publish_are_source_versioned() {
        let conn = db();
        let file_id = indexed_file(&conn, "/synthetic/audio.mp4");
        let repo = FingerprintSignalsRepo::new(&conn);
        assert_eq!(repo.pending_audio_count().unwrap(), 1);
        assert_eq!(
            repo.pending_audio(10).unwrap(),
            vec![PendingAudioFile {
                file_id,
                path: "/synthetic/audio.mp4".into(),
                duration_ms: 5_000,
                size_bytes: 100,
                mtime_ns: 10,
            }]
        );
        assert_eq!(
            repo.pending_audio_for(file_id).unwrap(),
            repo.pending_audio(10).unwrap().into_iter().next()
        );
        let other = indexed_file(&conn, "/synthetic/other.mp4");
        assert_eq!(
            repo.pending_audio_for(other).unwrap().unwrap().file_id,
            other
        );
        assert!(repo.set_audio_if_current(other, b"AUD2", 100, 10).unwrap());
        assert_eq!(repo.pending_audio_for(other).unwrap(), None);
        assert!(
            !repo
                .set_audio_if_current(file_id, b"AUD2", 101, 10)
                .unwrap()
        );
        let queue = crate::repo::RegroupQueueRepo::new(&conn);
        assert_eq!(queue.load().unwrap(), [other].into_iter().collect());
        queue.mark(file_id, 1).unwrap();
        let before = queue.snapshot().unwrap();
        assert!(
            repo.set_audio_if_current(file_id, b"AUD2", 100, 10)
                .unwrap()
        );
        queue.acknowledge(&before).unwrap();
        assert_eq!(queue.load().unwrap(), [file_id].into_iter().collect());
        assert_eq!(repo.pending_audio_count().unwrap(), 0);
        assert_eq!(
            repo.get(file_id)
                .unwrap()
                .unwrap()
                .audio_fingerprint
                .as_deref(),
            Some(&b"AUD2"[..])
        );
    }
}
