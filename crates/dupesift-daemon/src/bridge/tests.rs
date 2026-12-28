use super::*;
use dupesift_ipc::protocol::SettingChange;

macro_rules! busy_wire_test {
    ($name:ident, $kind:expr, $message:literal) => {
        #[test]
        fn $name() {
            let error = dupesift_core::Error::Busy($kind);
            let expected_message = concat!("resource busy or locked: ", $message);
            assert_eq!(error.to_string(), expected_message);
            let expected = Response::Error(IpcError::new(
                IpcErrorKind::Internal,
                error.code(),
                expected_message,
            ));
            let Reply(actual) = internal(&error);
            assert_eq!(
                dupesift_core::encode(&actual).unwrap(),
                dupesift_core::encode(&expected).unwrap()
            );
            assert_eq!(
                serde_json::to_vec(&actual).unwrap(),
                serde_json::to_vec(&expected).unwrap()
            );
            let Response::Error(actual) = actual else {
                panic!("expected IPC error");
            };
            // The stable busy code travels with the English message.
            assert!(actual.code.starts_with("busy."), "{}", actual.code);
            assert_eq!(actual.message, expected_message);
        }
    };
}

use dupesift_core::BusyKind;
busy_wire_test!(
    busy_database_lock_wire,
    BusyKind::DatabaseLocked,
    "sqlite write contention"
);
busy_wire_test!(
    busy_snapshot_wire,
    BusyKind::MatchingSnapshotChanged,
    "matching snapshot changed"
);
busy_wire_test!(
    busy_file_changed_wire,
    BusyKind::FileChanged,
    "file changed during indexing"
);
busy_wire_test!(
    busy_sequential_gate_wire,
    BusyKind::SequentialReadGate,
    "sequential-read gate at capacity (concurrent full-file reads in flight)"
);
busy_wire_test!(
    busy_partial_gate_wire,
    BusyKind::PartialDecodeGate,
    "partial-clip decode gate at capacity (concurrent partials in flight)"
);
busy_wire_test!(
    busy_base_gate_wire,
    BusyKind::BaseDecodeGate,
    "base-index decode gate at capacity (concurrent base decodes in flight)"
);
busy_wire_test!(
    busy_size_peer_wire,
    BusyKind::SizePeerUnreadable,
    "size peer unreadable"
);
busy_wire_test!(
    busy_exclusive_wire,
    BusyKind::ExclusiveOperation,
    "another exclusive operation is active"
);
busy_wire_test!(
    busy_scan_wire,
    BusyKind::ScanOperation,
    "scan operation is active"
);
busy_wire_test!(
    busy_cleanup_wire,
    BusyKind::ArtifactCleanupTimeout,
    "artifact cleanup drain timed out"
);
busy_wire_test!(
    busy_shutdown_wire,
    BusyKind::ShuttingDown,
    "server shutting down"
);
busy_wire_test!(
    busy_scan_unavailable_wire,
    BusyKind::ScanExecutorUnavailable,
    "scan executor cannot open the database; check the server log"
);
busy_wire_test!(
    busy_library_wire,
    BusyKind::LibraryViewNotReady,
    "library view is not ready"
);
busy_wire_test!(
    busy_file_lock_wire,
    BusyKind::FileLocked("<redacted>".into()),
    "file is locked or being written to: <redacted>"
);
busy_wire_test!(
    busy_instance_lock_wire,
    BusyKind::InstanceLocked("<redacted>".into()),
    "Database is locked by another instance: <redacted>"
);
busy_wire_test!(
    busy_identity_wire,
    BusyKind::SourceIdentityChanged("<redacted>".into()),
    "Database file or WAL changed during identity computation: <redacted>"
);
busy_wire_test!(
    busy_other_wire,
    BusyKind::Other("synthetic busy".into()),
    "synthetic busy"
);

fn seed_reset_task(db: &Database, root: &std::path::Path) {
    use dupesift_db::repo::NewTask;
    TaskQueueRepo::new(db.conn())
        .enqueue(&NewTask {
            kind: "scan".into(),
            priority: 0,
            payload: None,
            enqueued_at: 0,
            size_bytes: 0,
        })
        .unwrap();
    crate::settings::save(
        db,
        &DaemonSettings {
            scan_folders: vec![root.to_string_lossy().into_owned()],
            ..DaemonSettings::default()
        },
    )
    .unwrap();
}

fn spawn_held_reset_worker(
    path: std::path::PathBuf,
    control: Arc<crate::ThrottleControl>,
    controller: Arc<crate::RunController>,
    shutdown: ShutdownToken,
) -> (
    std::thread::JoinHandle<()>,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    use crate::{Daemon, DaemonConfig, TaskHandler};
    use dupesift_db::repo::Task;
    use std::sync::mpsc;
    use std::time::Duration;
    struct HeldWorker {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }
    impl TaskHandler for HeldWorker {
        fn handle(&mut self, _task: &Task) -> Result<()> {
            self.entered.send(()).unwrap();
            self.release.recv_timeout(Duration::from_secs(5)).unwrap();
            Err(dupesift_core::Error::Cancelled)
        }
    }

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();

    let daemon = Daemon::new(DaemonConfig {
        kind: "scan".into(),
        poll_interval: Duration::from_millis(5),
        throttle_control: control,
        run_controller: controller,
        ..DaemonConfig::default()
    });
    let worker = std::thread::spawn(move || {
        daemon
            .run_throttled(
                &mut dupesift_db::open_file(&path).unwrap(),
                &mut HeldWorker {
                    entered: entered_tx,
                    release: release_rx,
                },
                &shutdown,
                || 100,
                || crate::throttle::Activity::Idle,
            )
            .unwrap();
    });
    (worker, entered_rx, release_tx)
}

fn scan_request_handler(
    db: &Arc<Mutex<dupesift_db::Database>>,
    path: &std::path::Path,
) -> (
    DaemonRequestHandler,
    Arc<crate::RunController>,
    ShutdownToken,
) {
    let control = Arc::new(crate::ThrottleControl::default());
    let controller = Arc::new(crate::RunController::new_idle(Arc::clone(&control)));
    let shutdown = ShutdownToken::new();
    let scanner = crate::ScanExecutor::spawn(
        path.to_path_buf(),
        "scan".into(),
        shutdown.clone(),
        Arc::default(),
    );
    let handler = DaemonRequestHandler::new(
        Arc::clone(db),
        shutdown.clone(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    )
    .with_throttle_control(control)
    .with_run_controller(Arc::clone(&controller))
    .with_scan_executor(scanner);
    (handler, controller, shutdown)
}

#[test]
#[ignore = "manual snapshot timing; run alone with --nocapture"]
#[allow(clippy::too_many_lines)]
fn snapshot_timing_large_queue() {
    let prefix = NormalizedPath::new(
        std::env::temp_dir()
            .join("dupesift-p3-synthetic")
            .join("root"),
    )
    .as_str()
    .to_owned();
    let roots: Vec<_> = (0..4).map(|i| format!("{prefix}{i}")).collect();
    let mut writes = Vec::new();
    let mut last_db = None;
    for sample in 0..6 {
        let mut db = dupesift_db::open_in_memory().unwrap();
        crate::settings::save(
            &db,
            &DaemonSettings {
                scan_folders: roots.clone(),
                ..Default::default()
            },
        )
        .unwrap();
        let revision = dupesift_db::repo::ProgressRepo::new(db.conn())
            .revision()
            .unwrap();
        let started = Instant::now();
        db.transaction(|conn| {
            let queue = TaskQueueRepo::new(conn);
            for i in 0..100_000 {
                let payload = ChangeTask {
                    path: NormalizedPath::new(format!("{prefix}{}/video{i}.mp4", i % 4)),
                    change: crate::ChangeKind::Upsert,
                    size_bytes: 0,
                }
                .to_payload()?;
                queue.enqueue(&dupesift_db::repo::NewTask {
                    kind: "scan".into(),
                    priority: 0,
                    payload: Some(payload),
                    enqueued_at: 0,
                    size_bytes: 0,
                })?;
            }
            Ok(())
        })
        .unwrap();
        let elapsed = started.elapsed().as_micros();
        let changes = dupesift_db::repo::ProgressRepo::new(db.conn())
            .revision()
            .unwrap()
            - revision;
        assert_eq!(changes, 200_000);
        if sample > 0 {
            writes.push(elapsed);
        }
        last_db = Some(db);
    }
    writes.sort_unstable();
    eprintln!(
        "enqueue timing: 100000 paths, 4 configured roots, 1 warmup + 5 samples; median={} us, per progress_paths change={} ns (200000 changes)",
        writes[2],
        writes[2] * 1000 / 200_000
    );
    let db = last_db.unwrap();
    let db = Arc::new(Mutex::new(db));
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    );
    let mut measurements = Vec::new();
    for (with_roots, recount) in [(false, true), (true, true), (true, false)] {
        {
            let db = db.lock().unwrap();
            let mut settings = crate::settings::load(&db);
            settings.scan_folders = if with_roots {
                (0..4).map(|i| format!("{prefix}{i}")).collect()
            } else {
                Vec::new()
            };
            crate::settings::save(&db, &settings).unwrap();
            handler.throttle_control.queue_settings(settings);
        }
        let mut samples = Vec::new();
        for sample in 0..31 {
            handler.invalidate_progress_cache();
            if recount {
                let db = db.lock().unwrap();
                let repo = dupesift_db::repo::ProgressRepo::new(db.conn());
                let before = repo.revision().unwrap();
                let changed = db
                    .conn()
                    .execute(
                        "UPDATE progress_paths SET fg_pending=fg_pending WHERE identity=?1",
                        [format!(
                            "p:{}",
                            NormalizedPath::new(format!("{prefix}0/video0.mp4")).compare_key()
                        )],
                    )
                    .unwrap();
                assert_eq!(changed, 1);
                assert!(repo.revision().unwrap() > before);
            }
            let started = Instant::now();
            let Reply(Response::Progress(value)) = handler.progress() else {
                panic!("progress")
            };
            let elapsed = started.elapsed().as_micros();
            assert_eq!(value.pending, 100_000);
            assert_eq!(value.roots.len(), if with_roots { 4 } else { 0 });
            assert!(value.roots.iter().all(|root| root.pending == 25_000));
            if sample > 0 {
                samples.push(elapsed);
            }
        }
        samples.sort_unstable();
        measurements.push((samples[15], samples[28]));
    }
    eprintln!(
        "snapshot timing: 100000 pending paths, 4 disjoint roots, in-memory DB, uncached product handler; without roots median/p95={} / {} us; revision-changed roots={} / {} us; revision-unchanged roots={} / {} us",
        measurements[0].0,
        measurements[0].1,
        measurements[1].0,
        measurements[1].1,
        measurements[2].0,
        measurements[2].1
    );
}

#[test]
fn progress_cache_drops_result_computed_across_an_invalidation() {
    let cache = ProgressCache::default();
    let snapshot = ProgressSnapshot {
        pending: 7,
        ..ProgressSnapshot::default()
    };
    // A computation reads the generation, an action invalidates mid-computation, then the stale
    // result arrives: it must not be served.
    let started = cache.generation();
    cache.invalidate();
    cache.store(started, 1, snapshot.clone());
    assert!(cache.fresh(Some(1)).is_none(), "stale result stored");

    let current = cache.generation();
    cache.store(current, 1, snapshot);
    assert_eq!(cache.fresh(Some(1)).map(|s| s.pending), Some(7));
    assert!(cache.fresh(Some(2)).is_none(), "other data_version");
}

#[test]
fn progress_cache_invalidation_does_not_wait_for_an_in_flight_computation() {
    let cache = Arc::new(ProgressCache::default());
    let computing = cache.compute.lock().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let invalidator = {
        let cache = Arc::clone(&cache);
        std::thread::spawn(move || {
            cache.invalidate();
            tx.send(()).unwrap();
        })
    };
    assert!(
        rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok(),
        "invalidation blocked behind the progress computation"
    );
    drop(computing);
    invalidator.join().unwrap();
}

#[test]
fn root_progress_reuses_unchanged_revision_and_refreshes_settings() {
    // scan_folders must be OS-absolute, so the synthetic root sits under temp_dir; nothing is created.
    let db = dupesift_db::open_in_memory().unwrap();
    let root = NormalizedPath::new(std::env::temp_dir().join("dupesift-progress-synthetic"));
    let other = NormalizedPath::new(std::env::temp_dir().join("dupesift-progress-other"));
    let settings = DaemonSettings {
        scan_folders: vec![root.as_str().into()],
        ..Default::default()
    };
    crate::settings::save(&db, &settings).unwrap();
    let payload = ChangeTask {
        path: NormalizedPath::new(format!("{}/a.mp4", root.as_str())),
        change: ChangeKind::Upsert,
        size_bytes: 0,
    }
    .to_payload()
    .unwrap();
    TaskQueueRepo::new(db.conn())
        .enqueue(&dupesift_db::repo::NewTask {
            kind: "scan".into(),
            priority: 0,
            payload: Some(payload),
            enqueued_at: 0,
            size_bytes: 0,
        })
        .unwrap();
    let db = Arc::new(Mutex::new(db));
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    );
    let snapshot = || {
        handler.invalidate_progress_cache();
        let Reply(Response::Progress(snapshot)) = handler.progress() else {
            panic!("progress failed")
        };
        snapshot
    };
    db.lock()
        .unwrap()
        .conn()
        .execute_batch("ALTER TABLE daemon_settings RENAME TO hidden_settings")
        .unwrap();
    assert!(matches!(handler.progress(), Reply(Response::Error(_))));
    db.lock()
        .unwrap()
        .conn()
        .execute_batch("ALTER TABLE hidden_settings RENAME TO daemon_settings")
        .unwrap();
    assert_eq!(snapshot().roots[0].pending, 1);
    // Removing the range-scan source proves that the unchanged snapshot does not recount.
    db.lock()
        .unwrap()
        .conn()
        .execute_batch("ALTER TABLE progress_paths RENAME TO hidden_progress_paths")
        .unwrap();
    assert_eq!(snapshot().roots[0].pending, 1);
    handler.throttle_control.queue_settings(settings.clone());
    assert_eq!(snapshot().roots[0].pending, 1);
    // Even a revision miss reads counters only; the old range source is still hidden.
    db.lock().unwrap().conn().execute_batch("UPDATE system_metadata SET value=CAST(CAST(value AS INTEGER)+1 AS TEXT) WHERE key='progress_revision'").unwrap();
    assert_eq!(snapshot().roots[0].pending, 1);
    db.lock().unwrap().conn().execute_batch("ALTER TABLE hidden_progress_paths RENAME TO progress_paths; UPDATE task_queue SET state='FAILED'").unwrap();
    let failed = snapshot();
    assert_eq!(failed.roots[0].pending, 0);
    assert_eq!(failed.roots[0].failed, 1);
    db.lock()
        .unwrap()
        .conn()
        .execute_batch("UPDATE task_queue SET state='DONE'")
        .unwrap();
    assert_eq!(snapshot().roots[0].failed, 0);
    db.lock()
        .unwrap()
        .conn()
        .execute_batch("UPDATE task_queue SET state='FAILED'")
        .unwrap();
    {
        let db = db.lock().unwrap();
        dupesift_db::repo::ProgressRepo::new(db.conn())
            .rebuild()
            .unwrap();
    }
    assert_eq!(snapshot().roots, failed.roots);
    let settings = DaemonSettings {
        scan_folders: vec![other.as_str().into()],
        ..settings
    };
    crate::settings::save(&db.lock().unwrap(), &settings).unwrap();
    handler.throttle_control.queue_settings(settings);
    let changed = snapshot();
    assert_eq!(changed.roots[0].root, other.as_str());
    assert_eq!(changed.roots[0].failed, 0);
}

