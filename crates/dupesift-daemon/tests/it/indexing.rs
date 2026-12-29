use std::path::{Path, PathBuf};

use dupesift_core::types::{Codec, NormalizedPath};
use dupesift_daemon::{
    ChangeKind, ChangeTask, Daemon, DaemonConfig, IndexingHandler, ShutdownToken, enqueue_changes,
    enqueue_initial_scan, enqueue_initial_scan_until,
};
use dupesift_db::Database;
use dupesift_db::repo::{
    DuplicateGroupsRepo, FilesRepo, Fingerprint, FingerprintsRepo, NewFile, RegroupQueueRepo,
    TaskQueueRepo, TaskState, TrustLevel,
};
use dupesift_synth::{FfmpegBinaries, render_source};

const NOW: i64 = 1_700_000_000;

fn now() -> i64 {
    NOW
}

fn now_later() -> i64 {
    NOW + 100
}

/// Recursively lists the video files under `root` the same way the product scan does
/// (`dupesift_scanner::read_directory` per directory), sorted by path.
fn scan_entries(root: &Path) -> Vec<dupesift_scanner::ScanEntry> {
    let options = dupesift_scanner::ScanOptions::default();
    let mut pending = vec![root.to_path_buf()];
    let mut out = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in dupesift_scanner::read_directory(&dir, &options).expect("read directory") {
            match entry.expect("directory entry") {
                dupesift_scanner::DirectoryEntry::Directory(child) => pending.push(child),
                dupesift_scanner::DirectoryEntry::File(file) => out.push(file),
            }
        }
    }
    out.sort_by(|a, b| a.path.as_str().cmp(b.path.as_str()));
    out
}

// FFmpeg를 못 찾으면 SKIP한다. `DUPESIFT_REQUIRE_FFMPEG`가 있으면(필수 CI) 조용히 넘기지 않고 실패한다.
fn bins_or_skip(test: &str) -> Option<FfmpegBinaries> {
    match FfmpegBinaries::resolve() {
        Ok(bins) => Some(bins),
        Err(error) => {
            assert!(
                std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none(),
                "DUPESIFT_REQUIRE_FFMPEG set but ffmpeg/ffprobe unresolved — refusing to \
                 silent-skip (test: {test}): {error}"
            );
            eprintln!("SKIP {test}: ffmpeg not resolvable");
            None
        }
    }
}

/// Triggers the daemon shutdown token when a test unwinds. Dropping a test's tokio runtime waits
/// for its `spawn_blocking` daemon worker, so a failed assertion before `trigger()` hung the test
/// until the CI job timeout instead of reporting the failure (Linux CI, 2026-11-21).
struct StopOnDrop(ShutdownToken);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.trigger();
    }
}

#[test]
fn indexes_files_and_forms_exact_duplicate_group() {
    let Some(bins) = bins_or_skip("indexes_files_and_forms_exact_duplicate_group") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");

    let copy_a = render_source(&bins, dir, "copy_a", "testsrc", 2000, 320, 180, 30, 6)
        .expect("render copy A");
    let copy_b = render_source(&bins, dir, "copy_b", "testsrc", 2000, 320, 180, 30, 6)
        .expect("render copy B");
    let other = render_source(&bins, dir, "other", "mandelbrot", 2000, 320, 180, 30, 6)
        .expect("render other");

    let changes: Vec<ChangeTask> = [&copy_a, &copy_b, &other]
        .iter()
        .map(|p| ChangeTask {
            path: NormalizedPath::new(p),
            change: ChangeKind::Upsert,
            size_bytes: 0,
        })
        .collect();
    {
        let mut db = dupesift_db::open_file(&db_path).expect("open db");
        let n = enqueue_changes(&mut db, &changes, "scan", 0, NOW).expect("enqueue");
        assert_eq!(n, 3, "all three changes enqueued");
    }

    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler = IndexingHandler::new(handler_db, bins, now);
    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());
    let mut processed = 0;
    while daemon
        .step(&worker_db, &mut handler, NOW)
        .expect("step")
        .is_some()
    {
        processed += 1;
        assert!(processed <= 3, "drained more tasks than enqueued");
    }
    assert_eq!(processed, 3, "exactly three tasks processed");
    // 균일 시간 표본(기본값)은 원본 디코더를 쓰지 않는다. 원본 디코더 경로 집계를 검사하는 테스트 단계는 현재 없다(scripts/test-stages.json).

    let verify = dupesift_db::open_file(&db_path).expect("reopen db");
    let files = FilesRepo::new(verify.conn());
    let active = files.list_active().expect("list files");
    assert_eq!(active.len(), 3, "three files indexed");

    let fps = FingerprintsRepo::new(verify.conn());
    for f in &active {
        let fp = fps.get(f.id).expect("get fingerprint");
        assert!(fp.is_some(), "every file has a fingerprint: {:?}", f.path);
        // 같은 크기 파일이 있을 때만 전체 해시를 계산한다(해시 지연).
        let has_size_peer = active
            .iter()
            .any(|o| o.id != f.id && o.size_bytes == f.size_bytes);
        assert_eq!(f.content_hash.is_some(), has_size_peer, "{:?}", f.path);
    }

    assert!(
        RegroupQueueRepo::new(verify.conn())
            .is_empty()
            .expect("regroup_queue len"),
        "the handler cleared the durable regroup delta after the drained burst",
    );

    let groups = DuplicateGroupsRepo::new(verify.conn());
    let exact: Vec<_> = groups
        .list_all()
        .expect("list groups")
        .into_iter()
        .filter(|g| g.trust_level == TrustLevel::Exact)
        .collect();
    assert_eq!(exact.len(), 1, "exactly one EXACT group, got {exact:?}");
    let members = groups.list_members(exact[0].id).expect("members");
    assert_eq!(
        members.len(),
        2,
        "the EXACT group holds both identical copies"
    );
    assert!(
        exact[0].best_file_id.is_some(),
        "best copy assigned to the EXACT group"
    );
    assert!(
        members.contains(&exact[0].best_file_id.expect("best")),
        "the best copy is one of the group members"
    );
}

#[test]
fn prewarm_fills_the_thumbnail_cache_for_a_new_cluster() {
    let Some(bins) = bins_or_skip("prewarm_fills_the_thumbnail_cache_for_a_new_cluster") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");
    let cache_dir = dir.join("thumbs");

    let copy_a = render_source(&bins, dir, "copy_a", "testsrc", 2000, 320, 180, 30, 6)
        .expect("render copy A");
    let copy_b = render_source(&bins, dir, "copy_b", "testsrc", 2000, 320, 180, 30, 6)
        .expect("render copy B");

    let changes: Vec<ChangeTask> = [&copy_a, &copy_b]
        .iter()
        .map(|p| ChangeTask {
            path: NormalizedPath::new(p),
            change: ChangeKind::Upsert,
            size_bytes: 0,
        })
        .collect();
    {
        let mut db = dupesift_db::open_file(&db_path).expect("open db");
        let n = enqueue_changes(&mut db, &changes, "scan", 0, NOW).expect("enqueue");
        assert_eq!(n, 2, "both changes enqueued");
    }

    let thumbnails = std::sync::Arc::new(dupesift_daemon::thumbnails::ThumbnailProvider::new(
        cache_dir.clone(),
        Some(bins.clone()),
    ));
    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler = IndexingHandler::new(handler_db, bins, now)
        .with_thumbnails(std::sync::Arc::clone(&thumbnails));
    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());
    while daemon
        .step(&worker_db, &mut handler, NOW)
        .expect("step")
        .is_some()
    {}

    let mut cached_files = 0usize;
    for _ in 0..50 {
        cached_files = std::fs::read_dir(&cache_dir).map_or(0, Iterator::count);
        if cached_files > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        cached_files > 0,
        "prewarm must have written at least one cached thumbnail under {cache_dir:?}, found none \
         after waiting up to 5s",
    );
}

fn drain_burst(
    db_path: &Path,
    paths: &[&PathBuf],
    worker_db: &Database,
    handler: &mut IndexingHandler,
    daemon: &Daemon,
) {
    let changes: Vec<ChangeTask> = paths
        .iter()
        .map(|p| ChangeTask {
            path: NormalizedPath::new(p),
            change: ChangeKind::Upsert,
            size_bytes: 0,
        })
        .collect();
    {
        let mut db = dupesift_db::open_file(db_path).expect("open enqueue db");
        enqueue_changes(&mut db, &changes, "scan", 0, NOW).expect("enqueue burst");
    }
    while daemon
        .step(worker_db, handler, NOW)
        .expect("step")
        .is_some()
    {}
}

