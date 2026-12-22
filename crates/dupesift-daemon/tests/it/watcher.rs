use crate::common;

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use common::FAKE_NOW;
use dupesift_daemon::{
    ChangeKind, ChangeTask, ShutdownToken, WatchConfig, enqueue_changes, enqueue_partial_backfill,
    run_event_loop,
};
use dupesift_db::Database;
use dupesift_db::repo::{TaskQueueRepo, TaskState};
use dupesift_ipc::{BestCopyMode, CpuThrottle, DaemonSettings};
use dupesift_scanner::ScanOptions;
use notify::Event;
use notify::event::{CreateKind, EventKind, ModifyKind, RemoveKind, RenameMode};
use tempfile::tempdir;

const KIND: &str = "scan";

fn held_config() -> WatchConfig {
    WatchConfig {
        quiet_period: Duration::from_secs(3_600),
        poll_interval: Duration::from_millis(5),
        task_kind: KIND.to_owned(),
        ..WatchConfig::default()
    }
}

fn pending_tasks(db: &Database) -> Vec<dupesift_db::repo::Task> {
    TaskQueueRepo::new(db.conn())
        .list_by_state(TaskState::Pending)
        .expect("list pending")
}

fn create_event(path: &str) -> Event {
    Event::new(EventKind::Create(CreateKind::File)).add_path(PathBuf::from(path))
}

fn remove_event(path: &str) -> Event {
    Event::new(EventKind::Remove(RemoveKind::File)).add_path(PathBuf::from(path))
}

fn run_with_events(db: &mut Database, events: Vec<Event>) -> usize {
    let (tx, rx) = channel::<notify::Result<Event>>();
    for event in events {
        tx.send(Ok(event)).expect("send event");
    }
    drop(tx);
    let shutdown = ShutdownToken::new();
    let config = held_config();
    let stats = run_event_loop(&rx, &config, db, &shutdown, None, &[], || 0, || FAKE_NOW)
        .expect("run loop");
    stats.changes_enqueued
}

#[test]
fn enqueue_changes_writes_one_decodable_task_per_change() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("av.db")).expect("open");

    let changes = vec![
        ChangeTask {
            path: dupesift_core::NormalizedPath::new("/lib/a.mp4"),
            change: ChangeKind::Upsert,
            size_bytes: 0,
        },
        ChangeTask {
            path: dupesift_core::NormalizedPath::new("/lib/b.mkv"),
            change: ChangeKind::Remove,
            size_bytes: 0,
        },
    ];
    let n = enqueue_changes(&mut db, &changes, KIND, 0, FAKE_NOW).expect("enqueue");
    assert_eq!(n, 2);

    let tasks = pending_tasks(&db);
    assert_eq!(tasks.len(), 2);
    let decoded: Vec<ChangeTask> = tasks
        .iter()
        .map(|t| ChangeTask::from_payload(t.payload.as_ref().expect("payload")).expect("decode"))
        .collect();
    assert!(decoded.contains(&changes[0]));
    assert!(decoded.contains(&changes[1]));
    assert!(tasks.iter().all(|t| t.enqueued_at == FAKE_NOW));
}

#[test]
fn enqueue_changes_sorts_tasks_by_path_for_elevator_scan() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("elevator.db")).expect("open");

    // Unordered input: Z -> A -> M
    let changes = vec![
        ChangeTask {
            path: dupesift_core::NormalizedPath::new("/media/z_movie.mp4"),
            change: ChangeKind::Upsert,
            size_bytes: 1000,
        },
        ChangeTask {
            path: dupesift_core::NormalizedPath::new("/media/a_movie.mp4"),
            change: ChangeKind::Upsert,
            size_bytes: 2000,
        },
        ChangeTask {
            path: dupesift_core::NormalizedPath::new("/media/m_movie.mp4"),
            change: ChangeKind::Upsert,
            size_bytes: 3000,
        },
    ];
    let n = enqueue_changes(&mut db, &changes, KIND, 0, FAKE_NOW).expect("enqueue");
    assert_eq!(n, 3);

    let tasks = pending_tasks(&db);
    assert_eq!(tasks.len(), 3);

    // Verify task IDs strictly correspond to alphabetical path order (Elevator SCAN Order)
    let decoded_paths: Vec<String> = tasks
        .iter()
        .map(|t| {
            ChangeTask::from_payload(t.payload.as_ref().expect("payload"))
                .expect("decode")
                .path
                .as_str()
                .to_string()
        })
        .collect();

    assert_eq!(
        decoded_paths,
        vec![
            "/media/a_movie.mp4".to_string(),
            "/media/m_movie.mp4".to_string(),
            "/media/z_movie.mp4".to_string(),
        ],
        "Task queue must be sorted alphabetically by path for sequential disk sweep"
    );
}