#[test]
fn executor_failure_names_a_scan_executor_that_cannot_open_its_database() {
    let dir = tempfile::tempdir().unwrap();
    let shutdown = ShutdownToken::new();
    // A directory cannot be opened as the scan executor's SQLite file.
    let scanner = crate::ScanExecutor::spawn(
        dir.path().to_path_buf(),
        "scan".into(),
        shutdown.clone(),
        Arc::default(),
    );
    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap())),
        shutdown.clone(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    )
    .with_scan_executor(scanner);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let failure = loop {
        if let Some(failure) = handler.executor_failure() {
            break failure;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "scan failure must be reported"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert!(failure.starts_with("scan: "), "{failure}");
    shutdown.trigger();
}

#[test]
fn folder_filter_does_not_reuse_unfiltered_stats_without_a_read_pool() {
    let db = dupesift_db::open_in_memory().unwrap();
    let root = std::env::temp_dir().join("dupesift-filter-synthetic");
    let groups = DuplicateGroupsRepo::new(db.conn());
    let group = groups.create(DbTrust::Exact, 1).unwrap();
    for i in 0..2 {
        let id = FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: NormalizedPath::new(root.join(format!("file{i}.mp4"))),
                size_bytes: 10,
                ..Default::default()
            })
            .unwrap();
        groups.add_member(group, id).unwrap();
    }
    let mut settings = crate::settings::load(&db);
    settings.scan_folders = vec![root.to_string_lossy().into_owned()];
    crate::settings::save(&db, &settings).unwrap();
    let db = Arc::new(Mutex::new(db));
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    );
    assert!(
        matches!(handler.cluster_stats(None, None), Reply(Response::ClusterStats(value)) if value.cluster_count == 1)
    );
    settings.folder_match_mode = dupesift_ipc::FolderMatchMode::AcrossRootsOnly;
    crate::settings::save(&db.lock().unwrap(), &settings).unwrap();
    handler.throttle_control.queue_settings(settings);
    assert!(
        matches!(handler.cluster_stats(None, None), Reply(Response::ClusterStats(value)) if value.cluster_count == 0 && value.reclaimable_bytes == 0)
    );
}

fn bulk_review_test_fixture() -> (DaemonRequestHandler, [i64; 5]) {
    let db = dupesift_db::open_in_memory().unwrap();
    let files = FilesRepo::new(db.conn());
    let groups = DuplicateGroupsRepo::new(db.conn());
    let insert = |path: &str| {
        files
            .insert(&dupesift_db::repo::NewFile {
                path: NormalizedPath::new(path),
                size_bytes: 50,
                ..Default::default()
            })
            .unwrap()
    };
    let (f1, f2, f3, f4, dead) = (
        insert("/synthetic/b1.mp4"),
        insert("/synthetic/b2.mp4"),
        insert("/synthetic/b3.mp4"),
        insert("/synthetic/b4.mp4"),
        insert("/synthetic/dead.mp4"),
    );
    for (a, b) in [(f1, f2), (f3, f4)] {
        let g = groups.create(DbTrust::Exact, 1).unwrap();
        groups.add_member(g, a).unwrap();
        groups.add_member(g, b).unwrap();
    }
    FilesRepo::new(db.conn()).mark_deleted(dead, 1).unwrap();
    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    );
    (handler, [f1.0, f2.0, f3.0, f4.0, dead.0])
}

#[test]
fn bulk_review_decision_rejects_invalid_inputs_and_rolls_back_atomically() {
    let (handler, [f1, f2, f3, _f4, dead]) = bulk_review_test_fixture();

    for groups in [
        vec![],
        vec![vec![f1]],
        vec![vec![f1, f2]; MAX_BULK_REVIEW_GROUPS + 1],
        // One oversized group rejects the whole batch before any write.
        vec![vec![f1, f2], vec![f3; MAX_REVIEW_FILES + 1]],
    ] {
        assert!(matches!(
            handler.handle(Request::Action(Action::BulkSetReviewDecision {
                groups,
                decision: ReviewDecision::KeepBoth,
            })),
            Reply(Response::Action(ActionResult {
                accepted: false,
                ..
            }))
        ));
    }

    // If any group references a deleted file, the entire transaction rolls back (g1 stays Unreviewed).
    assert!(matches!(
        handler.handle(Request::Action(Action::BulkSetReviewDecision {
            groups: vec![vec![f1, f2], vec![f3, dead]],
            decision: ReviewDecision::KeepBoth,
        })),
        Reply(Response::Action(ActionResult { accepted: false, code: Some(ref c), .. }))
            if c == "REVIEW_FILES_INACTIVE"
    ));
    assert!(matches!(
        handler.handle(Request::ClusterTabCounts {
            trust: None,
            review: ReviewStatus::Unreviewed,
        }),
        Reply(Response::ClusterTabCounts(c)) if c.unreviewed == 2 && c.done == 0
    ));
}

#[test]
fn bulk_review_decision_updates_and_clears_multiple_groups_in_one_transaction() {
    let (handler, [f1, f2, f3, f4, _dead]) = bulk_review_test_fixture();
    let rev_before = match handler.progress() {
        Reply(Response::Progress(p)) => p.groups_revision,
        _ => panic!("progress response expected"),
    };

    assert!(matches!(
        handler.handle(Request::Action(Action::BulkSetReviewDecision {
            groups: vec![vec![f1, f2], vec![f3, f4]],
            decision: ReviewDecision::KeepBoth,
        })),
        Reply(Response::Action(ActionResult { accepted: true, .. }))
    ));
    let rev_after = match handler.progress() {
        Reply(Response::Progress(p)) => p.groups_revision,
        _ => panic!("progress response expected"),
    };
    assert_eq!(rev_after, rev_before + 1);
    assert!(matches!(
        handler.handle(Request::ClusterTabCounts {
            trust: None,
            review: ReviewStatus::Done,
        }),
        Reply(Response::ClusterTabCounts(c)) if c.done == 2 && c.unreviewed == 0
    ));

    assert!(matches!(
        handler.handle(Request::Action(Action::BulkClearReviewDecision {
            groups: vec![vec![f1, f2], vec![f3, f4]],
        })),
        Reply(Response::Action(ActionResult { accepted: true, .. }))
    ));
    assert!(matches!(
        handler.handle(Request::ClusterTabCounts {
            trust: None,
            review: ReviewStatus::Unreviewed,
        }),
        Reply(Response::ClusterTabCounts(c)) if c.unreviewed == 2 && c.done == 0
    ));
}

#[test]
fn cluster_search_finds_unloaded_clusters_and_sorts_the_whole_tab() {
    let db = dupesift_db::open_in_memory().unwrap();
    {
        let files = FilesRepo::new(db.conn());
        let groups = DuplicateGroupsRepo::new(db.conn());
        // (paths, size of each file): small pair, big pair, mid triple. The triple frees the
        // most bytes (2 x 50) while the big pair holds the largest file, so the reclaimable
        // and max-size orders differ.
        let clusters: [(&[&str], i64); 3] = [
            (&["/synthetic/Alpha/a1.mp4", "/synthetic/other/a2.mp4"], 10),
            (&["/synthetic/beta/b1.mp4", "/synthetic/beta/b2.mp4"], 90),
            (
                &[
                    "/synthetic/gamma/c1.mp4",
                    "/synthetic/gamma/c2.mp4",
                    "/synthetic/gamma/c3.mp4",
                ],
                50,
            ),
        ];
        for (paths, size) in clusters {
            let g = groups.create(DbTrust::Exact, 1).unwrap();
            for path in paths {
                let id = files
                    .insert(&dupesift_db::repo::NewFile {
                        path: NormalizedPath::new(*path),
                        size_bytes: size,
                        ..Default::default()
                    })
                    .unwrap();
                groups.add_member(g, id).unwrap();
            }
        }
    }
    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    );
    let page = |search: Option<&str>, sort, offset| -> Vec<String> {
        let Reply(Response::ClusterSummaries(page)) = handler.handle(Request::ClusterSearch {
            trust: None,
            review: None,
            search: search.map(str::to_owned),
            sort,
            limit: 2,
            offset,
        }) else {
            panic!("cluster summaries expected");
        };
        page.iter()
            .map(|c| {
                c.members[0]
                    .file
                    .path
                    .rsplit('/')
                    .next()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    };
    let count = |search: &str| match handler.handle(Request::ClusterSearchStats {
        trust: None,
        review: None,
        search: Some(search.to_owned()),
    }) {
        Reply(Response::ClusterStats(stats)) => stats.cluster_count,
        _ => panic!("cluster stats expected"),
    };

    // Case-insensitive path substring, trimmed; the match may be any member, not the first.
    assert_eq!(page(Some("  ALPHA/ "), None, 0), ["a1.mp4"]);
    assert_eq!(page(Some("other"), None, 0), ["a1.mp4"]);
    assert_eq!(count("synthetic/"), 3);
    assert_eq!(count("no-such"), 0);
    // An exact cluster id matches too.
    let Reply(Response::ClusterSummaries(all)) = handler.handle(Request::ClusterSummaries {
        trust: None,
        review: None,
        limit: 10,
        offset: 0,
    }) else {
        panic!("cluster summaries expected");
    };
    let id = all[1].cluster_id.to_string();
    assert_eq!(count(&id), 1);

    // Sorting covers every cluster, not one page, and pages through the sorted order.
    assert_eq!(
        page(None, Some(dupesift_ipc::protocol::ClusterSort::Members), 0)[0],
        "c1.mp4"
    );
    for (sort, expected) in [
        (
            dupesift_ipc::protocol::ClusterSort::MaxSize,
            ["b1.mp4", "c1.mp4", "a1.mp4"],
        ),
        (
            dupesift_ipc::protocol::ClusterSort::Reclaimable,
            ["c1.mp4", "b1.mp4", "a1.mp4"],
        ),
    ] {
        let sorted = [page(None, Some(sort), 0), page(None, Some(sort), 2)].concat();
        assert_eq!(sorted, expected, "{sort:?}");
    }
}

#[test]
fn restore_review_decisions_puts_back_the_pairs_read_before_a_decision() {
    let (handler, [f1, f2, f3, f4, dead]) = bulk_review_test_fixture();
    assert!(matches!(
        handler.handle(Request::Action(Action::SetReviewDecision {
            file_ids: vec![f1, f2],
            decision: ReviewDecision::Hold,
        })),
        Reply(Response::Action(ActionResult { accepted: true, .. }))
    ));
    let groups = vec![vec![f1, f2], vec![f3, f4]];
    let Reply(Response::ReviewPairDecisions(before)) =
        handler.handle(Request::ReviewPairDecisions {
            groups: groups.clone(),
        })
    else {
        panic!("review pair decisions expected");
    };
    assert_eq!(
        before,
        vec![ReviewPairDecision {
            file_a: f1.min(f2),
            file_b: f1.max(f2),
            decision: ReviewDecision::Hold,
        }]
    );

    handler.handle(Request::Action(Action::BulkSetReviewDecision {
        groups: groups.clone(),
        decision: ReviewDecision::KeepBoth,
    }));
    assert!(matches!(
        handler.handle(Request::Action(Action::RestoreReviewDecisions {
            groups: groups.clone(),
            decisions: before.clone(),
        })),
        Reply(Response::Action(ActionResult { accepted: true, .. }))
    ));
    assert!(matches!(
        handler.handle(Request::ReviewPairDecisions { groups: groups.clone() }),
        Reply(Response::ReviewPairDecisions(after)) if after == before
    ));
    assert!(matches!(
        handler.handle(Request::ClusterTabCounts {
            trust: None,
            review: ReviewStatus::Unreviewed,
        }),
        Reply(Response::ClusterTabCounts(c)) if c.unreviewed == 1 && c.hold == 1 && c.done == 0
    ));

    // A pair outside the groups or an inactive file changes nothing.
    for (groups, decisions) in [
        (
            vec![vec![f1, f2]],
            vec![ReviewPairDecision {
                file_a: f1.min(f3),
                file_b: f1.max(f3),
                decision: ReviewDecision::KeepBoth,
            }],
        ),
        (vec![vec![f1, f2], vec![f3, dead]], Vec::new()),
    ] {
        assert!(matches!(
            handler.handle(Request::Action(Action::RestoreReviewDecisions {
                groups,
                decisions
            })),
            Reply(Response::Action(ActionResult {
                accepted: false,
                ..
            }))
        ));
    }
    assert!(matches!(
        handler.handle(Request::ReviewPairDecisions { groups }),
        Reply(Response::ReviewPairDecisions(after)) if after == before
    ));
}

#[test]
fn adding_a_folder_after_stop_starts_scanning_and_indexing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan.db");
    let db = Arc::new(Mutex::new(dupesift_db::open_file(&path).unwrap()));
    let (handler, controller, shutdown) = scan_request_handler(&db, &path);
    controller.start_all();
    handler.handle(Request::Action(Action::StopAll));
    controller.finish_stop();
    assert_eq!(controller.state(), dupesift_ipc::protocol::RunState::Idle);
    assert!(handler.scan_executor.as_ref().unwrap().is_paused());

    let media = tempfile::tempdir().unwrap();
    handler.handle(Request::Action(Action::SetSettings(vec![
        SettingChange::AddFolders(vec![media.path().to_string_lossy().into_owned()]),
    ])));

    assert!(
        controller.is_running(),
        "정지 뒤 폴더를 추가하면 인덱싱이 다시 돈다"
    );
    assert!(
        !handler.scan_executor.as_ref().unwrap().is_paused(),
        "정지 뒤 폴더를 추가하면 탐색이 시작된다"
    );
    shutdown.trigger();
}

/// 탐색 요청의 시작·재개가 실행 제어 명령 잠금 밖에서 돌아, 진행 중인 정지가 탐색기를 멈춘 뒤에
/// 다시 재개할 수 있었다. 명령이 진행 중이면 그 결과를 따른다.
#[test]
fn scan_request_leaves_the_run_to_an_in_progress_run_command() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan.db");
    let db = Arc::new(Mutex::new(dupesift_db::open_file(&path).unwrap()));
    let (handler, controller, shutdown) = scan_request_handler(&db, &path);
    controller.start_all();
    handler.handle(Request::Action(Action::StopAll));
    controller.finish_stop();
    let executor = handler.scan_executor.as_ref().unwrap();
    assert!(executor.is_paused());

    let command = controller.command_guard().expect("simulated run command");
    handler.start_for_scan_request();
    assert!(!controller.is_running());
    assert!(executor.is_paused(), "must not resume under a run command");
    drop(command);

    handler.start_for_scan_request();
    assert!(controller.is_running());
    assert!(!executor.is_paused());
    shutdown.trigger();
}

#[test]
fn removing_a_folder_drops_its_scan_statistics() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan.db");
    let db = Arc::new(Mutex::new(dupesift_db::open_file(&path).unwrap()));
    let media = tempfile::tempdir().unwrap();
    let root = media.path().to_string_lossy().into_owned();
    {
        let db = db.lock().unwrap();
        let mut settings = crate::settings::load(&db);
        settings.scan_folders = vec![root.clone()];
        crate::settings::save(&db, &settings).unwrap();
        ScanStateRepo::new(db.conn())
            .upsert(&dupesift_db::repo::ScanStateEntry {
                root_path: NormalizedPath::new(&root),
                last_scan_at: 1,
                cursor: None,
                files_seen: 3,
                bytes_seen: 300,
            })
            .unwrap();
    }
    let (handler, _controller, shutdown) = scan_request_handler(&db, &path);
    handler.handle(Request::Action(Action::SetSettings(vec![
        SettingChange::RemoveFolders(vec![root]),
    ])));

    assert!(
        ScanStateRepo::new(db.lock().unwrap().conn())
            .list_all()
            .unwrap()
            .is_empty(),
        "제거한 폴더의 통계가 대시보드에 남지 않는다"
    );
    shutdown.trigger();
}

