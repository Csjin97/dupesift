use std::collections::HashSet;

use dupesift_core::Result;
use dupesift_core::types::FileId;
use rusqlite::{Connection, params};

use crate::connection::map_err;
use crate::repo::u64_sql::{from_i64, to_i64};

const QUERY_BATCH: usize = 200;
const INSERT_BATCH: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NearBandPosting {
    pub band: u8,
    pub band_value: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NearQueryKey {
    pub query_file_id: FileId,
    pub band: u8,
    pub band_value: u64,
}

pub struct NearIndexRepo<'a> {
    conn: &'a Connection,
}

impl<'a> NearIndexRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn replace_file(
        &self,
        file_id: FileId,
        phash: u64,
        postings: &[NearBandPosting],
    ) -> Result<()> {
        self.remove_file(file_id)?;
        self.conn
            .prepare_cached("INSERT INTO near_index_files (file_id, phash) VALUES (?1, ?2)")
            .map_err(map_err)?
            .execute(params![file_id.0, to_i64(phash)])
            .map_err(map_err)?;
        self.insert_file_postings(file_id, postings)?;
        Ok(())
    }

    pub fn rebuild(&self, files: &[(FileId, u64, Vec<NearBandPosting>)]) -> Result<()> {
        self.clear()?;
        for batch in files.chunks(INSERT_BATCH) {
            let placeholders = vec!["(?, ?)"; batch.len()].join(",");
            let sql =
                format!("INSERT INTO near_index_files (file_id, phash) VALUES {placeholders}");
            let mut binds = Vec::with_capacity(batch.len() * 2);
            for (file_id, phash, _) in batch {
                binds.push(file_id.0);
                binds.push(to_i64(*phash));
            }
            self.conn
                .prepare_cached(&sql)
                .map_err(map_err)?
                .execute(rusqlite::params_from_iter(binds))
                .map_err(map_err)?;
        }

        let mut posting_batch = Vec::with_capacity(INSERT_BATCH);
        for (file_id, _, postings) in files {
            for &posting in postings {
                posting_batch.push((*file_id, posting));
                if posting_batch.len() == INSERT_BATCH {
                    self.insert_posting_batch(&posting_batch)?;
                    posting_batch.clear();
                }
            }
        }
        self.insert_posting_batch(&posting_batch)
    }

    pub fn remove_file(&self, file_id: FileId) -> Result<()> {
        self.conn
            .prepare_cached("DELETE FROM near_band_postings WHERE file_id = ?1")
            .map_err(map_err)?
            .execute(params![file_id.0])
            .map_err(map_err)?;
        self.conn
            .prepare_cached("DELETE FROM near_index_files WHERE file_id = ?1")
            .map_err(map_err)?
            .execute(params![file_id.0])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn clear(&self) -> Result<()> {
        self.conn
            .execute("DELETE FROM near_band_postings", [])
            .map_err(map_err)?;
        self.conn
            .execute("DELETE FROM near_index_files", [])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn uninformative_count(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM near_index_files n
                 INNER JOIN files f ON f.id = n.file_id
                 WHERE n.phash = 0 AND f.deleted_at IS NULL",
                [],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    pub fn difference_from_active_tier1(&self) -> Result<Vec<FileId>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT file_id FROM (\
                     SELECT n.file_id AS file_id FROM near_index_files n \
                     LEFT JOIN fingerprint_refs fp ON fp.file_id = n.file_id \
                     LEFT JOIN files f ON f.id = n.file_id \
                     WHERE fp.file_id IS NULL OR f.deleted_at IS NOT NULL \
                     UNION ALL \
                     SELECT fp.file_id AS file_id FROM fingerprint_refs fp \
                     INNER JOIN files f ON f.id = fp.file_id AND f.deleted_at IS NULL \
                     LEFT JOIN near_index_files n ON n.file_id = fp.file_id \
                     WHERE n.file_id IS NULL\
                 ) ORDER BY file_id",
            )
            .map_err(map_err)?;
        stmt.query_map([], |row| Ok(FileId(row.get::<_, i64>(0)?)))
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)
    }

    pub fn phashes(&self, file_ids: &[FileId]) -> Result<Vec<(FileId, u64)>> {
        let mut out = Vec::with_capacity(file_ids.len());
        for batch in file_ids.chunks(QUERY_BATCH) {
            let placeholders = crate::placeholders(batch.len());
            let sql = format!(
                "SELECT n.file_id, n.phash FROM near_index_files n
                 INNER JOIN files f ON f.id = n.file_id
                 WHERE n.file_id IN ({placeholders}) AND f.deleted_at IS NULL
                 ORDER BY n.file_id",
            );
            let mut stmt = self.conn.prepare_cached(&sql).map_err(map_err)?;
            let rows = stmt
                .query_map(
                    rusqlite::params_from_iter(batch.iter().map(|id| id.0)),
                    |row| {
                        Ok((
                            FileId(row.get::<_, i64>(0)?),
                            from_i64(row.get::<_, i64>(1)?),
                        ))
                    },
                )
                .map_err(map_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(map_err)?;
            out.extend(rows);
        }
        Ok(out)
    }

    pub fn candidates(&self, query_keys: &[NearQueryKey]) -> Result<Vec<(FileId, FileId, u64)>> {
        let mut keys = query_keys.to_vec();
        keys.sort_unstable_by_key(|key| (key.query_file_id, key.band, key.band_value));
        keys.dedup();

        // 같은 후보가 여러 키 배치에서 반환되어도 메모리에는 한 번만 유지한다.
        let mut candidates = HashSet::new();
        for batch in keys.chunks(QUERY_BATCH) {
            let placeholders = vec!["(?, ?, ?)"; batch.len()].join(",");
            let sql = format!(
                "WITH query_keys(query_file_id, band, band_value) AS (VALUES {placeholders})
                 SELECT DISTINCT q.query_file_id, p.file_id, n.phash
                 FROM query_keys q
                 INNER JOIN near_band_postings p
                    ON p.band = q.band AND p.band_value = q.band_value
                 INNER JOIN near_index_files n ON n.file_id = p.file_id
                 INNER JOIN files f ON f.id = p.file_id AND f.deleted_at IS NULL",
            );
            let mut binds = Vec::with_capacity(batch.len() * 3);
            for key in batch {
                binds.push(key.query_file_id.0);
                binds.push(i64::from(key.band));
                binds.push(to_i64(key.band_value));
            }
            let mut stmt = self.conn.prepare_cached(&sql).map_err(map_err)?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(binds), |row| {
                    Ok((
                        FileId(row.get::<_, i64>(0)?),
                        FileId(row.get::<_, i64>(1)?),
                        from_i64(row.get::<_, i64>(2)?),
                    ))
                })
                .map_err(map_err)?;
            for row in rows {
                candidates.insert(row.map_err(map_err)?);
            }
        }
        let mut out: Vec<_> = candidates.into_iter().collect();
        out.sort_unstable();
        Ok(out)
    }

    fn insert_file_postings(&self, file_id: FileId, postings: &[NearBandPosting]) -> Result<()> {
        for batch in postings.chunks(INSERT_BATCH) {
            let placeholders = vec!["(?, ?, ?)"; batch.len()].join(",");
            let sql = format!(
                "INSERT INTO near_band_postings (band, band_value, file_id)
                 VALUES {placeholders}",
            );
            let mut binds = Vec::with_capacity(batch.len() * 3);
            for posting in batch {
                binds.push(i64::from(posting.band));
                binds.push(to_i64(posting.band_value));
                binds.push(file_id.0);
            }
            self.conn
                .prepare_cached(&sql)
                .map_err(map_err)?
                .execute(rusqlite::params_from_iter(binds))
                .map_err(map_err)?;
        }
        Ok(())
    }

    fn insert_posting_batch(&self, batch: &[(FileId, NearBandPosting)]) -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let placeholders = vec!["(?, ?, ?)"; batch.len()].join(",");
        let sql = format!(
            "INSERT INTO near_band_postings (band, band_value, file_id)
             VALUES {placeholders}",
        );
        let mut binds = Vec::with_capacity(batch.len() * 3);
        for (file_id, posting) in batch {
            binds.push(i64::from(posting.band));
            binds.push(to_i64(posting.band_value));
            binds.push(file_id.0);
        }
        self.conn
            .prepare_cached(&sql)
            .map_err(map_err)?
            .execute(rusqlite::params_from_iter(binds))
            .map_err(map_err)?;
        Ok(())
    }
}