#[test]
fn enqueue_changes_quarantines_a_file_that_failed_at_the_same_size() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("q.db")).expect("open");

    let change = ChangeTask {
        path: dupesift_core::NormalizedPath::new("/lib/corrupt.mp4"),
        change: ChangeKind::Upsert,
        size_bytes: 90_000,
    };
    assert_eq!(
        enqueue_changes(&mut db, std::slice::from_ref(&change), KIND, 0, FAKE_NOW).expect("e1"),
        1
    );
    {
        let repo = TaskQueueRepo::new(db.conn());
        let task = repo
            .dequeue_next(KIND, FAKE_NOW)
            .expect("dq")
            .expect("task");
        repo.mark_failed(task.id, FAKE_NOW, "decode error")
            .expect("fail");
    }
    assert_eq!(
        enqueue_changes(&mut db, std::slice::from_ref(&change), KIND, 0, FAKE_NOW).expect("e2"),
        0,
        "a file that already failed at this size must not be re-queued"
    );
    let replaced = ChangeTask {
        size_bytes: 91_000,
        ..change.clone()
    };
    assert_eq!(
        enqueue_changes(&mut db, std::slice::from_ref(&replaced), KIND, 0, FAKE_NOW).expect("e3"),
        1,
        "a replaced file (different size) retries"
    );
}

#[test]
fn enqueue_changes_densify_failure_does_not_quarantine_the_file() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("densify_q.db")).expect("open");

    let densify = ChangeTask {
        path: dupesift_core::NormalizedPath::new("/lib/fallback.mp4"),
        change: ChangeKind::Densify,
        size_bytes: 0,
    };

    assert_eq!(
        enqueue_changes(
            &mut db,
            std::slice::from_ref(&densify),
            KIND,
            -100,
            FAKE_NOW
        )
        .expect("enqueue densify 1"),
        1,
        "first densify must be enqueued"
    );

    {
        let repo = TaskQueueRepo::new(db.conn());
        let task = repo
            .dequeue_next(KIND, FAKE_NOW)
            .expect("dq")
            .expect("task");
        repo.mark_failed(task.id, FAKE_NOW, "decode error on densify")
            .expect("fail");
    }

    assert_eq!(
        enqueue_changes(
            &mut db,
            std::slice::from_ref(&densify),
            KIND,
            -100,
            FAKE_NOW
        )
        .expect("enqueue densify 2"),
        1,
        "a failed Densify must not quarantine the file; the revisit must be re-enqueued"
    );

    let upsert = ChangeTask {
        path: dupesift_core::NormalizedPath::new("/lib/fallback.mp4"),
        change: ChangeKind::Upsert,
        size_bytes: 50_000,
    };
    assert_eq!(
        enqueue_changes(&mut db, std::slice::from_ref(&upsert), KIND, 0, FAKE_NOW)
            .expect("enqueue upsert 1"),
        1,
        "first upsert lands normally"
    );
    {
        let repo = TaskQueueRepo::new(db.conn());
        while let Some(task) = repo.dequeue_next(KIND, FAKE_NOW).expect("dq") {
            let change =
                ChangeTask::from_payload(task.payload.as_deref().expect("payload")).expect("dec");
            if change.change == ChangeKind::Upsert {
                repo.mark_failed(task.id, FAKE_NOW, "corrupted file")
                    .expect("fail upsert");
                break;
            }
            repo.mark_done(task.id, FAKE_NOW).expect("done other");
        }
    }
    assert_eq!(
        enqueue_changes(&mut db, std::slice::from_ref(&upsert), KIND, 0, FAKE_NOW)
            .expect("enqueue upsert 2"),
        0,
        "a failed Upsert at the same size is still quarantined"
    );
}