#[test]
fn reset_waits_for_worker_and_scan_and_preserves_data_on_timeout() {
    use crate::{RunController, ThrottleControl};
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reset.db");
    let db = Arc::new(Mutex::new(dupesift_db::open_file(&path).unwrap()));
    seed_reset_task(&db.lock().unwrap(), dir.path());
    let control = Arc::new(ThrottleControl::default());
    let controller = Arc::new(RunController::new_idle(Arc::clone(&control)));
    controller.start_all();
    let shutdown = ShutdownToken::new();
    let scanner = crate::ScanExecutor::spawn(
        path.clone(),
        "scan".into(),
        shutdown.clone(),
        Arc::default(),
    );
    let scan_work = scanner.work_barrier.enter().unwrap();
    let scan_barrier = Arc::clone(&scanner.work_barrier);
    let handler = Arc::new(
        DaemonRequestHandler::new(
            Arc::clone(&db),
            shutdown.clone(),
            "scan".into(),
            Arc::new(crate::delete::OsFileRemover),
        )
        .with_throttle_control(Arc::clone(&control))
        .with_run_controller(Arc::clone(&controller))
        .with_scan_executor(scanner),
    );
    let (worker, entered_rx, release_tx) = spawn_held_reset_worker(
        path,
        Arc::clone(&control),
        Arc::clone(&controller),
        shutdown.clone(),
    );
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(handler.reset_all_with_timeout(Duration::ZERO),
        Reply(Response::Action(result)) if !result.accepted));
    assert_eq!(control.work_barrier.generation(), 0);
    {
        let db = db.lock().unwrap();
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .list_by_state(TaskState::Running)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(crate::settings::load(&db).scan_folders.len(), 1);
    }

    let reset_handler = Arc::clone(&handler);
    let (done_tx, done_rx) = mpsc::channel();
    let reset_thread = std::thread::spawn(move || {
        done_tx
            .send(reset_handler.reset_all_with_timeout(Duration::from_secs(3)))
            .unwrap();
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    while scan_barrier.enter().is_some() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(matches!(handler.handle(Request::Action(Action::StartAll)),
        Reply(Response::Action(result)) if !result.accepted));
    release_tx.send(()).unwrap();
    assert!(
        done_rx.recv_timeout(Duration::from_millis(30)).is_err(),
        "스캔 소유권도 기다려야 함"
    );
    drop(scan_work);
    let reply = done_rx.recv_timeout(Duration::from_secs(4)).unwrap();
    shutdown.trigger();
    worker.join().unwrap();
    reset_thread.join().unwrap();
    assert!(matches!(reply, Reply(Response::Action(result)) if result.accepted));
    let db = db.lock().unwrap();
    assert!(
        TaskQueueRepo::new(db.conn())
            .list_by_state(TaskState::Running)
            .unwrap()
            .is_empty()
    );
    assert!(
        TaskQueueRepo::new(db.conn())
            .list_by_state(TaskState::Pending)
            .unwrap()
            .is_empty()
    );
    assert!(crate::settings::load(&db).scan_folders.is_empty());
    assert_eq!(control.work_barrier.generation(), 1);
    assert!(
        control.work_barrier.enter().is_some(),
        "완료 후 진입 차단을 해제해야 함"
    );
}

#[test]
fn reset_timeout_restores_indexing_enabled_and_run_state() {
    use crate::{RunController, ThrottleControl};
    use dupesift_ipc::protocol::RunState;
    use std::time::Duration;

    // With RunController: timeout restores Running and indexing_enabled = true.
    let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
    let control = Arc::new(ThrottleControl::default());
    let controller = Arc::new(RunController::new_idle(Arc::clone(&control)));
    controller.start_all();
    assert!(control.indexing_enabled());
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    )
    .with_throttle_control(Arc::clone(&control))
    .with_run_controller(Arc::clone(&controller));

    let held = control.work_barrier.enter().unwrap();
    let reply = handler.reset_all_with_timeout(Duration::ZERO);
    drop(held);
    assert!(
        matches!(reply, Reply(Response::Action(ref r)) if !r.accepted && r.code.as_deref() == Some("RESET_DRAIN_TIMEOUT"))
    );
    assert!(
        control.indexing_enabled(),
        "indexing_enabled must be restored after drain timeout"
    );
    assert_eq!(
        controller.state(),
        RunState::Running,
        "RunController state must be restored after drain timeout"
    );

    // Without RunController: timeout still restores indexing_enabled = true.
    let control2 = Arc::new(ThrottleControl::default());
    control2.set_indexing_enabled(true);
    let handler2 = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    )
    .with_throttle_control(Arc::clone(&control2));

    let held2 = control2.work_barrier.enter().unwrap();
    let reply2 = handler2.reset_all_with_timeout(Duration::ZERO);
    drop(held2);
    assert!(
        matches!(reply2, Reply(Response::Action(ref r)) if !r.accepted && r.code.as_deref() == Some("RESET_DRAIN_TIMEOUT"))
    );
    assert!(
        control2.indexing_enabled(),
        "indexing_enabled must be restored after drain timeout without RunController"
    );
}

/// The index and folders were wiped, but a thumbnail cache that could not be cleared turned
/// the reply into an error, so the UI skipped its post-reset refresh and kept stale folders.
#[test]
fn reset_succeeds_when_only_the_thumbnail_cache_cannot_be_cleared() {
    use crate::{RunController, ThrottleControl};
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    // A cache root that is a file makes clearing fail.
    let cache_root = dir.path().join("thumbs");
    std::fs::write(&cache_root, b"not a directory").unwrap();
    let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
    let control = Arc::new(ThrottleControl::default());
    let controller = Arc::new(RunController::new_idle(Arc::clone(&control)));
    controller.start_all();
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    )
    .with_throttle_control(Arc::clone(&control))
    .with_run_controller(Arc::clone(&controller))
    .with_thumbnails(Arc::new(crate::thumbnails::ThumbnailProvider::new(
        cache_root, None,
    )));

    let Reply(response) = handler.reset_all_with_timeout(Duration::from_secs(1));
    assert!(
        matches!(response, Response::Action(ref r) if r.accepted && r.code.as_deref() == Some("RESET_COMPLETED")),
        "{response:?}"
    );
    assert_eq!(controller.state(), dupesift_ipc::protocol::RunState::Idle);
}

#[test]
fn reset_db_error_restores_indexing_enabled_and_run_state() {
    use crate::{RunController, ThrottleControl};
    use dupesift_ipc::protocol::RunState;
    use std::time::Duration;

    let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
    db.lock()
        .unwrap()
        .conn()
        .execute_batch("ALTER TABLE daemon_settings RENAME TO broken_settings")
        .unwrap();
    let control = Arc::new(ThrottleControl::default());
    let controller = Arc::new(RunController::new_idle(Arc::clone(&control)));
    controller.start_all();
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    )
    .with_throttle_control(Arc::clone(&control))
    .with_run_controller(Arc::clone(&controller));

    let reply = handler.reset_all_with_timeout(Duration::from_secs(1));
    assert!(matches!(reply, Reply(Response::Error(_))));
    assert!(
        control.indexing_enabled(),
        "indexing_enabled must be restored when DB wipe fails"
    );
    assert_eq!(
        controller.state(),
        RunState::Running,
        "RunController state must be restored when DB wipe fails"
    );
}

#[test]
fn trust_round_trips_between_protocol_and_db() {
    for ipc in [IpcTrust::Exact, IpcTrust::VeryLikely, IpcTrust::Possible] {
        assert_eq!(db_to_ipc_trust(ipc_to_db_trust(ipc)), ipc);
    }
}

#[test]
fn reclaimable_within_drops_the_largest_member() {
    assert_eq!(reclaimable_within(&[100, 40, 10]), 50);
}

#[test]
fn reclaimable_within_is_zero_for_trivial_groups() {
    assert_eq!(reclaimable_within(&[]), 0);
    assert_eq!(reclaimable_within(&[999]), 0);
}

#[test]
fn calculate_reclaimable_uses_best_when_known_else_largest() {
    assert_eq!(calculate_reclaimable(&[100, 40, 10], Some(100)), 50);
    assert_eq!(calculate_reclaimable(&[100, 40, 10], Some(40)), 110);
    assert_eq!(calculate_reclaimable(&[100, 40, 10], None), 50);
    assert_eq!(calculate_reclaimable(&[], None), 0);
}

#[test]
fn handler_is_send_sync() {
    fn assert_bounds<T: Send + Sync + 'static>() {}
    assert_bounds::<DaemonRequestHandler>();
}

#[cfg(windows)]
#[test]
fn verbatim_and_device_paths_are_refused_for_delete() {
    for path in [
        "//?/C:/Users/me/x.mp4",
        "//?/UNC/server/share/x.mp4",
        "//./PhysicalDrive0",
        "//?",
        "//.",
    ] {
        assert!(
            path_unsupported_for_delete(path),
            "verbatim/device path must stay refused: {path}"
        );
    }
}

#[cfg(windows)]
#[test]
fn plain_unc_is_allowed_for_delete_after_w2b() {
    for path in [
        "//server/share/x.mp4",
        "//host/vol/sub/clip.mkv",
        "//192.168.0.10/media/a.mp4",
    ] {
        assert!(
            !path_unsupported_for_delete(path),
            "plain UNC must be allowed after the W2-B relaxation: {path}"
        );
    }
}

#[cfg(windows)]
#[test]
fn ordinary_paths_are_not_refused_for_delete() {
    for path in [
        "C:/Users/me/video.mp4",
        "D:/lib/a.mp4",
        "/foo/bar.mp4",
        "/lib/a.mp4",
    ] {
        assert!(
            !path_unsupported_for_delete(path),
            "ordinary path must not be refused: {path}"
        );
    }
}

#[cfg(not(windows))]
#[test]
fn unc_guard_is_inert_off_windows() {
    assert!(!path_unsupported_for_delete("//server/share/x.mp4"));
    assert!(!path_unsupported_for_delete("/lib/a.mp4"));
}

#[test]
fn fs_mtime_ns_matches_the_indexer_derivation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("probe.mp4");
    std::fs::write(&file, b"payload").expect("write file");
    let meta = std::fs::metadata(&file).expect("metadata");
    let got = fs_mtime_ns(&meta).expect("readable mtime");

    let modified = meta.modified().expect("modified");
    let expected = i64::try_from(
        modified
            .duration_since(std::time::UNIX_EPOCH)
            .expect("post-epoch")
            .as_nanos(),
    )
    .unwrap_or(i64::MAX);
    assert_eq!(
        got, expected,
        "fs mtime must match the indexer's i64 ns basis"
    );
}

#[test]
fn nested_folder_removal_preserves_covered_files_and_work() {
    for kept in ["/library", "/library/child"] {
        let path = NormalizedPath::new("/library/child/video.mp4");
        let db = dupesift_db::open_in_memory().unwrap();
        FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: path.clone(),
                ..Default::default()
            })
            .unwrap();
        let change = ChangeTask {
            path: path.clone(),
            change: ChangeKind::Upsert,
            size_bytes: 0,
        };
        let pending = TaskQueueRepo::new(db.conn())
            .enqueue(&dupesift_db::repo::NewTask {
                kind: "scan".to_owned(),
                priority: 0,
                payload: Some(change.to_payload().unwrap()),
                enqueued_at: 0,
                size_bytes: 0,
            })
            .unwrap();
        let handler = DaemonRequestHandler::new(
            Arc::new(Mutex::new(db)),
            ShutdownToken::new(),
            "scan".to_owned(),
            Arc::new(crate::delete::OsFileRemover),
        );
        let old = DaemonSettings {
            scan_folders: vec!["/library".into(), "/library/child".into()],
            ..Default::default()
        };
        let new = DaemonSettings {
            scan_folders: vec![kept.into()],
            ..Default::default()
        };
        let decode = handler.throttle_control.register_decode(&path);
        let sibling = NormalizedPath::new("/library/child-sibling/video.mp4");
        let sibling_decode = handler.throttle_control.register_decode(&sibling);
        handler.hide_removed_folders(&old, &new);
        handler
            .with_db(|db| {
                let tasks = TaskQueueRepo::new(db.conn()).list_by_state(TaskState::Pending)?;
                assert_eq!(tasks.len(), 1, "{kept}");
                assert_eq!(tasks[0].id, pending, "{kept}");
                Ok(())
            })
            .unwrap();
        assert!(!handler.throttle_control.is_path_removed(&path), "{kept}");
        assert!(!decode.token().load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(
            sibling_decode
                .token()
                .load(std::sync::atomic::Ordering::Relaxed),
            kept == "/library/child"
        );
    }
}

#[test]
fn hide_removed_folders_cancels_pending_nonremove_under_removed_root() {
    use crate::delete::OsFileRemover;

    fn seed(repo: &TaskQueueRepo<'_>, path: &str, change: ChangeKind) {
        let payload = ChangeTask {
            path: NormalizedPath::new(path),
            change,
            size_bytes: 0,
        }
        .to_payload()
        .expect("encode payload");
        repo.enqueue(&dupesift_db::repo::NewTask {
            kind: "scan".to_owned(),
            priority: 0,
            payload: Some(payload),
            enqueued_at: 0,
            size_bytes: 0,
        })
        .expect("enqueue");
    }

    let db = dupesift_db::open_in_memory().expect("open db");
    {
        let repo = TaskQueueRepo::new(db.conn());
        seed(&repo, "/removed/a.mp4", ChangeKind::Upsert);
        seed(&repo, "/removed/c.mp4", ChangeKind::Densify);
        seed(&repo, "/removed/b.mp4", ChangeKind::Remove);
        seed(&repo, "/kept/d.mp4", ChangeKind::Upsert);
    }
    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(OsFileRemover),
    );

    let old = DaemonSettings {
        scan_folders: vec!["/removed".to_owned(), "/kept".to_owned()],
        ..Default::default()
    };
    let new = DaemonSettings {
        scan_folders: vec!["/kept".to_owned()],
        ..Default::default()
    };
    handler.hide_removed_folders(&old, &new);

    let survivors: Vec<(String, ChangeKind)> = handler
        .with_db(|db| {
            let repo = TaskQueueRepo::new(db.conn());
            Ok(repo
                .list_by_state(TaskState::Pending)?
                .into_iter()
                .filter_map(|t| {
                    t.payload
                        .as_deref()
                        .and_then(|b| ChangeTask::from_payload(b).ok())
                        .map(|c| (c.path.as_str().to_owned(), c.change))
                })
                .collect())
        })
        .expect("read survivors");

    assert!(
        survivors.contains(&("/removed/b.mp4".to_owned(), ChangeKind::Remove)),
        "the under-removed-root Remove (soft-delete) must survive: {survivors:?}",
    );
    assert!(
        survivors.contains(&("/kept/d.mp4".to_owned(), ChangeKind::Upsert)),
        "the unrelated-root task must survive: {survivors:?}",
    );
    assert!(
        !survivors
            .iter()
            .any(|(p, _)| p == "/removed/a.mp4" || p == "/removed/c.mp4"),
        "non-Remove tasks under the removed root must be cancelled: {survivors:?}",
    );
    assert_eq!(
        survivors.len(),
        2,
        "exactly the two protected tasks remain (2 cancelled): {survivors:?}",
    );
}

#[test]
fn path_is_excluded_checks_folders_below_the_root_only() {
    let roots = vec!["/lib".to_owned()];
    let rules = vec!["Skip".to_owned()];
    assert!(path_is_excluded("/lib/skip/a.mp4", &roots, &rules));
    assert!(
        path_is_excluded("/lib/x/SKIP/y/a.mp4", &roots, &rules),
        "case-insensitive, any depth"
    );
    assert!(
        !path_is_excluded("/lib/skipper/a.mp4", &roots, &rules),
        "whole folder name only"
    );
    assert!(
        !path_is_excluded("/lib/x/skip.mp4", &roots, &rules),
        "file name is not a folder"
    );
    assert!(
        path_is_excluded("/lib/Ärchiv/a.mp4", &roots, &["Ärchiv".to_owned()]),
        "non-ASCII rule matches the folder as written on disk"
    );
    assert_eq!(
        path_is_excluded("/LIB/skip/a.mp4", &roots, &rules),
        cfg!(windows),
        "registered root matches case-insensitively only on Windows"
    );
    assert!(
        !path_is_excluded("/other/skip/a.mp4", &roots, &rules),
        "outside registered roots"
    );
}