#[test]
fn remove_change_soft_deletes_the_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("index.db");
    let path = "/lib/gone.mp4";

    let file_id = {
        let db = dupesift_db::open_file(&db_path).expect("open seed db");
        FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new(path),
                ..Default::default()
            })
            .expect("insert file row")
    };

    {
        let mut db = dupesift_db::open_file(&db_path).expect("open enqueue db");
        enqueue_changes(
            &mut db,
            &[ChangeTask {
                path: NormalizedPath::new(path),
                change: ChangeKind::Remove,
                size_bytes: 0,
            }],
            "scan",
            0,
            NOW,
        )
        .expect("enqueue remove");
    }

    let bins = FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into());
    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler = IndexingHandler::new(handler_db, bins, now);
    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());
    while daemon
        .step(&worker_db, &mut handler, NOW)
        .expect("step")
        .is_some()
    {}

    let verify = dupesift_db::open_file(&db_path).expect("reopen db");
    let record = FilesRepo::new(verify.conn())
        .get(file_id)
        .expect("get")
        .expect("file row still exists (soft-deleted, not hard-deleted)");
    assert!(
        record.deleted_at.is_some(),
        "Remove must soft-delete the file"
    );
}

#[test]
fn partial_clips_off_enqueues_no_partial_fingerprint_pass() {
    /// (대기 중인 별도 부분 지문 작업 수, 부분 지문이 저장됐는지)
    fn partial_outcome(bins: &FfmpegBinaries, enabled: bool) -> (usize, bool) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path();
        let db_path = dir.join("index.db");
        let clip = render_source(bins, dir, "clip", "testsrc", 2000, 320, 180, 30, 6)
            .expect("render clip");
        {
            let mut db = dupesift_db::open_file(&db_path).expect("open db");
            enqueue_changes(
                &mut db,
                &[ChangeTask {
                    path: NormalizedPath::new(&clip),
                    change: ChangeKind::Upsert,
                    size_bytes: 0,
                }],
                "scan",
                0,
                NOW,
            )
            .expect("enqueue upsert");
        }

        let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
        let mut handler =
            IndexingHandler::new(handler_db, bins.clone(), now).with_partial_clips(enabled);
        let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
        let daemon = Daemon::new(DaemonConfig::default());

        daemon
            .step(&worker_db, &mut handler, NOW)
            .expect("step")
            .expect("the upsert task was processed");

        let verify = dupesift_db::open_file(&db_path).expect("reopen db");
        let pending = TaskQueueRepo::new(verify.conn())
            .list_by_state(TaskState::Pending)
            .expect("pending tasks")
            .iter()
            .filter(|t| {
                t.payload
                    .as_deref()
                    .and_then(|p| ChangeTask::from_payload(p).ok())
                    .is_some_and(|c| c.change == ChangeKind::PartialFingerprint)
            })
            .count();
        let file = FilesRepo::new(verify.conn())
            .find_by_path(&NormalizedPath::new(&clip))
            .expect("find clip")
            .expect("clip indexed");
        let has_partial = FingerprintsRepo::new(verify.conn())
            .get_active_partial(file.id)
            .expect("get partial")
            .is_some();
        (pending, has_partial)
    }

    let Some(bins) = bins_or_skip("partial_clips_off_enqueues_no_partial_fingerprint_pass") else {
        return;
    };

    assert_eq!(
        partial_outcome(&bins, false),
        (0, false),
        "partial OFF must build no partial fingerprint and enqueue no PartialFingerprint pass",
    );
    // 기본 분석이 디코드를 공유해 부분 지문까지 만든다. 그래서 ON이면 부분 지문이 있고
    // 별도 작업은 남지 않는다. OFF와 결과가 달라 스위치가 실제로 작동함을 보인다.
    assert_eq!(
        partial_outcome(&bins, true),
        (0, true),
        "partial ON builds the partial fingerprint during the base pass, leaving no extra pass",
    );
}

fn queue_states(queue: &TaskQueueRepo<'_>) -> String {
    let count = |state| queue.count_by_state(state).ok();
    format!(
        "pending={:?} running={:?} failed={:?} done={:?}",
        count(TaskState::Pending),
        count(TaskState::Running),
        count(TaskState::Failed),
        count(TaskState::Done),
    )
}

fn very_likely_groups(db: &Database) -> Vec<Vec<i64>> {
    let groups = DuplicateGroupsRepo::new(db.conn());
    let mut out: Vec<Vec<i64>> = groups
        .list_all()
        .expect("list groups")
        .into_iter()
        .filter(|g| g.trust_level == TrustLevel::VeryLikely)
        .map(|g| {
            let mut members: Vec<i64> = groups
                .list_members(g.id)
                .expect("members")
                .into_iter()
                .map(|f| f.0)
                .collect();
            members.sort_unstable();
            members
        })
        .collect();
    out.sort();
    out
}

#[test]
fn second_burst_incrementally_groups_a_new_near_duplicate() {
    let Some(bins) = bins_or_skip("second_burst_incrementally_groups_a_new_near_duplicate") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");

    let copy_a = render_source(&bins, dir, "copy_a", "testsrc", 2000, 320, 180, 30, 6)
        .expect("render copy A");
    let other = render_source(&bins, dir, "other", "mandelbrot", 2000, 320, 180, 30, 6)
        .expect("render other");
    let copy_b = render_source(&bins, dir, "copy_b", "testsrc", 2000, 320, 180, 30, 6)
        .expect("render copy B");

    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler = IndexingHandler::new(handler_db, bins, now);
    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());

    drain_burst(
        &db_path,
        &[&copy_a, &other],
        &worker_db,
        &mut handler,
        &daemon,
    );
    {
        let verify = dupesift_db::open_file(&db_path).expect("reopen db");
        assert!(
            very_likely_groups(&verify).is_empty(),
            "testsrc and mandelbrot are not near-duplicates",
        );
    }

    drain_burst(&db_path, &[&copy_b], &worker_db, &mut handler, &daemon);
    let verify = dupesift_db::open_file(&db_path).expect("reopen db");
    let very = very_likely_groups(&verify);
    assert_eq!(
        very.len(),
        1,
        "the new copy forms one VERY_LIKELY group, got {very:?}",
    );
    assert_eq!(very[0].len(), 2, "the group holds both identical copies");
}

#[test]
fn unchanged_file_is_skipped_on_rescan() {
    let Some(bins) = bins_or_skip("unchanged_file_is_skipped_on_rescan") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");
    let clip =
        render_source(&bins, dir, "clip", "testsrc", 2000, 320, 180, 30, 6).expect("render clip");

    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());

    {
        let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
        let mut handler = IndexingHandler::new(handler_db, bins.clone(), now);
        drain_burst(&db_path, &[&clip], &worker_db, &mut handler, &daemon);
    }
    let (id, created_at) = {
        let v = dupesift_db::open_file(&db_path).expect("reopen");
        let active = FilesRepo::new(v.conn()).list_active().expect("list");
        assert_eq!(active.len(), 1, "the clip is indexed once");
        let fp = FingerprintsRepo::new(v.conn())
            .get(active[0].id)
            .expect("get fp")
            .expect("fp exists");
        (active[0].id, fp.created_at)
    };
    assert_eq!(created_at, NOW, "first scan stamps the fingerprint at NOW");

    {
        let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
        let mut handler = IndexingHandler::new(handler_db, bins, now_later);
        drain_burst(&db_path, &[&clip], &worker_db, &mut handler, &daemon);
    }
    let v = dupesift_db::open_file(&db_path).expect("reopen");
    let fp = FingerprintsRepo::new(v.conn())
        .get(id)
        .expect("get fp")
        .expect("fp exists");
    assert_eq!(
        fp.created_at, NOW,
        "an unchanged file must be skipped, not re-fingerprinted (created_at unchanged)"
    );
    assert_eq!(
        FilesRepo::new(v.conn()).list_active().expect("list").len(),
        1,
        "still exactly one file"
    );
}