#[test]
fn enqueue_changes_force_supersedes_active_upsert_for_same_path() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("supersede.db")).expect("open");

    let path = dupesift_core::NormalizedPath::new("/lib/clip.mp4");
    let upsert = ChangeTask {
        path: path.clone(),
        change: ChangeKind::Upsert,
        size_bytes: 90_000,
    };
    let force = ChangeTask {
        path: path.clone(),
        change: ChangeKind::ForceUpsert,
        size_bytes: 90_000,
    };

    assert_eq!(
        enqueue_changes(&mut db, std::slice::from_ref(&upsert), KIND, 0, FAKE_NOW).expect("e1"),
        1
    );
    assert_eq!(
        enqueue_changes(&mut db, std::slice::from_ref(&force), KIND, 0, FAKE_NOW).expect("e2"),
        1,
        "the force-rescan lands"
    );

    let upsert_class: Vec<ChangeKind> = pending_tasks(&db)
        .iter()
        .filter_map(|t| ChangeTask::from_payload(t.payload.as_ref()?).ok())
        .filter(|c| c.path == path)
        .map(|c| c.change)
        .collect();
    assert_eq!(
        upsert_class,
        vec![ChangeKind::ForceUpsert],
        "exactly one active upsert-class row survives; the force wins (was 2 rows pre-M1)"
    );

    assert_eq!(
        enqueue_changes(&mut db, std::slice::from_ref(&upsert), KIND, 0, FAKE_NOW).expect("e3"),
        0,
        "a plain Upsert is skipped while a ForceUpsert is active for the same path"
    );
    let still_one: Vec<ChangeKind> = pending_tasks(&db)
        .iter()
        .filter_map(|t| ChangeTask::from_payload(t.payload.as_ref()?).ok())
        .filter(|c| c.path == path)
        .map(|c| c.change)
        .collect();
    assert_eq!(still_one, vec![ChangeKind::ForceUpsert]);
}

#[test]
fn watcher_live_reloads_exclude_rules() {
    use std::sync::atomic::{AtomicI64, Ordering};

    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("excl.db")).expect("open");

    let settings = DaemonSettings {
        scan_folders: Vec::new(),
        auto_index: true,
        exclude_rules: vec![".trash".to_owned()],
        run_on_boot: false,
        cpu_throttle: CpuThrottle::Full,
        best_copy_mode: BestCopyMode::Archival,
        idle_worker_count: None,
        cpu_cores: 1,
        indexing_enabled: true,
        hwaccel_decode: false,
        gpu_inference: false,
        decode_file_budget_minutes: dupesift_core::DEFAULT_DECODE_FILE_BUDGET_MINUTES,
        folder_match_mode: dupesift_ipc::FolderMatchMode::All,
        hwaccel_device: None,
        learned_analysis_enabled: false,
        log_level: None,
    };
    dupesift_daemon::settings::save(&db, &settings).expect("save settings");

    let (tx, rx) = channel::<notify::Result<Event>>();
    tx.send(Ok(create_event("/lib/.trash/excluded.mp4")))
        .expect("send excluded");
    tx.send(Ok(create_event("/lib/keep/wanted.mp4")))
        .expect("send wanted");
    drop(tx);

    let config = WatchConfig {
        quiet_period: Duration::from_secs(3_600),
        poll_interval: Duration::from_millis(5),
        task_kind: KIND.to_owned(),
        ..WatchConfig::default()
    };

    let clock = AtomicI64::new(0);
    let monotonic = || clock.fetch_add(2_000_000_000, Ordering::SeqCst);

    let shutdown = ShutdownToken::new();
    run_event_loop(
        &rx,
        &config,
        &mut db,
        &shutdown,
        None,
        &[],
        monotonic,
        || FAKE_NOW,
    )
    .expect("run loop");

    let paths: Vec<String> = pending_tasks(&db)
        .iter()
        .filter_map(|t| ChangeTask::from_payload(t.payload.as_ref()?).ok())
        .map(|c| c.path.as_str().to_owned())
        .collect();
    assert!(
        paths.iter().any(|p| p.ends_with("keep/wanted.mp4")),
        "the non-excluded video is still enqueued: {paths:?}"
    );
    assert!(
        !paths.iter().any(|p| p.contains("/.trash/")),
        "a video under a live-reloaded `.trash` exclude must NOT be enqueued: {paths:?}"
    );
}