#[test]
fn a_new_exclude_rule_queues_removes_for_already_indexed_files_only_under_it() {
    use crate::delete::OsFileRemover;
    use dupesift_db::repo::NewFile;

    let db = dupesift_db::open_in_memory().expect("open db");
    for path in ["/lib/keep/a.mp4", "/lib/skip/b.mp4", "/lib/skip/deep/c.mp4"] {
        FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new(path),
                ..NewFile::default()
            })
            .expect("seed file");
    }
    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(OsFileRemover),
    );
    let new = DaemonSettings {
        scan_folders: vec!["/lib".to_owned()],
        exclude_rules: vec!["skip".to_owned()],
        ..DaemonSettings::default()
    };
    handler.remove_newly_excluded(&new);

    let mut removed: Vec<String> = handler
        .with_db(|db| {
            Ok(TaskQueueRepo::new(db.conn())
                .list_by_state(TaskState::Pending)?
                .into_iter()
                .filter_map(|t| {
                    t.payload
                        .as_deref()
                        .and_then(|b| ChangeTask::from_payload(b).ok())
                        .filter(|c| c.change == ChangeKind::Remove)
                        .map(|c| c.path.as_str().to_owned())
                })
                .collect())
        })
        .expect("read queue");
    removed.sort();
    assert_eq!(removed, vec!["/lib/skip/b.mp4", "/lib/skip/deep/c.mp4"]);
}

#[test]
fn hide_removed_folders_deletes_running_nonremove_under_removed_root() {
    use crate::delete::OsFileRemover;

    fn seed(repo: &TaskQueueRepo<'_>, path: &str, change: ChangeKind) -> i64 {
        let payload = ChangeTask {
            path: NormalizedPath::new(path),
            change,
            size_bytes: 0,
        }
        .to_payload()
        .expect("encode payload");
        repo.enqueue(&dupesift_db::repo::NewTask {
            kind: "scan".to_owned(),
            priority: 0,
            payload: Some(payload),
            enqueued_at: 0,
            size_bytes: 0,
        })
        .expect("enqueue")
    }

    let db = dupesift_db::open_in_memory().expect("open db");
    let (running_removed_id, running_kept_id) = {
        let repo = TaskQueueRepo::new(db.conn());
        let removed_id = seed(&repo, "/removed/run.mp4", ChangeKind::Upsert);
        let claimed = repo
            .dequeue_next("scan", 1)
            .expect("dequeue")
            .expect("a pending task to claim");
        assert_eq!(claimed.id, removed_id);
        assert_eq!(claimed.state, TaskState::Running);
        let kept_id = seed(&repo, "/kept/run.mp4", ChangeKind::Upsert);
        let claimed_kept = repo
            .dequeue_next("scan", 1)
            .expect("dequeue")
            .expect("a pending task to claim");
        assert_eq!(claimed_kept.id, kept_id);
        assert_eq!(claimed_kept.state, TaskState::Running);
        (removed_id, kept_id)
    };
    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(OsFileRemover),
    );

    let old = DaemonSettings {
        scan_folders: vec!["/removed".to_owned(), "/kept".to_owned()],
        ..Default::default()
    };
    let new = DaemonSettings {
        scan_folders: vec!["/kept".to_owned()],
        ..Default::default()
    };
    handler.hide_removed_folders(&old, &new);

    handler
        .with_db(|db| {
            let repo = TaskQueueRepo::new(db.conn());
            assert!(
                !repo.exists(running_removed_id)?,
                "the RUNNING decode under the removed root must be deleted",
            );
            assert!(
                repo.exists(running_kept_id)?,
                "the RUNNING decode under a kept root must survive",
            );
            Ok(())
        })
        .expect("read post-state");
}

#[test]
fn hide_removed_folders_batch_deletes_across_chunk_boundary() {
    use crate::delete::OsFileRemover;

    let mut db = dupesift_db::open_in_memory().expect("open db");
    let mut tasks: Vec<dupesift_db::repo::NewTask> = (0..1_005)
        .map(|i| dupesift_db::repo::NewTask {
            kind: "scan".to_owned(),
            priority: 0,
            payload: Some(
                ChangeTask {
                    path: NormalizedPath::new(format!("/removed/clip_{i}.mp4")),
                    change: ChangeKind::Upsert,
                    size_bytes: 0,
                }
                .to_payload()
                .expect("payload"),
            ),
            enqueued_at: 0,
            size_bytes: 0,
        })
        .collect();
    tasks.push(dupesift_db::repo::NewTask {
        kind: "scan".to_owned(),
        priority: 0,
        payload: Some(
            ChangeTask {
                path: NormalizedPath::new("/removed/keep_remove.mp4"),
                change: ChangeKind::Remove,
                size_bytes: 0,
            }
            .to_payload()
            .expect("payload"),
        ),
        enqueued_at: 0,
        size_bytes: 0,
    });
    tasks.push(dupesift_db::repo::NewTask {
        kind: "scan".to_owned(),
        priority: 0,
        payload: Some(
            ChangeTask {
                path: NormalizedPath::new("/kept/stay.mp4"),
                change: ChangeKind::Upsert,
                size_bytes: 0,
            }
            .to_payload()
            .expect("payload"),
        ),
        enqueued_at: 0,
        size_bytes: 0,
    });
    db.transaction(|conn| TaskQueueRepo::new(conn).enqueue_batch(&tasks))
        .expect("seed 1007 tasks");

    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(OsFileRemover),
    );
    let old = DaemonSettings {
        scan_folders: vec!["/removed".to_owned(), "/kept".to_owned()],
        ..Default::default()
    };
    let new = DaemonSettings {
        scan_folders: vec!["/kept".to_owned()],
        ..Default::default()
    };
    handler.hide_removed_folders(&old, &new);

    let remaining = handler
        .with_db(|db| TaskQueueRepo::new(db.conn()).list_by_state(TaskState::Pending))
        .expect("list remaining");
    assert_eq!(
        remaining.len(),
        2,
        "only the protected Remove and /kept Upsert survive"
    );
}

#[test]
fn hide_removed_folders_rolls_back_atomically_on_mid_delete_failure() {
    use crate::delete::OsFileRemover;
    use dupesift_db::repo::{NewFile, ScanStateEntry, ScanStateRepo};

    let db = dupesift_db::open_in_memory().expect("open db");
    let removed_root = NormalizedPath::new("/removed");
    let (pending_a, pending_b, running_id) = {
        FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new("/removed/indexed.mp4"),
                ..NewFile::default()
            })
            .expect("seed indexed file");
        ScanStateRepo::new(db.conn())
            .upsert(&ScanStateEntry {
                root_path: removed_root.clone(),
                last_scan_at: 1,
                cursor: None,
                files_seen: 1,
                bytes_seen: 100,
            })
            .expect("seed scan state");

        let queue = TaskQueueRepo::new(db.conn());
        let seed = |path: &str| {
            queue
                .enqueue(&dupesift_db::repo::NewTask {
                    kind: "scan".to_owned(),
                    priority: 0,
                    payload: Some(
                        ChangeTask {
                            path: NormalizedPath::new(path),
                            change: ChangeKind::Upsert,
                            size_bytes: 0,
                        }
                        .to_payload()
                        .expect("payload"),
                    ),
                    enqueued_at: 0,
                    size_bytes: 0,
                })
                .expect("enqueue")
        };
        let running = seed("/removed/running.mp4");
        let _ = queue.dequeue_next("scan", 1).expect("dq").expect("claimed");
        let p_a = seed("/removed/pending_a.mp4");
        let p_b = seed("/removed/pending_b.mp4");

        // Abort inside the batch DELETE when deleting pending_b.
        db.conn()
            .execute_batch(&format!(
                "CREATE TRIGGER abort_hide_delete BEFORE DELETE ON task_queue \
                 WHEN OLD.id = {p_b} \
                 BEGIN SELECT RAISE(ABORT, 'injected folder-remove delete failure'); END;"
            ))
            .expect("install abort trigger");
        (p_a, p_b, running)
    };

    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(OsFileRemover),
    );
    let old = DaemonSettings {
        scan_folders: vec!["/removed".to_owned(), "/kept".to_owned()],
        ..Default::default()
    };
    let new = DaemonSettings {
        scan_folders: vec!["/kept".to_owned()],
        ..Default::default()
    };
    handler.hide_removed_folders(&old, &new);

    handler
        .with_db(|db| {
            let queue = TaskQueueRepo::new(db.conn());
            assert!(queue.exists(pending_a)?, "pending_a must survive rollback");
            assert!(queue.exists(pending_b)?, "pending_b must survive rollback");
            assert!(
                queue.exists(running_id)?,
                "running task must survive rollback"
            );
            let pending = queue.list_by_state(TaskState::Pending)?;
            assert_eq!(
                pending.len(),
                2,
                "no Remove task may be committed when delete fails"
            );
            assert!(
                !ScanStateRepo::new(db.conn()).list_all()?.is_empty(),
                "scan_state for removed root must remain intact after rollback"
            );
            Ok(())
        })
        .expect("verify rollback");
}

#[test]
fn force_rescan_immediately_ungroups_and_invalidates_cached_artefacts() {
    use crate::delete::OsFileRemover;
    use dupesift_core::types::Blake3Hash;
    use dupesift_db::repo::{Fingerprint, FingerprintsRepo, NewFile, RegroupQueueRepo, TrustLevel};

    let dir = tempfile::tempdir().expect("tempdir");
    let path_a = dir.path().join("a.mp4");
    let path_b = dir.path().join("b.mp4");
    std::fs::write(&path_a, b"dummy-a").expect("write a");
    std::fs::write(&path_b, b"dummy-b").expect("write b");

    let db = dupesift_db::open_in_memory().expect("open db");
    let (id_a, id_b) = {
        let files = FilesRepo::new(db.conn());
        let id_a = files
            .insert(&NewFile {
                path: NormalizedPath::new(&path_a),
                size_bytes: 7,
                content_hash: Some(Blake3Hash::from_bytes([0xAA; 32])),
                ..Default::default()
            })
            .expect("insert a");
        let id_b = files
            .insert(&NewFile {
                path: NormalizedPath::new(&path_b),
                size_bytes: 7,
                content_hash: Some(Blake3Hash::from_bytes([0xAA; 32])),
                ..Default::default()
            })
            .expect("insert b");
        let fps = FingerprintsRepo::new(db.conn());
        for id in [id_a, id_b] {
            fps.upsert(&Fingerprint {
                file_id: id,
                tier1_global: vec![0x11],
                tier2_temporal: Some(vec![0x22]),
                format_version: 1,
                created_at: 0,
            })
            .expect("upsert fingerprint");
        }
        let groups = DuplicateGroupsRepo::new(db.conn());
        let gid = groups.create(TrustLevel::Exact, 0).expect("create group");
        groups.add_member(gid, id_a).expect("add a");
        groups.add_member(gid, id_b).expect("add b");
        (id_a, id_b)
    };

    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(OsFileRemover),
    );

    let dir_str = dir.path().to_str().expect("path to str").to_owned();
    handler.handle(Request::Action(Action::ForceRescan { path: dir_str }));

    handler
        .with_db(|db| {
            let groups = DuplicateGroupsRepo::new(db.conn());
            assert!(
                groups.list_all()?.is_empty(),
                "force-rescanned files must drop out of their duplicate \
                 groups the moment the rescan is requested",
            );
            let files = FilesRepo::new(db.conn());
            let fps = FingerprintsRepo::new(db.conn());
            for id in [id_a, id_b] {
                assert!(
                    files
                        .get(id)?
                        .expect("file row survives")
                        .content_hash
                        .is_none(),
                    "cached content hash must be invalidated — the EXACT \
                     rebuild is content_hash-driven and add-only, so a \
                     stale hash resurrects the group before re-indexing",
                );
                assert!(
                    fps.get_active_tier2(id)?.is_none(),
                    "the stale fingerprint row must be gone so the \
                     near/whole-file corpora exclude the file until it is \
                     re-verified",
                );
            }
            let regroup = RegroupQueueRepo::new(db.conn()).load()?;
            assert!(
                regroup.contains(&id_a) && regroup.contains(&id_b),
                "teardown must mark the regroup delta so the durable \
                 partial index drops the files' stale postings",
            );
            Ok(())
        })
        .expect("read post-state");
}

#[test]
fn rescan_preserves_excluded_files_and_publishes_folder_stats() {
    let dir = tempfile::tempdir().unwrap();
    let visible = dir.path().join("visible.mp4");
    let excluded = dir.path().join("excluded").join("hidden.mp4");
    std::fs::create_dir(excluded.parent().unwrap()).unwrap();
    std::fs::write(&visible, b"video").unwrap();
    std::fs::write(&excluded, b"excluded").unwrap();
    let db = dupesift_db::open_in_memory().unwrap();
    let mut settings = crate::settings::load(&db);
    settings.exclude_rules.push("excluded".into());
    crate::settings::save(&db, &settings).unwrap();
    FilesRepo::new(db.conn())
        .insert(&dupesift_db::repo::NewFile {
            path: NormalizedPath::new(&excluded),
            size_bytes: 8,
            ..Default::default()
        })
        .unwrap();
    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    );
    let path = dir.path().to_str().unwrap();
    assert!(
        matches!(handler.enqueue_rescan(path), Reply(Response::Action(result)) if result.accepted)
    );
    assert!(
        matches!(handler.folder_stats(), Reply(Response::FolderStats(stats))
        if stats.len() == 1 && stats[0].files_seen == 1 && stats[0].bytes_seen == 5)
    );
    handler
        .with_db(|db| {
            let tasks = TaskQueueRepo::new(db.conn()).list_by_state(TaskState::Pending)?;
            assert_eq!(tasks.len(), 1);
            let change = ChangeTask::from_payload(tasks[0].payload.as_ref().unwrap())?;
            assert_eq!(change.path, NormalizedPath::new(&visible));
            assert_eq!(change.change, ChangeKind::Upsert);
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        handler.enqueue_rescan(dir.path().join("missing").to_str().unwrap()),
        Reply(Response::Error(_))
    ));
}

#[test]
fn force_rescan_wires_remove_task_for_deleted_file() {
    use crate::delete::OsFileRemover;
    use dupesift_core::types::Blake3Hash;
    use dupesift_db::repo::{NewFile, TrustLevel};

    let dir = tempfile::tempdir().expect("tempdir");
    let path_a = dir.path().join("a.mp4");
    let path_b = dir.path().join("b.mp4");
    std::fs::write(&path_a, b"dummy-a").expect("write a");
    std::fs::write(&path_b, b"dummy-b").expect("write b");
    let norm_a = NormalizedPath::new(&path_a);
    let norm_b = NormalizedPath::new(&path_b);

    let db = dupesift_db::open_in_memory().expect("open db");
    {
        let files = FilesRepo::new(db.conn());
        let id_a = files
            .insert(&NewFile {
                path: norm_a.clone(),
                size_bytes: 7,
                content_hash: Some(Blake3Hash::from_bytes([0xAA; 32])),
                ..Default::default()
            })
            .expect("insert a");
        let id_b = files
            .insert(&NewFile {
                path: norm_b.clone(),
                size_bytes: 7,
                content_hash: Some(Blake3Hash::from_bytes([0xBB; 32])),
                ..Default::default()
            })
            .expect("insert b");
        let groups = DuplicateGroupsRepo::new(db.conn());
        let gid = groups.create(TrustLevel::Exact, 0).expect("create group");
        groups.add_member(gid, id_a).expect("add a");
        groups.add_member(gid, id_b).expect("add b");
    }

    std::fs::remove_file(&path_b).expect("remove b");

    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(OsFileRemover),
    );

    let dir_str = dir.path().to_str().expect("path to str").to_owned();
    handler.handle(Request::Action(Action::ForceRescan { path: dir_str }));

    let pending: Vec<(String, ChangeKind)> = handler
        .with_db(|db| {
            Ok(TaskQueueRepo::new(db.conn())
                .list_by_state(TaskState::Pending)?
                .into_iter()
                .filter_map(|t| {
                    t.payload
                        .as_deref()
                        .and_then(|raw| ChangeTask::from_payload(raw).ok())
                        .map(|c| (c.path.as_str().to_owned(), c.change))
                })
                .collect())
        })
        .expect("read task queue");

    let remove_tasks: Vec<_> = pending
        .iter()
        .filter(|(_, k)| *k == ChangeKind::Remove)
        .collect();
    assert_eq!(
        remove_tasks.len(),
        1,
        "exactly one Remove task must be enqueued for b.mp4: {pending:?}",
    );
    assert_eq!(
        remove_tasks[0].0,
        norm_b.as_str(),
        "Remove task must target b.mp4",
    );
}

