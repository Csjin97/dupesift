use dupesift_core::Result;
use dupesift_core::path_compare_key;
use dupesift_core::types::{
    Blake3Hash, Codec, FileId, HASH_LEN, NormalizedPath, Resolution, VideoDuration,
};
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};

use crate::connection::map_err;
use crate::repo::codec_sql;

#[derive(Debug, Clone, PartialEq)]
pub struct NewFile {
    pub path: NormalizedPath,
    pub size_bytes: i64,
    pub mtime_ns: i64,
    pub inode: Option<i64>,
    pub content_hash: Option<Blake3Hash>,
    pub codec: Option<Codec>,
    pub container: Option<String>,
    pub duration: Option<VideoDuration>,
    pub fps_x1000: Option<i32>,
    pub bitrate_bps: Option<i64>,
    pub resolution: Option<Resolution>,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    pub laplacian_variance: Option<f64>,
    pub dct_energy: Option<f64>,
    pub bpp: Option<f64>,
    pub encoder_tags: Option<String>,
    /// 같은 크기 파일이 있을 때만 계산하는 표본 해시(`dupesift_fingerprint::quick_hash_file`).
    pub quick_hash: Option<Blake3Hash>,
    pub quick_hash_version: Option<u8>,
}

impl Default for NewFile {
    fn default() -> Self {
        Self {
            path: NormalizedPath::new(""),
            size_bytes: 0,
            mtime_ns: 0,
            inode: None,
            content_hash: None,
            codec: None,
            container: None,
            duration: None,
            fps_x1000: None,
            bitrate_bps: None,
            resolution: None,
            first_seen_at: 0,
            last_seen_at: 0,
            laplacian_variance: None,
            dct_energy: None,
            bpp: None,
            encoder_tags: None,
            quick_hash: None,
            quick_hash_version: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileRecord {
    pub id: FileId,
    pub path: NormalizedPath,
    pub size_bytes: i64,
    pub mtime_ns: i64,
    pub inode: Option<i64>,
    pub content_hash: Option<Blake3Hash>,
    pub codec: Option<Codec>,
    pub container: Option<String>,
    pub duration: Option<VideoDuration>,
    pub fps_x1000: Option<i32>,
    pub bitrate_bps: Option<i64>,
    pub resolution: Option<Resolution>,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    pub deleted_at: Option<i64>,
    pub laplacian_variance: Option<f64>,
    pub dct_energy: Option<f64>,
    pub bpp: Option<f64>,
    pub encoder_tags: Option<String>,
    pub quick_hash: Option<Blake3Hash>,
    pub quick_hash_version: Option<u8>,
}

/// 같은 크기 peer에 계산한 해시. 계산할 때 본 크기·mtime이 그대로일 때만 반영한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerHashUpdate {
    pub id: FileId,
    pub size_bytes: i64,
    pub mtime_ns: i64,
    pub quick_hash: Blake3Hash,
    pub quick_hash_version: u8,
    pub content_hash: Option<Blake3Hash>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePreviewRecord {
    pub id: FileId,
    pub path: NormalizedPath,
    pub size_bytes: i64,
    pub mtime_ns: i64,
    pub content_hash: Option<Blake3Hash>,
    pub quick_hash: Option<Blake3Hash>,
    pub resolution: Option<Resolution>,
    pub duration: Option<VideoDuration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedownloadRecord {
    pub file_id: FileId,
    pub path: NormalizedPath,
    pub size_bytes: i64,
    pub deleted_at: i64,
    pub deleted_path: String,
    /// The delete batch this listing matched (the newest one for the file).
    pub batch_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanFingerprintRecord {
    pub path: NormalizedPath,
    pub size_bytes: i64,
    pub mtime_ns: i64,
    pub inode: Option<i64>,
}

/// One dismissal and the value it replaced. Kept only for the current undo.
pub struct KeptRedownload {
    file: FileId,
    batch: i64,
    at: i64,
    previous: Option<(i64, i64)>,
}

pub struct FilesRepo<'a> {
    conn: &'a Connection,
}

impl<'a> FilesRepo<'a> {
    pub fn list_redownloads(&self) -> Result<Vec<RedownloadRecord>> {
        self.redownloads(None)
    }

    /// `list_redownloads().len()` without reading the rows.
    pub fn count_redownloads(&self) -> Result<u64> {
        let count: i64 = self
            .conn
            .query_row(
                &format!("SELECT COUNT(*) FROM ({})", redownloads_sql("")),
                [],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    pub fn list_redownloads_for_ids(&self, ids: &[FileId]) -> Result<Vec<RedownloadRecord>> {
        let mut records = Vec::new();
        for chunk in ids.chunks(250) {
            records.extend(self.redownloads(Some(chunk))?);
        }
        Ok(records)
    }

    /// Keeps the listed re-downloads: each file leaves the list until a delete batch newer than
    /// the one it matched now lists it again. Files not listed now are ignored. Returns the
    /// files kept.
    pub fn keep_redownloads(&self, ids: &[FileId], kept_at: i64) -> Result<Vec<FileId>> {
        Ok(self
            .keep_with_undo(ids, kept_at)?
            .into_iter()
            .map(|item| item.file)
            .collect())
    }

    pub fn keep_with_undo(&self, ids: &[FileId], kept_at: i64) -> Result<Vec<KeptRedownload>> {
        let listed = self.list_redownloads_for_ids(ids)?;
        let mut prior = self
            .conn
            .prepare_cached(
                "SELECT batch_id, dismissed_at FROM redownload_dismissals WHERE file_id = ?1",
            )
            .map_err(map_err)?;
        let mut undo = Vec::with_capacity(listed.len());
        let mut stmt = self
            .conn
            .prepare_cached(
                "INSERT INTO redownload_dismissals (file_id, batch_id, dismissed_at) \
                 VALUES (?1, ?2, ?3) \
                 ON CONFLICT(file_id) DO UPDATE SET \
                   batch_id = excluded.batch_id, dismissed_at = excluded.dismissed_at",
            )
            .map_err(map_err)?;
        for record in &listed {
            let previous = prior
                .query_row([record.file_id.0], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()
                .map_err(map_err)?;
            undo.push(KeptRedownload {
                file: record.file_id,
                batch: record.batch_id,
                at: kept_at,
                previous,
            });
            stmt.execute(params![record.file_id.0, record.batch_id, kept_at])
                .map_err(map_err)?;
        }
        Ok(undo)
    }

    /// Caller must propagate errors out of the transaction so a stale batch rolls back all rows.
    pub fn undo_keep(&self, kept: &[KeptRedownload]) -> Result<()> {
        let stale = || dupesift_core::Error::Database("stale redownload dismissal".into());
        let mut remove = self.conn.prepare_cached(
            "DELETE FROM redownload_dismissals WHERE file_id = ?1 AND batch_id = ?2 AND dismissed_at = ?3",
        ).map_err(map_err)?;
        let mut restore = self.conn.prepare_cached(
            "INSERT INTO redownload_dismissals (file_id, batch_id, dismissed_at) VALUES (?1, ?2, ?3)",
        ).map_err(map_err)?;
        for item in kept {
            if remove
                .execute(params![item.file.0, item.batch, item.at])
                .map_err(map_err)?
                != 1
            {
                return Err(stale());
            }
            if let Some((batch, at)) = item.previous {
                restore
                    .execute(params![item.file.0, batch, at])
                    .map_err(map_err)?;
            }
        }
        let ids: Vec<_> = kept.iter().map(|item| item.file).collect();
        let listed: std::collections::HashMap<_, _> = self
            .list_redownloads_for_ids(&ids)?
            .into_iter()
            .map(|row| (row.file_id, row.batch_id))
            .collect();
        if kept
            .iter()
            .any(|item| listed.get(&item.file) != Some(&item.batch))
        {
            return Err(stale());
        }
        Ok(())
    }

    fn redownloads(&self, ids: Option<&[FileId]>) -> Result<Vec<RedownloadRecord>> {
        let selection = ids.map_or_else(String::new, |ids| {
            format!("AND f.id IN ({})", crate::placeholders(ids.len()))
        });
        let mut stmt = self
            .conn
            .prepare_cached(&redownloads_sql(&selection))
            .map_err(map_err)?;
        let records = stmt
            .query_map(
                params_from_iter(ids.into_iter().flatten().map(|id| id.0)),
                |row| {
                    Ok(RedownloadRecord {
                        file_id: FileId(row.get("id")?),
                        path: NormalizedPath::from_storage(row.get::<_, String>("path")?),
                        size_bytes: row.get("size_bytes")?,
                        deleted_at: row.get("deleted_at")?,
                        deleted_path: row.get("deleted_path")?,
                        batch_id: row.get("batch_id")?,
                    })
                },
            )
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(records)
    }

    /// 탐색 배치의 경량 메타데이터만 읽어 전체 라이브러리 적재와 파일별 조회를 피한다.
    pub fn scan_fingerprints_for_paths(
        &self,
        paths: &[&str],
    ) -> Result<Vec<ScanFingerprintRecord>> {
        let mut result = Vec::new();
        crate::for_each_in_chunk_of(paths, 250, |chunk, placeholders| {
            let mut statement = self.conn.prepare(&format!(
                "SELECT path, size_bytes, mtime_ns, inode FROM files WHERE deleted_at IS NULL AND path_key IN ({placeholders})"
            )).map_err(map_err)?;
            let keys: Vec<String> = chunk.iter().map(|p| path_compare_key(p)).collect();
            let rows = statement
                .query_map(params_from_iter(keys.iter()), |row| {
                    Ok(ScanFingerprintRecord {
                        path: NormalizedPath::from_storage(row.get::<_, String>(0)?),
                        size_bytes: row.get(1)?,
                        mtime_ns: row.get(2)?,
                        inode: row.get(3)?,
                    })
                })
                .map_err(map_err)?;
            for row in rows {
                result.push(row.map_err(map_err)?);
            }
            Ok(())
        })?;
        Ok(result)
    }

    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn insert(&self, file: &NewFile) -> Result<FileId> {
        let (w, h) = split_resolution(file.resolution);
        let hash_blob = file.content_hash.as_ref().map(Blake3Hash::as_bytes);
        let codec_text = file.codec.as_ref().map(codec_sql::to_text);
        let duration_ms = duration_to_sql(file.duration);

        self.conn
            .prepare_cached(
                "INSERT INTO files (\
                    path, size_bytes, mtime_ns, inode, content_hash, \
                    codec, container, duration_ms, fps_x1000, bitrate_bps, \
                    width_px, height_px, first_seen_at, last_seen_at, \
                    laplacian_variance, dct_energy, bpp, encoder_tags, \
                    quick_hash, quick_hash_version, path_key\
                 ) VALUES (\
                    ?1, ?2, ?3, ?4, ?5, \
                    ?6, ?7, ?8, ?9, ?10, \
                    ?11, ?12, ?13, ?14, \
                    ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
            )
            .map_err(map_err)?
            .execute(params![
                file.path.as_str(),
                file.size_bytes,
                file.mtime_ns,
                file.inode,
                hash_blob.map(<[u8; HASH_LEN]>::as_slice),
                codec_text,
                file.container,
                duration_ms,
                file.fps_x1000,
                file.bitrate_bps,
                w,
                h,
                file.first_seen_at,
                file.last_seen_at,
                file.laplacian_variance,
                file.dct_energy,
                file.bpp,
                file.encoder_tags,
                file.quick_hash.as_ref().map(|h| h.as_bytes().as_slice()),
                file.quick_hash_version.map(i64::from),
                file.path.compare_key(),
            ])
            .map_err(map_err)?;
        Ok(FileId(self.conn.last_insert_rowid()))
    }

    pub fn get(&self, id: FileId) -> Result<Option<FileRecord>> {
        self.conn
            .prepare_cached(SELECT_ALL_WHERE_ID)
            .map_err(map_err)?
            .query_row(params![id.0], row_to_record)
            .optional()
            .map_err(map_err)
    }

    pub fn list_active_hashes_by_ids(
        &self,
        ids: &[FileId],
    ) -> Result<Vec<(FileId, Option<Blake3Hash>)>> {
        let mut out = Vec::new();
        crate::for_each_in_chunk_of(ids, 500, |batch, placeholders| {
            let sql = format!(
                "SELECT id, content_hash FROM files WHERE deleted_at IS NULL AND id IN ({placeholders}) ORDER BY id"
            );
            let mut stmt = self.conn.prepare_cached(&sql).map_err(map_err)?;
            out.extend(
                stmt.query_map(params_from_iter(batch.iter().map(|id| id.0)), |row| {
                    Ok((FileId(row.get(0)?), hash_from_blob(row.get(1)?)?))
                })
                .map_err(map_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(map_err)?,
            );
            Ok(())
        })?;
        Ok(out)
    }

    /// Per-hash reference for `list_active_ids_by_hashes` (test oracle only).
    #[cfg(test)]
    pub fn list_active_ids_by_hash(&self, hash: &Blake3Hash) -> Result<Vec<FileId>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id FROM files WHERE deleted_at IS NULL AND content_hash = ?1 ORDER BY id",
            )
            .map_err(map_err)?;
        stmt.query_map(params![hash.as_bytes().as_slice()], |row| {
            Ok(FileId(row.get(0)?))
        })
        .map_err(map_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(map_err)
    }

    /// `list_active_ids_by_hash` for many hashes in batched queries: (hash, id) rows, each hash's ids
    /// in ascending id order.
    pub fn list_active_ids_by_hashes(
        &self,
        hashes: &[Blake3Hash],
    ) -> Result<Vec<(Blake3Hash, FileId)>> {
        let mut out = Vec::new();
        crate::for_each_in_chunk_of(hashes, 500, |batch, placeholders| {
            let sql = format!(
                "SELECT content_hash, id FROM files \
                 WHERE deleted_at IS NULL AND content_hash IN ({placeholders}) \
                 ORDER BY content_hash, id"
            );
            let mut stmt = self.conn.prepare_cached(&sql).map_err(map_err)?;
            let rows = stmt
                .query_map(
                    params_from_iter(batch.iter().map(|hash| hash.as_bytes().as_slice())),
                    |row| Ok((hash_from_blob(row.get(0)?)?, FileId(row.get(1)?))),
                )
                .map_err(map_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(map_err)?;
            out.extend(
                rows.into_iter()
                    .filter_map(|(hash, id)| hash.map(|hash| (hash, id))),
            );
            Ok(())
        })?;
        Ok(out)
    }

    pub fn list_active_by_ids(&self, ids: &[FileId]) -> Result<Vec<FileRecord>> {
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut records = Vec::with_capacity(ids.len());
        crate::for_each_in_chunk_of(&ids, 500, |batch, placeholders| {
            let sql = SELECT_ALL_ACTIVE.replace(
                "WHERE deleted_at IS NULL",
                &format!("WHERE deleted_at IS NULL AND id IN ({placeholders})"),
            );
            let mut stmt = self.conn.prepare_cached(&sql).map_err(map_err)?;
            records.extend(
                stmt.query_map(params_from_iter(batch.iter().map(|id| id.0)), row_to_record)
                    .map_err(map_err)?
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(map_err)?,
            );
            Ok(())
        })?;
        Ok(records)
    }

    pub fn find_by_path(&self, path: &NormalizedPath) -> Result<Option<FileRecord>> {
        self.conn
            .prepare_cached(SELECT_ALL_WHERE_PATH)
            .map_err(map_err)?
            .query_row(params![path.compare_key()], row_to_record)
            .optional()
            .map_err(map_err)
    }

    pub fn list_active(&self) -> Result<Vec<FileRecord>> {
        let mut stmt = self.conn.prepare(SELECT_ALL_ACTIVE).map_err(map_err)?;
        let rows = stmt
            .query_map([], row_to_record)
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn list_active_previews_by_ids(&self, ids: &[FileId]) -> Result<Vec<FilePreviewRecord>> {
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids.dedup();

        let mut records = Vec::with_capacity(ids.len());
        crate::for_each_in_chunk_of(&ids, 250, |batch, placeholders| {
            let sql = format!(
                "SELECT id, path, size_bytes, mtime_ns, content_hash, quick_hash, width_px, height_px, duration_ms \
                 FROM files \
                 WHERE deleted_at IS NULL AND id IN ({placeholders}) \
                 ORDER BY id ASC"
            );
            let mut stmt = self.conn.prepare_cached(&sql).map_err(map_err)?;
            records.extend(
                stmt.query_map(params_from_iter(batch.iter().map(|id| id.0)), |row| {
                    let content_hash_blob: Option<Vec<u8>> = row.get("content_hash")?;
                    Ok(FilePreviewRecord {
                        id: FileId(row.get("id")?),
                        path: NormalizedPath::from_storage(row.get::<_, String>("path")?),
                        size_bytes: row.get("size_bytes")?,
                        mtime_ns: row.get("mtime_ns")?,
                        content_hash: hash_from_blob(content_hash_blob)?,
                        quick_hash: hash_from_blob(row.get("quick_hash")?)?,
                        duration: duration_from_sql(row.get("duration_ms")?)?,
                        resolution: combine_resolution(
                            row.get("width_px")?,
                            row.get("height_px")?,
                        )?,
                    })
                })
                .map_err(map_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(map_err)?,
            );
            Ok(())
        })?;
        Ok(records)
    }

    pub fn has_active(&self) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM files WHERE deleted_at IS NULL LIMIT 1)",
                [],
                |row| row.get(0),
            )
            .map_err(map_err)
    }

    /// Re-observed unchanged file: refreshes its hashes and `last_seen_at` and clears `deleted_at`,
    /// keeping the stored metadata.
    pub fn refresh_hashes(&self, id: FileId, file: &NewFile, now: i64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE files SET content_hash=?1,quick_hash=?2,quick_hash_version=?3,last_seen_at=?4,deleted_at=NULL WHERE id=?5",
                params![
                    file.content_hash.as_ref().map(|h| h.as_bytes().as_slice()),
                    file.quick_hash.as_ref().map(|h| h.as_bytes().as_slice()),
                    file.quick_hash_version,
                    now,
                    id.0
                ],
            )
            .map_err(map_err)?;
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn count_active(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE deleted_at IS NULL",
                [],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        usize::try_from(count).map_err(|_| {
            dupesift_core::Error::Database(format!("active file count is out of range: {count}"))
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn list_hashed_active(&self) -> Result<Vec<(FileId, Blake3Hash)>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, content_hash FROM files \
                 WHERE deleted_at IS NULL AND content_hash IS NOT NULL \
                 ORDER BY id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                let id: i64 = row.get(0)?;
                let blob: Vec<u8> = row.get(1)?;
                let actual_len = blob.len();
                let arr: [u8; HASH_LEN] = blob.try_into().map_err(|_: Vec<u8>| {
                    conversion_failure(
                        Type::Blob,
                        format!("content_hash blob has {actual_len} bytes, expected {HASH_LEN}"),
                    )
                })?;
                Ok((FileId(id), Blake3Hash::from_bytes(arr)))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn find_twin_by_hash(
        &self,
        hash: &Blake3Hash,
        exclude: &NormalizedPath,
        format_version: u32,
        required_model: Option<&str>,
    ) -> Result<Option<FileRecord>> {
        let blob: &[u8] = hash.as_bytes();
        self.conn
            .prepare_cached(
                "SELECT id, path, size_bytes, mtime_ns, inode, content_hash, \
                        codec, container, duration_ms, fps_x1000, bitrate_bps, \
                        width_px, height_px, first_seen_at, last_seen_at, deleted_at, \
                        laplacian_variance, dct_energy, bpp, encoder_tags, quick_hash, quick_hash_version \
                 FROM files \
                 WHERE content_hash = ?1 AND path_key <> ?2 \
                   AND EXISTS (SELECT 1 FROM fingerprints \
                     WHERE fingerprints.file_id = files.id AND format_version = ?3) \
                   AND (?4 IS NULL OR EXISTS (SELECT 1 FROM learned_embeddings e \
                     WHERE e.file_id = files.id AND e.model_id = ?4 AND e.status = 'DONE')) \
                 ORDER BY id ASC LIMIT 1",
            )
            .map_err(map_err)?
            .query_row(
                params![blob, exclude.compare_key(), i64::from(format_version), required_model],
                row_to_record,
            )
            .optional()
            .map_err(map_err)
    }

    /// 같은 크기에서 검증된 전체 해시와 지문을 가진 삭제된 predecessor가 있는지 확인한다.
    pub fn has_deleted_hashed_twin_candidate(
        &self,
        size_bytes: i64,
        exclude: &NormalizedPath,
        format_version: u32,
    ) -> Result<bool> {
        self.conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM files \
                 WHERE deleted_at IS NOT NULL AND size_bytes = ?1 AND path_key <> ?2 \
                   AND content_hash IS NOT NULL \
                   AND EXISTS (SELECT 1 FROM fingerprints \
                     WHERE fingerprints.file_id = files.id AND format_version = ?3))",
            )
            .map_err(map_err)?
            .query_row(
                params![size_bytes, exclude.compare_key(), i64::from(format_version)],
                |row| row.get(0),
            )
            .map_err(map_err)
    }

    pub fn list_active_by_hash(&self, hash: &Blake3Hash) -> Result<Vec<FileRecord>> {
        let blob: &[u8] = hash.as_bytes();
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, path, size_bytes, mtime_ns, inode, content_hash, \
                        codec, container, duration_ms, fps_x1000, bitrate_bps, \
                        width_px, height_px, first_seen_at, last_seen_at, deleted_at, \
                        laplacian_variance, dct_energy, bpp, encoder_tags, quick_hash, quick_hash_version \
                 FROM files \
                 WHERE deleted_at IS NULL AND content_hash = ?1 \
                 ORDER BY id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![blob], row_to_record)
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn update_quality_stats(
        &self,
        id: FileId,
        laplacian_variance: Option<f64>,
        dct_energy: Option<f64>,
        bpp: Option<f64>,
    ) -> Result<()> {
        self.conn
            .prepare_cached(
                "UPDATE files SET laplacian_variance = ?1, dct_energy = ?2, bpp = ?3 \
                 WHERE id = ?4",
            )
            .map_err(map_err)?
            .execute(params![laplacian_variance, dct_energy, bpp, id.0])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn update_metadata(&self, id: FileId, file: &NewFile) -> Result<()> {
        let (w, h) = split_resolution(file.resolution);
        let hash_blob = file.content_hash.as_ref().map(Blake3Hash::as_bytes);
        let codec_text = file.codec.as_ref().map(codec_sql::to_text);
        let duration_ms = duration_to_sql(file.duration);

        self.conn
            .prepare_cached(
                "UPDATE files SET \
                    path = ?1, size_bytes = ?2, mtime_ns = ?3, inode = ?4, \
                    content_hash = ?5, codec = ?6, container = ?7, \
                    duration_ms = ?8, fps_x1000 = ?9, bitrate_bps = ?10, \
                    width_px = ?11, height_px = ?12, \
                    first_seen_at = ?13, last_seen_at = ?14, \
                    laplacian_variance = ?15, dct_energy = ?16, bpp = ?17, encoder_tags = ?18, \
                    quick_hash = ?20, quick_hash_version = ?21, path_key = ?22, \
                    deleted_at = NULL \
                 WHERE id = ?19",
            )
            .map_err(map_err)?
            .execute(params![
                file.path.as_str(),
                file.size_bytes,
                file.mtime_ns,
                file.inode,
                hash_blob.map(<[u8; HASH_LEN]>::as_slice),
                codec_text,
                file.container,
                duration_ms,
                file.fps_x1000,
                file.bitrate_bps,
                w,
                h,
                file.first_seen_at,
                file.last_seen_at,
                file.laplacian_variance,
                file.dct_energy,
                file.bpp,
                file.encoder_tags,
                id.0,
                file.quick_hash.as_ref().map(|h| h.as_bytes().as_slice()),
                file.quick_hash_version.map(i64::from),
                file.path.compare_key(),
            ])
            .map_err(map_err)?;

        if file
            .codec
            .as_ref()
            .is_some_and(Codec::is_fast_path_eligible)
        {
            self.conn
                .prepare_cached(
                    "UPDATE fingerprint_refs SET \
                        partial_skip_reason     = NULL, \
                        partial_skip_size_bytes = NULL, \
                        partial_skip_mtime_ns   = NULL \
                     WHERE file_id = ?1 AND partial_skip_reason IS NOT NULL",
                )
                .map_err(map_err)?
                .execute(params![id.0])
                .map_err(map_err)?;
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_content_hash(&self, id: FileId, hash: Blake3Hash) -> Result<()> {
        let blob: &[u8] = hash.as_bytes();
        self.conn
            .prepare_cached("UPDATE files SET content_hash = ?1 WHERE id = ?2")
            .map_err(map_err)?
            .execute(params![blob, id.0])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn clear_content_hash(&self, id: FileId) -> Result<()> {
        self.conn
            .execute(
                "UPDATE files SET content_hash = NULL, quick_hash = NULL, quick_hash_version = NULL WHERE id = ?1",
                params![id.0],
            )
            .map_err(map_err)?;
        Ok(())
    }

    /// Marks an unchanged file seen at `path`. `path` has the row's comparison key, but its spelling
    /// can differ: a case-only rename on Windows reaches the unchanged fast path, and the stored
    /// name must follow the disk (`path_key` and its triggers stay as they are).
    pub fn touch_last_seen(&self, id: FileId, path: &NormalizedPath, when: i64) -> Result<()> {
        self.conn
            .prepare_cached("UPDATE files SET last_seen_at = ?1, path = ?2 WHERE id = ?3")
            .map_err(map_err)?
            .execute(params![when, path.as_str(), id.0])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn clear_deleted(&self, id: FileId) -> Result<()> {
        self.conn
            .execute(
                "UPDATE files SET deleted_at = NULL WHERE id = ?1",
                params![id.0],
            )
            .map_err(map_err)?;
        Ok(())
    }

    pub fn mark_deleted(&self, id: FileId, when: i64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE files SET deleted_at = ?1 WHERE id = ?2",
                params![when, id.0],
            )
            .map_err(map_err)?;
        Ok(())
    }

    pub fn count_active_indexed(&self) -> Result<u64> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM files \
                 WHERE deleted_at IS NULL AND EXISTS (SELECT 1 FROM file_analysis_completion c WHERE c.file_id = files.id AND c.indexed)",
                [],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    pub fn sum_active_size_bytes(&self) -> Result<u64> {
        let total: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(size_bytes), 0) FROM files \
                 WHERE deleted_at IS NULL AND EXISTS (SELECT 1 FROM file_analysis_completion c WHERE c.file_id = files.id AND c.indexed)",
                [],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(u64::try_from(total).unwrap_or(0))
    }

    pub fn list_active_paths_under_root(
        &self,
        root: &NormalizedPath,
    ) -> Result<Vec<NormalizedPath>> {
        let (trimmed, lower, upper) = subtree_bounds(root);

        let mut stmt = self
            .conn
            .prepare(SELECT_ACTIVE_PATHS_UNDER_ROOT)
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![trimmed, lower, upper], |row| {
                Ok(NormalizedPath::from_storage(row.get::<_, String>(0)?))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn list_active_under_root(&self, root: &NormalizedPath) -> Result<Vec<FileRecord>> {
        let (trimmed, lower, upper) = subtree_bounds(root);
        let mut stmt = self
            .conn
            .prepare(SELECT_ALL_ACTIVE_UNDER_ROOT)
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![trimmed, lower, upper], row_to_record)
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    /// 지문이 있는 active 파일의 경로 비교 키([`NormalizedPath::compare_key`]) 집합.
    pub fn active_hashed_paths_in(
        &self,
        paths: &[NormalizedPath],
    ) -> Result<std::collections::HashSet<String>> {
        let mut out = std::collections::HashSet::new();
        crate::for_each_in_chunk(paths, |batch, placeholders| {
            let sql = format!(
                "SELECT path_key FROM files \
                 WHERE deleted_at IS NULL AND EXISTS (SELECT 1 FROM file_analysis_completion c WHERE c.file_id = files.id AND c.indexed) \
                   AND path_key IN ({placeholders})"
            );
            let mut stmt = self.conn.prepare(&sql).map_err(map_err)?;
            let rows = stmt
                .query_map(
                    rusqlite::params_from_iter(batch.iter().map(NormalizedPath::compare_key)),
                    |row| row.get::<_, String>(0),
                )
                .map_err(map_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(map_err)?;
            out.extend(rows);
            Ok(())
        })?;
        Ok(out)
    }

    /// 같은 크기의 다른 active 파일이 있는지. 행을 읽지 않고 존재만 확인한다.
    pub fn has_active_size_peer(&self, size_bytes: i64, exclude: &NormalizedPath) -> Result<bool> {
        self.conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM files \
                 WHERE deleted_at IS NULL AND size_bytes = ?1 AND path_key <> ?2)",
            )
            .map_err(map_err)?
            .query_row(params![size_bytes, exclude.compare_key()], |row| row.get(0))
            .map_err(map_err)
    }

    /// 같은 크기 peer 중 이 파일과 비교가 필요한 행만 읽는다: 빠른 해시가 없거나, 버전이 다르거나,
    /// 빠른 해시가 같은 행. 빠른 해시가 다른 행은 내용이 달라 읽을 필요가 없다(균일 크기 저장소의 O(N²) 방지).
    pub fn list_size_peers_to_compare(
        &self,
        size_bytes: i64,
        exclude: &NormalizedPath,
        quick_hash: &Blake3Hash,
        quick_hash_version: u8,
    ) -> Result<Vec<FileRecord>> {
        let sql = SELECT_ALL_ACTIVE.replace(
            "WHERE deleted_at IS NULL ORDER BY id ASC",
            "WHERE deleted_at IS NULL AND size_bytes = ?1 AND path_key <> ?2 \
             AND (quick_hash IS NULL OR quick_hash_version IS NOT ?3 OR quick_hash = ?4) \
             ORDER BY id ASC",
        );
        let mut stmt = self.conn.prepare_cached(&sql).map_err(map_err)?;
        stmt.query_map(
            params![
                size_bytes,
                exclude.compare_key(),
                i64::from(quick_hash_version),
                quick_hash.as_bytes().as_slice()
            ],
            row_to_record,
        )
        .map_err(map_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(map_err)
    }

    /// peer 파일에 계산한 해시를 반영한다. 계산 중 바뀌거나 지워진 행에는 쓰지 않는다.
    /// 반영했으면 `true`.
    pub fn apply_peer_hash(&self, update: &PeerHashUpdate) -> Result<bool> {
        let changed = self
            .conn
            .prepare_cached(
                "UPDATE files SET quick_hash = ?1, quick_hash_version = ?2, \
                 content_hash = COALESCE(?3, content_hash) \
                 WHERE id = ?4 AND size_bytes = ?5 AND mtime_ns = ?6 AND deleted_at IS NULL",
            )
            .map_err(map_err)?
            .execute(params![
                update.quick_hash.as_bytes().as_slice(),
                i64::from(update.quick_hash_version),
                update
                    .content_hash
                    .as_ref()
                    .map(|h| h.as_bytes().as_slice()),
                update.id.0,
                update.size_bytes,
                update.mtime_ns,
            ])
            .map_err(map_err)?;
        Ok(changed == 1)
    }

    pub fn delete(&self, id: FileId) -> Result<()> {
        self.conn
            .execute("DELETE FROM files WHERE id = ?1", params![id.0])
            .map_err(map_err)?;
        Ok(())
    }
}

const SELECT_ALL_WHERE_ID: &str = "SELECT id, path, size_bytes, mtime_ns, inode, content_hash, \
            codec, container, duration_ms, fps_x1000, bitrate_bps, \
            width_px, height_px, first_seen_at, last_seen_at, deleted_at, \
            laplacian_variance, dct_energy, bpp, encoder_tags, quick_hash, quick_hash_version \
     FROM files WHERE id = ?1";

const SELECT_ALL_WHERE_PATH: &str = "SELECT id, path, size_bytes, mtime_ns, inode, content_hash, \
            codec, container, duration_ms, fps_x1000, bitrate_bps, \
            width_px, height_px, first_seen_at, last_seen_at, deleted_at, \
            laplacian_variance, dct_energy, bpp, encoder_tags, quick_hash, quick_hash_version \
     FROM files WHERE path_key = ?1";

const SELECT_ALL_ACTIVE: &str = "SELECT id, path, size_bytes, mtime_ns, inode, content_hash, \
            codec, container, duration_ms, fps_x1000, bitrate_bps, \
            width_px, height_px, first_seen_at, last_seen_at, deleted_at, \
            laplacian_variance, dct_energy, bpp, encoder_tags, quick_hash, quick_hash_version \
     FROM files WHERE deleted_at IS NULL ORDER BY id ASC";

const SELECT_ACTIVE_PATHS_UNDER_ROOT: &str = "SELECT path FROM files \
     WHERE deleted_at IS NULL AND (path_key = ?1 OR (path_key >= ?2 AND path_key < ?3)) \
     ORDER BY id ASC";

const SELECT_ALL_ACTIVE_UNDER_ROOT: &str = "SELECT id, path, size_bytes, mtime_ns, inode, content_hash, \
            codec, container, duration_ms, fps_x1000, bitrate_bps, \
            width_px, height_px, first_seen_at, last_seen_at, deleted_at, \
            laplacian_variance, dct_energy, bpp, encoder_tags, quick_hash, quick_hash_version \
     FROM files \
     WHERE deleted_at IS NULL AND (path_key = ?1 OR (path_key >= ?2 AND path_key < ?3)) \
     ORDER BY id ASC";

/// 루트 자신과 그 하위 경로를 비교 키의 바이트 단위로 고르는 범위. `'0'`은 `'/'` 다음 바이트라
/// `[root/, root0)`가 정확히 `root/` 접두사를 가진 경로다. 범위 조건이라 `path_key` 인덱스를 탄다.
pub(super) fn subtree_bounds(root: &NormalizedPath) -> (String, String, String) {
    let key = root.compare_key();
    let trimmed = key.trim_end_matches('/');
    (
        trimmed.to_owned(),
        format!("{trimmed}/"),
        format!("{trimmed}0"),
    )
}

fn split_resolution(resolution: Option<Resolution>) -> (Option<i64>, Option<i64>) {
    match resolution {
        Some(r) => (Some(i64::from(r.width)), Some(i64::from(r.height))),
        None => (None, None),
    }
}

pub(crate) fn combine_resolution(
    w: Option<i64>,
    h: Option<i64>,
) -> rusqlite::Result<Option<Resolution>> {
    match (w, h) {
        (None, None) => Ok(None),
        (Some(w), Some(h)) => {
            let width = u32::try_from(w).map_err(|_| {
                conversion_failure(Type::Integer, format!("width_px {w} out of u32 range"))
            })?;
            let height = u32::try_from(h).map_err(|_| {
                conversion_failure(Type::Integer, format!("height_px {h} out of u32 range"))
            })?;
            Ok(Some(Resolution::new(width, height)))
        }
        (some_w, some_h) => Err(conversion_failure(
            Type::Integer,
            format!(
                "resolution must be both-NULL or both-set; got width={some_w:?}, height={some_h:?}"
            ),
        )),
    }
}

#[allow(clippy::cast_possible_wrap)]
fn duration_to_sql(d: Option<VideoDuration>) -> Option<i64> {
    d.map(|v| v.as_millis() as i64)
}

fn duration_from_sql(ms: Option<i64>) -> rusqlite::Result<Option<VideoDuration>> {
    let Some(value) = ms else { return Ok(None) };
    let positive = u64::try_from(value).map_err(|_| {
        conversion_failure(Type::Integer, format!("duration_ms {value} is negative"))
    })?;
    Ok(Some(VideoDuration::from_millis(positive)))
}

fn hash_from_blob(blob: Option<Vec<u8>>) -> rusqlite::Result<Option<Blake3Hash>> {
    let Some(bytes) = blob else { return Ok(None) };
    let actual_len = bytes.len();
    let arr: [u8; HASH_LEN] = bytes.try_into().map_err(|_: Vec<u8>| {
        conversion_failure(
            Type::Blob,
            format!("content_hash blob has {actual_len} bytes, expected {HASH_LEN}"),
        )
    })?;
    Ok(Some(Blake3Hash::from_bytes(arr)))
}

fn conversion_failure(ty: Type, msg: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, ty, msg.into())
}

fn row_to_record(row: &Row<'_>) -> rusqlite::Result<FileRecord> {
    let codec_text: Option<String> = row.get("codec")?;
    let content_hash_blob: Option<Vec<u8>> = row.get("content_hash")?;
    let duration_ms: Option<i64> = row.get("duration_ms")?;
    let width_px: Option<i64> = row.get("width_px")?;
    let height_px: Option<i64> = row.get("height_px")?;

    Ok(FileRecord {
        id: FileId(row.get("id")?),
        path: NormalizedPath::from_storage(row.get::<_, String>("path")?),
        size_bytes: row.get("size_bytes")?,
        mtime_ns: row.get("mtime_ns")?,
        inode: row.get("inode")?,
        content_hash: hash_from_blob(content_hash_blob)?,
        codec: codec_text.map(|s| codec_sql::from_text(&s)),
        container: row.get("container")?,
        duration: duration_from_sql(duration_ms)?,
        fps_x1000: row.get("fps_x1000")?,
        bitrate_bps: row.get("bitrate_bps")?,
        resolution: combine_resolution(width_px, height_px)?,
        first_seen_at: row.get("first_seen_at")?,
        last_seen_at: row.get("last_seen_at")?,
        deleted_at: row.get("deleted_at")?,
        laplacian_variance: row.get("laplacian_variance")?,
        dct_energy: row.get("dct_energy")?,
        bpp: row.get("bpp")?,
        encoder_tags: row.get("encoder_tags")?,
        quick_hash: hash_from_blob(row.get("quick_hash")?)?,
        quick_hash_version: row
            .get::<_, Option<i64>>("quick_hash_version")?
            .and_then(|v| u8::try_from(v).ok()),
    })
}

/// `delete_batch_files`에는 `file_id` 단독 색인이 없다(PK `(batch_id, file_id)`). 되돌린 재다운로드
/// 파일 집합을 매치 행마다 상관 서브쿼리로 표 전체를 훑지 않도록, 배치부터 PK로 찾아 한 번만 만든다.
fn redownloads_sql(selection: &str) -> String {
    format!(
        "WITH history AS ( \
             SELECT dbf.file_id, dbf.path, db.created_at, db.id AS batch_id, \
                    old.content_hash, old.deleted_at \
             FROM delete_batch_files dbf \
             JOIN delete_batches db ON db.id = dbf.batch_id AND db.status = 'COMMITTED' \
             JOIN files old ON old.id = dbf.file_id \
             WHERE dbf.role = 'DELETED' \
         ), matches AS ( \
             SELECT f.id, f.path, f.size_bytes, COALESCE(h.deleted_at, h.created_at) AS deleted_at, \
                    h.path AS deleted_path, h.batch_id, \
                    ROW_NUMBER() OVER (PARTITION BY f.id ORDER BY h.batch_id DESC) AS rank \
             FROM files f JOIN history h \
               ON h.file_id = f.id OR (h.deleted_at IS NOT NULL AND h.content_hash = f.content_hash) \
             WHERE f.deleted_at IS NULL AND f.content_hash IS NOT NULL {selection} \
         ) \
         SELECT matches.id AS id, matches.path AS path, matches.size_bytes AS size_bytes, \
                matches.deleted_at AS deleted_at, matches.deleted_path AS deleted_path, \
                matches.batch_id AS batch_id \
         FROM matches LEFT JOIN redownload_dismissals kept ON kept.file_id = matches.id \
         WHERE rank = 1 AND (kept.file_id IS NULL OR matches.batch_id > kept.batch_id) \
           AND id NOT IN ( \
             SELECT resolved_file.file_id FROM delete_batches resolved \
             CROSS JOIN delete_batch_files resolved_file \
               ON resolved_file.batch_id = resolved.id \
             WHERE resolved_file.role = 'DELETED' \
               AND resolved.batch_kind = 'REDOWNLOAD' AND resolved.undone_at IS NOT NULL \
         ) ORDER BY id",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redownload_query_seeks_resolved_batch_files_instead_of_scanning() {
        let db = crate::open_in_memory().expect("open db");
        let plan = query_plan(db.conn(), &redownloads_sql(""));
        assert!(
            !plan.contains("SCAN resolved_file") && plan.contains("SEARCH resolved_file"),
            "되돌린 재다운로드 판정이 delete_batch_files 전체를 훑으면 안 된다: {plan}"
        );
        assert!(
            !plan.contains("CORRELATED"),
            "되돌린 재다운로드 집합은 매치 행마다 다시 만들지 않는다: {plan}"
        );
    }

    /// 상관 `NOT EXISTS` 서브쿼리를 쓰던 이전 질의. 새 질의와 같은 행을 내는지 비교한다.
    type RedownloadRow = (i64, String, i64, i64, String);

    fn legacy_redownload_rows(conn: &Connection) -> Vec<RedownloadRow> {
        let sql = redownloads_sql("").replace(
            "id NOT IN ( \
             SELECT resolved_file.file_id FROM delete_batches resolved \
             CROSS JOIN delete_batch_files resolved_file \
               ON resolved_file.batch_id = resolved.id \
             WHERE resolved_file.role = 'DELETED' \
               AND",
            "NOT EXISTS ( \
             SELECT 1 FROM delete_batch_files resolved_file \
             JOIN delete_batches resolved ON resolved.id = resolved_file.batch_id \
             WHERE resolved_file.file_id = matches.id AND resolved_file.role = 'DELETED' \
               AND",
        );
        assert!(sql.contains("NOT EXISTS"), "legacy query rewrite applied");
        let mut stmt = conn.prepare(&sql).unwrap();
        stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    }

    fn redownload_rows(conn: &Connection) -> Vec<RedownloadRow> {
        FilesRepo::new(conn)
            .list_redownloads()
            .unwrap()
            .into_iter()
            .map(|r| {
                (
                    r.file_id.0,
                    r.path.as_str().to_owned(),
                    r.size_bytes,
                    r.deleted_at,
                    r.deleted_path,
                )
            })
            .collect()
    }

    fn query_plan(conn: &Connection, sql: &str) -> String {
        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("explain");
        let binds = ["/lib", "/lib/", "/lib0"];
        let count = stmt.parameter_count();
        stmt.query_map(rusqlite::params_from_iter(&binds[..count]), |row| {
            row.get::<_, String>(3)
        })
        .expect("plan rows")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("collect")
        .join(" | ")
    }

    /// The batched hash lookup returns, per hash, the same active ids as the per-hash query.
    #[test]
    fn batched_ids_by_hashes_match_the_per_hash_query() {
        let db = crate::open_in_memory().expect("open db");
        let repo = FilesRepo::new(db.conn());
        let hash = |b: u8| Blake3Hash::from_bytes([b; HASH_LEN]);
        let mut ids = Vec::new();
        for (i, h) in [Some(2), Some(1), Some(2), Some(3), None, Some(2)]
            .into_iter()
            .enumerate()
        {
            let id = repo
                .insert(&NewFile {
                    path: NormalizedPath::new(format!("/synthetic/{i}.mp4")),
                    content_hash: h.map(hash),
                    ..NewFile::default()
                })
                .unwrap();
            ids.push(id);
        }
        repo.mark_deleted(ids[3], 1).unwrap();
        let wanted = [hash(1), hash(2), hash(3), hash(4)];
        let mut batched: std::collections::BTreeMap<Blake3Hash, Vec<FileId>> =
            std::collections::BTreeMap::new();
        for (h, id) in repo.list_active_ids_by_hashes(&wanted).unwrap() {
            batched.entry(h).or_default().push(id);
        }
        for h in wanted {
            assert_eq!(
                batched.remove(&h).unwrap_or_default(),
                repo.list_active_ids_by_hash(&h).unwrap()
            );
        }
        assert!(batched.is_empty());
        assert!(repo.list_active_ids_by_hashes(&[]).unwrap().is_empty());
    }

    #[test]
    fn under_root_queries_search_the_path_index_instead_of_scanning() {
        let db = crate::open_in_memory().expect("open db");
        for sql in [SELECT_ACTIVE_PATHS_UNDER_ROOT, SELECT_ALL_ACTIVE_UNDER_ROOT] {
            let plan = query_plan(db.conn(), sql);
            assert!(
                !plan.contains("SCAN files"),
                "삭제·재확인 경로가 files 전체를 훑으면 안 된다: {plan}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_paths_keep_distinct_files_path_keys_and_queue_paths() {
        use crate::repo::{NewTask, TaskQueueRepo};
        use dupesift_core::change::{ChangeKind, ChangeTask};
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let db = crate::open_in_memory().expect("open db");
        let backslash = NormalizedPath::new("/synthetic/a\\b.mp4");
        let nested = NormalizedPath::new("/synthetic/a/b.mp4");
        let non_utf8 = NormalizedPath::new(std::path::PathBuf::from(OsString::from_vec(
            b"/synthetic/bad-\x80.mp4".to_vec(),
        )));
        let repo = FilesRepo::new(db.conn());
        for path in [&backslash, &nested, &non_utf8] {
            repo.insert(&NewFile {
                path: path.clone(),
                ..NewFile::default()
            })
            .unwrap();
        }

        let queue = TaskQueueRepo::new(db.conn());
        for path in [&backslash, &nested, &non_utf8] {
            queue
                .enqueue(&NewTask {
                    kind: "scan".into(),
                    priority: 0,
                    payload: Some(
                        ChangeTask {
                            path: path.clone(),
                            change: ChangeKind::Upsert,
                            size_bytes: 1,
                        }
                        .to_payload()
                        .unwrap(),
                    ),
                    enqueued_at: 1,
                    size_bytes: 1,
                })
                .unwrap();
        }

        assert_eq!(repo.list_active().unwrap().len(), 3);
        let stored_queue_paths: std::collections::BTreeSet<String> = db
            .conn()
            .prepare("SELECT path FROM task_queue")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(stored_queue_paths.len(), 3);
        assert!(repo.find_by_path(&backslash).unwrap().is_some());
        assert!(repo.find_by_path(&nested).unwrap().is_some());
        let restored = repo.find_by_path(&non_utf8).unwrap().unwrap();
        assert_eq!(restored.path.to_native_path(), non_utf8.to_native_path());
    }

    /// A case-only rename on Windows keeps the same path key, so the unchanged
    /// fast path must still store the new spelling.
    #[cfg(windows)]
    #[test]
    fn touch_last_seen_stores_the_new_spelling_of_a_case_only_rename() {
        let db = crate::open_in_memory().expect("open db");
        let repo = FilesRepo::new(db.conn());
        let old = NormalizedPath::new("/synthetic/Clip.MP4");
        let new = NormalizedPath::new("/synthetic/clip.mp4");
        let id = repo
            .insert(&NewFile {
                path: old,
                ..NewFile::default()
            })
            .unwrap();
        repo.touch_last_seen(id, &new, 42).unwrap();
        let row = repo
            .find_by_path(&new)
            .unwrap()
            .expect("same key finds row");
        assert_eq!(row.id, id);
        assert_eq!(row.path.as_str(), new.as_str());
        assert_eq!(row.last_seen_at, 42);
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn redownload_query_requires_a_committed_deleted_batch_and_matching_hash() {
        use crate::repo::{DeleteJournalRepo, NewDeleteBatch, TrustLevel};

        let mut db = crate::open_in_memory().expect("open db");
        db.transaction(|conn| {
            let files = FilesRepo::new(conn);
            let hash_a = Blake3Hash::from_bytes([1; HASH_LEN]);
            let hash_b = Blake3Hash::from_bytes([2; HASH_LEN]);
            let deleted = files.insert(&NewFile {
                path: NormalizedPath::new("/lib/deleted.mp4"),
                content_hash: Some(hash_a),
                ..NewFile::default()
            })?;
            let returned = files.insert(&NewFile {
                path: NormalizedPath::new("/other/returned.mp4"),
                content_hash: Some(hash_a),
                ..NewFile::default()
            })?;
            let vanished = files.insert(&NewFile {
                path: NormalizedPath::new("/lib/vanished.mp4"),
                content_hash: Some(hash_b),
                ..NewFile::default()
            })?;
            let different = files.insert(&NewFile {
                path: NormalizedPath::new("/other/different.mp4"),
                content_hash: Some(hash_b),
                ..NewFile::default()
            })?;
            let revived = files.insert(&NewFile {
                path: NormalizedPath::new("/lib/revived.mp4"),
                content_hash: Some(hash_a),
                ..NewFile::default()
            })?;
            files.mark_deleted(deleted, 10)?;
            files.mark_deleted(vanished, 10)?;
            files.mark_deleted(revived, 11)?;
            let batch = DeleteJournalRepo::new(conn).record(&NewDeleteBatch {
                group_id: 0,
                trust_level: TrustLevel::Exact,
                non_transitive: false,
                best_file_id: None,
                group_dropped: true,
                mode: crate::repo::DeleteBatchMode::Trash,
                files: &[
                    (
                        deleted,
                        "/lib/deleted.mp4".into(),
                        crate::repo::BatchFileRole::Deleted,
                    ),
                    (
                        revived,
                        "/lib/revived.mp4".into(),
                        crate::repo::BatchFileRole::Deleted,
                    ),
                ],
                created_at: 12,
            })?;
            assert!(batch > 0);
            files.clear_deleted(revived)?;
            let results = FilesRepo::new(conn).list_redownloads()?;
            assert_eq!(
                results.iter().map(|r| r.file_id).collect::<Vec<_>>(),
                vec![returned, revived]
            );
            assert_eq!(results[0].deleted_path, "/lib/deleted.mp4");
            assert_eq!(redownload_rows(conn), legacy_redownload_rows(conn));
            assert_eq!(
                files
                    .list_redownloads_for_ids(&[returned, different])?
                    .iter()
                    .map(|row| row.file_id)
                    .collect::<Vec<_>>(),
                vec![returned],
            );
            assert!(files.list_redownloads_for_ids(&[])?.is_empty());
            let redownload_batch = DeleteJournalRepo::new(conn).record_redownload_pending(
                crate::repo::DeleteBatchMode::Trash,
                &[(returned, "/other/returned.mp4".into())],
                13,
            )?;
            DeleteJournalRepo::new(conn).finalize_committed(
                redownload_batch,
                true,
                &[(
                    returned,
                    "/other/returned.mp4".into(),
                    crate::repo::BatchFileRole::Deleted,
                )],
            )?;
            DeleteJournalRepo::new(conn).mark_undone(redownload_batch, 14)?;
            assert_eq!(
                DeleteJournalRepo::new(conn).last()?.map(|batch| batch.id),
                Some(batch)
            );
            assert_eq!(
                FilesRepo::new(conn)
                    .list_redownloads()?
                    .iter()
                    .map(|r| r.file_id)
                    .collect::<Vec<_>>(),
                vec![revived],
                "undo suppresses the resolved live file id"
            );
            assert_eq!(redownload_rows(conn), legacy_redownload_rows(conn));
            files.clear_deleted(deleted)?;
            DeleteJournalRepo::new(conn).remove(batch)?;
            assert_eq!(
                FilesRepo::new(conn)
                    .list_redownloads()?
                    .iter()
                    .map(|r| r.file_id)
                    .collect::<Vec<_>>(),
                Vec::<FileId>::new()
            );
            assert_eq!(redownload_rows(conn), legacy_redownload_rows(conn));
            let _ = different;
            Ok(())
        })
        .expect("query redownloads");
    }

    #[test]
    fn kept_redownload_stays_hidden_until_a_newer_delete_batch_lists_it() {
        use crate::repo::{DeleteJournalRepo, NewDeleteBatch, TrustLevel};

        let mut db = crate::open_in_memory().expect("open db");
        db.transaction(|conn| {
            let files = FilesRepo::new(conn);
            let hash = Blake3Hash::from_bytes([7; HASH_LEN]);
            let insert = |path: &str| {
                files.insert(&NewFile {
                    path: NormalizedPath::new(path),
                    content_hash: Some(hash),
                    ..NewFile::default()
                })
            };
            let delete_batch = |file: FileId, path: &str, at: i64| {
                files.mark_deleted(file, at)?;
                DeleteJournalRepo::new(conn).record(&NewDeleteBatch {
                    group_id: 0,
                    trust_level: TrustLevel::Exact,
                    non_transitive: false,
                    best_file_id: None,
                    group_dropped: true,
                    mode: crate::repo::DeleteBatchMode::Trash,
                    files: &[(file, path.into(), crate::repo::BatchFileRole::Deleted)],
                    created_at: at,
                })
            };
            let listed = || -> Result<Vec<FileId>> {
                Ok(FilesRepo::new(conn)
                    .list_redownloads()?
                    .into_iter()
                    .map(|r| r.file_id)
                    .collect())
            };

            let first = insert("/synthetic/lib/first.mp4")?;
            let returned = insert("/synthetic/other/returned.mp4")?;
            let first_batch = delete_batch(first, "/synthetic/lib/first.mp4", 10)?;
            assert_eq!(listed()?, vec![returned]);

            // Only listed files are kept; an unknown id changes nothing.
            assert_eq!(
                files.keep_redownloads(&[returned, FileId(9_999)], 20)?,
                vec![returned]
            );
            assert!(listed()?.is_empty(), "a kept file leaves the list");
            assert_eq!(redownload_rows(conn), Vec::<RedownloadRow>::new());

            // The same content deleted again in a newer batch lists the kept file again.
            let second = insert("/synthetic/lib/second.mp4")?;
            let second_batch = delete_batch(second, "/synthetic/lib/second.mp4", 30)?;
            assert!(second_batch > first_batch);
            assert_eq!(listed()?, vec![returned]);

            // Keeping it again, then undoing the newer batch, keeps it hidden: the older batch
            // was already kept.
            let kept = files.keep_with_undo(&[returned], 40)?;
            files.undo_keep(&kept)?;
            assert_eq!(listed()?, vec![returned]);
            files.keep_redownloads(&[returned], 41)?;
            assert!(files.undo_keep(&kept).is_err());
            assert!(listed()?.is_empty());
            files.clear_deleted(second)?;
            DeleteJournalRepo::new(conn).remove(second_batch)?;
            // (`second` itself is listed now: restored content that the older batch deleted.)
            assert_eq!(
                listed()?,
                vec![second],
                "undoing a newer batch keeps the decision"
            );

            // The keep row goes with its file.
            files.mark_deleted(returned, 50)?;
            conn.execute("DELETE FROM files WHERE id = ?1", params![returned.0])
                .map_err(map_err)?;
            let kept_rows: i64 = conn
                .query_row("SELECT COUNT(*) FROM redownload_dismissals", [], |row| {
                    row.get(0)
                })
                .map_err(map_err)?;
            assert_eq!(kept_rows, 0, "keep rows go with their file");
            Ok(())
        })
        .expect("keep redownloads");
    }
}