#[test]
fn enqueue_changes_empty_batch_is_a_noop() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("av.db")).expect("open");
    assert_eq!(
        enqueue_changes(&mut db, &[], KIND, 0, FAKE_NOW).expect("enqueue"),
        0
    );
    assert!(pending_tasks(&db).is_empty());
}

#[test]
fn loop_turns_video_events_into_tasks() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("av.db")).expect("open");

    let enqueued = run_with_events(
        &mut db,
        vec![
            create_event("/lib/one.mp4"),
            create_event("/lib/two.mkv"),
            remove_event("/lib/three.mov"),
        ],
    );
    assert_eq!(enqueued, 3);

    let tasks = pending_tasks(&db);
    assert_eq!(tasks.len(), 3);
    let removes = tasks
        .iter()
        .filter(|t| {
            ChangeTask::from_payload(t.payload.as_ref().unwrap())
                .unwrap()
                .change
                == ChangeKind::Remove
        })
        .count();
    assert_eq!(removes, 1, "the one remove event maps to a Remove task");
}

#[test]
fn loop_ignores_non_video_events() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("av.db")).expect("open");

    let enqueued = run_with_events(
        &mut db,
        vec![
            create_event("/lib/notes.txt"),
            create_event("/lib/cover.jpg"),
            create_event("/lib/subdir"),
        ],
    );
    assert_eq!(enqueued, 0);
    assert!(pending_tasks(&db).is_empty());
}

#[test]
fn loop_coalesces_a_thousand_event_burst_per_path() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("av.db")).expect("open");

    let paths = ["/lib/a.mp4", "/lib/b.mkv", "/lib/c.mov", "/lib/d.webm"];
    let events: Vec<Event> = (0..1000)
        .map(|i| create_event(paths[i % paths.len()]))
        .collect();
    let enqueued = run_with_events(&mut db, events);

    assert_eq!(enqueued, paths.len());
    assert_eq!(pending_tasks(&db).len(), paths.len());
}

#[test]
fn loop_rename_both_purges_old_and_indexes_new() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("av.db")).expect("open");

    let rename = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
        .add_path(PathBuf::from("/lib/old.mp4"))
        .add_path(PathBuf::from("/lib/new.mp4"));
    let enqueued = run_with_events(&mut db, vec![rename]);
    assert_eq!(enqueued, 2);

    let mut by_path: Vec<(String, ChangeKind)> = pending_tasks(&db)
        .iter()
        .map(|t| {
            let c = ChangeTask::from_payload(t.payload.as_ref().unwrap()).unwrap();
            (c.path.as_str().to_owned(), c.change)
        })
        .collect();
    by_path.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        by_path,
        vec![
            ("/lib/new.mp4".to_owned(), ChangeKind::Upsert),
            ("/lib/old.mp4".to_owned(), ChangeKind::Remove),
        ]
    );
}

#[test]
fn loop_stops_when_shutdown_is_triggered() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("av.db")).expect("open");

    let (_tx, rx): (Sender<notify::Result<Event>>, _) = channel();
    let shutdown = ShutdownToken::new();
    shutdown.trigger();
    let config = held_config();

    let stats = run_event_loop(
        &rx,
        &config,
        &mut db,
        &shutdown,
        None,
        &[],
        || 0,
        || FAKE_NOW,
    )
    .expect("run");
    assert_eq!(stats.changes_enqueued, 0);
    assert!(pending_tasks(&db).is_empty());
}