#[test]
fn default_handler_has_no_autostart_command_wired() {
    use crate::delete::OsFileRemover;

    let db = dupesift_db::open_in_memory().expect("open db");
    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(OsFileRemover),
    );
    assert_eq!(
        handler.autostart_command, None,
        "the daemon's handler must not carry an autostart command by \
         default — only the binary's `main` may opt in, and it currently \
         deliberately does not (autostart ownership lives in the app)",
    );

    let settings = [
        SettingChange::RunOnBoot(true),
        SettingChange::CpuThrottle(dupesift_ipc::CpuThrottle::Eco),
    ];
    assert_eq!(
        handler.throttle_control.level(),
        dupesift_ipc::CpuThrottle::Balanced,
        "the live throttle starts at the active default",
    );
    let reply = handler.set_settings(&settings);
    match reply {
        Reply(Response::Settings { settings: echo, .. }) => {
            assert!(echo.run_on_boot, "the preference itself still persists");
        }
        Reply(Response::Error(err)) => {
            panic!("expected Response::Settings, got Error: {err:?}")
        }
        _ => panic!("expected a single Response::Settings reply"),
    }
    assert!(
        handler.throttle_control.settings_pending(),
        "SetSettings must queue a task-boundary update",
    );
    assert_eq!(
        handler.throttle_control.level(),
        dupesift_ipc::CpuThrottle::Balanced,
        "SetSettings must not mutate live controls before the task boundary",
    );
}

fn seed_audio_signal(db: &Database, file_id: FileId) {
    dupesift_db::repo::FingerprintSignalsRepo::new(db.conn())
        .upsert(&dupesift_db::repo::FingerprintSignals {
            file_id,
            edge_hash: 0,
            center_crop_phash: 0,
            audio_fingerprint: Some(b"AUD2".to_vec()),
        })
        .unwrap();
}

fn audio_signal_is_clear(db: &Database, file_id: FileId) -> dupesift_core::Result<bool> {
    Ok(dupesift_db::repo::FingerprintSignalsRepo::new(db.conn())
        .get(file_id)?
        .and_then(|signals| signals.audio_fingerprint)
        .is_none())
}

#[test]
fn clear_learned_embeddings_blocks_when_precise_active_and_cleans_groups_when_off() {
    let db = dupesift_db::open_in_memory().unwrap();
    let f1 = FilesRepo::new(db.conn())
        .insert(&dupesift_db::repo::NewFile {
            path: NormalizedPath::new("/lib/a.mp4"),
            size_bytes: 10,
            content_hash: Some(dupesift_core::types::Blake3Hash::from_bytes([1; 32])),
            ..Default::default()
        })
        .unwrap();
    let f2 = FilesRepo::new(db.conn())
        .insert(&dupesift_db::repo::NewFile {
            path: NormalizedPath::new("/lib/b.mp4"),
            size_bytes: 10,
            content_hash: Some(dupesift_core::types::Blake3Hash::from_bytes([2; 32])),
            ..Default::default()
        })
        .unwrap();
    dupesift_db::repo::LearnedEmbeddingsRepo::new(db.conn())
        .store_done(
            &dupesift_db::repo::LearnedEmbedding {
                file_id: f1,
                model_id: crate::precise::model::MODEL_ID.to_owned(),
                content_hash: Some(vec![1; 32]),
                sample_count: 1,
                dims: 512,
                scale: 1.0,
                blob: vec![0; 512],
                reused: 0,
                phashes: None,
            },
            dupesift_db::repo::SourceVersion {
                size_bytes: 10,
                mtime_ns: 0,
            },
            10,
        )
        .unwrap();
    seed_audio_signal(&db, f1);
    db.conn()
        .execute(
            "INSERT INTO duplicate_groups (trust_level, created_at, updated_at, origin) VALUES ('VERY_LIKELY', 10, 10, 'learned')",
            [],
        )
        .unwrap();
    let learned_gid = db.conn().last_insert_rowid();
    DuplicateGroupsRepo::new(db.conn())
        .add_member(learned_gid, f1)
        .unwrap();
    let phash_gid = DuplicateGroupsRepo::new(db.conn())
        .create(dupesift_db::repo::TrustLevel::Exact, 10)
        .unwrap();
    DuplicateGroupsRepo::new(db.conn())
        .add_member(phash_gid, f2)
        .unwrap();

    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    );
    handler.throttle_control.set_precise_scan(true);
    assert!(matches!(
        handler.handle(Request::Action(Action::ClearLearnedEmbeddings)),
        Reply(Response::Error(err)) if err.kind == IpcErrorKind::BadRequest
    ));

    handler.throttle_control.set_precise_scan(false);
    let rev_before = handler
        .with_db(|db| SystemMetadataRepo::new(db.conn()).groups_revision())
        .unwrap();
    assert!(matches!(
        handler.handle(Request::Action(Action::ClearLearnedEmbeddings)),
        Reply(Response::LearnedEmbeddingsCleared(1))
    ));
    handler
        .with_db(|db| {
            assert!(
                DuplicateGroupsRepo::new(db.conn())
                    .get(learned_gid)?
                    .is_none()
            );
            assert!(
                DuplicateGroupsRepo::new(db.conn())
                    .get(phash_gid)?
                    .is_some()
            );
            assert!(audio_signal_is_clear(db, f1)?);
            assert!(SystemMetadataRepo::new(db.conn()).groups_revision()? > rev_before);
            Ok(())
        })
        .unwrap();
}

#[test]
fn precise_pause_and_phase_compute_correctly() {
    let db = dupesift_db::open_in_memory().unwrap();
    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    );
    handler.throttle_control.set_precise_scan(true);
    handler.throttle_control.set_precise_pass_due(true);

    // Extracting while pending > 0 and not verifying.
    assert_eq!(
        handler.compute_precise_phase(dupesift_ipc::protocol::RunState::Running, false, 3, false),
        dupesift_ipc::PrecisePhase::Extracting
    );
    handler
        .throttle_control
        .set_precise_unavailable(Some("precise model is unavailable".into()));
    assert_eq!(
        handler.compute_precise_phase(dupesift_ipc::protocol::RunState::Running, false, 3, false),
        dupesift_ipc::PrecisePhase::Unavailable
    );
    handler.throttle_control.set_precise_unavailable(None);
    assert_eq!(
        handler.compute_precise_phase(dupesift_ipc::protocol::RunState::Running, false, 3, false),
        dupesift_ipc::PrecisePhase::Extracting
    );
    // Verifying when pass_due is true and pending == 0 (no idle gap).
    assert_eq!(
        handler.compute_precise_phase(dupesift_ipc::protocol::RunState::Running, false, 0, false),
        dupesift_ipc::PrecisePhase::Verifying
    );
    // Idle once pass_due is cleared, even if generic non-learned tasks are busy.
    handler.throttle_control.set_precise_pass_due(false);
    assert_eq!(
        handler.compute_precise_phase(dupesift_ipc::protocol::RunState::Running, false, 0, false),
        dupesift_ipc::PrecisePhase::Idle
    );
    // Active split-noref extraction reports Extracting even when DB precise_pending is 0 (e.g.
    // first-pass indexing of a brand-new file before its row is inserted).
    {
        let _guard = handler.throttle_control.enter_precise_extracting();
        assert!(handler.throttle_control.is_precise_extracting());
        assert_eq!(
            handler.compute_precise_phase(
                dupesift_ipc::protocol::RunState::Running,
                handler.throttle_control.is_precise_extracting(),
                0,
                false,
            ),
            dupesift_ipc::PrecisePhase::Extracting
        );
    }
    assert!(!handler.throttle_control.is_precise_extracting());
    // Precise pause flips precise_paused and sets precise_phase to Idle.
    assert!(matches!(
        handler.handle(Request::Action(Action::SetPrecisePaused { paused: true })),
        Reply(Response::PrecisePaused(true))
    ));
    assert!(handler.throttle_control.is_precise_paused());
    assert_eq!(
        handler.compute_precise_phase(dupesift_ipc::protocol::RunState::Running, false, 5, true),
        dupesift_ipc::PrecisePhase::Idle
    );
}

#[test]
fn precise_resume_requests_backfill_without_synchronous_queue_work() {
    let db = dupesift_db::open_in_memory().unwrap();
    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    );
    handler.throttle_control.set_precise_scan(true);
    handler.throttle_control.set_precise_paused(true);

    assert!(matches!(
        handler.handle(Request::Action(Action::SetPrecisePaused { paused: false })),
        Reply(Response::PrecisePaused(false))
    ));
    assert!(handler.throttle_control.take_learned_backfill_request());
    assert_eq!(
        handler
            .with_db(|db| TaskQueueRepo::new(db.conn()).count_pending_by_kind("scan"))
            .unwrap(),
        0
    );
}

#[test]
#[ignore = "manual 30k-file backfill wall/RSS/transaction measurement"]
#[allow(clippy::too_many_lines, clippy::cast_precision_loss)]
fn precise_resume_backfill_30k_measurement() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    const FILES: i64 = 30_000;
    let mut db = dupesift_db::open_in_memory().unwrap();
    db.transaction(|conn| {
        conn.execute(
            "INSERT INTO fingerprint_blobs(id,hash,data) VALUES(1,x'01',x'00')",
            [],
        )
        .unwrap();
        let mut file_stmt = conn
            .prepare(
                "INSERT INTO files(id,path,size_bytes,mtime_ns,duration_ms,first_seen_at,last_seen_at,path_key) \
                 VALUES(?1,?2,1,1,1000,1,1,?2)",
            )
            .unwrap();
        let mut ref_stmt = conn
            .prepare(
                "INSERT INTO fingerprint_refs(file_id,tier1_id,format_version,created_at) \
                 VALUES(?1,1,3,1)",
            )
            .unwrap();
        for id in 1..=FILES {
            file_stmt
                .execute(rusqlite::params![
                    id,
                    format!("/synthetic/backfill/{id:05}.mp4")
                ])
                .unwrap();
            ref_stmt.execute([id]).unwrap();
        }
        Ok(())
    })
    .unwrap();

    let shared = Arc::new(Mutex::new(db));
    let handler = DaemonRequestHandler::new(
        Arc::clone(&shared),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    );
    handler.throttle_control.set_precise_scan(true);
    handler.throttle_control.set_precise_paused(true);
    let metrics = crate::metrics::MetricsCollector::new();
    let rss_before = metrics.sample().rss_bytes;
    let stop = Arc::new(AtomicBool::new(false));
    let peak = Arc::new(AtomicU64::new(rss_before));
    let monitor_stop = Arc::clone(&stop);
    let monitor_peak = Arc::clone(&peak);
    let monitor = std::thread::spawn(move || {
        let metrics = crate::metrics::MetricsCollector::new();
        while !monitor_stop.load(Ordering::Acquire) {
            monitor_peak.fetch_max(metrics.sample().rss_bytes, Ordering::AcqRel);
            std::thread::sleep(Duration::from_millis(1));
        }
        monitor_peak.fetch_max(metrics.sample().rss_bytes, Ordering::AcqRel);
    });

    let started = Instant::now();
    let reply = handler.handle(Request::Action(Action::SetPrecisePaused { paused: false }));
    let elapsed = started.elapsed();

    assert!(matches!(reply, Reply(Response::PrecisePaused(false))));
    let queued_immediate = TaskQueueRepo::new(
        shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .conn(),
    )
    .count_pending_by_kind("scan")
    .unwrap();
    let feed_started = Instant::now();
    let fed = crate::watcher::BackfillFeeder::default()
        .feed_due(
            &mut shared
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            "scan",
            1,
            &handler.throttle_control,
            crate::AnalysisRequirements::default(),
            true,
        )
        .unwrap();
    let feed_elapsed = feed_started.elapsed();
    stop.store(true, Ordering::Release);
    monitor.join().unwrap();
    let queued_after_feed = TaskQueueRepo::new(
        shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .conn(),
    )
    .count_pending_by_kind("scan")
    .unwrap();
    let peak_delta = peak.load(Ordering::Acquire).saturating_sub(rss_before);
    eprintln!(
        "BACKFILL_30K rpc_wall_ms={} peak_rss_delta_mib={:.2} queued_immediate={} rpc_write_transactions={} feed_wall_ms={} fed={} queued_after_feed={} feed_write_transactions=1",
        elapsed.as_millis(),
        peak_delta as f64 / 1024.0 / 1024.0,
        queued_immediate,
        queued_immediate,
        feed_elapsed.as_millis(),
        fed.learned_queued,
        queued_after_feed
    );
}

#[test]
fn log_level_persists_across_db_reopen_and_preserves_operator_directives() {
    use dupesift_ipc::LogLevel;
    use tracing_subscriber::prelude::*;

    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("loglevel.db");
    let db = dupesift_db::open_file(&db_path).expect("open db");

    let (layer, control) = crate::logctl::LogControl::new(crate::logctl::ParsedEnvFilter::parse(
        Some("info,dupesift_matcher=warn"),
    ));
    let control = Arc::new(control);
    let subscriber = tracing_subscriber::registry().with(layer);

    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    )
    .with_log_control(Arc::clone(&control));

    dupesift_core::tracing_init::with_test_subscriber(subscriber, || {
        let desired = vec![SettingChange::LogLevel(Some(LogLevel::Debug))];
        let reply = handler.handle(Request::Action(Action::SetSettings(desired)));
        match reply {
            Reply(Response::Settings {
                settings,
                log_filter,
            }) => {
                assert_eq!(settings.log_level, Some(LogLevel::Debug));
                assert_eq!(log_filter.default_level, LogLevel::Debug.into());
                assert_eq!(log_filter.env_default_level, Some(LogLevel::Info.into()));
                assert!(log_filter.has_operator_directives);
            }
            Reply(other) => panic!("expected Response::Settings, got {other:?}"),
        }
        assert!(tracing::enabled!(target: "general_mod", tracing::Level::DEBUG));
        assert!(!tracing::enabled!(target: "dupesift_matcher", tracing::Level::INFO));

        let action_reply = handler.handle(Request::Action(Action::SetSettings(vec![
            SettingChange::LogLevel(Some(LogLevel::Warn)),
        ])));
        match action_reply {
            Reply(Response::Settings { settings, .. }) => {
                assert_eq!(settings.log_level, Some(LogLevel::Warn));
            }
            Reply(other) => panic!("expected ActionResult, got {other:?}"),
        }
        assert_eq!(control.status().default_level, LogLevel::Warn.into());
        assert!(!tracing::enabled!(target: "general_mod", tracing::Level::INFO));
    });

    drop(handler);

    // Reopen DB from disk and verify saved log_level survives and overrides RUST_LOG default.
    let reopened = dupesift_db::open_file(&db_path).expect("reopen db");
    let loaded = crate::settings::load(&reopened);
    assert_eq!(loaded.log_level, Some(LogLevel::Warn));

    let (layer2, control2) = crate::logctl::LogControl::new(crate::logctl::ParsedEnvFilter::parse(
        Some("info,dupesift_daemon=trace"),
    ));
    let subscriber2 = tracing_subscriber::registry().with(layer2);
    dupesift_core::tracing_init::with_test_subscriber(subscriber2, || {
        control2
            .apply_saved_level(loaded.log_level)
            .expect("apply saved level after restart");
        assert_eq!(control2.status().default_level, LogLevel::Warn.into());
        assert!(!tracing::enabled!(target: "general_mod", tracing::Level::INFO));
        assert!(tracing::enabled!(target: "general_mod", tracing::Level::WARN));
        assert!(tracing::enabled!(target: "dupesift_daemon", tracing::Level::TRACE));
    });
}