#[test]
fn byte_identical_copy_reuses_fingerprint_without_decoding() {
    let Some(bins) = bins_or_skip("byte_identical_copy_reuses_fingerprint_without_decoding") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");

    let copy_a = render_source(&bins, dir, "copy_a", "testsrc", 2000, 320, 180, 30, 6)
        .expect("render copy A");
    let copy_b = render_source(&bins, dir, "copy_b", "testsrc", 2000, 320, 180, 30, 6)
        .expect("render copy B");

    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());

    {
        let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
        let mut handler = IndexingHandler::new(handler_db, bins, now);
        drain_burst(&db_path, &[&copy_a], &worker_db, &mut handler, &daemon);
    }

    let bogus = FfmpegBinaries::from_dir(dir);
    {
        let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
        let mut handler = IndexingHandler::new(handler_db, bogus, now);
        drain_burst(&db_path, &[&copy_b], &worker_db, &mut handler, &daemon);
    }

    let v = dupesift_db::open_file(&db_path).expect("reopen");
    let files = FilesRepo::new(v.conn());
    let active = files.list_active().expect("list");
    assert_eq!(
        active.len(),
        2,
        "both copies are indexed — the second via fingerprint reuse, not decode"
    );
    let fps = FingerprintsRepo::new(v.conn());
    let a = active
        .iter()
        .find(|f| f.path.as_str().contains("copy_a"))
        .expect("copy_a row");
    let b = active
        .iter()
        .find(|f| f.path.as_str().contains("copy_b"))
        .expect("copy_b row");
    let fp_a = fps.get(a.id).expect("get").expect("copy_a fp");
    let fp_b = fps.get(b.id).expect("get").expect("copy_b fp");
    assert_eq!(
        fp_b.tier1_global, fp_a.tier1_global,
        "the copy reuses the twin's tier1 fingerprint verbatim"
    );
    assert_eq!(
        fp_b.tier2_temporal, fp_a.tier2_temporal,
        "the copy reuses the twin's tier2 fingerprint verbatim"
    );

    let groups = DuplicateGroupsRepo::new(v.conn());
    let exact = groups
        .list_all()
        .expect("groups")
        .into_iter()
        .filter(|g| g.trust_level == TrustLevel::Exact)
        .count();
    assert_eq!(exact, 1, "the two identical copies form one EXACT group");
}

#[test]
fn initial_scan_enqueues_existing_video_files_only() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    for name in ["a.mp4", "b.mkv", "nested/c.mov"] {
        let p = root.join(name);
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(&p, b"stub").expect("write video stub");
    }
    for name in ["notes.txt", "cover.jpg"] {
        std::fs::write(root.join(name), b"stub").expect("write non-video");
    }

    let db_path = root.join("scan.db");
    let roots = vec![root.to_path_buf()];
    let mut db = dupesift_db::open_file(&db_path).expect("open db");
    let enqueued = enqueue_initial_scan(&mut db, &roots, "scan", NOW, &[]).expect("initial scan");
    assert_eq!(enqueued, 3, "exactly the three video files are enqueued");

    let pending = TaskQueueRepo::new(db.conn())
        .count_by_state(TaskState::Pending)
        .expect("count");
    assert_eq!(pending, 3, "three pending tasks queued");
}

#[test]
fn initial_scan_skips_already_indexed_unchanged_files() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    std::fs::write(root.join("a.mp4"), b"stub-a").expect("write a");
    std::fs::write(root.join("b.mkv"), b"stub-b").expect("write b");

    let db_path = root.join("scan.db");
    let roots = vec![root.to_path_buf()];
    let mut db = dupesift_db::open_file(&db_path).expect("open db");

    assert_eq!(
        enqueue_initial_scan(&mut db, &roots, "scan", NOW, &[]).expect("scan1"),
        2
    );

    {
        let repo = TaskQueueRepo::new(db.conn());
        while let Some(t) = repo.dequeue_next("scan", NOW).expect("dq") {
            repo.mark_done(t.id, NOW).expect("done");
        }
    }

    {
        let files = FilesRepo::new(db.conn());
        for entry in scan_entries(root) {
            files
                .insert(&NewFile {
                    path: entry.path.clone(),
                    size_bytes: i64::try_from(entry.fingerprint.size_bytes).unwrap_or(0),
                    mtime_ns: i64::try_from(entry.fingerprint.mtime_ns).unwrap_or(0),
                    inode: entry
                        .fingerprint
                        .inode
                        .map(|i| i64::try_from(i).unwrap_or(0)),
                    ..Default::default()
                })
                .expect("seed indexed row");
        }
    }

    assert_eq!(
        enqueue_initial_scan(&mut db, &roots, "scan", NOW, &[]).expect("scan2"),
        0,
        "already-indexed unchanged files must not be re-enqueued"
    );

    std::fs::write(root.join("a.mp4"), b"stub-a-now-longer-content").expect("modify a");
    assert_eq!(
        enqueue_initial_scan(&mut db, &roots, "scan", NOW, &[]).expect("scan3"),
        1,
        "a changed file is re-enqueued; the unchanged one is still skipped"
    );
}

/// A case-only rename made while the server was stopped keeps the path key, size and mtime; the
/// scan must still queue it so the stored spelling is updated.
#[cfg(windows)]
#[test]
fn initial_scan_queues_a_case_only_rename_of_an_unchanged_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("lib");
    std::fs::create_dir(&root).expect("lib dir");
    std::fs::write(root.join("clip.mp4"), b"stub").expect("write");
    let mut db = dupesift_db::open_file(&tmp.path().join("scan.db")).expect("open db");
    let entry = scan_entries(&root).into_iter().next().expect("one entry");
    FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(root.join("CLIP.MP4")),
            size_bytes: i64::try_from(entry.fingerprint.size_bytes).unwrap_or(0),
            mtime_ns: i64::try_from(entry.fingerprint.mtime_ns).unwrap_or(0),
            inode: entry
                .fingerprint
                .inode
                .map(|i| i64::try_from(i).unwrap_or(0)),
            ..Default::default()
        })
        .expect("seed old spelling");

    assert_eq!(
        enqueue_initial_scan(&mut db, std::slice::from_ref(&root), "scan", NOW, &[]).expect("scan"),
        1,
        "the new spelling is queued"
    );
}

#[test]
fn initial_scan_streams_large_corpus_across_batch_boundaries() {
    const N: usize = 5_000;

    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    for i in 0..N {
        std::fs::write(root.join(format!("v{i:05}.mp4")), b"stub").expect("write video");
    }

    let db_path = root.join("scan.db");
    let roots = vec![root.to_path_buf()];
    let mut db = dupesift_db::open_file(&db_path).expect("open db");

    assert_eq!(
        enqueue_initial_scan(&mut db, &roots, "scan", NOW, &[]).expect("scan"),
        N,
        "every file across all batches is enqueued exactly once"
    );
    let pending = TaskQueueRepo::new(db.conn())
        .count_by_state(TaskState::Pending)
        .expect("count");
    assert_eq!(
        pending, N as u64,
        "one pending task per file, no drops or duplicates"
    );

    assert_eq!(
        enqueue_initial_scan(&mut db, &roots, "scan", NOW, &[]).expect("rescan"),
        0,
        "a second scan re-enqueues nothing"
    );
}

#[test]
fn initial_scan_until_stops_early_when_cancelled() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    for name in ["a.mp4", "b.mkv", "c.mov"] {
        std::fs::write(root.join(name), b"stub").expect("write video");
    }

    let db_path = root.join("scan.db");
    let roots = vec![root.to_path_buf()];
    let mut db = dupesift_db::open_file(&db_path).expect("open db");

    let discovered = std::sync::atomic::AtomicU64::new(0);
    let enqueued =
        enqueue_initial_scan_until(&mut db, &roots, "scan", NOW, &[], &|| true, &discovered)
            .expect("scan");
    assert_eq!(enqueued, 0, "an already-cancelled scan enqueues nothing");

    let discovered = std::sync::atomic::AtomicU64::new(0);
    let enqueued =
        enqueue_initial_scan_until(&mut db, &roots, "scan", NOW, &[], &|| false, &discovered)
            .expect("scan");
    assert_eq!(enqueued, 3, "without cancel the whole corpus is enqueued");
    assert_eq!(
        discovered.load(std::sync::atomic::Ordering::Relaxed),
        3,
        "discovered counter tracks the enqueued total for the live UI indicator"
    );
}