#[test]
fn real_watcher_enqueues_a_created_video() {
    use dupesift_daemon::FileWatcher;

    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("av.db");
    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let poll_db = dupesift_db::open_file(&db_path).expect("open poll db");

    let config = WatchConfig {
        quiet_period: Duration::from_millis(150),
        poll_interval: Duration::from_millis(20),
        task_kind: KIND.to_owned(),
        options: ScanOptions::default(),
        priority: 0,
        throttle_control: None,
        ..WatchConfig::default()
    };
    let mut watcher = FileWatcher::new(config).expect("watcher");
    watcher.watch(dir.path()).expect("watch");

    let shutdown = ShutdownToken::new();
    let worker_shutdown = shutdown.clone();
    let handle = thread::spawn(move || {
        let mut db = worker_db;
        watcher.run(&mut db, &worker_shutdown).expect("watcher run")
    });

    let video = dir.path().join("clip.mp4");
    std::fs::write(&video, b"not a real video, just bytes").expect("write video");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut found = false;
    while Instant::now() < deadline {
        if !pending_tasks(&poll_db).is_empty() {
            found = true;
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    shutdown.trigger();
    let _stats = handle.join().expect("join worker");

    assert!(
        found,
        "the created .mp4 should have produced a pending task"
    );
    let tasks = pending_tasks(&poll_db);
    let change = ChangeTask::from_payload(tasks[0].payload.as_ref().expect("payload"))
        .expect("decode payload");
    assert_eq!(change.change, ChangeKind::Upsert);
    assert!(change.path.as_str().ends_with("clip.mp4"));
}

#[test]
#[allow(clippy::too_many_lines)]
fn dynamic_watcher_and_auto_index_control() {
    use dupesift_daemon::FileWatcher;

    let dir1 = tempdir().expect("tempdir 1");
    let dir2 = tempdir().expect("tempdir 2");
    let db_path = dir1.path().join("av.db");

    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let poll_db = dupesift_db::open_file(&db_path).expect("open poll db");

    let initial_settings = DaemonSettings {
        scan_folders: Vec::new(),
        auto_index: true,
        exclude_rules: Vec::new(),
        run_on_boot: false,
        cpu_throttle: CpuThrottle::Full,
        best_copy_mode: BestCopyMode::Archival,
        idle_worker_count: None,
        cpu_cores: 1,
        indexing_enabled: true,
        hwaccel_decode: false,
        gpu_inference: false,
        decode_file_budget_minutes: dupesift_core::DEFAULT_DECODE_FILE_BUDGET_MINUTES,
        folder_match_mode: dupesift_ipc::FolderMatchMode::All,
        hwaccel_device: None,
        learned_analysis_enabled: false,
        log_level: None,
    };
    dupesift_daemon::settings::save(&worker_db, &initial_settings).expect("save settings");

    let make_config = || WatchConfig {
        quiet_period: Duration::from_millis(150),
        poll_interval: Duration::from_millis(20),
        task_kind: KIND.to_owned(),
        options: ScanOptions::default(),
        priority: 0,
        throttle_control: None,
        ..WatchConfig::default()
    };
    let has_pending = |db: &dupesift_db::Database, name: &str| {
        pending_tasks(db).iter().any(|t| {
            let change = ChangeTask::from_payload(t.payload.as_ref().unwrap()).unwrap();
            change.path.as_str().ends_with(name)
        })
    };

    let mut watcher = FileWatcher::new(make_config()).expect("watcher");
    let shutdown = ShutdownToken::new();
    let worker_shutdown = shutdown.clone();
    let _stop_watcher = crate::common::ShutdownOnDrop(shutdown.clone());
    let handle = thread::spawn(move || {
        let mut db = worker_db;
        watcher.run(&mut db, &worker_shutdown).expect("watcher run")
    });

    let video1 = dir2.path().join("clip1.mp4");
    std::fs::write(&video1, b"bytes").expect("write video1");

    thread::sleep(Duration::from_millis(300));
    assert!(pending_tasks(&poll_db).is_empty());

    let updated_settings = DaemonSettings {
        scan_folders: vec![dir2.path().to_string_lossy().replace('\\', "/")],
        ..initial_settings.clone()
    };
    let update_db = dupesift_db::open_file(&db_path).expect("open update db");
    dupesift_daemon::settings::save(&update_db, &updated_settings).expect("save settings");

    // 설정은 1초마다 다시 읽힌다. 고정 대기 대신, 감시가 붙어 감지될 때까지 250ms마다 다시 쓴다
    // (조용한 구간 150ms보다 길게 둬야 디바운서가 이벤트를 넘긴다).
    let video2 = dir2.path().join("clip2.mp4");
    let mut polls = 0u32;
    let found_clip2 = common::wait_until(common::CONDITION_DEADLINE, || {
        if polls.is_multiple_of(50) {
            std::fs::write(&video2, format!("bytes {polls}")).expect("write video2");
        }
        polls += 1;
        has_pending(&poll_db, "clip2.mp4")
    });
    assert!(
        found_clip2,
        "dynamically watched folder should have detected clip2.mp4"
    );

    shutdown.trigger();
    let _stats = handle.join().expect("join worker");

    // 자동 인덱싱이 꺼져 있으면 감시 폴더의 변경도 기록하지 않는다. 실행 중 토글은 반영 시점을
    // 관찰할 수 없어 시간에 기대게 되므로, 꺼진 설정으로 새로 시작해 같은 판정을 결정적으로 본다.
    let disabled_settings = DaemonSettings {
        auto_index: false,
        ..updated_settings
    };
    dupesift_daemon::settings::save(&update_db, &disabled_settings).expect("save settings");
    let mut watcher = FileWatcher::new(make_config()).expect("watcher (auto_index off)");
    // 자동 인덱싱이 꺼져 있으면 설정을 다시 읽어도 감시를 붙이지 않는다. 판정(record_event)만 보려고
    // 실행 전에 감시를 직접 붙여, 이벤트는 들어오되 큐에 넣지 않는지 확인한다.
    watcher.watch(dir2.path()).expect("watch dir2");
    let shutdown = ShutdownToken::new();
    let worker_shutdown = shutdown.clone();
    let _stop_disabled_watcher = crate::common::ShutdownOnDrop(shutdown.clone());
    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db (auto_index off)");
    let handle = thread::spawn(move || {
        let mut db = worker_db;
        watcher.run(&mut db, &worker_shutdown).expect("watcher run")
    });

    // 감시가 늦게 붙어도 이벤트가 생기도록 1초 동안 여러 번 쓴다(조용한 구간 150ms보다 길게).
    let video3 = dir2.path().join("clip3.mp4");
    for round in 0..5 {
        std::fs::write(&video3, format!("bytes {round}")).expect("write video3");
        thread::sleep(Duration::from_millis(200));
    }
    shutdown.trigger();
    let stats = handle.join().expect("join worker");
    // 양성 대조: 이벤트는 실제로 들어왔다. 그런데도 큐에 넣지 않았어야 꺼짐 판정이 작동한 것이다.
    assert!(
        stats.events_seen > 0,
        "the watcher must have seen clip3 events, otherwise the negative check proves nothing"
    );
    assert!(
        !has_pending(&poll_db, "clip3.mp4"),
        "clip3.mp4 should not be detected when auto_index is disabled"
    );
}

#[test]
fn reconcile_sweep_enqueues_remove_for_a_vanished_file_via_the_loop() {
    use dupesift_core::types::NormalizedPath;
    use dupesift_db::repo::{FilesRepo, NewFile};
    use std::sync::mpsc::channel;

    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("av.db");
    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let poll_db = dupesift_db::open_file(&db_path).expect("open poll db");

    let settings = DaemonSettings {
        scan_folders: vec![dir.path().to_string_lossy().replace('\\', "/")],
        auto_index: true,
        exclude_rules: Vec::new(),
        run_on_boot: false,
        cpu_throttle: CpuThrottle::Full,
        best_copy_mode: BestCopyMode::Archival,
        idle_worker_count: None,
        cpu_cores: 1,
        indexing_enabled: true,
        hwaccel_decode: false,
        gpu_inference: false,
        decode_file_budget_minutes: dupesift_core::DEFAULT_DECODE_FILE_BUDGET_MINUTES,
        folder_match_mode: dupesift_ipc::FolderMatchMode::All,
        hwaccel_device: None,
        learned_analysis_enabled: false,
        log_level: None,
    };
    dupesift_daemon::settings::save(&worker_db, &settings).expect("save settings");

    let gone = dir.path().join("clips").join("gone.mp4");
    let gone_norm = NormalizedPath::new(&gone);
    FilesRepo::new(worker_db.conn())
        .insert(&NewFile {
            path: gone_norm.clone(),
            size_bytes: 1,
            ..Default::default()
        })
        .expect("seed gone file");

    let keep = dir.path().join("keep.mp4");
    std::fs::write(&keep, b"keep").unwrap();
    FilesRepo::new(worker_db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(keep),
            size_bytes: 4,
            ..Default::default()
        })
        .unwrap();

    let (tx, rx) = channel::<notify::Result<Event>>();
    let shutdown = ShutdownToken::new();
    let worker_shutdown = shutdown.clone();
    let roots = vec![dir.path().to_path_buf()];
    let handle = thread::spawn(move || {
        let mut db = worker_db;
        let config = WatchConfig {
            quiet_period: Duration::from_millis(50),
            poll_interval: Duration::from_millis(10),
            task_kind: KIND.to_owned(),
            ..WatchConfig::default()
        };
        run_event_loop(
            &rx,
            &config,
            &mut db,
            &worker_shutdown,
            None,
            &roots,
            || 0,
            || FAKE_NOW,
        )
        .expect("run")
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut found = false;
    while Instant::now() < deadline {
        let has_remove = pending_tasks(&poll_db).iter().any(|t| {
            ChangeTask::from_payload(t.payload.as_ref().expect("payload"))
                .is_ok_and(|c| c.change == ChangeKind::Remove && c.path == gone_norm)
        });
        if has_remove {
            found = true;
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    shutdown.trigger();
    drop(tx);
    let _ = handle.join().expect("join worker");

    assert!(
        found,
        "the reconcile sweep must enqueue a Remove for the file missing from disk",
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn reconcile_preserves_unavailable_configured_root_even_when_unwatched() {
    use dupesift_core::types::NormalizedPath;
    use dupesift_db::repo::{FilesRepo, NewFile};
    use std::sync::mpsc::channel;

    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("av.db");
    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let poll_db = dupesift_db::open_file(&db_path).expect("open poll db");

    let moved_root = dir.path().join("iuueas");
    let online = dir.path().join("online");
    std::fs::create_dir(&online).unwrap();
    let sentinel = NormalizedPath::new(online.join("gone.mp4"));
    let keep = online.join("keep.mp4");
    std::fs::write(&keep, b"keep").unwrap();
    for path in [sentinel.clone(), NormalizedPath::new(keep)] {
        FilesRepo::new(worker_db.conn())
            .insert(&NewFile {
                path,
                size_bytes: 1,
                ..Default::default()
            })
            .unwrap();
    }
    let settings = DaemonSettings {
        scan_folders: vec![
            moved_root.to_string_lossy().replace('\\', "/"),
            online.to_string_lossy().into_owned(),
        ],
        auto_index: true,
        exclude_rules: Vec::new(),
        run_on_boot: false,
        cpu_throttle: CpuThrottle::Full,
        best_copy_mode: BestCopyMode::Archival,
        idle_worker_count: None,
        cpu_cores: 1,
        indexing_enabled: true,
        hwaccel_decode: false,
        gpu_inference: false,
        decode_file_budget_minutes: dupesift_core::DEFAULT_DECODE_FILE_BUDGET_MINUTES,
        folder_match_mode: dupesift_ipc::FolderMatchMode::All,
        hwaccel_device: None,
        learned_analysis_enabled: false,
        log_level: None,
    };
    dupesift_daemon::settings::save(&worker_db, &settings).expect("save settings");

    let gone = moved_root.join("clip.mp4");
    let gone_norm = NormalizedPath::new(&gone);
    FilesRepo::new(worker_db.conn())
        .insert(&NewFile {
            path: gone_norm.clone(),
            size_bytes: 1,
            ..Default::default()
        })
        .expect("seed file under moved root");

    let (tx, rx) = channel::<notify::Result<Event>>();
    let shutdown = ShutdownToken::new();
    let worker_shutdown = shutdown.clone();
    let handle = thread::spawn(move || {
        let mut db = worker_db;
        let config = WatchConfig {
            quiet_period: Duration::from_millis(50),
            poll_interval: Duration::from_millis(10),
            task_kind: KIND.to_owned(),
            ..WatchConfig::default()
        };
        run_event_loop(
            &rx,
            &config,
            &mut db,
            &worker_shutdown,
            None,
            &[],
            || 0,
            || FAKE_NOW,
        )
        .expect("run")
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut found = false;
    while Instant::now() < deadline {
        let has_remove = pending_tasks(&poll_db).iter().any(|t| {
            ChangeTask::from_payload(t.payload.as_ref().expect("payload"))
                .is_ok_and(|c| c.change == ChangeKind::Remove && c.path == sentinel)
        });
        if has_remove {
            found = true;
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    shutdown.trigger();
    drop(tx);
    let _ = handle.join().expect("join worker");
    assert!(
        found,
        "온라인 루트의 누락을 확인해 실제 보정 실행을 보장한다",
    );
    assert!(pending_tasks(&poll_db).iter().all(|task| {
        !ChangeTask::from_payload(task.payload.as_ref().unwrap())
            .is_ok_and(|c| c.change == ChangeKind::Remove && c.path == gone_norm)
    }));
}

#[test]
fn backfill_excludes_skip_marked_but_enqueues_toggle_window_file() {
    use dupesift_core::types::{Codec, NormalizedPath};
    use dupesift_db::repo::{FilesRepo, Fingerprint, FingerprintsRepo, NewFile, PartialSkipMarker};
    use dupesift_fingerprint::format::{self, FORMAT_VERSION};
    use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};

    const T0: i64 = 1_700_000_000;
    const MTIME: i64 = 1_700_000_000_000_000_000;

    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("backfill.db")).expect("open");

    let seed = |db: &Database, path: &str| -> dupesift_core::types::FileId {
        let id = FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new(path),
                size_bytes: 1024,
                mtime_ns: MTIME,
                codec: Some(Codec::Av1),
                first_seen_at: T0,
                last_seen_at: T0,
                ..Default::default()
            })
            .expect("insert file");
        let t1 = Tier1Fingerprint {
            duration_ms: 60_000,
            codec: Codec::Av1,
            gop: GopSignature::from_durations(&[]),
            global_phash: 1,
        };
        FingerprintsRepo::new(db.conn())
            .upsert(&Fingerprint {
                file_id: id,
                tier1_global: format::encode_tier1_with_crops(&t1, None).expect("encode tier1"),
                tier2_temporal: None,
                format_version: u32::from(FORMAT_VERSION),
                created_at: T0,
            })
            .expect("upsert fingerprint");
        id
    };

    let marked = seed(&db, "/lib/undecodable_av1.mp4");
    FingerprintsRepo::new(db.conn())
        .set_partial_skip(
            marked,
            &PartialSkipMarker {
                reason: "decode-failed".to_owned(),
                size_bytes: 1024,
                mtime_ns: MTIME,
            },
        )
        .expect("set partial skip marker");

    // H.264·HEVC만 부분 지문을 만들던 때의 코덱 건너뜀 표시는 다시 만들 대상이다.
    let legacy = seed(&db, "/lib/legacy_mpeg2.mpg");
    FingerprintsRepo::new(db.conn())
        .set_partial_skip(
            legacy,
            &PartialSkipMarker {
                reason: "unsupported-codec".to_owned(),
                size_bytes: 1024,
                mtime_ns: MTIME,
            },
        )
        .expect("set legacy marker");

    let _toggle = seed(&db, "/lib/toggle_window.mp4");

    let first = enqueue_partial_backfill(&mut db, KIND, T0).expect("first backfill");
    assert_eq!(
        first, 2,
        "the toggle-window file and the legacy codec-marked file are enqueued; the decode-failed AV1 is excluded",
    );
    let queued: Vec<String> = pending_tasks(&db)
        .iter()
        .filter_map(|t| ChangeTask::from_payload(t.payload.as_ref().unwrap()).ok())
        .filter(|c| c.change == ChangeKind::PartialFingerprint)
        .map(|c| c.path.as_str().to_owned())
        .collect();
    assert_eq!(
        queued,
        vec![
            "/lib/legacy_mpeg2.mpg".to_owned(),
            "/lib/toggle_window.mp4".to_owned()
        ]
    );

    let second = enqueue_partial_backfill(&mut db, KIND, T0).expect("second backfill");
    assert_eq!(
        second, 0,
        "#2: a re-drain enqueues nothing — the marker stops re-enqueue churn",
    );
}