#[test]
fn log_level_save_failure_leaves_runtime_filter_unchanged() {
    use dupesift_ipc::LogLevel;
    use tracing_subscriber::prelude::*;

    let db = dupesift_db::open_in_memory().expect("open db");
    let (layer, control) =
        crate::logctl::LogControl::new(crate::logctl::ParsedEnvFilter::parse(Some("info")));
    let control = Arc::new(control);
    let subscriber = tracing_subscriber::registry().with(layer);

    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    )
    .with_log_control(Arc::clone(&control));

    dupesift_core::tracing_init::with_test_subscriber(subscriber, || {
        let invalid = vec![
            SettingChange::AddFolders(vec!["relative/not-allowed".into()]),
            SettingChange::LogLevel(Some(LogLevel::Trace)),
        ];
        let reply = handler.handle(Request::Action(Action::SetSettings(invalid)));
        assert!(matches!(reply, Reply(Response::Error(_))));
        assert_eq!(control.status().default_level, LogLevel::Info.into());
        assert!(!tracing::enabled!(target: "general_mod", tracing::Level::DEBUG));
        let Reply(Response::Settings { settings, .. }) = handler.handle(Request::GetSettings)
        else {
            panic!("expected GetSettings");
        };
        assert_eq!(settings.log_level, None);
    });
}

#[test]
fn log_level_reload_failure_rolls_back_persisted_settings() {
    use dupesift_ipc::LogLevel;

    let db = dupesift_db::open_in_memory().expect("open db");
    let (layer, control) =
        crate::logctl::LogControl::new(crate::logctl::ParsedEnvFilter::parse(Some("info")));
    // Dropping the layer forces reload() to return Err deterministically.
    drop(layer);
    let control = Arc::new(control);

    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    )
    .with_log_control(Arc::clone(&control));

    let next = vec![SettingChange::LogLevel(Some(LogLevel::Debug))];
    let reply = handler.handle(Request::Action(Action::SetSettings(next)));
    assert!(matches!(reply, Reply(Response::Error(_))));
    let Reply(Response::Settings { settings, .. }) = handler.handle(Request::GetSettings) else {
        panic!("expected GetSettings");
    };
    assert_eq!(
        settings.log_level, None,
        "failed reload must roll back persisted settings"
    );
}

#[test]
fn consecutive_settings_updates_preserve_latest_log_level() {
    use dupesift_ipc::LogLevel;
    use tracing_subscriber::prelude::*;

    let db = dupesift_db::open_in_memory().expect("open db");
    let (layer, control) =
        crate::logctl::LogControl::new(crate::logctl::ParsedEnvFilter::parse(None));
    let control = Arc::new(control);
    let subscriber = tracing_subscriber::registry().with(layer);

    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    )
    .with_log_control(Arc::clone(&control));

    dupesift_core::tracing_init::with_test_subscriber(subscriber, || {
        for level in [LogLevel::Debug, LogLevel::Error, LogLevel::Warn] {
            let reply = handler.handle(Request::Action(Action::SetSettings(vec![
                SettingChange::LogLevel(Some(level)),
            ])));
            assert!(matches!(reply, Reply(Response::Settings { .. })));
        }
        let Reply(Response::Settings {
            settings,
            log_filter,
        }) = handler.handle(Request::GetSettings)
        else {
            panic!("expected GetSettings");
        };
        assert_eq!(settings.log_level, Some(LogLevel::Warn));
        assert_eq!(log_filter.default_level, LogLevel::Warn.into());
        assert!(!tracing::enabled!(target: "general_mod", tracing::Level::INFO));
        assert!(tracing::enabled!(target: "general_mod", tracing::Level::WARN));
    });
}

#[test]
fn concurrent_settings_writes_keep_runtime_equal_to_saved_level() {
    use dupesift_ipc::LogLevel;
    use std::time::Duration;
    use tracing_subscriber::prelude::*;
    let db = dupesift_db::open_in_memory().unwrap();
    let (layer, control) =
        crate::logctl::LogControl::new(crate::logctl::ParsedEnvFilter::parse(None));
    let _subscriber = tracing_subscriber::registry().with(layer);
    let control = Arc::new(control);
    let handler = Arc::new(
        DaemonRequestHandler::new(
            Arc::new(Mutex::new(db)),
            ShutdownToken::new(),
            "scan".into(),
            Arc::new(crate::delete::OsFileRemover),
        )
        .with_log_control(Arc::clone(&control)),
    );
    let (saved_tx, saved_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let count = std::sync::atomic::AtomicUsize::new(0);
    *handler.settings_after_save.lock().unwrap() = Some(Arc::new(move || {
        let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        saved_tx.send(n).unwrap();
        if n == 0 {
            release_rx.lock().unwrap().recv().unwrap();
        }
    }));
    std::thread::scope(|scope| {
        let first =
            scope.spawn(|| handler.set_settings(&[SettingChange::LogLevel(Some(LogLevel::Debug))]));
        assert_eq!(saved_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 0);
        let second =
            scope.spawn(|| handler.set_settings(&[SettingChange::LogLevel(Some(LogLevel::Trace))]));
        // Without serialization the second save completes while the first reload is held.
        let _ = saved_rx.recv_timeout(Duration::from_millis(100));
        release_tx.send(()).unwrap();
        assert!(matches!(
            first.join().unwrap(),
            Reply(Response::Settings { .. })
        ));
        assert!(matches!(
            second.join().unwrap(),
            Reply(Response::Settings { .. })
        ));
    });
    let Reply(Response::Settings {
        settings,
        log_filter,
    }) = handler.get_settings()
    else {
        panic!("settings");
    };
    assert_eq!(settings.log_level, Some(LogLevel::Trace));
    assert_eq!(log_filter.default_level, LogLevel::Trace.into());
}

#[test]
fn serialized_settings_save_honors_the_reset_barrier() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("library");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("clip.mp4"), b"synthetic").unwrap();
    let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
    let handler = Arc::new(DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".into(),
        Arc::new(crate::delete::OsFileRemover),
    ));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let with_folder = vec![SettingChange::AddFolders(vec![
        folder.to_string_lossy().into_owned(),
    ])];

    // A save that arrives during a reset is rejected exactly like the in-process action path.
    let reset = handler.throttle_control.work_barrier.begin_reset().unwrap();
    let Reply(in_process) =
        handler.handle(Request::Action(Action::SetSettings(with_folder.clone())));
    let Reply(serialized) = runtime.block_on(handler.set_settings_serialized(with_folder.clone()));
    drop(reset);
    assert!(
        matches!(&serialized, Response::Action(result)
            if !result.accepted && result.code.as_deref() == Some("RESET_IN_PROGRESS")),
        "{serialized:?}"
    );
    assert_eq!(
        dupesift_core::encode(&serialized).unwrap(),
        dupesift_core::encode(&in_process).unwrap()
    );
    assert!(
        crate::settings::load(&db.lock().unwrap())
            .scan_folders
            .is_empty()
    );

    // A reset that starts while a save is in flight waits for it, so nothing the save
    // queued (folders, scan tasks) survives the reset.
    let (saved_tx, saved_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);
    *handler.settings_after_save.lock().unwrap() = Some(Arc::new(move || {
        saved_tx.send(()).unwrap();
        release_rx.lock().unwrap().recv().unwrap();
    }));
    let save = runtime.spawn({
        let handler = Arc::clone(&handler);
        let settings = with_folder.clone();
        async move { handler.set_settings_serialized(settings).await }
    });
    saved_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let reset_handler = Arc::clone(&handler);
    let reset_thread = std::thread::spawn(move || {
        done_tx
            .send(reset_handler.reset_all_with_timeout(Duration::from_secs(5)))
            .unwrap();
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    while !handler.throttle_control.work_barrier.is_closing() {
        assert!(
            Instant::now() < deadline,
            "reset never closed the work barrier"
        );
        std::thread::yield_now();
    }
    let early = done_rx.recv_timeout(Duration::from_millis(100));
    let reset_waited = early.is_err();
    release_tx.send(()).unwrap();
    let saved = runtime.block_on(save).unwrap();
    let reset_reply = match early {
        Ok(reply) => reply,
        Err(_) => done_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
    };
    reset_thread.join().unwrap();
    *handler.settings_after_save.lock().unwrap() = None;
    assert!(
        reset_waited,
        "reset must wait for the in-flight serialized save"
    );
    assert!(matches!(saved, Reply(Response::Settings { .. })));
    assert!(matches!(reset_reply, Reply(Response::Action(result)) if result.accepted));
    let db = db.lock().unwrap();
    assert!(crate::settings::load(&db).scan_folders.is_empty());
    assert!(
        TaskQueueRepo::new(db.conn())
            .list_by_state(TaskState::Pending)
            .unwrap()
            .is_empty(),
        "scan tasks queued by the save must not survive the reset"
    );
}

fn insert_real_temp_file(
    db: &Database,
    dir: &std::path::Path,
    name: &str,
    bytes: &[u8],
    content_hash: Option<dupesift_core::types::Blake3Hash>,
) -> (FileId, std::path::PathBuf) {
    use dupesift_db::repo::NewFile;

    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write temp video fixture");
    let meta = std::fs::metadata(&path).expect("stat temp video fixture");
    let id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(&path),
            size_bytes: i64::try_from(meta.len()).expect("size fits i64"),
            mtime_ns: fs_mtime_ns(&meta).expect("mtime"),
            content_hash,
            first_seen_at: 100,
            last_seen_at: 100,
            ..NewFile::default()
        })
        .expect("insert file");
    (id, path)
}

fn synthetic_scenes(seed: u64, count: usize) -> Vec<dupesift_fingerprint::tier2::SceneHash> {
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) | 1
    };
    (0..count)
        .map(|i| dupesift_fingerprint::tier2::SceneHash {
            timestamp_ms: i as u64 * 1000,
            phash: next(),
        })
        .collect()
}

fn encode_fp(
    global_phash: u64,
    scenes: Vec<dupesift_fingerprint::tier2::SceneHash>,
) -> (Vec<u8>, Vec<u8>) {
    let t1 = dupesift_fingerprint::format::encode_tier1_with_crops(
        &dupesift_fingerprint::tier1::Tier1Fingerprint {
            global_phash,
            duration_ms: scenes.last().map_or(0, |scene| scene.timestamp_ms),
            codec: dupesift_core::types::Codec::H264,
            gop: dupesift_fingerprint::tier1::GopSignature::from_durations(&[]),
        },
        None,
    )
    .expect("encode tier1");
    let t2 = dupesift_fingerprint::format::encode_tier2(
        &dupesift_fingerprint::tier2::Tier2Fingerprint { scenes },
    )
    .expect("encode tier2");
    (t1, t2)
}

