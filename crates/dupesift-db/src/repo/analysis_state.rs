use crate::connection::map_err;
use dupesift_core::types::{FileId, NormalizedPath};
use dupesift_core::{Error, Result};
use rusqlite::{Connection, params};

pub struct AnalysisStateRepo<'a>(&'a Connection);

pub struct MissingAnalysis {
    pub file_id: FileId,
    pub path: NormalizedPath,
    pub size_bytes: i64,
    pub mtime_ns: i64,
    pub content_hash: Option<Vec<u8>>,
    pub needs_base: bool,
    pub has_partial_twin: bool,
    /// 같은 내용의 다른 사본이 현재 revision에서 partial 디코드에 실패했다. 같은 바이트를 다시 디코드하지 않는다.
    pub has_failed_partial_twin: bool,
}

impl<'a> AnalysisStateRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self(conn)
    }

    pub fn mark_hash_checked(&self, file: FileId, size: i64, mtime: i64) -> Result<()> {
        let changed = self.0.execute("INSERT INTO file_analysis_state SELECT id,size_bytes,mtime_ns,1 FROM files WHERE id=?1 AND size_bytes=?2 AND mtime_ns=?3 AND deleted_at IS NULL ON CONFLICT(file_id) DO UPDATE SET hash_checked_size_bytes=excluded.hash_checked_size_bytes,hash_checked_mtime_ns=excluded.hash_checked_mtime_ns,hash_policy_version=1", params![file.0,size,mtime]).map_err(map_err)?;
        if changed != 1 {
            return Err(Error::Busy(dupesift_core::BusyKind::FileChanged));
        }
        Ok(())
    }

    pub fn generation(&self) -> Result<i64> {
        self.0
            .query_row(
                "SELECT generation FROM analysis_requirements WHERE id=1",
                [],
                |r| r.get(0),
            )
            .map_err(map_err)
    }

    pub fn applied_requirements(&self) -> Result<(i64, bool, bool, bool)> {
        self.0.query_row("SELECT generation,exact_enabled,reencoded_enabled,partial_enabled FROM analysis_requirements WHERE id=1", [],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))).map_err(map_err)
    }

    pub fn has_current_evidence(&self, file: FileId) -> Result<bool> {
        self.0.query_row("SELECT EXISTS(SELECT 1 FROM file_analysis_evidence WHERE file_id=?1 AND satisfied)", [file.0], |row| row.get(0)).map_err(map_err)
    }

    pub fn has_partial_twin(&self, file: FileId) -> Result<bool> {
        self.0.query_row("SELECT EXISTS(SELECT 1 FROM files f JOIN files t ON t.content_hash=f.content_hash
            JOIN fingerprint_refs tr ON tr.file_id=t.id JOIN file_analysis_state ts ON ts.file_id=t.id
            WHERE f.id=?1 AND t.id<>f.id AND t.deleted_at IS NULL AND tr.partial_id IS NOT NULL
            AND ts.hash_checked_size_bytes=t.size_bytes AND ts.hash_checked_mtime_ns=t.mtime_ns
            AND ts.hash_policy_version=1)", [file.0], |row| row.get(0)).map_err(map_err)
    }

    /// 적용 전 예상과 적용 후 보정이 같은 revision·증거 판정을 사용한다.
    pub fn missing_analysis(&self, visual: bool, partial: bool) -> Result<Vec<MissingAnalysis>> {
        self.missing_analysis_after(visual, partial, FileId(0), usize::MAX)
    }

    /// Missing files strictly after a stable file-id cursor.
    pub fn missing_analysis_after(
        &self,
        visual: bool,
        partial: bool,
        after_file_id: FileId,
        limit: usize,
    ) -> Result<Vec<MissingAnalysis>> {
        let mut stmt = self.0.prepare_cached(
            "SELECT f.id,f.path,f.size_bytes,f.mtime_ns,f.content_hash,
             (r.file_id IS NULL OR s.file_id IS NULL OR s.hash_checked_size_bytes<>f.size_bytes
              OR s.hash_checked_mtime_ns<>f.mtime_ns OR s.hash_policy_version<>1) AS needs_base,
             EXISTS(SELECT 1 FROM files t JOIN fingerprint_refs tr ON tr.file_id=t.id
               JOIN file_analysis_state ts ON ts.file_id=t.id
               WHERE t.id<>f.id AND t.deleted_at IS NULL AND t.content_hash=f.content_hash
               AND tr.partial_id IS NOT NULL AND ts.hash_checked_size_bytes=t.size_bytes
               AND ts.hash_checked_mtime_ns=t.mtime_ns AND ts.hash_policy_version=1) AS has_partial_twin,
             EXISTS(SELECT 1 FROM files t JOIN fingerprint_refs tr ON tr.file_id=t.id
               WHERE t.id<>f.id AND t.deleted_at IS NULL AND t.content_hash=f.content_hash
               AND tr.partial_skip_reason IN ('decode-failed','retry-exhausted')
               AND tr.partial_skip_size_bytes=t.size_bytes AND tr.partial_skip_mtime_ns=t.mtime_ns) AS has_failed_partial_twin
             FROM files f LEFT JOIN fingerprint_refs r ON r.file_id=f.id
             LEFT JOIN file_analysis_state s ON s.file_id=f.id
             WHERE f.deleted_at IS NULL AND f.id > ?3 AND ?1 AND (needs_base OR (?2 AND r.partial_id IS NULL
               AND NOT COALESCE(r.partial_skip_size_bytes=f.size_bytes AND r.partial_skip_mtime_ns=f.mtime_ns
                 AND r.partial_skip_reason NOT IN ('unsupported-codec','exact-full-dup'),0)
               -- 현재 표식이 있고 partial 사본이 살아 있는 면제 파일은 다시 쓰지 않는다.
               AND NOT COALESCE(r.partial_skip_reason='exact-full-dup' AND r.partial_skip_size_bytes=f.size_bytes
                 AND r.partial_skip_mtime_ns=f.mtime_ns AND has_partial_twin,0)))
             ORDER BY f.id LIMIT ?4"
        ).map_err(map_err)?;
        stmt.query_map(
            params![
                visual,
                partial,
                after_file_id.0,
                i64::try_from(limit).unwrap_or(i64::MAX)
            ],
            |r| {
                Ok(MissingAnalysis {
                    file_id: FileId(r.get(0)?),
                    path: NormalizedPath::from_storage(r.get::<_, String>(1)?),
                    size_bytes: r.get(2)?,
                    mtime_ns: r.get(3)?,
                    content_hash: r.get(4)?,
                    needs_base: r.get(5)?,
                    has_partial_twin: r.get(6)?,
                    has_failed_partial_twin: r.get(7)?,
                })
            },
        )
        .map_err(map_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(map_err)
    }

    /// 호출자의 트랜잭션에서 진행률 투영과 함께 갱신한다.
    pub fn apply_requirements(
        &self,
        generation: i64,
        exact: bool,
        reencoded: bool,
        partial: bool,
    ) -> Result<()> {
        self.0.execute("UPDATE analysis_requirements SET generation=?1,exact_enabled=?2,reencoded_enabled=?3,partial_enabled=?4 WHERE id=1", params![generation,exact,reencoded,partial]).map_err(map_err)?;
        Ok(())
    }
}