#[test]
fn directory_checkpoint_rewalks_completed_children_after_offline_change() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("library");
    let child_a = root.join("a");
    let child_b = root.join("b");
    std::fs::create_dir_all(&child_a).unwrap();
    std::fs::create_dir(&child_b).unwrap();
    let db_path = tmp.path().join("scan.db");
    let normalized = NormalizedPath::new(&root);
    let observer = dupesift_db::open_file(&db_path).unwrap();
    {
        let mut db = dupesift_db::open_file(&db_path).unwrap();
        let stopped = || {
            observer
                .conn()
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM scan_directories WHERE path=?1 AND done=1)",
                    [NormalizedPath::new(&child_a).as_str()],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap()
        };
        assert_eq!(
            enqueue_initial_scan_until(
                &mut db,
                std::slice::from_ref(&root),
                "scan",
                NOW,
                &[],
                &stopped,
                &std::sync::atomic::AtomicU64::new(0),
            )
            .unwrap(),
            0
        );
        assert!(stopped(), "cancel deterministically after A completes");
        let completed: i64 = db
            .conn()
            .query_row(
                "SELECT completed FROM scan_runs WHERE root=?1",
                [normalized.as_str()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(completed, 0);
    }
    drop(observer);
    std::fs::write(child_a.join("offline.mp4"), b"new video").unwrap();
    let mut db = dupesift_db::open_file(&db_path).unwrap();
    assert_eq!(
        enqueue_initial_scan(&mut db, &[root], "scan", NOW, &[]).unwrap(),
        1
    );
    let tasks = TaskQueueRepo::new(db.conn())
        .list_by_state(TaskState::Pending)
        .unwrap();
    assert_eq!(tasks.len(), 1);
    let change: ChangeTask = dupesift_core::decode(tasks[0].payload.as_deref().unwrap()).unwrap();
    assert_eq!(
        change.path,
        NormalizedPath::new(child_a.join("offline.mp4"))
    );
}

#[test]
fn directory_checkpoint_unchanged_rewalk_can_be_cancelled_without_completing_root() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("library");
    let child_a = root.join("a");
    let child_b = root.join("b");
    std::fs::create_dir_all(&child_a).unwrap();
    std::fs::create_dir(&child_b).unwrap();
    std::fs::write(child_a.join("unchanged.mp4"), b"same").unwrap();
    let db_path = tmp.path().join("scan.db");
    let mut db = dupesift_db::open_file(&db_path).unwrap();
    for entry in scan_entries(&root) {
        FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: entry.path,
                size_bytes: i64::try_from(entry.fingerprint.size_bytes).unwrap(),
                mtime_ns: i64::try_from(entry.fingerprint.mtime_ns).unwrap(),
                inode: entry.fingerprint.inode.map(u64::cast_signed),
                ..Default::default()
            })
            .unwrap();
    }
    let normalized = NormalizedPath::new(&root);
    db.transaction(|conn| {
        let checkpoint = dupesift_db::repo::ScanCheckpointRepo::new(conn);
        checkpoint.begin(
            normalized.as_str(),
            &dupesift_core::encode(&Vec::<String>::new())?,
        )?;
        checkpoint.add(normalized.as_str(), NormalizedPath::new(&child_a).as_str())?;
        checkpoint.add(normalized.as_str(), NormalizedPath::new(&child_b).as_str())?;
        checkpoint.finish_directory(normalized.as_str(), normalized.as_str())?;
        checkpoint.finish_directory_stats(
            normalized.as_str(),
            NormalizedPath::new(&child_a).as_str(),
            1,
            4,
        )
    })
    .unwrap();
    // Cancel after the root is re-walked, before completed A is re-walked.
    let observer = dupesift_db::open_file(&db_path).unwrap();
    let stopped = || {
        observer.conn().query_row(
        "SELECT EXISTS(SELECT 1 FROM scan_directories WHERE path=?1 AND done=1) AND EXISTS(SELECT 1 FROM scan_directories WHERE path=?2 AND done=0)",
        [normalized.as_str(), NormalizedPath::new(&child_a).as_str()], |r| r.get::<_, bool>(0),
    ).unwrap()
    };
    assert_eq!(
        enqueue_initial_scan_until(
            &mut db,
            std::slice::from_ref(&root),
            "scan",
            NOW,
            &[],
            &stopped,
            &std::sync::atomic::AtomicU64::new(0),
        )
        .unwrap(),
        0
    );
    assert!(stopped(), "cancel while completed A awaits re-walk");
    let completed: i64 = db
        .conn()
        .query_row("SELECT completed FROM scan_runs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(completed, 0);
    assert_eq!(
        enqueue_initial_scan(&mut db, &[root], "scan", NOW, &[]).unwrap(),
        0
    );
    let stats = dupesift_db::repo::ScanStateRepo::new(db.conn())
        .get(&normalized)
        .unwrap()
        .unwrap();
    assert_eq!((stats.files_seen, stats.bytes_seen), (1, 4));
    assert_eq!(
        TaskQueueRepo::new(db.conn())
            .count_pending_by_kind("scan")
            .unwrap(),
        0
    );
}

#[test]
fn directory_checkpoint_survives_reopen_and_retries_failed_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("library");
    std::fs::create_dir(&root).unwrap();
    let pending = root.join("pending");
    let db_path = tmp.path().join("scan.db");
    let normalized = NormalizedPath::new(&root);
    {
        let mut db = dupesift_db::open_file(&db_path).unwrap();
        db.transaction(|conn| {
            let checkpoint = dupesift_db::repo::ScanCheckpointRepo::new(conn);
            checkpoint.begin(
                normalized.as_str(),
                &dupesift_core::encode(&Vec::<String>::new())?,
            )?;
            checkpoint.add(normalized.as_str(), NormalizedPath::new(&pending).as_str())?;
            checkpoint.finish_directory(normalized.as_str(), normalized.as_str())
        })
        .unwrap();
    }
    let mut db = dupesift_db::open_file(&db_path).unwrap();
    assert!(enqueue_initial_scan(&mut db, std::slice::from_ref(&root), "scan", NOW, &[]).is_err());
    let unfinished: i64 = db
        .conn()
        .query_row("SELECT completed FROM scan_runs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(unfinished, 0);
    std::fs::create_dir(&pending).unwrap();
    std::fs::write(pending.join("sample.mp4"), b"synthetic video").unwrap();
    assert_eq!(
        enqueue_initial_scan(&mut db, &[root], "scan", NOW, &[]).unwrap(),
        1
    );
    assert!(
        dupesift_db::repo::ScanCheckpointRepo::new(db.conn())
            .next(normalized.as_str())
            .unwrap()
            .is_none()
    );
    assert_eq!(
        TaskQueueRepo::new(db.conn())
            .count_pending_by_kind("scan")
            .unwrap(),
        1
    );
}

#[test]
fn corrupted_files_fail_individually_while_the_daemon_keeps_going() {
    let Some(bins) = bins_or_skip("corrupted_files_fail_individually_while_the_daemon_keeps_going")
    else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");

    let valid =
        render_source(&bins, dir, "valid", "testsrc", 2000, 320, 180, 30, 6).expect("render valid");

    let zero = dir.join("zero.mp4");
    std::fs::write(&zero, b"").expect("write zero-byte file");

    let random = dir.join("random.mp4");
    let noise: Vec<u8> = (0..4096u32)
        .map(|i| i.wrapping_mul(31).wrapping_add(7).to_le_bytes()[0])
        .collect();
    std::fs::write(&random, &noise).expect("write random file");

    let truncated = dir.join("truncated.mp4");
    let head = std::fs::read(&valid).expect("read valid");
    assert!(
        head.len() > 128,
        "render is larger than the truncation point"
    );
    std::fs::write(&truncated, &head[..128]).expect("write truncated file");

    let order = [&valid, &zero, &random, &truncated];
    let changes: Vec<ChangeTask> = order
        .iter()
        .map(|p| ChangeTask {
            path: NormalizedPath::new(p),
            change: ChangeKind::Upsert,
            size_bytes: 0,
        })
        .collect();
    {
        let mut db = dupesift_db::open_file(&db_path).expect("open db");
        let n = enqueue_changes(&mut db, &changes, "scan", 0, NOW).expect("enqueue");
        assert_eq!(n, 4, "all four changes enqueued");
    }

    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler = IndexingHandler::new(handler_db, bins, now);
    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());
    let mut processed = 0;
    while daemon
        .step(&worker_db, &mut handler, NOW)
        .expect("step")
        .is_some()
    {
        processed += 1;
        assert!(processed <= 4, "drained more tasks than enqueued");
    }
    assert_eq!(processed, 4, "every task was claimed and resolved");

    let verify = dupesift_db::open_file(&db_path).expect("reopen db");
    let queue = TaskQueueRepo::new(verify.conn());
    assert_eq!(
        queue.count_by_state(TaskState::Done).expect("done count"),
        1,
        "only the valid file's task finished"
    );
    let failed = queue.list_by_state(TaskState::Failed).expect("failed rows");
    assert_eq!(failed.len(), 3, "the three corrupt files each failed");
    for task in &failed {
        let reason = task.last_error.as_deref().unwrap_or("");
        assert!(
            !reason.is_empty(),
            "a failed task records why it failed: {task:?}"
        );
    }

    let files = FilesRepo::new(verify.conn());
    let active = files.list_active().expect("list files");
    assert_eq!(active.len(), 1, "exactly the valid file is indexed");
    let fps = FingerprintsRepo::new(verify.conn());
    assert!(
        fps.get(active[0].id).expect("get fp").is_some(),
        "the valid file has a fingerprint"
    );
}