#[test]
fn thumbnail_etag_and_cache_follow_timestamp_purpose_and_source_revision() {
    let dir = tempfile::tempdir().unwrap();
    let db = dupesift_db::open_in_memory().unwrap();
    let (id, path) = insert_real_temp_file(&db, dir.path(), "frames.mp4", b"fixture", None);
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    let provider = crate::thumbnails::ThumbnailProvider::new(dir.path().join("cache"), None)
        .with_test_decode_hook(move || {
            Ok(vec![
                u8::try_from(count.fetch_add(1, Ordering::SeqCst)).unwrap(),
            ])
        });
    let handler = DaemonRequestHandler::new(
        Arc::new(Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    )
    .with_thumbnails(Arc::new(provider));
    let ThumbnailBinaryOutcome::Ok { etag, bytes } = handler
        .thumbnail_binary_cancellable(id.0, Some(0), None, None, None)
        .unwrap()
    else {
        panic!("expected evidence image");
    };
    assert_eq!(bytes, vec![0]);
    assert!(
        matches!(
            handler
                .thumbnail_binary_cancellable(
                    id.0,
                    Some(0),
                    Some("stale-revision"),
                    Some(&etag),
                    None
                )
                .unwrap(),
            ThumbnailBinaryOutcome::NotFound
        ),
        "a stale evidence URL must never produce a newer image or 304"
    );
    assert!(matches!(
        handler
            .thumbnail_binary_cancellable(id.0, Some(0), None, Some(&etag), None)
            .unwrap(),
        ThumbnailBinaryOutcome::NotModified
    ));
    assert!(matches!(
        handler
            .thumbnail_binary_cancellable(id.0, Some(0), None, None, None)
            .unwrap(),
        ThumbnailBinaryOutcome::Ok { .. }
    ));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a repeat request for the same frame reuses the cached image"
    );
    for timestamp in [None, Some(7000)] {
        let ThumbnailBinaryOutcome::Ok { etag: other, .. } = handler
            .thumbnail_binary_cancellable(id.0, timestamp, None, Some(&etag), None)
            .unwrap()
        else {
            panic!("another timestamp or purpose must not return 304");
        };
        assert_ne!(other, etag);
    }
    std::fs::write(path, b"changed source length").unwrap();
    assert!(matches!(
        handler
            .thumbnail_binary_cancellable(id.0, Some(0), None, Some(&etag), None)
            .unwrap(),
        ThumbnailBinaryOutcome::NotFound
    ));
    assert!(matches!(
        handler
            .thumbnail_binary_cancellable(id.0, Some(0), None, None, None)
            .unwrap(),
        ThumbnailBinaryOutcome::NotFound
    ));
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Keep fixture setup and its before/after read-only assertions together."
)]
fn comparison_evidence_returns_actual_partial_matched_scene_not_span_start() {
    use dupesift_db::repo::{Fingerprint, PartialEdgeSpan, SimilarityEdge};
    use dupesift_ipc::ComparisonEvidenceKind;

    let dir = tempfile::tempdir().expect("tempdir");
    let db = dupesift_db::open_in_memory().expect("open db");
    crate::settings::save(&db, &DaemonSettings::default()).expect("save settings");

    let (source_id, _) =
        insert_real_temp_file(&db, dir.path(), "source.mp4", b"source-bytes", None);
    let (clip_id, _) = insert_real_temp_file(&db, dir.path(), "clip.mp4", b"clip-bytes", None);

    let source_scenes = synthetic_scenes(0x1010_2020, 30);
    let mut clip_scenes = synthetic_scenes(0x9999_0001, 2); // 0ms, 1000ms unrelated
    for (i, s) in source_scenes[7..22].iter().enumerate() {
        clip_scenes.push(dupesift_fingerprint::tier2::SceneHash {
            timestamp_ms: (i as u64 + 2) * 1000,
            phash: s.phash ^ 0b11,
        });
    }
    let (src_t1, src_partial) = encode_fp(0x1111_2222_3333_4444, source_scenes);
    let (clip_t1, clip_partial) = encode_fp(0x5555_6666_7777_8888, clip_scenes);
    let fp_repo = FingerprintsRepo::new(db.conn());
    fp_repo
        .upsert(&Fingerprint {
            file_id: source_id,
            tier1_global: src_t1,
            tier2_temporal: None,
            format_version: u32::from(dupesift_fingerprint::format::FORMAT_VERSION),
            created_at: 100,
        })
        .expect("upsert src fp");
    fp_repo
        .set_partial(source_id, &src_partial)
        .expect("set src partial");
    fp_repo
        .upsert(&Fingerprint {
            file_id: clip_id,
            tier1_global: clip_t1,
            tier2_temporal: None,
            format_version: u32::from(dupesift_fingerprint::format::FORMAT_VERSION),
            created_at: 100,
        })
        .expect("upsert clip fp");
    fp_repo
        .set_partial(clip_id, &clip_partial)
        .expect("set clip partial");

    let groups = DuplicateGroupsRepo::new(db.conn());
    let gid = groups.create(DbTrust::Possible, 100).expect("create group");
    groups.add_member(gid, source_id).expect("add source");
    groups.add_member(gid, clip_id).expect("add clip");
    // Deliberately persist misleading span start endpoints (0 / 0) to prove comparison_evidence
    // does NOT blindly trust span start timestamps and instead uses actual verified SceneHash pairs.
    SimilarityEdgesRepo::new(db.conn())
        .insert(&SimilarityEdge {
            group_id: gid,
            file_a: source_id,
            file_b: clip_id,
            score_x1000: 800,
            partial_span: Some(PartialEdgeSpan {
                clip_start_ms: 0,
                clip_end_ms: 16_000,
                source_start_ms: 0,
                source_end_ms: 21_000,
                matched_scenes: 15,
                clip_scenes: 17,
            }),
            intro_outro: false,
        })
        .expect("insert partial edge");

    let snapshot = |db: &Database| {
        let groups = DuplicateGroupsRepo::new(db.conn())
            .list_all_with_members()
            .unwrap();
        let edges = SimilarityEdgesRepo::new(db.conn())
            .list_for_group(gid)
            .unwrap();
        format!("{groups:?}\n{edges:?}").into_bytes()
    };
    let before = snapshot(&db);
    let db = Arc::new(Mutex::new(db));
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    );

    let Reply(Response::ComparisonEvidence(Some(pair))) =
        handler.handle(Request::ComparisonEvidence {
            left_file_id: clip_id.0,
            right_file_id: source_id.0,
        })
    else {
        panic!("expected Some(ComparisonFramePair) for verified partial clip");
    };
    assert_eq!(pair.left.file_id, clip_id.0);
    assert_eq!(pair.left.timestamp_ms, 2000);
    assert_eq!(pair.right.file_id, source_id.0);
    assert_eq!(pair.right.timestamp_ms, 7000);
    assert_eq!(pair.kind, ComparisonEvidenceKind::SceneMatch);
    assert!(!pair.left.thumbnail_revision.is_empty());
    assert!(!pair.right.thumbnail_revision.is_empty());
    assert!(!pair.segments.is_empty());
    assert_eq!(pair.segments[0].left_start_ms, 2000);
    assert_eq!(pair.segments[0].right_start_ms, 7000);
    assert_eq!(
        pair.summary.picture_source,
        dupesift_ipc::PictureMatchSource::Phash
    );
    assert_eq!(
        pair.summary.audio_status,
        dupesift_ipc::AudioMatchStatus::Unavailable
    );
    assert_eq!(
        pair.summary.continuity,
        dupesift_ipc::AlignmentContinuity::Continuous
    );
    assert!(!pair.summary.static_background_caution);
    assert!(pair.differing_scenes.is_empty());

    let Reply(Response::ComparisonEvidence(Some(swapped))) =
        handler.handle(Request::ComparisonEvidence {
            left_file_id: source_id.0,
            right_file_id: clip_id.0,
        })
    else {
        panic!("expected swapped Some(ComparisonFramePair)");
    };
    assert_eq!(swapped.left.file_id, source_id.0);
    assert_eq!(swapped.left.timestamp_ms, 7000);
    assert_eq!(swapped.right.file_id, clip_id.0);
    assert_eq!(swapped.right.timestamp_ms, 2000);
    assert_eq!(
        before,
        snapshot(&db.lock().unwrap()),
        "evidence must leave groups and edges byte-identical"
    );
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Exercise related evidence gates against one eligible fixture without duplicating setup."
)]
fn comparison_evidence_supports_whole_and_near_and_rejects_invalid_cases() {
    use dupesift_core::types::Blake3Hash;
    use dupesift_db::repo::{Fingerprint, SimilarityEdge};

    let dir = tempfile::tempdir().expect("tempdir");
    let db = dupesift_db::open_in_memory().expect("open db");
    crate::settings::save(&db, &DaemonSettings::default()).expect("save settings");

    // Near pair (A, B) and transitive-only partner C (A-B and B-C direct, A-C transitive only).
    let (a_id, _) = insert_real_temp_file(&db, dir.path(), "near_a.mp4", b"near-a", None);
    let (b_id, _) = insert_real_temp_file(&db, dir.path(), "near_b.mp4", b"near-b", None);
    let (c_id, _) = insert_real_temp_file(&db, dir.path(), "near_c.mp4", b"near-c", None);

    let scenes_a = synthetic_scenes(0xAAAA_1111, 10);
    let mut scenes_b = scenes_a.clone();
    // Outer 20% match (0,1,8,9), body index 2 mismatches by distance 7, body indices 3..7 match shifted +1000ms.
    scenes_b[2].phash = scenes_a[2].phash ^ 0x7f;
    for s in scenes_b.iter_mut().take(7).skip(3) {
        s.timestamp_ms += 1000;
        s.phash ^= 0b11;
    }
    let scenes_c = scenes_b.clone();

    let fp_repo = FingerprintsRepo::new(db.conn());
    for (fid, gph, sc) in [
        (a_id, 0x0F0F_0F0F_0F0F_0F0Fu64, scenes_a.clone()),
        (b_id, 0x0F0F_0F0F_0F0F_0F0Eu64, scenes_b.clone()),
        (c_id, 0x0F0F_0F0F_0F0F_0F0Cu64, scenes_c),
    ] {
        let (t1, t2) = encode_fp(gph, sc);
        fp_repo
            .upsert(&Fingerprint {
                file_id: fid,
                tier1_global: t1,
                tier2_temporal: Some(t2),
                format_version: u32::from(dupesift_fingerprint::format::FORMAT_VERSION),
                created_at: 100,
            })
            .expect("upsert near fp");
    }

    let groups = DuplicateGroupsRepo::new(db.conn());
    let near_gid = groups.create(DbTrust::VeryLikely, 100).expect("near group");
    for id in [a_id, b_id, c_id] {
        groups.add_member(near_gid, id).expect("add near member");
    }
    let edges = SimilarityEdgesRepo::new(db.conn());
    edges
        .insert(&SimilarityEdge {
            group_id: near_gid,
            file_a: a_id,
            file_b: b_id,
            score_x1000: 980,
            partial_span: None,
            intro_outro: false,
        })
        .expect("insert a-b");
    edges
        .insert(&SimilarityEdge {
            group_id: near_gid,
            file_a: b_id,
            file_b: c_id,
            score_x1000: 980,
            partial_span: None,
            intro_outro: false,
        })
        .expect("insert b-c");

    // Exact pair: must return None (content-hash evidence, not scene match).
    let same_hash = Blake3Hash::from_bytes([0xAB; 32]);
    let (ex1, _) = insert_real_temp_file(&db, dir.path(), "ex1.mp4", b"same", Some(same_hash));
    let (ex2, _) = insert_real_temp_file(&db, dir.path(), "ex2.mp4", b"same", Some(same_hash));
    let ex_gid = groups.create(DbTrust::Exact, 100).expect("exact group");
    groups.add_member(ex_gid, ex1).expect("add ex1");
    groups.add_member(ex_gid, ex2).expect("add ex2");

    // Whole-file pair (non_transitive = 1).
    let (w1, w1_path) = insert_real_temp_file(&db, dir.path(), "w1.mp4", b"whole-1", None);
    let (w2, _) = insert_real_temp_file(&db, dir.path(), "w2.mp4", b"whole-2", None);
    let w_scenes_1 = synthetic_scenes(0x7777_8888, 30);
    let mut w_scenes_2: Vec<_> = w_scenes_1
        .iter()
        .map(|s| dupesift_fingerprint::tier2::SceneHash {
            timestamp_ms: s.timestamp_ms + 3000,
            phash: s.phash ^ 0b101,
        })
        .collect();
    w_scenes_2[0].phash = w_scenes_1[0].phash ^ 0x7f; // distance 7 -> excluded
    let (wt1, wt2) = encode_fp(0x1234, w_scenes_1);
    let (wt1_2, wt2_2) = encode_fp(0x5678, w_scenes_2);
    fp_repo
        .upsert(&Fingerprint {
            file_id: w1,
            tier1_global: wt1,
            tier2_temporal: Some(wt2),
            format_version: u32::from(dupesift_fingerprint::format::FORMAT_VERSION),
            created_at: 100,
        })
        .expect("w1 fp");
    fp_repo
        .upsert(&Fingerprint {
            file_id: w2,
            tier1_global: wt1_2,
            tier2_temporal: Some(wt2_2),
            format_version: u32::from(dupesift_fingerprint::format::FORMAT_VERSION),
            created_at: 100,
        })
        .expect("w2 fp");
    let whole_gid = groups
        .create_non_transitive(DbTrust::VeryLikely, 100)
        .expect("whole group");
    groups.add_member(whole_gid, w1).expect("add w1");
    groups.add_member(whole_gid, w2).expect("add w2");
    edges
        .insert(&SimilarityEdge {
            group_id: whole_gid,
            file_a: w1,
            file_b: w2,
            score_x1000: 900,
            partial_span: None,
            intro_outro: false,
        })
        .expect("insert whole edge");

    // Learned-only evidence comes from the saved alignment.
    let (l1, _) = insert_real_temp_file(&db, dir.path(), "l1.mp4", b"learned-1", None);
    let (l2, _) = insert_real_temp_file(&db, dir.path(), "l2.mp4", b"learned-2", None);
    db.conn()
        .execute(
            "INSERT INTO duplicate_groups (trust_level, created_at, updated_at, origin) VALUES ('VERY_LIKELY', 100, 100, 'learned')",
            [],
        )
        .expect("insert learned group");
    let learned_gid = db.conn().last_insert_rowid();
    for (target, source) in [(l1, a_id), (l2, b_id)] {
        let mut fingerprint = fp_repo.get(source).unwrap().unwrap();
        fingerprint.file_id = target;
        fp_repo.upsert(&fingerprint).unwrap();
    }
    groups.add_member(learned_gid, l1).expect("add l1");
    groups.add_member(learned_gid, l2).expect("add l2");
    edges
        .insert(&SimilarityEdge {
            group_id: learned_gid,
            file_a: l1,
            file_b: l2,
            score_x1000: 900,
            partial_span: None,
            intro_outro: false,
        })
        .expect("insert learned edge");
    db.conn().execute("INSERT INTO learned_relations(file_a,file_b,version,matched,clip_file,clip_start_ms,clip_end_ms,source_start_ms,source_end_ms,matched_scenes,clip_scenes,created_at) VALUES(?1,?2,'test',1,?2,50,500,200,650,4,5,1)", [l1.0,l2.0]).unwrap();

    let db = Arc::new(Mutex::new(db));
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    );

    // Direct near pair returns body scene 3000ms <-> 4000ms (excluding intro/outro & dist-7).
    let Reply(Response::ComparisonEvidence(Some(near_pair))) =
        handler.handle(Request::ComparisonEvidence {
            left_file_id: a_id.0,
            right_file_id: b_id.0,
        })
    else {
        panic!("expected Some for direct near pair");
    };
    assert_eq!(near_pair.left.timestamp_ms, 3000);
    assert_eq!(near_pair.right.timestamp_ms, 4000);
    let (compute_tx, compute_rx) = std::sync::mpsc::channel();
    *handler.evidence_after_read.lock().unwrap() = Some(Arc::new(move |cancel| {
        compute_tx.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !cancel.load(std::sync::atomic::Ordering::Acquire)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }));
    let cancel = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let compute =
            scope.spawn(|| handler.comparison_evidence_cancellable(a_id.0, b_id.0, &cancel));
        compute_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let reset = handler.throttle_control.work_barrier.begin_reset().unwrap();
        let drained = reset.wait_drained(std::time::Duration::from_millis(100));
        cancel.store(true, std::sync::atomic::Ordering::Release);
        assert!(matches!(
            compute.join().unwrap(),
            Reply(Response::ComparisonEvidence(None))
        ));
        drop(reset);
        assert!(
            drained,
            "evidence compute must release its DB work lease before starting"
        );
    });
    *handler.evidence_after_read.lock().unwrap() = None;
    assert!(matches!(
        handler.handle(Request::ComparisonEvidence {
            left_file_id: a_id.0,
            right_file_id: a_id.0
        }),
        Reply(Response::ComparisonEvidence(None))
    ));
    db.lock()
        .unwrap()
        .conn()
        .execute("UPDATE files SET deleted_at = 101 WHERE id = ?1", [b_id.0])
        .unwrap();
    assert!(matches!(
        handler.handle(Request::ComparisonEvidence {
            left_file_id: a_id.0,
            right_file_id: b_id.0
        }),
        Reply(Response::ComparisonEvidence(None))
    ));
    db.lock()
        .unwrap()
        .conn()
        .execute("UPDATE files SET deleted_at = NULL WHERE id = ?1", [b_id.0])
        .unwrap();
    assert!(matches!(
        handler.handle(Request::ComparisonEvidence {
            left_file_id: a_id.0,
            right_file_id: b_id.0
        }),
        Reply(Response::ComparisonEvidence(Some(_)))
    ));

    // Transitive-only (a, c) -> None.
    assert!(matches!(
        handler.handle(Request::ComparisonEvidence {
            left_file_id: a_id.0,
            right_file_id: c_id.0,
        }),
        Reply(Response::ComparisonEvidence(None))
    ));

    // Exact pair -> None.
    assert!(matches!(
        handler.handle(Request::ComparisonEvidence {
            left_file_id: ex1.0,
            right_file_id: ex2.0,
        }),
        Reply(Response::ComparisonEvidence(None))
    ));

    for (left, right, start, end) in [(l1, l2, 200, 650), (l2, l1, 50, 500)] {
        let Reply(Response::ComparisonEvidence(Some(pair))) =
            handler.handle(Request::ComparisonEvidence {
                left_file_id: left.0,
                right_file_id: right.0,
            })
        else {
            panic!("missing learned alignment");
        };
        assert_eq!(
            pair.kind,
            dupesift_ipc::ComparisonEvidenceKind::LearnedAlignment
        );
        assert_eq!(pair.left.timestamp_ms, start);
        let extent = pair.alignment.unwrap();
        assert_eq!(
            (
                extent.left_end_ms,
                extent.matched_scenes,
                extent.clip_scenes
            ),
            (end, 4, 5)
        );
    }

    // Whole-file direct pair -> Some(1000, 4000) (scene 0 rejected by distance 7).
    db.lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE duplicate_groups SET origin = 'phash' WHERE id = ?1",
            [learned_gid],
        )
        .unwrap();
    assert!(
        matches!(
            handler.handle(Request::ComparisonEvidence {
                left_file_id: l1.0,
                right_file_id: l2.0
            }),
            Reply(Response::ComparisonEvidence(Some(_)))
        ),
        "the learned fixture is otherwise eligible for real pHash evidence"
    );
    db.lock()
        .unwrap()
        .conn()
        .execute(
            "UPDATE duplicate_groups SET origin = 'learned' WHERE id = ?1",
            [learned_gid],
        )
        .unwrap();
    let Reply(Response::ComparisonEvidence(Some(whole_pair))) =
        handler.handle(Request::ComparisonEvidence {
            left_file_id: w1.0,
            right_file_id: w2.0,
        })
    else {
        panic!("expected Some for direct whole pair");
    };
    assert_eq!(whole_pair.left.timestamp_ms, 1000);
    assert_eq!(whole_pair.right.timestamp_ms, 4000);

    // Changing on-disk file revision invalidates evidence immediately.
    std::fs::write(&w1_path, b"whole-1-modified-length").expect("modify w1 on disk");
    assert!(matches!(
        handler.handle(Request::ComparisonEvidence {
            left_file_id: w1.0,
            right_file_id: w2.0,
        }),
        Reply(Response::ComparisonEvidence(None))
    ));

    // NotDuplicate review decision returns None.
    {
        let guard = db.lock().expect("lock db");
        ReviewDecisionsRepo::new(guard.conn())
            .set_for_files(&[a_id, b_id], DbReviewDecision::NotDuplicate, 200)
            .expect("mark not duplicate");
    }
    assert!(matches!(
        handler.handle(Request::ComparisonEvidence {
            left_file_id: a_id.0,
            right_file_id: b_id.0,
        }),
        Reply(Response::ComparisonEvidence(None))
    ));
    {
        let guard = db.lock().expect("lock db");
        ReviewDecisionsRepo::new(guard.conn())
            .clear_for_files(&[a_id, b_id])
            .expect("clear review");
        FingerprintsRepo::new(guard.conn())
            .delete(b_id)
            .expect("delete b fingerprint");
    }
    assert!(matches!(
        handler.handle(Request::ComparisonEvidence {
            left_file_id: a_id.0,
            right_file_id: b_id.0,
        }),
        Reply(Response::ComparisonEvidence(None))
    ));
}

