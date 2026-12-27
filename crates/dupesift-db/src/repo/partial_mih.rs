use std::collections::BTreeSet;
use std::fmt::Write;

use dupesift_core::Result;
use dupesift_core::types::FileId;
use rusqlite::{Connection, OptionalExtension, params};

use crate::connection::map_err;
use crate::repo::SystemMetadataRepo;

/// `system_metadata` key: the scene-count table matches the active files (cold build done).
pub const PARTIAL_INDEX_RECONCILED_KEY: &str = "partial_index_reconciled";
/// `system_metadata` key: resume point of an interrupted cold build.
pub const PARTIAL_COLD_CHECKPOINT_KEY: &str = "partial_cold_checkpoint";
/// `system_metadata` key: fingerprint of the parameters the scene-count table was built with.
pub const PARTIAL_INDEX_PARAMS_FP_KEY: &str = "partial_index_params_fp";
const SHARED_CREDITS: &str = "partial_shared_credits_v1";
const RESULTS_REVISION: &str = "partial_results_revision_v1";
// Bump when opening masks or audio verdicts need replay without rebuilding scene counts.
const JUDGE_VERSION: u32 = 1;

/// 부분 클립 색인의 파일별 장면 수. posting 표는 v036에서 지웠다(후보를 거르지 못해 읽지 않음).
pub struct PartialMihRepo<'a> {
    conn: &'a Connection,
}

impl<'a> PartialMihRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    // Unlike groups_revision, matching_revision tracks actual writes to files, fingerprints,
    // signals, groups (including learned groups), members and edges. An update can replace
    // derived data outside those triggers, so scope the revision to the update operation.
    fn results_revision(&self) -> Result<String> {
        let operation = SystemMetadataRepo::new(self.conn)
            .get("operation_id")?
            .unwrap_or_default();
        let revision = crate::connection::matching_revision(self.conn)?;
        Ok(format!("{JUDGE_VERSION}:{revision}:{operation}"))
    }

    pub fn results_current(&self) -> Result<bool> {
        let meta = SystemMetadataRepo::new(self.conn);
        Ok(
            meta.get(RESULTS_REVISION)? == Some(self.results_revision()?)
                && !meta.contains(PARTIAL_COLD_CHECKPOINT_KEY)?,
        )
    }

    /// Record only in the successful matching snapshot transaction after ranking.
    pub fn mark_results_current(&self) -> Result<()> {
        SystemMetadataRepo::new(self.conn).set(RESULTS_REVISION, &self.results_revision()?)
    }

    /// Derived exclusions survive a restart so a learned-only pass cannot
    /// recreate a rejected pair. Re-discover their endpoints on resume.
    pub fn shared_credits(&self) -> Result<BTreeSet<(FileId, FileId)>> {
        let value = SystemMetadataRepo::new(self.conn)
            .get(SHARED_CREDITS)?
            .unwrap_or_default();
        Ok(value
            .lines()
            .filter_map(|line| {
                let (a, b) = line.split_once(',')?;
                Some((FileId(a.parse().ok()?), FileId(b.parse().ok()?)))
            })
            .collect())
    }

    pub fn set_shared_credits(&self, pairs: &BTreeSet<(FileId, FileId)>) -> Result<()> {
        let meta = SystemMetadataRepo::new(self.conn);
        if pairs.is_empty() {
            return meta.delete(SHARED_CREDITS);
        }
        let mut encoded = String::new();
        for (a, b) in pairs {
            let _ = writeln!(encoded, "{},{}", a.0, b.0);
        }
        meta.set(SHARED_CREDITS, &encoded)
    }

    pub fn set_scene_count(&self, file_id: FileId, scene_count: usize) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO partial_index_files (file_id, scene_count) VALUES (?1, ?2) \
                 ON CONFLICT(file_id) DO UPDATE SET scene_count = excluded.scene_count",
            )
            .map_err(map_err)?
            .execute(params![file_id.0, to_i64_usize(scene_count)])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn delete_scene_count(&self, file_id: FileId) -> Result<()> {
        self.conn
            .prepare_cached("DELETE FROM partial_index_files WHERE file_id = ?1")
            .map_err(map_err)?
            .execute(params![file_id.0])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn scene_count(&self, file_id: FileId) -> Result<Option<usize>> {
        self.conn
            .prepare_cached("SELECT scene_count FROM partial_index_files WHERE file_id = ?1")
            .map_err(map_err)?
            .query_row(params![file_id.0], |row| row.get::<_, i64>(0))
            .optional()
            .map_err(map_err)
            .map(|opt| opt.map(|n| usize::try_from(n).unwrap_or(0)))
    }

    pub fn load_all_scene_counts(&self) -> Result<Vec<(FileId, usize)>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT file_id, scene_count FROM partial_index_files ORDER BY file_id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    FileId(row.get::<_, i64>(0)?),
                    usize::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                ))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn clear_scene_counts(&self) -> Result<()> {
        SystemMetadataRepo::new(self.conn).delete(RESULTS_REVISION)?;
        self.conn
            .prepare_cached("DELETE FROM partial_index_files")
            .map_err(map_err)?
            .execute([])
            .map_err(map_err)?;
        Ok(())
    }

    /// Clears the scene-count table and its resume metadata, so a later enable does not mistake the
    /// empty table for a finished rebuild.
    pub fn clear_persisted_state(&self) -> Result<()> {
        self.clear_scene_counts()?;
        let meta = SystemMetadataRepo::new(self.conn);
        meta.delete(PARTIAL_INDEX_RECONCILED_KEY)?;
        meta.delete(PARTIAL_INDEX_PARAMS_FP_KEY)?;
        meta.delete(SHARED_CREDITS)?;
        meta.delete(PARTIAL_COLD_CHECKPOINT_KEY)
    }

    pub fn count_short(&self, min_scenes: usize) -> Result<usize> {
        let n: i64 = self
            .conn
            .prepare_cached("SELECT COUNT(*) FROM partial_index_files WHERE scene_count < ?1")
            .map_err(map_err)?
            .query_row(params![to_i64_usize(min_scenes)], |row| row.get(0))
            .map_err(map_err)?;
        Ok(usize::try_from(n).unwrap_or(0))
    }
}