#[tokio::test]
async fn concurrent_indexing_runs_rebuild_exactly_once() {
    let Some(bins) = bins_or_skip("concurrent_indexing_runs_rebuild_exactly_once") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");

    let copy_a = render_source(&bins, dir, "copy_a", "testsrc", 2000, 320, 180, 30, 6)
        .expect("render copy A");
    let copy_b = render_source(&bins, dir, "copy_b", "testsrc", 2000, 320, 180, 30, 6)
        .expect("render copy B");
    let other1 = render_source(&bins, dir, "other1", "mandelbrot", 2000, 320, 180, 30, 6)
        .expect("render other1");
    let other2 = render_source(&bins, dir, "other2", "mandelbrot", 2000, 320, 180, 30, 7)
        .expect("render other2");

    let changes: Vec<ChangeTask> = [&copy_a, &copy_b, &other1, &other2]
        .iter()
        .map(|p| ChangeTask {
            path: NormalizedPath::new(p),
            change: ChangeKind::Upsert,
            size_bytes: 0,
        })
        .collect();
    {
        let mut db = dupesift_db::open_file(&db_path).expect("open db");
        let n = enqueue_changes(&mut db, &changes, "scan", 0, NOW).expect("enqueue");
        assert_eq!(n, 4, "all changes enqueued");
    }

    let token = ShutdownToken::new();
    let _stop = StopOnDrop(token.clone());
    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let handler = IndexingHandler::new(handler_db, bins, now);

    let throttle_control = std::sync::Arc::new(dupesift_daemon::ThrottleControl::default());
    throttle_control.set_level(dupesift_ipc::CpuThrottle::Full);
    let run_controller = std::sync::Arc::new(dupesift_daemon::RunController::always_on(
        std::sync::Arc::clone(&throttle_control),
    ));

    let config = DaemonConfig {
        scan_pass: std::sync::Arc::default(),
        kind: "scan".to_owned(),
        poll_interval: std::time::Duration::from_millis(50),
        throttle: dupesift_daemon::ThrottleConfig {
            idle_workers: 4,
            ..Default::default()
        },
        throttle_control,
        run_controller,
    };
    let daemon = Daemon::new(config);

    let db = dupesift_db::open_file(&db_path).expect("open daemon db");
    let run_token = token.clone();
    // The clock must advance: a task the handler reports busy is requeued at `now + backoff`, and a
    // frozen clock never reaches it (loaded Linux CI runner, 2026-12-04).
    let started = std::time::Instant::now();
    let daemon_task = tokio::spawn(async move {
        daemon
            .run_async_throttled(
                db,
                handler,
                run_token,
                move || NOW + i64::try_from(started.elapsed().as_secs()).unwrap_or(i64::MAX),
                || dupesift_daemon::Activity::Idle,
            )
            .await
    });

    let verify = dupesift_db::open_file(&db_path).expect("reopen verification db");
    let queue = TaskQueueRepo::new(verify.conn());
    let groups = DuplicateGroupsRepo::new(verify.conn());
    // Wait for every group asserted below, not just an empty queue or the first commit.
    let drained = || {
        queue.count_by_state(TaskState::Pending).ok() == Some(0)
            && queue.count_by_state(TaskState::Running).ok() == Some(0)
            && groups
                .list_all()
                .is_ok_and(|all| all.iter().any(|g| g.trust_level == TrustLevel::Exact))
            && very_likely_groups(&verify).len() >= 2
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !drained() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(drained(), "not settled in time: {}", queue_states(&queue));
    token.trigger();

    let stats = daemon_task.await.expect("join daemon").expect("daemon run");
    assert_eq!(stats.processed, 4, "exactly four files processed");

    let files = FilesRepo::new(verify.conn());
    let active = files.list_active().expect("list files");
    assert_eq!(active.len(), 4, "four files indexed");

    let exact: Vec<_> = groups
        .list_all()
        .expect("list groups")
        .into_iter()
        .filter(|g| g.trust_level == TrustLevel::Exact)
        .collect();
    assert_eq!(exact.len(), 1, "exactly one EXACT group formed");

    let very = very_likely_groups(&verify);
    assert_eq!(very.len(), 2, "exactly two VERY_LIKELY groups formed");
}

#[test]
fn concurrent_indexing_runs_rebuild_exactly_once_sync() {
    let Some(bins) = bins_or_skip("concurrent_indexing_runs_rebuild_exactly_once_sync") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");

    let copy_a = render_source(&bins, dir, "copy_a", "testsrc", 2000, 320, 180, 30, 6)
        .expect("render copy A");
    let copy_b = render_source(&bins, dir, "copy_b", "testsrc", 2000, 320, 180, 30, 6)
        .expect("render copy B");

    let changes: Vec<ChangeTask> = [&copy_a, &copy_b]
        .iter()
        .map(|p| ChangeTask {
            path: NormalizedPath::new(p),
            change: ChangeKind::Upsert,
            size_bytes: 0,
        })
        .collect();
    {
        let mut db = dupesift_db::open_file(&db_path).expect("open db");
        let n = enqueue_changes(&mut db, &changes, "scan", 0, NOW).expect("enqueue");
        assert_eq!(n, 2);
    }

    let token = ShutdownToken::new();
    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let handler = IndexingHandler::new(handler_db, bins, now);

    let throttle_control = std::sync::Arc::new(dupesift_daemon::ThrottleControl::default());
    throttle_control.set_level(dupesift_ipc::CpuThrottle::Full);
    let run_controller = std::sync::Arc::new(dupesift_daemon::RunController::always_on(
        std::sync::Arc::clone(&throttle_control),
    ));

    let config = DaemonConfig {
        scan_pass: std::sync::Arc::default(),
        kind: "scan".to_owned(),
        poll_interval: std::time::Duration::from_millis(50),
        throttle: dupesift_daemon::ThrottleConfig {
            idle_workers: 2,
            ..Default::default()
        },
        throttle_control,
        run_controller,
    };
    let daemon = Daemon::new(config);

    let run_token = token.clone();
    let shutdown_trigger = token.clone();
    let db_path_clone = db_path.clone();

    // A frozen clock never reaches a task requeued after Busy (enqueued_at = now + backoff).
    let started = std::time::Instant::now();
    let join_handle = std::thread::spawn(move || {
        let mut worker_db = dupesift_db::open_file(&db_path_clone).expect("open daemon db");
        let mut handler = handler;
        let stats = daemon
            .run_throttled(
                &mut worker_db,
                &mut handler,
                &run_token,
                move || NOW + i64::try_from(started.elapsed().as_secs()).unwrap_or(i64::MAX),
                || dupesift_daemon::Activity::Idle,
            )
            .expect("run_throttled");
        (stats, handler)
    });

    let verify = dupesift_db::open_file(&db_path).expect("reopen verification db");
    let queue = TaskQueueRepo::new(verify.conn());
    let groups = DuplicateGroupsRepo::new(verify.conn());
    // An empty queue does not mean the trailing match has run; its EXACT group shows it has.
    let drained = crate::common::wait_until(crate::common::CONDITION_DEADLINE, || {
        queue.count_by_state(TaskState::Pending).ok() == Some(0)
            && queue.count_by_state(TaskState::Running).ok() == Some(0)
            && groups
                .list_all()
                .is_ok_and(|all| all.iter().any(|g| g.trust_level == TrustLevel::Exact))
    });
    shutdown_trigger.trigger();
    assert!(
        drained,
        "tasks failed to drain (pending and running) in time"
    );

    let (stats, handler) = join_handle.join().expect("join");
    assert_eq!(stats.processed, 2);
    assert_eq!(
        handler.rebuild_count(),
        1,
        "trailing matching reconstruction must be run exactly once"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn capped_fallback_pass_queues_and_drains_a_densify_revisit() {
    let Some(bins) = bins_or_skip("capped_fallback_pass_queues_and_drains_a_densify_revisit")
    else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");

    let clip = dir.join("mpeg2_clip.mp4");
    let status = std::process::Command::new(bins.ffmpeg())
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("mandelbrot=size=320x180:rate=30")
        .args(["-t", "6", "-c:v", "mpeg2video", "-b:v", "2M", "-bitexact"])
        .arg(&clip)
        .status()
        .expect("spawn ffmpeg render");
    assert!(status.success(), "mpeg2 render failed");
    let copy = dir.join("mpeg2_copy.mp4");
    std::fs::copy(&clip, &copy).expect("copy clip");

    {
        let mut db = dupesift_db::open_file(&db_path).expect("open db");
        let changes: Vec<ChangeTask> = [&clip, &copy]
            .iter()
            .map(|p| ChangeTask {
                path: NormalizedPath::new(p),
                change: ChangeKind::Upsert,
                size_bytes: 0,
            })
            .collect();
        enqueue_changes(&mut db, &changes, "scan", 0, NOW).expect("enqueue");
    }

    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler = IndexingHandler::new(handler_db, bins, now).with_fallback_budget(2);
    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());

    daemon
        .step(&worker_db, &mut handler, NOW)
        .expect("step clip")
        .expect("clip task processed");
    let verify = dupesift_db::open_file(&db_path).expect("reopen db");
    let pending = TaskQueueRepo::new(verify.conn())
        .list_by_state(TaskState::Pending)
        .expect("pending");
    let densify: Vec<_> = pending
        .iter()
        .filter(|t| t.priority == dupesift_daemon::DENSIFY_PRIORITY)
        .collect();
    assert_eq!(densify.len(), 1, "one densify revisit queued: {pending:?}");
    let revisit = ChangeTask::from_payload(densify[0].payload.as_deref().expect("payload"))
        .expect("decode payload");
    assert_eq!(revisit.change, ChangeKind::Densify);
    assert_eq!(revisit.path, NormalizedPath::new(&clip));

    daemon
        .step(&worker_db, &mut handler, NOW)
        .expect("step copy")
        .expect("copy task processed");

    let tier2_timestamps = |conn: &Database, path: &PathBuf| -> Vec<u64> {
        let files = FilesRepo::new(conn.conn());
        let row = files
            .find_by_path(&NormalizedPath::new(path))
            .expect("find")
            .expect("row");
        let fp = FingerprintsRepo::new(conn.conn())
            .get(row.id)
            .expect("get fp")
            .expect("fp");
        dupesift_fingerprint::format::decode_tier2(fp.tier2_temporal.as_deref().expect("tier2"))
            .expect("decode tier2")
            .scenes
            .iter()
            .map(|s| s.timestamp_ms)
            .collect()
    };
    // The strided first pass decodes `budget` points `stride` grid steps apart; whether the last point
    // lands on the clip tail depends on the grid, so check the spread and the skipped point instead.
    let grid = dupesift_core::UNIFORM_SAMPLE_GRID_MS;
    let capped = tier2_timestamps(&verify, &clip);
    assert!(
        capped.len() == 2 && capped[0] == 0 && capped[1] > grid,
        "strided first pass spreads its two points past the first grid step: {capped:?}"
    );
    assert!(
        !capped.contains(&grid),
        "capped pass cannot contain a grid point it never decoded: {capped:?}"
    );
    assert_eq!(
        capped,
        tier2_timestamps(&verify, &copy),
        "twin copy inherited the capped fingerprint verbatim"
    );

    // Audio already extracted for both copies describes the same bytes; densify must keep it.
    let audio_of = |path: &PathBuf| -> Option<Vec<u8>> {
        let id = FilesRepo::new(verify.conn())
            .find_by_path(&NormalizedPath::new(path))
            .expect("find")
            .expect("row")
            .id;
        dupesift_db::repo::FingerprintSignalsRepo::new(verify.conn())
            .get(id)
            .expect("signals")
            .expect("signals row")
            .audio_fingerprint
    };
    for (path, blob) in [(&clip, b"synthetic-audio-a"), (&copy, b"synthetic-audio-b")] {
        let id = FilesRepo::new(verify.conn())
            .find_by_path(&NormalizedPath::new(path))
            .expect("find")
            .expect("row")
            .id;
        verify
            .conn()
            .execute(
                "UPDATE fingerprint_signals SET audio_fingerprint=?1 WHERE file_id=?2",
                (blob.as_slice(), id.0),
            )
            .expect("seed audio");
    }

    daemon
        .step(&worker_db, &mut handler, NOW)
        .expect("step densify")
        .expect("densify task processed");
    assert_eq!(
        audio_of(&clip).as_deref(),
        Some(&b"synthetic-audio-a"[..]),
        "densify kept the clip's audio"
    );
    assert_eq!(
        audio_of(&copy).as_deref(),
        Some(&b"synthetic-audio-b"[..]),
        "densify kept the twin's audio"
    );
    assert!(
        daemon
            .step(&worker_db, &mut handler, NOW)
            .expect("step empty")
            .is_none(),
        "queue fully drained after the revisit"
    );

    let dense = tier2_timestamps(&verify, &clip);
    assert!(
        dense.contains(&grid),
        "densify restored the dropped grid point: {dense:?}"
    );
    assert!(
        dense.len() >= capped.len(),
        "densify never loses scenes: {} -> {}",
        capped.len(),
        dense.len()
    );
    assert_eq!(
        dense,
        tier2_timestamps(&verify, &copy),
        "densify fanned the dense fingerprint out to the twin copy"
    );
    assert!(
        RegroupQueueRepo::new(verify.conn())
            .is_empty()
            .expect("regroup_queue"),
        "regroup delta consumed after the densify burst"
    );
    let groups = DuplicateGroupsRepo::new(verify.conn());
    let exact: Vec<_> = groups
        .list_all()
        .expect("list groups")
        .into_iter()
        .filter(|g| g.trust_level == TrustLevel::Exact)
        .collect();
    assert_eq!(exact.len(), 1, "one EXACT group, got {exact:?}");
    assert_eq!(
        groups.list_members(exact[0].id).expect("members").len(),
        2,
        "both copies grouped"
    );
}

/// 파일의 실제 (크기, mtime 나노초). 부분 지문은 DB 신원이 디스크와 같을 때만 만들어진다.
fn disk_identity(path: &Path) -> (i64, i64) {
    let meta = std::fs::metadata(path).expect("stat");
    let mtime = meta
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after epoch")
        .as_nanos();
    (
        i64::try_from(meta.len()).expect("size fits"),
        i64::try_from(mtime).expect("mtime fits"),
    )
}

fn seed_h264_partial_fixture(
    db_path: &Path,
    file_path: &Path,
) -> (NormalizedPath, dupesift_core::types::FileId, (i64, i64)) {
    std::fs::write(file_path, b"not valid h264 content").expect("write stub h264 file");
    let (size_bytes, mtime_ns) = disk_identity(file_path);
    let norm = NormalizedPath::new(file_path.to_string_lossy().as_ref());
    let db = dupesift_db::open_file(db_path).expect("open db");
    let id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: norm.clone(),
            size_bytes,
            mtime_ns,
            codec: Some(Codec::H264),
            ..Default::default()
        })
        .expect("insert h264 row");
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id: id,
            tier1_global: vec![1, 2, 3],
            tier2_temporal: None,
            format_version: 1,
            created_at: NOW,
        })
        .expect("seed fingerprint");
    (norm, id, (size_bytes, mtime_ns))
}