#[test]
fn unreadable_saved_settings_are_reported_and_never_overwritten_by_a_save() {
    use dupesift_db::repo::DaemonSettingsRepo;

    let db = dupesift_db::open_in_memory().expect("open db");
    // Undecodable blob, e.g. written by a newer version before a downgrade.
    let blob = b"DSET\xFF not a settings blob".to_vec();
    DaemonSettingsRepo::new(db.conn())
        .save(&blob)
        .expect("store blob");
    let db = Arc::new(Mutex::new(db));
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    );

    assert!(
        matches!(
            handler.handle(Request::GetSettings),
            Reply(Response::Error(_))
        ),
        "a failed read must not be answered with defaults the UI would save back"
    );
    let reply = handler.handle(Request::Action(Action::SetSettings(Vec::new())));
    assert!(matches!(reply, Reply(Response::Error(_))));
    assert_eq!(
        DaemonSettingsRepo::new(db.lock().unwrap().conn())
            .load()
            .unwrap(),
        Some(blob),
        "the stored settings must be left untouched"
    );
}

/// MED-6: a held directory sits on an offline NAS/SMB mount, so its listing can block for the
/// SMB timeout. The listing must run with the handler DB mutex free; otherwise every DB write
/// and every RPC using the handler DB waits behind the stalled listing.
#[test]
fn missing_hold_listing_runs_without_the_db_lock() {
    let empty = tempfile::tempdir().unwrap();
    let dir = NormalizedPath::new(empty.path());
    let db = dupesift_db::open_in_memory().unwrap();
    FilesRepo::new(db.conn())
        .insert(&dupesift_db::repo::NewFile {
            path: NormalizedPath::new(format!("{}/gone.mp4", dir.as_str())),
            size_bytes: 10,
            ..Default::default()
        })
        .unwrap();
    MissingHoldsRepo::new(db.conn())
        .observe(&dir, &dir, 1)
        .unwrap();
    let key = dir.compare_key();
    let revision = MissingHoldsRepo::new(db.conn())
        .get(&key)
        .unwrap()
        .expect("hold recorded")
        .revision;
    let db = Arc::new(Mutex::new(db));
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    );

    let listings = Arc::new(AtomicUsize::new(0));
    let locked_listings = Arc::new(AtomicUsize::new(0));
    {
        let db = Arc::clone(&db);
        let listings = Arc::clone(&listings);
        let locked_listings = Arc::clone(&locked_listings);
        *handler.missing_hold_listing.lock().unwrap() = Some(Arc::new(move || {
            listings.fetch_add(1, Ordering::SeqCst);
            if db.try_lock().is_err() {
                locked_listings.fetch_add(1, Ordering::SeqCst);
            }
        }));
    }

    let Reply(Response::Action(result)) =
        handler.handle(Request::Action(Action::ResolveMissingHold {
            dir_key: key.clone(),
            revision,
            action: MissingHoldAction::Keep,
        }))
    else {
        panic!("expected Action");
    };
    assert!(result.accepted, "{result:?}");
    assert_eq!(
        listings.load(Ordering::SeqCst),
        1,
        "the directory is listed once"
    );
    assert_eq!(
        locked_listings.load(Ordering::SeqCst),
        0,
        "the held directory must be listed with the DB mutex free"
    );
}

fn seed_near_bridge_video(
    db: &Database,
    path: &str,
    global_phash: u64,
    body: &[u64; 6],
    now: i64,
) -> FileId {
    use dupesift_core::types::{Codec, NormalizedPath};
    use dupesift_db::repo::{Fingerprint, FingerprintsRepo, NewFile};
    use dupesift_fingerprint::format::{self, FORMAT_VERSION};
    use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
    use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};

    let id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(path),
            size_bytes: 10_000,
            mtime_ns: 1,
            first_seen_at: now,
            last_seen_at: now,
            ..NewFile::default()
        })
        .expect("insert file");
    let t1 = format::encode_tier1_with_crops(
        &Tier1Fingerprint {
            duration_ms: 60_000,
            codec: Codec::H264,
            gop: GopSignature::from_durations(&[]),
            global_phash,
        },
        None,
    )
    .expect("encode t1");
    let intro = [0x1111_2222_3333_4444u64, 0x2222_3333_4444_5555];
    let outro = [0x3333_4444_5555_6666u64, 0x4444_5555_6666_7777];
    let scenes: Vec<SceneHash> = intro
        .iter()
        .chain(body.iter())
        .chain(outro.iter())
        .enumerate()
        .map(|(i, &phash)| SceneHash {
            timestamp_ms: (u64::try_from(i).unwrap() + 1) * 1_000,
            phash,
        })
        .collect();
    let t2 = format::encode_tier2(&Tier2Fingerprint { scenes }).expect("encode t2");
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id: id,
            tier1_global: t1,
            tier2_temporal: Some(t2),
            format_version: u32::from(FORMAT_VERSION),
            created_at: now,
        })
        .expect("upsert fp");
    id
}

#[test]
fn delete_from_bridge_near_group_regroups_remaining_pair_on_incremental_rematch() {
    use dupesift_db::open_in_memory;
    use dupesift_db::repo::RegroupQueueRepo;
    use dupesift_matcher::cluster::build_clusters;
    use dupesift_matcher::near::{
        LshParams, rebuild_near_duplicate_groups, rebuild_near_duplicate_groups_incremental,
    };

    let mut db = open_in_memory().expect("in-memory db");
    let now = 1_700_000_000i64;

    let body_a = [
        0xA001_0001_0001_0001u64,
        0xA002_0002_0002_0002,
        0xA003_0003_0003_0003,
        0xA004_0004_0004_0004,
        0xA005_0005_0005_0005,
        0xA006_0006_0006_0006,
    ];
    let body_c = [
        0x0C11_F0F0_1234_5678u64,
        0x0C22_0F0F_8765_4321,
        0x0C33_A5A5_1357_2468,
        0x0C44_5A5A_2468_1357,
        0x0C55_F00F_9999_AAAA,
        0x0C66_0FF0_BBBB_CCCC,
    ];
    let body_b = [
        body_a[0], body_a[1], body_a[2], body_c[0], body_c[1], body_c[2],
    ];
    let h_a = 0x5555_5555_5555_5555u64;
    let h_b = h_a ^ 0x001F;
    let h_c = h_b ^ (0x001F << 5);

    let a = seed_near_bridge_video(&db, "/v/del_flow_a.mp4", h_a, &body_a, now);
    let b = seed_near_bridge_video(&db, "/v/del_flow_b.mp4", h_b, &body_b, now);
    let c = seed_near_bridge_video(&db, "/v/del_flow_c.mp4", h_c, &body_c, now);

    rebuild_near_duplicate_groups(&mut db, LshParams::default(), now).expect("initial near");
    let before = build_clusters(&db).expect("clusters before delete");
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].member_ids(), vec![a, b]);

    // Real delete path: mark_deleted(A) + remove_deleted_from_groups (which drops [A, B]
    // immediately and queues surviving member B in regroup_queue).
    db.transaction(|conn| {
        FilesRepo::new(conn).mark_deleted(a, now + 1)?;
        delete::remove_deleted_from_groups(conn, &[a], now + 1)?;
        Ok(())
    })
    .expect("delete A from groups");
    assert!(
        build_clusters(&db)
            .expect("clusters right after delete")
            .is_empty(),
        "deleting A drops the [A, B] card immediately"
    );

    // Next incremental rematch drains regroup_queue and must re-pair [B, C] with no re-decode.
    let changed = RegroupQueueRepo::new(db.conn())
        .load()
        .expect("load regroup queue");
    assert!(changed.contains(&a) && changed.contains(&b));
    rebuild_near_duplicate_groups_incremental(&mut db, LshParams::default(), now + 2, &changed)
        .expect("incremental near rematch after delete");

    let after = build_clusters(&db).expect("clusters after rematch");
    assert_eq!(
        after.len(),
        1,
        "B and C must regroup into one cluster: {after:?}"
    );
    assert_eq!(after[0].member_ids(), vec![b, c]);
}

#[test]
#[allow(clippy::too_many_lines)]
fn comparison_evidence_learned_embeddings_and_audio_caution_gate() {
    use dupesift_db::repo::{
        FingerprintSignals, FingerprintSignalsRepo, LearnedEmbedding, LearnedEmbeddingsRepo,
        SimilarityEdge, SourceVersion,
    };
    use dupesift_matcher::audio::{AudioFingerprint, word_ms};

    let dir = tempfile::tempdir().expect("tempdir");
    let db = dupesift_db::open_in_memory().expect("open db");
    crate::settings::save(&db, &DaemonSettings::default()).expect("save settings");

    let (l1, _) = insert_real_temp_file(&db, dir.path(), "learned_a.mp4", b"learned-a", None);
    let (l2, _) = insert_real_temp_file(&db, dir.path(), "learned_b.mp4", b"learned-b", None);
    for id in [l1, l2] {
        db.conn()
            .execute("UPDATE files SET duration_ms = 25000 WHERE id = ?1", [id.0])
            .expect("set duration");
    }

    let groups = DuplicateGroupsRepo::new(db.conn());
    db.conn()
        .execute(
            "INSERT INTO duplicate_groups (trust_level, created_at, updated_at, origin) \
             VALUES ('VERY_LIKELY', 100, 100, 'learned')",
            [],
        )
        .expect("insert learned group");
    let learned_gid = db.conn().last_insert_rowid();
    groups.add_member(learned_gid, l1).expect("add l1");
    groups.add_member(learned_gid, l2).expect("add l2");
    SimilarityEdgesRepo::new(db.conn())
        .insert(&SimilarityEdge {
            group_id: learned_gid,
            file_a: l1,
            file_b: l2,
            score_x1000: 910,
            partial_span: None,
            intro_outro: false,
        })
        .expect("insert learned edge");
    db.conn()
        .execute(
            "INSERT INTO learned_relations(\
                file_a, file_b, version, matched, clip_file, \
                clip_start_ms, clip_end_ms, source_start_ms, source_end_ms, \
                matched_scenes, clip_scenes, veto_hit, created_at\
            ) VALUES (?1, ?2, 'test', 1, ?1, 0, 24000, 0, 24000, 24, 25, 0, 100)",
            [l1.0, l2.0],
        )
        .expect("insert learned relation");

    let db = Arc::new(Mutex::new(db));
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(crate::delete::OsFileRemover),
    );
    let model_id = handler.throttle_control.precise_model_id();

    // 25 static-background 2-dim int8 embeddings with one differing scene at t = 12s.
    let mut left_blob = Vec::with_capacity(50);
    let mut right_blob = Vec::with_capacity(50);
    for i in 0..25usize {
        left_blob.extend_from_slice(&[127u8, 0u8]);
        if i == 12 {
            right_blob.extend_from_slice(&[0u8, 127u8]);
        } else {
            right_blob.extend_from_slice(&[127u8, 0u8]);
        }
    }
    let make_audio = |seed: u64| -> Vec<u8> {
        let mut state = seed | 1;
        let words: Vec<u32> = (0..64)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                u32::try_from(state & u64::from(u32::MAX)).unwrap()
            })
            .collect();
        let fp = AudioFingerprint {
            duration_ms: word_ms(words.len().saturating_sub(1)) + 124,
            valid: vec![true; words.len()],
            words,
        };
        let encoded = fp.encode();
        assert!(
            AudioFingerprint::decode(&encoded).is_some(),
            "synthetic audio blob must decode"
        );
        encoded
    };
    let audio_a = make_audio(101);
    let audio_b = make_audio(202);

    {
        let guard = db.lock().expect("lock db");
        let files_repo = FilesRepo::new(guard.conn());
        let emb_repo = LearnedEmbeddingsRepo::new(guard.conn());
        let sig_repo = FingerprintSignalsRepo::new(guard.conn());
        for (fid, blob, audio) in [(l1, left_blob, audio_a.clone()), (l2, right_blob, audio_b)] {
            let rec = files_repo.get(fid).expect("get file").expect("file exists");
            assert!(
                emb_repo
                    .store_done(
                        &LearnedEmbedding {
                            file_id: fid,
                            model_id: model_id.clone(),
                            content_hash: None,
                            sample_count: 25,
                            dims: 2,
                            scale: 1.0 / 127.0,
                            blob,
                            reused: 0,
                            phashes: None,
                        },
                        SourceVersion {
                            size_bytes: rec.size_bytes,
                            mtime_ns: rec.mtime_ns,
                        },
                        100,
                    )
                    .expect("store embedding")
            );
            sig_repo
                .upsert(&FingerprintSignals {
                    file_id: fid,
                    edge_hash: 0,
                    center_crop_phash: 0,
                    audio_fingerprint: Some(audio),
                })
                .expect("save audio");
        }
    }

    // 1) Mismatched audio on static learned pair -> caution true, full 25s segment, differing scene at 12s.
    let Reply(Response::ComparisonEvidence(Some(mismatch))) =
        handler.handle(Request::ComparisonEvidence {
            left_file_id: l1.0,
            right_file_id: l2.0,
        })
    else {
        panic!("expected learned evidence");
    };
    assert_eq!(
        mismatch.kind,
        dupesift_ipc::ComparisonEvidenceKind::LearnedAlignment
    );
    assert_eq!(
        mismatch.summary.picture_source,
        dupesift_ipc::PictureMatchSource::Learned
    );
    assert_eq!(
        mismatch.summary.audio_status,
        dupesift_ipc::AudioMatchStatus::Mismatch
    );
    assert!(mismatch.summary.static_background_caution);
    assert_eq!(mismatch.segments.len(), 1);
    assert_eq!(mismatch.segments[0].left_start_ms, 0);
    assert_eq!(mismatch.segments[0].left_end_ms, 25_000);
    assert!(
        mismatch
            .differing_scenes
            .iter()
            .any(|s| s.left_timestamp_ms == 12_000)
    );

    // 2) Confirmed audio on the same static learned pair -> caution false and differing scenes cleared.
    {
        let guard = db.lock().expect("lock db");
        FingerprintSignalsRepo::new(guard.conn())
            .upsert(&FingerprintSignals {
                file_id: l2,
                edge_hash: 0,
                center_crop_phash: 0,
                audio_fingerprint: Some(audio_a),
            })
            .expect("update matching audio");
    }
    let Reply(Response::ComparisonEvidence(Some(confirmed))) =
        handler.handle(Request::ComparisonEvidence {
            left_file_id: l1.0,
            right_file_id: l2.0,
        })
    else {
        panic!("expected confirmed learned evidence");
    };
    assert_eq!(
        confirmed.summary.audio_status,
        dupesift_ipc::AudioMatchStatus::Confirmed
    );
    assert!(!confirmed.summary.static_background_caution);
    assert!(confirmed.differing_scenes.is_empty());

    // 3) Pre-cancelled request aborts cleanly with None.
    let cancelled = std::sync::atomic::AtomicBool::new(true);
    assert!(matches!(
        handler.comparison_evidence_cancellable(l1.0, l2.0, &cancelled),
        Reply(Response::ComparisonEvidence(None))
    ));
}
