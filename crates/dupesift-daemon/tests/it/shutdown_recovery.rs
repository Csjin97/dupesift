#![allow(clippy::too_many_lines)]
use crate::common;
use common::resolve_ffmpeg;
use std::sync::Arc;

use dupesift_core::types::NormalizedPath;
use dupesift_daemon::throttle::Activity;
use dupesift_daemon::thumbnails::ThumbnailProvider;
use dupesift_daemon::{
    ChangeKind, ChangeTask, Daemon, DaemonConfig, IndexingHandler, ShutdownToken, TaskHandler,
    enqueue_changes,
};
use dupesift_db::repo::{FilesRepo, Task};
use dupesift_synth::render_source;
use tempfile::tempdir;

const NOW: i64 = 1_700_000_000;

const RUN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(120);

fn now() -> i64 {
    NOW
}

struct StopAfter {
    inner: IndexingHandler,
    shutdown: ShutdownToken,
    remaining: usize,
}

impl TaskHandler for StopAfter {
    fn handle(&mut self, task: &Task) -> dupesift_core::Result<()> {
        let result = self.inner.handle(task);
        if result.is_ok() {
            self.remaining = self.remaining.saturating_sub(1);
            if self.remaining == 0 {
                self.shutdown.trigger();
            }
        }
        result
    }

    fn set_analysis_requirements(&mut self, requirements: dupesift_daemon::AnalysisRequirements) {
        self.inner.set_analysis_requirements(requirements);
    }

    fn link_shutdown(&mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.inner.link_shutdown(flag);
    }

    fn link_cancel_source(&mut self, control: std::sync::Arc<dupesift_daemon::ThrottleControl>) {
        self.inner.link_cancel_source(control);
    }
}

#[tokio::test]
async fn shutdown_mid_indexing_recovers_cleanly_on_restart() {
    let Some(bins) = resolve_ffmpeg() else {
        eprintln!(
            "[SKIPPED] shutdown_mid_indexing_recovers_cleanly_on_restart: ffmpeg binary NOT found"
        );
        return;
    };
    eprintln!(
        "[EXECUTED] shutdown_mid_indexing_recovers_cleanly_on_restart using {:?}",
        bins.ffmpeg()
    );

    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("recovery.db");
    let cache_dir = dir.join("thumbs");

    let clip1 =
        render_source(&bins, dir, "clip1", "testsrc", 1500, 320, 180, 30, 5).expect("render clip1");
    let clip2 =
        render_source(&bins, dir, "clip2", "testsrc", 1500, 320, 180, 30, 5).expect("render clip2");
    let clip3 =
        render_source(&bins, dir, "clip3", "testsrc", 1500, 320, 180, 30, 5).expect("render clip3");

    {
        let mut db = dupesift_db::open_file(&db_path).expect("open db");
        let tasks = [
            ChangeTask {
                path: NormalizedPath::new(&clip1),
                change: ChangeKind::Upsert,
                size_bytes: 0,
            },
            ChangeTask {
                path: NormalizedPath::new(&clip2),
                change: ChangeKind::Upsert,
                size_bytes: 0,
            },
            ChangeTask {
                path: NormalizedPath::new(&clip3),
                change: ChangeKind::Upsert,
                size_bytes: 0,
            },
        ];
        let enqueued = enqueue_changes(&mut db, &tasks, "scan", 0, NOW).expect("enqueue");
        assert_eq!(enqueued, 3, "3 clips enqueued");
    }

    let shutdown = ShutdownToken::new();
    let provider = Arc::new(ThumbnailProvider::new(cache_dir.clone(), None));
    {
        let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
        let handler = StopAfter {
            inner: IndexingHandler::new(handler_db, bins.clone(), now)
                .with_thumbnails(Arc::clone(&provider)),
            shutdown: shutdown.clone(),
            remaining: 1,
        };
        let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
        let daemon = Daemon::new(DaemonConfig::default());

        let run_res = tokio::time::timeout(
            RUN_DEADLINE,
            daemon
                .run_async_throttled(worker_db, handler, shutdown.clone(), now, || Activity::Idle),
        )
        .await
        .expect("the run must stop on its own; a hang means StopAfter never saw its tasks");

        assert!(run_res.is_ok(), "daemon exited cleanly upon shutdown token");
        assert!(
            shutdown.is_triggered(),
            "shutdown token was fired during run"
        );
    }

    {
        let verify_db = dupesift_db::open_file(&db_path).expect("reopen db after shutdown");
        let active = FilesRepo::new(verify_db.conn())
            .list_active()
            .expect("list active");
        assert_eq!(
            active.len(),
            1,
            "shutdown right after the first task must leave the other two for the restart"
        );
    }

    {
        let restart_shutdown = ShutdownToken::new();
        let handler_db = dupesift_db::open_file(&db_path).expect("open handler db for restart");
        let handler = StopAfter {
            inner: IndexingHandler::new(handler_db, bins, now)
                .with_thumbnails(Arc::clone(&provider)),
            shutdown: restart_shutdown.clone(),
            remaining: 2,
        };
        let worker_db = dupesift_db::open_file(&db_path).expect("open worker db for restart");
        let daemon = Daemon::new(DaemonConfig::default());

        let run_res = tokio::time::timeout(
            RUN_DEADLINE,
            daemon.run_async_throttled(worker_db, handler, restart_shutdown.clone(), now, || {
                Activity::Idle
            }),
        )
        .await
        .expect("the run must stop on its own; a hang means StopAfter never saw its tasks");
        assert!(run_res.is_ok(), "restart run finished successfully");
    }

    {
        let final_db = dupesift_db::open_file(&db_path).expect("open final db");
        let active = FilesRepo::new(final_db.conn())
            .list_active()
            .expect("list final active");
        assert_eq!(
            active.len(),
            3,
            "all 3 clips must be indexed after restart recovery"
        );

        for file in &active {
            assert!(
                file.content_hash.is_some(),
                "indexed file must have valid hash"
            );
        }
    }
}

#[test]
fn soft_delete_and_restart_preserves_database_integrity() {
    let tmp = tempdir().expect("tempdir");
    let db_path = tmp.path().join("delete_recovery.db");

    {
        let db = dupesift_db::open_file(&db_path).expect("open db");
        let repo = FilesRepo::new(db.conn());
        let record = dupesift_db::repo::NewFile {
            path: NormalizedPath::new("dummy_clip.mp4"),
            size_bytes: 1000,
            mtime_ns: NOW,
            content_hash: Some(dupesift_core::types::Blake3Hash::from_bytes([9u8; 32])),
            first_seen_at: NOW,
            last_seen_at: NOW,
            ..Default::default()
        };
        let file_id = repo.insert(&record).expect("insert record");

        let active = repo.list_active().expect("list");
        assert_eq!(active.len(), 1);

        repo.mark_deleted(file_id, NOW).expect("mark deleted");
    }

    {
        let db = dupesift_db::open_file(&db_path).expect("reopen db");
        let repo = FilesRepo::new(db.conn());
        let active = repo.list_active().expect("list active after reopen");
        assert_eq!(
            active.len(),
            0,
            "soft-deleted item must not appear in active list"
        );
    }
}