fn drain_one_h264_partial(db_path: &Path, norm: &NormalizedPath, bins: &FfmpegBinaries) {
    {
        let mut db = dupesift_db::open_file(db_path).expect("open db");
        enqueue_changes(
            &mut db,
            &[ChangeTask {
                path: norm.clone(),
                change: ChangeKind::PartialFingerprint,
                size_bytes: 0,
            }],
            "scan",
            -200,
            NOW,
        )
        .expect("enqueue partial");
    }
    let handler_db = dupesift_db::open_file(db_path).expect("open handler db");
    let mut handler = IndexingHandler::new(handler_db, bins.clone(), now).with_partial_clips(true);
    let worker_db = dupesift_db::open_file(db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());
    daemon
        .step(&worker_db, &mut handler, NOW)
        .expect("step")
        .expect("partial task processed");
}

#[test]
fn h264_partial_content_fail_stamps_skip_marker_and_self_heals() {
    let Some(bins) = bins_or_skip("h264_partial_content_fail_stamps_skip_marker_and_self_heals")
    else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("h264.db");
    let (norm, file_id, (size, mtime)) = seed_h264_partial_fixture(&db_path, &dir.join("clip.mp4"));

    drain_one_h264_partial(&db_path, &norm, &bins);

    {
        let verify = dupesift_db::open_file(&db_path).expect("reopen db");
        let marker = FingerprintsRepo::new(verify.conn())
            .get_partial_skip(file_id)
            .expect("get marker")
            .expect("decode-failed skip marker must be stamped on content error");
        assert_eq!(
            marker.reason, "decode-failed",
            "skip marker reason must be 'decode-failed'",
        );
        assert_eq!((marker.size_bytes, marker.mtime_ns), (size, mtime));
        let pending_partial = TaskQueueRepo::new(verify.conn())
            .list_by_state(TaskState::Pending)
            .expect("pending")
            .iter()
            .filter(|t| {
                t.payload
                    .as_deref()
                    .and_then(|p| ChangeTask::from_payload(p).ok())
                    .is_some_and(|c| c.change == ChangeKind::PartialFingerprint)
            })
            .count();
        assert_eq!(
            pending_partial, 0,
            "the partial task reached DONE, not stuck PENDING",
        );
    }

    drain_one_h264_partial(&db_path, &norm, &bins);
    {
        let verify = dupesift_db::open_file(&db_path).expect("reopen db");
        let marker = FingerprintsRepo::new(verify.conn())
            .get_partial_skip(file_id)
            .expect("get marker")
            .expect("marker must still be present after second pass");
        assert_eq!(
            marker.reason, "decode-failed",
            "marker reason unchanged after restart DONE-skip",
        );
    }
}