fn to_i64_usize(v: usize) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::{FilesRepo, NewFile};

    #[test]
    fn partial_reuse_rejects_old_judging_incomplete_build_and_audio_only_change() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let repo = PartialMihRepo::new(conn);
        let meta = SystemMetadataRepo::new(conn);
        let file_id = FilesRepo::new(conn)
            .insert(&NewFile {
                path: dupesift_core::NormalizedPath::new("/synthetic/audio.mp4"),
                ..NewFile::default()
            })
            .unwrap();
        let signals = crate::repo::FingerprintSignalsRepo::new(conn);
        let mut row = crate::repo::FingerprintSignals {
            file_id,
            edge_hash: 0,
            center_crop_phash: 0,
            audio_fingerprint: None,
        };
        signals.upsert(&row).unwrap();
        let revision = crate::connection::matching_revision(conn).unwrap();
        meta.set(RESULTS_REVISION, &format!("0:{revision}:"))
            .unwrap();
        assert!(!repo.results_current().unwrap());
        repo.mark_results_current().unwrap();
        meta.set(PARTIAL_COLD_CHECKPOINT_KEY, "unfinished").unwrap();
        assert!(!repo.results_current().unwrap());
        meta.delete(PARTIAL_COLD_CHECKPOINT_KEY).unwrap();
        assert!(repo.results_current().unwrap());
        row.audio_fingerprint = Some(vec![1, 2, 3]);
        signals.upsert(&row).unwrap();
        assert!(crate::repo::RegroupQueueRepo::new(conn).is_empty().unwrap());
        assert!(!repo.results_current().unwrap());
    }

    #[test]
    fn partial_results_follow_update_and_cleanup_but_not_pass_counter() {
        let db = crate::open_in_memory().unwrap();
        let repo = PartialMihRepo::new(db.conn());
        let meta = SystemMetadataRepo::new(db.conn());
        assert!(!repo.results_current().unwrap());
        repo.mark_results_current().unwrap();
        meta.bump_groups_revision().unwrap();
        assert!(repo.results_current().unwrap());
        meta.set("operation_id", "next-update").unwrap();
        assert!(!repo.results_current().unwrap());
        repo.mark_results_current().unwrap();
        repo.clear_persisted_state().unwrap();
        assert!(!repo.results_current().unwrap());
    }

    #[test]
    fn clear_persisted_state_drops_counts_and_resume_metadata() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let id = FilesRepo::new(conn)
            .insert(&NewFile {
                path: dupesift_core::NormalizedPath::new("/synthetic/clip.mp4"),
                ..NewFile::default()
            })
            .unwrap();
        let repo = PartialMihRepo::new(conn);
        repo.set_scene_count(id, 5).unwrap();
        let meta = SystemMetadataRepo::new(conn);
        for key in [
            PARTIAL_INDEX_RECONCILED_KEY,
            PARTIAL_INDEX_PARAMS_FP_KEY,
            PARTIAL_COLD_CHECKPOINT_KEY,
        ] {
            meta.set(key, "1").unwrap();
        }
        meta.set("unrelated", "1").unwrap();

        repo.clear_persisted_state().unwrap();

        assert!(repo.load_all_scene_counts().unwrap().is_empty());
        for key in [
            PARTIAL_INDEX_RECONCILED_KEY,
            PARTIAL_INDEX_PARAMS_FP_KEY,
            PARTIAL_COLD_CHECKPOINT_KEY,
        ] {
            assert!(!meta.contains(key).unwrap(), "{key}");
        }
        assert!(meta.contains("unrelated").unwrap());
    }
}
