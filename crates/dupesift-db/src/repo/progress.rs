use crate::connection::map_err;
use dupesift_core::Result;
use dupesift_core::types::NormalizedPath;
use rusqlite::Connection;
use std::collections::BTreeSet;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ProgressTotals {
    pub pending: u64,
    pub running: u64,
    pub done: u64,
    pub partial_pending: u64,
    pub partial_running: u64,
    pub partial_done: u64,
    pub indexed_bytes: u64,
    pub pending_bytes: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RootProgressTotals {
    pub root: String,
    pub pending: u64,
    pub done: u64,
    pub failed: u64,
}

pub struct ProgressRepo<'a>(&'a Connection);
impl<'a> ProgressRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self(conn)
    }

    pub fn rebuild(&self) -> Result<()> {
        self.0
            .execute_batch(include_str!("../schema/analysis_progress_rebuild.sql"))
            .map_err(map_err)
    }

    pub fn totals(&self) -> Result<ProgressTotals> {
        self.0.query_row("SELECT pending,running,done,partial_pending,partial_running,partial_done,indexed_bytes,pending_bytes FROM progress_totals WHERE id=1", [], |r| {
            let count = |i| r.get::<_, i64>(i).map(|v| u64::try_from(v).unwrap_or(0));
            Ok(ProgressTotals { pending: count(0)?, running: count(1)?, done: count(2)?, partial_pending: count(3)?, partial_running: count(4)?, partial_done: count(5)?, indexed_bytes: count(6)?, pending_bytes: count(7)? })
        }).map_err(map_err)
    }

    pub fn revision(&self) -> Result<i64> {
        self.0
            .query_row(
                "SELECT CAST(value AS INTEGER) FROM system_metadata WHERE key='progress_revision'",
                [],
                |row| row.get(0),
            )
            .map_err(map_err)
    }

    /// Rebuild only when normalized membership changes; callers may include settings in the transaction.
    pub fn set_roots(&self, roots: &[String]) -> Result<()> {
        let tx = self
            .0
            .is_autocommit()
            .then(|| {
                rusqlite::Transaction::new_unchecked(
                    self.0,
                    rusqlite::TransactionBehavior::Immediate,
                )
            })
            .transpose()
            .map_err(map_err)?;
        let keys: BTreeSet<_> = roots
            .iter()
            .map(|root| NormalizedPath::from_storage(root.clone()).compare_key())
            .collect();
        let current: BTreeSet<String> = self
            .0
            .prepare("SELECT root FROM progress_root_totals")
            .map_err(map_err)?
            .query_map([], |row| row.get(0))
            .map_err(map_err)?
            .collect::<rusqlite::Result<_>>()
            .map_err(map_err)?;
        if current != keys {
            self.0
                .execute("DELETE FROM progress_root_totals", [])
                .map_err(map_err)?;
            let mut insert = self.0.prepare("INSERT INTO progress_root_totals(root,lower_bound,upper_bound) VALUES(?1,?2,?3)").map_err(map_err)?;
            for key in keys {
                let trimmed = key.trim_end_matches('/');
                insert
                    .execute(rusqlite::params![
                        key,
                        format!("p:{trimmed}/"),
                        format!("p:{trimmed}0")
                    ])
                    .map_err(map_err)?;
            }
        }
        if let Some(tx) = tx {
            tx.commit().map_err(map_err)?;
        }
        Ok(())
    }

    pub fn roots(
        &self,
        roots: &[String],
        failed_paths: &[String],
    ) -> Result<Vec<RootProgressTotals>> {
        if roots.is_empty() {
            return Ok(Vec::new());
        }
        let mut totals = self
            .0
            .prepare_cached("SELECT pending,done FROM progress_root_totals WHERE root=?1")
            .map_err(map_err)?;
        let mut out = Vec::with_capacity(roots.len());
        let mut bounds = Vec::with_capacity(roots.len());
        for root in roots {
            let key = NormalizedPath::from_storage(root.clone()).compare_key();
            let (pending, done): (i64, i64) = totals
                .query_row([&key], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(map_err)?;
            let prefix = format!("{}/", key.trim_end_matches('/'));
            bounds.push((key, prefix));
            out.push(RootProgressTotals {
                root: root.clone(),
                pending: u64::try_from(pending).unwrap_or(0),
                done: u64::try_from(done).unwrap_or(0),
                failed: 0,
            });
        }
        // Normalize each failed path once. Nested roots each count their own descendants.
        for path in failed_paths {
            let path = NormalizedPath::from_storage(path.clone()).compare_key();
            for ((key, prefix), root) in bounds.iter().zip(&mut out) {
                if path == *key || path.starts_with(prefix) {
                    root.failed += 1;
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::{AnalysisStateRepo, FilesRepo, Fingerprint, FingerprintsRepo, NewFile};
    use dupesift_core::types::NormalizedPath;

    // Preserve the pre-v041 range scan as an independent counter oracle.
    fn assert_root_counters(conn: &Connection, roots: &[String]) {
        for root in roots {
            let key = NormalizedPath::new(root).compare_key();
            let trimmed = key.trim_end_matches('/');
            let expected: (i64, i64) = conn.query_row(
                "SELECT COALESCE(SUM(fg_pending > 0),0), COALESCE(SUM(indexed=1 AND fg_pending=0 AND fg_running=0),0) FROM progress_paths WHERE identity=?1 OR (identity>=?2 AND identity<?3)",
                rusqlite::params![format!("p:{key}"), format!("p:{trimmed}/"), format!("p:{trimmed}0")],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).unwrap();
            let actual: (i64, i64) = conn
                .query_row(
                    "SELECT pending,done FROM progress_root_totals WHERE root=?1",
                    [&key],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(actual, expected, "root: {root}");
        }
    }

    fn seed_roots(conn: &Connection, roots: &[String]) {
        conn.execute("DELETE FROM progress_root_totals", [])
            .unwrap();
        for root in roots {
            let key = NormalizedPath::new(root).compare_key();
            let trimmed = key.trim_end_matches('/');
            conn.execute(
                "INSERT INTO progress_root_totals(root,lower_bound,upper_bound) VALUES(?1,?2,?3)",
                rusqlite::params![key, format!("p:{trimmed}/"), format!("p:{trimmed}0")],
            )
            .unwrap();
        }
        assert_root_counters(conn, roots);
    }

    #[test]
    fn root_counters_match_range_scan_in_both_creation_orders() {
        for roots_first in [false, true] {
            let mut db = crate::open_in_memory().unwrap();
            let roots: Vec<String> = [
                "/",
                "/root",
                "/root/nested",
                "/root/",
                "/rooted",
                "/Ä",
                "/ß",
                "/SS",
                "/k",
                "/\u{212a}",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect();
            if roots_first {
                seed_roots(db.conn(), &roots);
            }
            let paths = [
                "/root",
                "/root/a.mp4",
                "/root/nested/b.mp4",
                "/rooted/c.mp4",
                "/outside/d.mp4",
                "/ä/a.mp4",
                "/ß/a.mp4",
                "/SS/a.mp4",
                "/k/a.mp4",
                "/\u{212a}/a.mp4",
            ];
            for path in paths {
                let key = NormalizedPath::new(path).compare_key();
                db.conn().execute("INSERT INTO task_queue(kind,state,priority,enqueued_at,path) VALUES('scan','PENDING',0,0,?1)", [&key]).unwrap();
            }
            if !roots_first {
                seed_roots(db.conn(), &roots);
            }
            assert_root_counters(db.conn(), &roots);
            for sql in [
                "UPDATE task_queue SET state='RUNNING'",
                "UPDATE progress_paths SET indexed=1",
                "UPDATE task_queue SET state='DONE'",
                "UPDATE task_queue SET state='FAILED'",
                "UPDATE task_queue SET state='PENDING'",
                "INSERT INTO task_queue(kind,state,priority,enqueued_at,path) SELECT kind,state,priority,enqueued_at,path FROM task_queue",
                "DELETE FROM task_queue WHERE id%2=0",
                "UPDATE task_queue SET priority=-200",
                "UPDATE task_queue SET state='DONE'",
                "DELETE FROM task_queue",
                "UPDATE progress_paths SET identity=identity || '/moved'",
                "DELETE FROM progress_paths",
            ] {
                db.conn().execute_batch(sql).unwrap();
                assert_root_counters(db.conn(), &roots);
            }
            ProgressRepo::new(db.conn()).rebuild().unwrap();
            assert_root_counters(db.conn(), &roots);
            seed_roots(db.conn(), &["/renamed".into(), "/root/nested".into()]);
            db.transaction(|conn| crate::repo::ResetRepo::new(conn).wipe_index_data())
                .unwrap();
            assert_root_counters(db.conn(), &["/renamed".into(), "/root/nested".into()]);
        }
    }

    #[test]
    fn root_changes_rebuild_once_and_settings_failure_rolls_back() {
        let db = crate::open_in_memory().unwrap();
        let conn = db.conn();
        let roots = vec!["/root".into(), "/root/nested".into()];
        let progress = ProgressRepo::new(conn);
        progress.set_roots(&roots).unwrap();
        let identity = |path| format!("p:{}", NormalizedPath::new(path).compare_key());
        conn.execute(
            "INSERT INTO progress_paths(identity,fg_pending) VALUES(?1,1)",
            [identity("/root/nested/a.mp4")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO progress_paths(identity,indexed) VALUES(?1,1)",
            [identity("/renamed/b.mp4")],
        )
        .unwrap();
        assert_root_counters(conn, &roots);
        let changed = vec!["/renamed".into(), "/root/nested".into()];
        progress.set_roots(&changed).unwrap();
        assert_root_counters(conn, &changed);
        conn.execute(
            "UPDATE progress_paths SET identity=?1 WHERE identity=?2",
            rusqlite::params![identity("/renamed/a.mp4"), identity("/root/nested/a.mp4")],
        )
        .unwrap();
        assert_root_counters(conn, &changed);
        let settings = crate::repo::DaemonSettingsRepo::new(conn);
        settings.save_with_roots(b"before", &changed).unwrap();
        conn.execute_batch("CREATE TRIGGER reject_root BEFORE INSERT ON progress_root_totals BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;").unwrap();
        assert!(
            settings
                .save_with_roots(b"after", &["/other".into()])
                .is_err()
        );
        assert_eq!(settings.load().unwrap(), Some(b"before".to_vec()));
        assert_root_counters(conn, &changed);
        conn.execute_batch("ALTER TABLE progress_paths RENAME TO hidden_progress_paths")
            .unwrap();
        // Reordering/duplicate roots and unrelated settings must not touch the path table.
        let unchanged = vec!["/root/nested".into(), "/renamed".into(), "/renamed".into()];
        settings.save_with_roots(b"unrelated", &unchanged).unwrap();
        assert_eq!(progress.roots(&unchanged, &[]).unwrap().len(), 3);
        conn.execute_batch(
            "DROP TRIGGER reject_root; ALTER TABLE hidden_progress_paths RENAME TO progress_paths",
        )
        .unwrap();
        assert_root_counters(conn, &changed);
        progress.set_roots(&[]).unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM progress_root_totals", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn root_totals_use_path_boundaries_and_report_queue_states() {
        let db = crate::open_in_memory().unwrap();
        ProgressRepo::new(db.conn())
            .set_roots(&["/root".into()])
            .unwrap();
        let root = NormalizedPath::new("/root").compare_key();
        let outside = NormalizedPath::new("/rooted").compare_key();
        db.conn().execute(
            "INSERT INTO progress_paths(identity, indexed, fg_pending) VALUES (?1, 1, 0), (?2, 0, 1), (?3, 1, 0)",
            rusqlite::params![format!("p:{root}/done.mp4"), format!("p:{root}/pending.mp4"), format!("p:{outside}/other.mp4")],
        ).unwrap();
        db.conn().execute(
            "INSERT INTO task_queue(kind, state, priority, enqueued_at, path) VALUES ('scan', 'FAILED', 0, 0, ?1), ('scan', 'FAILED', 0, 0, ?2)",
            rusqlite::params![format!("{root}/error.mp4"), format!("{outside}/other-error.mp4")],
        ).unwrap();
        let got = ProgressRepo::new(db.conn())
            .roots(
                &["/root".to_owned()],
                &[
                    format!("{root}/error.mp4"),
                    format!("{outside}/other-error.mp4"),
                ],
            )
            .unwrap();
        assert_eq!(got[0].pending, 1);
        assert_eq!(got[0].done, 1);
        assert_eq!(got[0].failed, 1);
    }

    #[test]
    fn failures_count_for_each_matching_root_in_request_order() {
        let db = crate::open_in_memory().unwrap();
        let repo = ProgressRepo::new(db.conn());
        let roots = ["/media/cut/", "/media", "/media/cut", "/media", "/other"].map(String::from);
        repo.set_roots(&roots).unwrap();
        let failures = [
            "/media/cut",
            "/media/cut/clip.mp4",
            r"\media\cut\clip.mp4",
            "/media/cutaway/clip.mp4",
            "/medial/clip.mp4",
        ]
        .map(String::from);
        let rows = repo.roots(&roots, &failures).unwrap();
        let counts: Vec<_> = rows.iter().map(|r| (r.root.as_str(), r.failed)).collect();
        // A backslash separates on Windows only; on Unix `\media\cut\clip.mp4` is one file name
        // outside every root.
        let backslash = u64::from(cfg!(windows));
        assert_eq!(
            counts,
            [
                ("/media/cut/", 1 + backslash),
                ("/media", 3 + backslash),
                ("/media/cut", 2 + backslash),
                ("/media", 3 + backslash),
                ("/other", 0)
            ]
        );
    }

    #[test]
    fn analysis_progress_rebuild_matches_incremental_updates() {
        let db = crate::open_in_memory().unwrap();
        let roots = vec!["/synthetic".into()];
        ProgressRepo::new(db.conn()).set_roots(&roots).unwrap();
        let repo = AnalysisStateRepo::new(db.conn());
        repo.apply_requirements(1, true, false, false).unwrap();
        let files = FilesRepo::new(db.conn());
        let id = files
            .insert(&NewFile {
                path: NormalizedPath::new("/synthetic/a.mp4"),
                size_bytes: 20,
                mtime_ns: 3,
                ..NewFile::default()
            })
            .unwrap();
        repo.mark_hash_checked(id, 20, 3).unwrap();
        let progress = ProgressRepo::new(db.conn());
        assert_eq!(progress.totals().unwrap().done, 1);
        assert_eq!(files.count_active_indexed().unwrap(), 1);
        assert_eq!(files.sum_active_size_bytes().unwrap(), 20);
        let before = progress.totals().unwrap();
        assert_root_counters(db.conn(), &roots);
        progress.rebuild().unwrap();
        assert_root_counters(db.conn(), &roots);
        assert_eq!(before, progress.totals().unwrap());
        repo.apply_requirements(2, true, true, false).unwrap();
        assert_eq!(progress.totals().unwrap().done, 0);
        assert_root_counters(db.conn(), &roots);
        FingerprintsRepo::new(db.conn())
            .upsert(&Fingerprint {
                file_id: id,
                tier1_global: vec![1, 2, 3],
                tier2_temporal: None,
                format_version: 1,
                created_at: 0,
            })
            .unwrap();
        assert_eq!(progress.totals().unwrap().done, 1);
        assert_root_counters(db.conn(), &roots);
        let before = progress.totals().unwrap();
        progress.rebuild().unwrap();
        assert_eq!(before, progress.totals().unwrap());
        db.conn()
            .execute("UPDATE files SET mtime_ns=4 WHERE id=?1", [id.0])
            .unwrap();
        assert_eq!(progress.totals().unwrap().done, 0);
        assert_root_counters(db.conn(), &roots);
        let before = progress.totals().unwrap();
        progress.rebuild().unwrap();
        assert_eq!(before, progress.totals().unwrap());
        files.mark_deleted(id, 10).unwrap();
        assert_root_counters(db.conn(), &roots);
        let before = progress.totals().unwrap();
        progress.rebuild().unwrap();
        assert_eq!(before, progress.totals().unwrap());
    }
}

#[cfg(test)]
mod partial_completion_tests {
    use crate::repo::*;
    use dupesift_core::types::{Blake3Hash, NormalizedPath};
    #[test]
    fn partial_twin_completion_tracks_peer_evidence_changes() {
        let db = crate::open_in_memory().unwrap();
        let files = FilesRepo::new(db.conn());
        let fingerprints = FingerprintsRepo::new(db.conn());
        let mut ids = Vec::new();
        for name in ["a", "b"] {
            let id = files
                .insert(&NewFile {
                    path: NormalizedPath::new(format!("/synthetic/{name}.mp4")),
                    size_bytes: 20,
                    content_hash: Some(Blake3Hash::from_bytes([4; 32])),
                    ..NewFile::default()
                })
                .unwrap();
            fingerprints
                .upsert(&Fingerprint {
                    file_id: id,
                    tier1_global: vec![1],
                    tier2_temporal: None,
                    format_version: 1,
                    created_at: 0,
                })
                .unwrap();
            ids.push(id);
        }
        fingerprints.set_partial(ids[0], &[1, 2, 3]).unwrap();
        fingerprints
            .set_partial_skip(
                ids[1],
                &PartialSkipMarker {
                    reason: "exact-full-dup".into(),
                    size_bytes: 20,
                    mtime_ns: 0,
                },
            )
            .unwrap();
        AnalysisStateRepo::new(db.conn())
            .apply_requirements(1, true, true, true)
            .unwrap();
        let progress = ProgressRepo::new(db.conn());
        assert_eq!(progress.totals().unwrap().done, 2);
        files.mark_deleted(ids[0], 1).unwrap();
        assert_eq!(progress.totals().unwrap().done, 0);
        let before = progress.totals().unwrap();
        progress.rebuild().unwrap();
        assert_eq!(before, progress.totals().unwrap());
    }
}