#[test]
fn h264_partial_decode_fail_skip_self_heals_on_replace() {
    let Some(bins) = bins_or_skip("h264_partial_decode_fail_skip_self_heals_on_replace") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("h264_heal.db");
    let (norm, file_id, (size, _)) = seed_h264_partial_fixture(&db_path, &dir.join("clip.mp4"));

    drain_one_h264_partial(&db_path, &norm, &bins);
    {
        let verify = dupesift_db::open_file(&db_path).expect("reopen db");
        FingerprintsRepo::new(verify.conn())
            .get_partial_skip(file_id)
            .expect("get marker")
            .expect("initial decode-failed marker must be stamped");
    }

    // 파일을 실제로 바꾸고(크기가 달라진다), 기본 재인덱싱이 하듯 DB 신원을 디스크 값으로 갱신한다.
    std::fs::write(
        norm.to_native_path(),
        b"replaced: still not valid h264 content, but longer",
    )
    .expect("replace file");
    let (new_size, new_mtime) = disk_identity(&norm.to_native_path());
    assert_ne!(new_size, size, "the replacement has a different size");
    {
        let db = dupesift_db::open_file(&db_path).expect("open db");
        FilesRepo::new(db.conn())
            .update_metadata(
                file_id,
                &NewFile {
                    path: norm.clone(),
                    size_bytes: new_size,
                    mtime_ns: new_mtime,
                    codec: Some(Codec::H264),
                    ..Default::default()
                },
            )
            .expect("update file identity to the replacement");
    }

    drain_one_h264_partial(&db_path, &norm, &bins);
    {
        let verify = dupesift_db::open_file(&db_path).expect("reopen db");
        let refreshed = FingerprintsRepo::new(verify.conn())
            .get_partial_skip(file_id)
            .expect("get marker")
            .expect("marker must be re-stamped at the replacement identity");
        assert_eq!(
            (refreshed.size_bytes, refreshed.mtime_ns),
            (new_size, new_mtime),
            "re-stamped marker carries the replacement identity",
        );
        assert_eq!(refreshed.reason, "decode-failed");
    }
}

/// MP4 끝에 `free` box를 붙여 5MiB 빠른 해시 한도보다 크게 만든다. 디코드 결과는 그대로다.
/// `tail`은 box 마지막 바이트로, 빠른 해시의 마지막 표본 구간에 들어간다.
fn pad_mp4(src: &Path, dst: &Path, total: usize, tail: u8) {
    let mut bytes = std::fs::read(src).expect("read mp4");
    let box_len = total - bytes.len();
    let box_len_u32 = u32::try_from(box_len).expect("free box fits u32");
    bytes.extend_from_slice(&box_len_u32.to_be_bytes());
    bytes.extend_from_slice(b"free");
    bytes.resize(total - 1, 0);
    bytes.push(tail);
    std::fs::write(dst, bytes).expect("write padded mp4");
}

const PADDED_SIZE: usize = 6 * 1024 * 1024;

fn row_of(db: &Database, path: &Path) -> dupesift_db::repo::FileRecord {
    FilesRepo::new(db.conn())
        .find_by_path(&NormalizedPath::new(path))
        .expect("find")
        .expect("row exists")
}

fn exact_groups(db: &Database) -> Vec<Vec<i64>> {
    let groups = DuplicateGroupsRepo::new(db.conn());
    groups
        .list_all()
        .expect("groups")
        .into_iter()
        .filter(|g| g.trust_level == TrustLevel::Exact)
        .map(|g| {
            let mut members: Vec<i64> = groups
                .list_members(g.id)
                .expect("members")
                .into_iter()
                .map(|id| id.0)
                .collect();
            members.sort_unstable();
            members
        })
        .collect()
}

#[test]
fn unique_size_file_stores_only_the_sample_hash() {
    let Some(bins) = bins_or_skip("unique_size_file_stores_only_the_sample_hash") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");
    let src = render_source(&bins, dir, "src", "testsrc", 2000, 320, 180, 30, 6).expect("render");
    let solo = dir.join("solo.mp4");
    pad_mp4(&src, &solo, PADDED_SIZE, 1);

    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());
    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler = IndexingHandler::new(handler_db, bins, now);
    drain_burst(&db_path, &[&solo], &worker_db, &mut handler, &daemon);

    let v = dupesift_db::open_file(&db_path).expect("reopen");
    let row = row_of(&v, &solo);
    assert_eq!(
        row.content_hash, None,
        "크기가 유일하면 전체 해시를 읽지 않는다"
    );
    assert_eq!(
        row.quick_hash,
        Some(
            dupesift_fingerprint::quick_hash_file(
                &solo,
                std::fs::metadata(&solo).unwrap().len(),
                || false,
                |_| {}
            )
            .unwrap()
        )
    );
    assert_eq!(
        row.quick_hash_version,
        Some(dupesift_fingerprint::QUICK_HASH_VERSION)
    );
    assert!(
        FingerprintsRepo::new(v.conn())
            .get(row.id)
            .expect("fp")
            .is_some(),
        "전체 해시 없이도 지문은 만든다"
    );
    assert_eq!(
        FilesRepo::new(v.conn())
            .count_active_indexed()
            .expect("count"),
        1
    );
}

#[test]
fn same_size_identical_files_become_exact_and_second_reuses_fingerprint() {
    let Some(bins) =
        bins_or_skip("same_size_identical_files_become_exact_and_second_reuses_fingerprint")
    else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");
    let src = render_source(&bins, dir, "src", "testsrc", 2000, 320, 180, 30, 6).expect("render");
    let a = dir.join("a.mp4");
    let b = dir.join("b.mp4");
    pad_mp4(&src, &a, PADDED_SIZE, 7);
    pad_mp4(&src, &b, PADDED_SIZE, 7);

    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());
    {
        let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
        let mut handler = IndexingHandler::new(handler_db, bins.clone(), now);
        drain_burst(&db_path, &[&a], &worker_db, &mut handler, &daemon);
    }
    {
        let v = dupesift_db::open_file(&db_path).expect("reopen");
        assert_eq!(
            row_of(&v, &a).content_hash,
            None,
            "혼자일 때는 해시를 읽지 않는다"
        );
    }
    // 두 번째 파일은 쌍둥이 지문을 재사용해 디코드하지 않아야 한다. FFmpeg가 없는 경로를 줘서
    // 디코드를 시도하면 실패하게 한다(정상 bins로는 디코드해도 통과했다).
    drop(bins);
    {
        let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
        let no_ffmpeg = dupesift_parser::fallback::FfmpegBinaries::new(
            dir.join("missing-ffmpeg"),
            dir.join("missing-ffprobe"),
        );
        let mut handler = IndexingHandler::new(handler_db, no_ffmpeg, now);
        drain_burst(&db_path, &[&b], &worker_db, &mut handler, &daemon);
    }

    let v = dupesift_db::open_file(&db_path).expect("reopen");
    let row_a = row_of(&v, &a);
    let row_b = row_of(&v, &b);
    let expected = dupesift_fingerprint::hash_file(&a).expect("hash a");
    assert_eq!(
        row_a.content_hash,
        Some(expected),
        "peer가 생기면 먼저 있던 파일도 전체 해시를 갖는다"
    );
    assert_eq!(row_b.content_hash, Some(expected));
    assert!(row_a.quick_hash.is_some() && row_a.quick_hash == row_b.quick_hash);
    let fps = FingerprintsRepo::new(v.conn());
    assert_eq!(
        fps.get(row_b.id).expect("fp").expect("b fp").tier1_global,
        fps.get(row_a.id).expect("fp").expect("a fp").tier1_global,
        "두 번째 파일은 쌍둥이 지문을 재사용한다"
    );
    assert_eq!(exact_groups(&v), vec![vec![row_a.id.0, row_b.id.0]]);
}

#[test]
fn same_size_different_content_skips_full_hash() {
    let Some(bins) = bins_or_skip("same_size_different_content_skips_full_hash") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");
    let src = render_source(&bins, dir, "src", "testsrc", 2000, 320, 180, 30, 6).expect("render");
    let a = dir.join("a.mp4");
    let b = dir.join("b.mp4");
    pad_mp4(&src, &a, PADDED_SIZE, 0x00);
    pad_mp4(&src, &b, PADDED_SIZE, 0xFF);

    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());
    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler = IndexingHandler::new(handler_db, bins, now);
    drain_burst(&db_path, &[&a], &worker_db, &mut handler, &daemon);
    drain_burst(&db_path, &[&b], &worker_db, &mut handler, &daemon);

    let v = dupesift_db::open_file(&db_path).expect("reopen");
    let row_a = row_of(&v, &a);
    let row_b = row_of(&v, &b);
    assert!(row_a.quick_hash.is_some() && row_b.quick_hash.is_some());
    assert_ne!(row_a.quick_hash, row_b.quick_hash);
    assert_eq!(
        (row_a.content_hash, row_b.content_hash),
        (None, None),
        "빠른 해시가 다르면 전체 해시를 읽지 않는다"
    );
    assert!(exact_groups(&v).is_empty(), "내용이 다르면 EXACT가 아니다");
}

#[test]
fn legacy_visual_row_is_compared_on_its_own_reindex() {
    let Some(bins) = bins_or_skip("legacy_visual_row_is_compared_on_its_own_reindex") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");
    let src = render_source(&bins, dir, "src", "testsrc", 2000, 320, 180, 30, 6).expect("render");
    let a = dir.join("a.mp4");
    let b = dir.join("b.mp4");
    pad_mp4(&src, &a, PADDED_SIZE, 3);
    pad_mp4(&src, &b, PADDED_SIZE, 3);

    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());
    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler = IndexingHandler::new(handler_db, bins, now);
    drain_burst(&db_path, &[&a], &worker_db, &mut handler, &daemon);
    // v026 이전 행처럼 만든다: 전체 해시만 있고 빠른 해시는 없다.
    let full = dupesift_fingerprint::hash_file(&a).expect("hash a");
    {
        let v = dupesift_db::open_file(&db_path).expect("reopen");
        let id = row_of(&v, &a).id;
        v.conn()
            .execute(
                "UPDATE files SET content_hash = ?1, quick_hash = NULL, quick_hash_version = NULL WHERE id = ?2",
                rusqlite::params![full.as_bytes().as_slice(), id.0],
            )
            .expect("make legacy row");
    }
    drain_burst(&db_path, &[&b], &worker_db, &mut handler, &daemon);

    // A peer read cannot certify the legacy row's visual evidence.
    assert_eq!(row_of(&worker_db, &a).quick_hash, None);
    assert!(exact_groups(&worker_db).is_empty());
    drain_burst(&db_path, &[&a], &worker_db, &mut handler, &daemon);

    let v = dupesift_db::open_file(&db_path).expect("reopen");
    let row_a = row_of(&v, &a);
    let row_b = row_of(&v, &b);
    assert_eq!(
        row_a.quick_hash_version,
        Some(dupesift_fingerprint::QUICK_HASH_VERSION)
    );
    assert!(row_a.quick_hash.is_some());
    assert_eq!(row_a.quick_hash, row_b.quick_hash);
    assert_eq!(row_a.content_hash, Some(full));
    assert_eq!(row_b.content_hash, Some(full));
    assert_eq!(exact_groups(&v), vec![vec![row_a.id.0, row_b.id.0]]);
}

#[test]
fn peer_changed_on_disk_is_not_used_as_twin() {
    let Some(bins) = bins_or_skip("peer_changed_on_disk_is_not_used_as_twin") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");
    let src = render_source(&bins, dir, "src", "testsrc", 2000, 320, 180, 30, 6).expect("render");
    let a = dir.join("a.mp4");
    let b = dir.join("b.mp4");
    pad_mp4(&src, &a, PADDED_SIZE, 1);

    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());
    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler = IndexingHandler::new(handler_db, bins, now);
    drain_burst(&db_path, &[&a], &worker_db, &mut handler, &daemon);

    // watcher가 반영하기 전에 a가 같은 크기의 다른 내용으로 바뀌었고, b는 그 새 내용과 같다.
    // Set a later mtime explicitly: a short sleep can land in the same mtime tick on coarse clocks.
    let later =
        std::fs::metadata(&a).unwrap().modified().unwrap() + std::time::Duration::from_secs(2);
    pad_mp4(&src, &a, PADDED_SIZE, 2);
    std::fs::File::options()
        .write(true)
        .open(&a)
        .unwrap()
        .set_modified(later)
        .unwrap();
    pad_mp4(&src, &b, PADDED_SIZE, 2);
    drain_burst(&db_path, &[&b], &worker_db, &mut handler, &daemon);

    let v = dupesift_db::open_file(&db_path).expect("reopen");
    assert_eq!(
        row_of(&v, &a).content_hash,
        None,
        "DB 행과 디스크가 다른 peer에는 해시를 쓰지 않는다"
    );
    assert!(
        exact_groups(&v).is_empty(),
        "옛 내용의 지문을 가진 peer를 쌍둥이로 쓰면 안 된다"
    );
}

#[test]
fn restored_deleted_file_resolves_its_size_peer() {
    let Some(bins) = bins_or_skip("restored_deleted_file_resolves_its_size_peer") else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");
    let src = render_source(&bins, dir, "src", "testsrc", 2000, 320, 180, 30, 6).expect("render");
    let x = dir.join("x.mp4");
    let c = dir.join("c.mp4");
    pad_mp4(&src, &x, PADDED_SIZE, 5);

    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());
    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler = IndexingHandler::new(handler_db, bins, now);
    drain_burst(&db_path, &[&x], &worker_db, &mut handler, &daemon);
    {
        let v = dupesift_db::open_file(&db_path).expect("reopen");
        let id = row_of(&v, &x).id;
        FilesRepo::new(v.conn())
            .mark_deleted(id, NOW)
            .expect("soft delete x");
    }
    // x가 지워진 동안 들어온 동일 복사본은 active peer가 없어 해시 없이 인덱싱된다.
    pad_mp4(&src, &c, PADDED_SIZE, 5);
    drain_burst(&db_path, &[&c], &worker_db, &mut handler, &daemon);
    // x가 같은 크기·mtime으로 돌아오면 빠른 복원 경로를 탄다.
    drain_burst(&db_path, &[&x], &worker_db, &mut handler, &daemon);

    let v = dupesift_db::open_file(&db_path).expect("reopen");
    let row_x = row_of(&v, &x);
    let row_c = row_of(&v, &c);
    assert!(row_x.deleted_at.is_none());
    let mut expected = vec![row_x.id.0, row_c.id.0];
    expected.sort_unstable();
    assert_eq!(
        exact_groups(&v),
        vec![expected],
        "복원된 파일도 같은 크기 peer와 EXACT가 된다"
    );
}
