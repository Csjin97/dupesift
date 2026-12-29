use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::common::{InProcessClient, source_seq, splitmix64};

use dupesift_core::types::{Blake3Hash, Codec, FileId, NormalizedPath, Resolution, VideoDuration};
use dupesift_daemon::delete::RemoveOutcome;
use dupesift_daemon::test_support::take_pending_settings;
use dupesift_daemon::{
    ChangeKind, ChangeTask, DaemonRequestHandler, DeleteMode, FileRemover, OsFileRemover,
    ShutdownToken, ThumbnailBinaryOutcome, ThumbnailProvider,
};
use dupesift_db::Database;
use dupesift_db::repo::{
    DuplicateGroupsRepo, FilesRepo, Fingerprint, FingerprintsRepo, MissingHoldsRepo, NewFile,
    NewTask, PartialEdgeSpan, PartialMihRepo, PartialSkipMarker, SimilarityEdge,
    SimilarityEdgesRepo, TaskQueueRepo, TaskState, TrustLevel as DbTrust,
};
use dupesift_fingerprint::format as fp_format;
use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};
use dupesift_ipc::protocol::SettingChange;
use dupesift_ipc::protocol::{ClusterSummary, ReviewDecision, ReviewStatus};
use dupesift_ipc::{
    Action, ActionResult, ClipOverlap, ClusterMemberDetail, DeleteRequest, FileDetail,
    MissingHoldAction, Request, Response, TrustLevel,
};
use dupesift_matcher::partial::durable::{
    BlobSource, PartialClipIndex, rebuild_partial_clip_groups_durable,
};
use dupesift_matcher::partial::partial_clip_params;
use std::sync::atomic::Ordering;

#[derive(Default)]
struct RecordingRemover {
    removed: Mutex<Vec<(String, DeleteMode)>>,
    fail: bool,
}

#[derive(Default)]
struct RestoringRemover {
    trashed: Mutex<Vec<(PathBuf, Vec<u8>)>>,
}

struct LinkFailingRestorer {
    trashed: Mutex<Vec<(PathBuf, Vec<u8>)>>,
}

struct SelectivelyRestoringRemover {
    inner: RestoringRemover,
    blocked: Mutex<Option<String>>,
}

impl SelectivelyRestoringRemover {
    fn new(blocked: &str) -> Self {
        Self {
            inner: RestoringRemover::default(),
            blocked: Mutex::new(Some(blocked.to_owned())),
        }
    }

    fn unblock(&self) {
        *self.blocked.lock().unwrap() = None;
    }
}

impl FileRemover for SelectivelyRestoringRemover {
    fn remove(&self, path: &Path, mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        self.inner.remove(path, mode)
    }

    fn restore(&self, path: &Path) -> std::io::Result<bool> {
        if path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|name| {
                self.blocked
                    .lock()
                    .unwrap()
                    .as_deref()
                    .is_some_and(|blocked| blocked == name)
            })
        {
            return Ok(false);
        }
        self.inner.restore(path)
    }
}

#[derive(Default)]
struct BestLinkFailingRestorer(RestoringRemover);

impl FileRemover for BestLinkFailingRestorer {
    fn remove(&self, path: &Path, mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        self.0.remove(path, mode)
    }
    fn restore(&self, path: &Path) -> std::io::Result<bool> {
        self.0.restore(path)
    }
    fn create_link(
        &self,
        path: &Path,
        keeper: &Path,
        kind: dupesift_ipc::LinkKind,
    ) -> std::io::Result<()> {
        if path.file_name().is_some_and(|name| name == "best.mp4") {
            return Err(std::io::Error::other("synthetic link failure"));
        }
        self.0.create_link(path, keeper, kind)
    }
}

impl FileRemover for RestoringRemover {
    fn remove(&self, path: &Path, _mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        let bytes = std::fs::read(path)?;
        std::fs::remove_file(path)?;
        self.trashed
            .lock()
            .unwrap()
            .push((path.to_path_buf(), bytes));
        Ok(RemoveOutcome::Trashed)
    }

    fn restore(&self, path: &Path) -> std::io::Result<bool> {
        let mut items = self.trashed.lock().unwrap();
        let Some(index) = items.iter().position(|(original, _)| original == path) else {
            return Ok(false);
        };
        let (_, bytes) = items.remove(index);
        std::fs::write(path, bytes)?;
        Ok(true)
    }
}

/// Like a real OS trash: restoring onto an occupied path fails instead of overwriting it.
#[derive(Default)]
struct NoClobberRestoringRemover {
    inner: RestoringRemover,
}

impl FileRemover for NoClobberRestoringRemover {
    fn remove(&self, path: &Path, mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        self.inner.remove(path, mode)
    }

    fn restore(&self, path: &Path) -> std::io::Result<bool> {
        if path.exists() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "trash restore destination is occupied",
            ));
        }
        self.inner.restore(path)
    }
}

impl FileRemover for LinkFailingRestorer {
    fn remove(&self, path: &Path, mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        let bytes = std::fs::read(path)?;
        std::fs::remove_file(path)?;
        self.trashed
            .lock()
            .unwrap()
            .push((path.to_path_buf(), bytes));
        Ok(if mode == DeleteMode::Trash {
            RemoveOutcome::Trashed
        } else {
            RemoveOutcome::PermanentlyDeleted
        })
    }

    fn restore(&self, path: &Path) -> std::io::Result<bool> {
        let mut items = self.trashed.lock().unwrap();
        let Some(index) = items.iter().position(|(original, _)| original == path) else {
            return Ok(false);
        };
        let (_, bytes) = items.remove(index);
        std::fs::write(path, bytes)?;
        Ok(true)
    }

    fn create_link(
        &self,
        path: &Path,
        survivor: &Path,
        _kind: dupesift_ipc::LinkKind,
    ) -> std::io::Result<()> {
        if path.file_name().is_some_and(|name| name == "probe") {
            return std::fs::hard_link(survivor, path);
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "synthetic unsupported filesystem",
        ))
    }
}

impl FileRemover for RecordingRemover {
    fn remove(&self, path: &Path, mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        if self.fail {
            return Err(std::io::Error::other("fake remover failure"));
        }
        self.removed
            .lock()
            .unwrap()
            .push((path.to_string_lossy().into_owned(), mode));
        Ok(match mode {
            DeleteMode::Trash => RemoveOutcome::Trashed,
            DeleteMode::Permanent => RemoveOutcome::PermanentlyDeleted,
        })
    }

    // Groups seeded for this fake use synthetic paths with no file behind them.
    fn kept_copy_present(&self, _path: &Path, _expected_size: i64) -> bool {
        true
    }
}

struct HardDeleteFallbackRemover;

impl FileRemover for HardDeleteFallbackRemover {
    fn remove(&self, _path: &Path, _mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        Ok(RemoveOutcome::PermanentlyDeleted)
    }

    fn kept_copy_present(&self, _path: &Path, _expected_size: i64) -> bool {
        true
    }
}

struct AlwaysAbsentRemover;

impl FileRemover for AlwaysAbsentRemover {
    fn remove(&self, _path: &Path, _mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        Ok(RemoveOutcome::AlreadyAbsent)
    }

    fn kept_copy_present(&self, _path: &Path, _expected_size: i64) -> bool {
        true
    }
}

struct ReplacingOriginalRemover {
    original: PathBuf,
    replacement: Vec<u8>,
}

struct ReplacingAtStageRemover {
    replacement: Vec<u8>,
}

impl FileRemover for ReplacingAtStageRemover {
    fn stage_for_delete(&self, path: &Path, staged: &Path) -> std::io::Result<()> {
        let metadata = std::fs::metadata(path)?;
        let backup = path.with_extension("identity-backup");
        std::fs::rename(path, backup)?;
        std::fs::write(path, &self.replacement)?;
        std::fs::File::options()
            .write(true)
            .open(path)?
            .set_times(std::fs::FileTimes::new().set_modified(metadata.modified()?))?;
        std::fs::rename(path, staged)
    }

    fn remove(&self, _path: &Path, _mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        Err(std::io::Error::other(
            "mutation must not run after identity mismatch",
        ))
    }
}

impl FileRemover for ReplacingOriginalRemover {
    fn remove(&self, path: &Path, mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        let metadata = std::fs::metadata(if self.original.exists() {
            &self.original
        } else {
            path
        })?;
        let replacement_file = self.original.with_extension(match mode {
            DeleteMode::Trash => "replacement-trash",
            DeleteMode::Permanent => "replacement-permanent",
        });
        if self.original.exists() {
            std::fs::rename(&self.original, &replacement_file)?;
        }
        std::fs::write(&self.original, &self.replacement)?;
        std::fs::File::options()
            .write(true)
            .open(&self.original)?
            .set_times(std::fs::FileTimes::new().set_modified(metadata.modified()?))?;
        std::fs::remove_file(path)?;
        Ok(match mode {
            DeleteMode::Trash => RemoveOutcome::Trashed,
            DeleteMode::Permanent => RemoveOutcome::PermanentlyDeleted,
        })
    }
}

const HASH_LEN: usize = 32;
const T0: i64 = 1_700_000_000;

fn normalized_test_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

fn seed_file(db: &Database, path: &str, hash_byte: u8) -> FileId {
    let new_file = NewFile {
        path: NormalizedPath::new(path),
        size_bytes: 1024,
        mtime_ns: 0,
        inode: None,
        content_hash: Some(Blake3Hash::from_bytes([hash_byte; HASH_LEN])),
        codec: None,
        container: None,
        duration: None,
        fps_x1000: None,
        bitrate_bps: None,
        resolution: None,
        first_seen_at: T0,
        last_seen_at: T0,
        ..Default::default()
    };
    let id = FilesRepo::new(db.conn())
        .insert(&new_file)
        .expect("insert file");
    mark_indexed(db, id);
    id
}

/// 인덱싱 완료 상태(지문 있음)로 만든다. 이미 지문을 넣는 테스트는 덮어쓴다.
fn mark_indexed(db: &Database, id: FileId) {
    // 파일마다 멀리 떨어진 pHash를 써서 의도하지 않은 near 그룹이 생기지 않게 한다.
    let mut state = u64::try_from(id.0).unwrap_or(0);
    let t1 = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash: splitmix64(&mut state),
    };
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id: id,
            tier1_global: fp_format::encode_tier1_with_crops(&t1, None).expect("encode tier1"),
            tier2_temporal: None,
            format_version: u32::from(fp_format::FORMAT_VERSION),
            created_at: T0,
        })
        .expect("seed fingerprint");
}

fn on_disk_mtime_ns(path: &std::path::Path) -> i64 {
    let modified = std::fs::metadata(path)
        .expect("metadata")
        .modified()
        .expect("modified");
    let nanos = modified
        .duration_since(std::time::UNIX_EPOCH)
        .expect("post-epoch mtime in tests")
        .as_nanos();
    i64::try_from(nanos).unwrap_or(i64::MAX)
}

fn seed_rich(db: &Database, path: &str, size_bytes: i64, hash_byte: u8) -> FileId {
    // A file on disk records its real content hash, as indexing would; undo uses it as evidence.
    let (size_bytes, mtime_ns, content_hash) = match std::fs::metadata(path) {
        Ok(meta) => (
            i64::try_from(meta.len()).unwrap_or(i64::MAX),
            on_disk_mtime_ns(std::path::Path::new(path)),
            // A file the test holds locked cannot be read; it keeps the synthetic hash.
            dupesift_fingerprint::content_hash::hash_file(std::path::Path::new(path))
                .unwrap_or_else(|_| Blake3Hash::from_bytes([hash_byte; HASH_LEN])),
        ),
        Err(_) => (size_bytes, 0, Blake3Hash::from_bytes([hash_byte; HASH_LEN])),
    };
    let new_file = NewFile {
        path: NormalizedPath::new(path),
        size_bytes,
        mtime_ns,
        inode: None,
        content_hash: Some(content_hash),
        codec: Some(Codec::H264),
        container: Some("mp4".to_owned()),
        duration: Some(VideoDuration::from_millis(60_000)),
        fps_x1000: Some(30_000),
        bitrate_bps: Some(5_000_000),
        resolution: Some(Resolution::new(1920, 1080)),
        first_seen_at: T0,
        last_seen_at: T0,
        ..Default::default()
    };
    let id = FilesRepo::new(db.conn())
        .insert(&new_file)
        .expect("insert rich file");
    mark_indexed(db, id);
    id
}

fn enqueue(db: &Database, kind: &str) -> i64 {
    TaskQueueRepo::new(db.conn())
        .enqueue(&NewTask {
            kind: kind.to_owned(),
            priority: 0,
            payload: None,
            enqueued_at: T0,
            size_bytes: 0,
        })
        .expect("enqueue")
}

struct Harness {
    handler: Arc<DaemonRequestHandler>,
    shutdown: ShutdownToken,
    dir: tempfile::TempDir,
}

fn spawn_bridge() -> Harness {
    spawn_seeded(|db| {
        enqueue(db, "scan");
        enqueue(db, "scan");
        let running = enqueue(db, "scan");
        let done = enqueue(db, "scan");
        {
            let repo = TaskQueueRepo::new(db.conn());
            let _first = repo.dequeue_next("scan", T0).expect("dq1").expect("first");
            let second = repo.dequeue_next("scan", T0).expect("dq2").expect("second");
            repo.mark_done(second.id, T0 + 1).expect("mark done");
            let _ = (running, done);
        }
        let f1 = seed_file(db, "/lib/a.mp4", 0xaa);
        let f2 = seed_file(db, "/lib/b.mp4", 0xaa);
        {
            let repo = DuplicateGroupsRepo::new(db.conn());
            let gid = repo.create(DbTrust::Exact, T0).expect("create group");
            repo.add_member(gid, f1).expect("add f1");
            repo.add_member(gid, f2).expect("add f2");
            repo.set_best(gid, Some(f1), T0 + 1).expect("set best");
        }
    })
}

fn spawn_seeded(seed: impl FnOnce(&Database)) -> Harness {
    spawn_seeded_with(Arc::new(RecordingRemover::default()), seed)
}

fn spawn_seeded_with(remover: Arc<dyn FileRemover>, seed: impl FnOnce(&Database)) -> Harness {
    spawn_seeded_full(remover, None, seed)
}

fn spawn_seeded_with_thumbnails(
    provider: Arc<ThumbnailProvider>,
    seed: impl FnOnce(&Database),
) -> Harness {
    spawn_seeded_full(Arc::new(RecordingRemover::default()), Some(provider), seed)
}

fn spawn_seeded_full(
    remover: Arc<dyn FileRemover>,
    thumbnails: Option<Arc<ThumbnailProvider>>,
    seed: impl FnOnce(&Database),
) -> Harness {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("dupesift.db");
    let db = dupesift_db::open_file(&db_path).expect("open db");

    seed(&db);

    let db = Arc::new(Mutex::new(db));
    let shutdown = ShutdownToken::new();
    let mut handler = DaemonRequestHandler::new(db, shutdown.clone(), "scan".to_owned(), remover);
    if let Some(provider) = thumbnails {
        handler = handler.with_thumbnails(provider);
    }
    let handler = Arc::new(handler.with_read_pool(Arc::new(
        dupesift_daemon::ReadPool::open(&db_path).expect("read pool"),
    )));

    Harness {
        handler,
        shutdown,
        dir,
    }
}

fn spawn_seeded_mut<T>(seed: impl FnOnce(&mut Database) -> T) -> (Harness, T) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("dupesift.db");
    let mut db = dupesift_db::open_file(&db_path).expect("open db");

    let out = seed(&mut db);

    let db = Arc::new(Mutex::new(db));
    let shutdown = ShutdownToken::new();
    let handler = Arc::new(
        DaemonRequestHandler::new(
            db,
            shutdown.clone(),
            "scan".to_owned(),
            Arc::new(RecordingRemover::default()),
        )
        .with_read_pool(Arc::new(
            dupesift_daemon::ReadPool::open(&db_path).expect("read pool"),
        )),
    );

    (
        Harness {
            handler,
            shutdown,
            dir,
        },
        out,
    )
}

fn summary_member_count(summary: &ClusterSummary) -> u32 {
    summary
        .members
        .len()
        .try_into()
        .expect("test member count fits u32")
}

fn summary_member_trust_levels(summary: &ClusterSummary) -> Vec<TrustLevel> {
    [
        TrustLevel::Exact,
        TrustLevel::VeryLikely,
        TrustLevel::Possible,
    ]
    .into_iter()
    .filter(|trust| summary.members.iter().any(|member| member.trust == *trust))
    .collect()
}

async fn fetch_cluster_summary(
    client: &mut InProcessClient,
    cluster_id: i64,
) -> Option<ClusterSummary> {
    let response = client
        .request(&Request::ClusterSummaries {
            trust: None,
            limit: 1000,
            offset: 0,
            review: None,
        })
        .await
        .expect("request ClusterSummaries");
    let Response::ClusterSummaries(clusters) = response else {
        panic!("expected ClusterSummaries, got {response:?}");
    };
    clusters.into_iter().find(|c| c.cluster_id == cluster_id)
}

async fn fetch_group_detail(client: &mut InProcessClient, group_id: i64) -> Vec<FileDetail> {
    let response = client
        .request(&Request::ClusterSummaries {
            trust: None,
            limit: 1000,
            offset: 0,
            review: None,
        })
        .await
        .expect("request ClusterSummaries");
    let Response::ClusterSummaries(clusters) = response else {
        panic!("expected ClusterSummaries, got {response:?}");
    };
    // 그룹 ID와 안정적인 클러스터 ID는 다르다. 실제 멤버의 그룹 ID로 투영한다.
    let mut members: Vec<_> = clusters
        .into_iter()
        .flat_map(|c| c.members)
        .filter(|member| member.group_id == group_id)
        .map(|member| member.file)
        .collect();
    members.sort_by_key(|member| member.file_id);
    members
}

async fn fetch_cluster_detail(
    client: &mut InProcessClient,
    cluster_id: i64,
) -> Vec<ClusterMemberDetail> {
    let summary = fetch_cluster_summary(client, cluster_id).await;
    summary.map(|s| s.members).unwrap_or_default()
}

fn enqueue_failed(db: &Database, kind: &str, path: &str, error: &str) -> i64 {
    let payload = ChangeTask {
        path: NormalizedPath::new(path),
        change: ChangeKind::Upsert,
        size_bytes: 0,
    }
    .to_payload()
    .expect("encode payload");
    let repo = TaskQueueRepo::new(db.conn());
    let id = repo
        .enqueue(&NewTask {
            kind: kind.to_owned(),
            priority: 0,
            payload: Some(payload),
            enqueued_at: T0,
            size_bytes: 0,
        })
        .expect("enqueue failed task");
    repo.dequeue_next(kind, T0)
        .expect("dequeue")
        .expect("claim");
    repo.mark_failed(id, T0 + 1, error).expect("mark failed");
    id
}

fn enqueue_failed_kind(db: &Database, path: &str, change: ChangeKind, error: &str) -> i64 {
    let payload = ChangeTask {
        path: NormalizedPath::new(path),
        change,
        size_bytes: 0,
    }
    .to_payload()
    .expect("encode payload");
    let repo = TaskQueueRepo::new(db.conn());
    let id = repo
        .enqueue(&NewTask {
            kind: "scan".to_owned(),
            priority: 0,
            payload: Some(payload),
            enqueued_at: T0,
            size_bytes: 0,
        })
        .expect("enqueue failed task");
    repo.dequeue_next("scan", T0)
        .expect("dequeue")
        .expect("claim");
    repo.mark_failed(id, T0 + 1, error).expect("mark failed");
    id
}

#[tokio::test]
async fn failed_tasks_and_count_dedup_one_file_across_change_kinds() {
    let h = spawn_seeded(|db| {
        enqueue_failed_kind(db, "/lib/timeline.mp4", ChangeKind::Upsert, "timed out");
        enqueue_failed_kind(
            db,
            "/lib/timeline.mp4",
            ChangeKind::ForceUpsert,
            "timed out again",
        );
        enqueue_failed_kind(
            db,
            "/lib/timeline.mp4",
            ChangeKind::ForceUpsert,
            "decode failed",
        );
    });
    let mut client = InProcessClient::new(h.handler.clone());

    match client
        .request(&Request::FailedTasks { limit: 50 })
        .await
        .expect("failed tasks")
    {
        Response::FailedTasks(tasks) => {
            assert_eq!(
                tasks.len(),
                1,
                "three rows for one file collapse to one entry"
            );
            assert_eq!(tasks[0].path, "/lib/timeline.mp4");
            assert_eq!(
                tasks[0].attempts, 3,
                "1 Upsert + 2 ForceUpsert tries summed"
            );
            assert_eq!(
                tasks[0].reason, "decode failed",
                "the most-recent row's reason"
            );
        }
        other => panic!("expected FailedTasks, got {other:?}"),
    }
    match client.request(&Request::Progress).await.expect("progress") {
        Response::Progress(p) => {
            assert_eq!(p.failed, 1, "one distinct failed file, not two payloads");
        }
        other => panic!("expected Progress, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn failed_excludes_files_that_are_actually_indexed() {
    let h = spawn_seeded(|db| {
        seed_file(db, "/lib/h265.mp4", 0x44);
        enqueue_failed_kind(
            db,
            "/lib/h265.mp4",
            ChangeKind::ForceUpsert,
            "timed out after 300s",
        );
        enqueue_failed_kind(
            db,
            "/lib/timeline.mp4",
            ChangeKind::Upsert,
            "corrupt: no sequence header",
        );
    });
    let mut client = InProcessClient::new(h.handler.clone());

    match client
        .request(&Request::FailedTasks { limit: 50 })
        .await
        .expect("failed tasks")
    {
        Response::FailedTasks(tasks) => {
            assert_eq!(
                tasks.len(),
                1,
                "only the unindexed corrupt file is a failure"
            );
            assert_eq!(tasks[0].path, "/lib/timeline.mp4");
        }
        other => panic!("expected FailedTasks, got {other:?}"),
    }
    match client.request(&Request::Progress).await.expect("progress") {
        Response::Progress(p) => {
            assert_eq!(p.failed, 1, "indexed-but-rescan-failed file excluded");
            assert_eq!(
                p.partial_failed, 0,
                "a transient rescan timeout on an indexed file must stay suppressed",
            );
        }
        other => panic!("expected Progress, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn progress_surfaces_permanent_reindex_failure_as_partial_failed() {
    let h = spawn_seeded(|db| {
        seed_file(db, "/lib/corrupted.mp4", 0x55);
        enqueue_failed_kind(
            db,
            "/lib/corrupted.mp4",
            ChangeKind::ForceUpsert,
            "decode error: invalid NAL unit (re-encoded into corrupt content)",
        );
        enqueue_failed_kind(
            db,
            "/lib/never_indexed.mp4",
            ChangeKind::Upsert,
            "decode error: no sequence header",
        );
    });
    let mut client = InProcessClient::new(h.handler.clone());

    match client.request(&Request::Progress).await.expect("progress") {
        Response::Progress(p) => {
            assert_eq!(
                p.partial_failed, 1,
                "the indexed-but-permanently-undecodable file must surface as a genuine failure",
            );
            assert_eq!(
                p.failed, 1,
                "only the never-indexed corrupt file is an ordinary `failed` (channels distinct)",
            );
        }
        other => panic!("expected Progress, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn failed_tasks_projects_real_failed_queue_rows() {
    let h = spawn_seeded(|db| {
        enqueue_failed(db, "scan", "/lib/one.mp4", "decode error: bad stream");
        enqueue_failed(db, "scan", "/lib/two.mkv", "ffprobe timed out");
        enqueue_failed(db, "scan", "/lib/three.mp4", "io error: permission denied");
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let response = client
        .request(&Request::FailedTasks { limit: 50 })
        .await
        .expect("failed tasks");
    match response {
        Response::FailedTasks(tasks) => {
            assert_eq!(tasks.len(), 3, "all three failures returned");
            assert_eq!(tasks[0].path, "/lib/three.mp4");
            assert_eq!(tasks[0].reason, "io error: permission denied");
            assert_eq!(tasks[0].attempts, 1, "claimed once before failing");
            assert_eq!(tasks[2].path, "/lib/one.mp4");
        }
        other => panic!("expected FailedTasks, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn failed_tasks_honours_limit_and_is_empty_when_none_failed() {
    let empty = spawn_bridge();
    let mut client = InProcessClient::new(empty.handler.clone());
    match client
        .request(&Request::FailedTasks { limit: 10 })
        .await
        .expect("failed tasks")
    {
        Response::FailedTasks(tasks) => assert!(tasks.is_empty(), "nothing failed"),
        other => panic!("expected FailedTasks, got {other:?}"),
    }
    empty.shutdown.trigger();

    let h = spawn_seeded(|db| {
        for i in 0..5 {
            enqueue_failed(db, "scan", &format!("/lib/f{i}.mp4"), "boom");
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());
    match client
        .request(&Request::FailedTasks { limit: 2 })
        .await
        .expect("failed tasks")
    {
        Response::FailedTasks(tasks) => {
            assert_eq!(tasks.len(), 2, "capped at the limit");
            assert_eq!(tasks[0].path, "/lib/f4.mp4", "most recent first");
            assert_eq!(tasks[1].path, "/lib/f3.mp4");
        }
        other => panic!("expected FailedTasks, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn progress_reflects_real_queue_state() {
    let h = spawn_bridge();
    let mut client = InProcessClient::new(h.handler.clone());
    let response = client.request(&Request::Progress).await.expect("progress");
    match response {
        Response::Progress(p) => {
            assert_eq!(p.pending, 2, "two tasks left PENDING");
            assert_eq!(p.running, 1, "one task claimed and not finished");
            assert_eq!(p.done, 2, "two active indexed files");
            assert_eq!(p.failed, 0);
            assert!(p.rss_bytes > 0, "rss_bytes must be measured, not stubbed");
            assert!(p.cpu_usage_permille <= 1000, "cpu permille is bounded");
            let _ = p.throughput_bytes_per_sec;
            assert!(
                p.current_files.is_empty(),
                "no payload on the running task → no current file"
            );
        }
        other => panic!("expected Progress, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn progress_reports_partial_clip_pass_done_count() {
    const PARTIAL: i32 = -200;
    let h = spawn_seeded(|db| {
        let repo = TaskQueueRepo::new(db.conn());
        let payload = |tag: u8| {
            ChangeTask {
                path: NormalizedPath::new(format!("/lib/partial_{tag}.mp4")),
                change: ChangeKind::Densify,
                size_bytes: 0,
            }
            .to_payload()
            .expect("encode partial payload")
        };
        seed_file(db, "/lib/partial_1.mp4", 0x01);
        seed_file(db, "/lib/partial_2.mp4", 0x02);
        seed_file(db, "/lib/partial_3.mp4", 0x03);
        let done_id = repo
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: PARTIAL,
                payload: Some(payload(1)),
                enqueued_at: T0,
                size_bytes: 0,
            })
            .expect("enqueue done partial");
        let done_dup_id = repo
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: PARTIAL,
                payload: Some(payload(1)),
                enqueued_at: T0,
                size_bytes: 0,
            })
            .expect("enqueue done partial dup");
        repo.enqueue(&NewTask {
            kind: "scan".to_owned(),
            priority: PARTIAL,
            payload: Some(payload(2)),
            enqueued_at: T0,
            size_bytes: 0,
        })
        .expect("enqueue running partial");
        repo.enqueue(&NewTask {
            kind: "scan".to_owned(),
            priority: PARTIAL,
            payload: Some(payload(3)),
            enqueued_at: T0,
            size_bytes: 0,
        })
        .expect("enqueue pending partial");

        repo.mark_done(done_id, T0 + 1).expect("mark partial done");
        repo.mark_done(done_dup_id, T0 + 1)
            .expect("mark partial done dup");
        repo.dequeue_next("scan", T0)
            .expect("dequeue partial")
            .expect("a partial task to run");
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let response = client.request(&Request::Progress).await.expect("progress");
    match response {
        Response::Progress(p) => {
            assert_eq!(p.partial_done, 1, "one distinct partial file finished");
            assert_eq!(p.partial_running, 1, "one partial file in flight");
            assert_eq!(p.partial_pending, 1, "one partial file still queued");
            assert!(
                p.partial_done <= p.partial_done + p.partial_pending + p.partial_running,
                "done is the numerator of the N/M total"
            );
        }
        other => panic!("expected Progress, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn progress_excludes_partial_skips_from_done_numerator() {
    const PARTIAL: i32 = -200;
    let h = spawn_seeded(|db| {
        let repo = TaskQueueRepo::new(db.conn());
        let payload = |tag: u8| {
            ChangeTask {
                path: NormalizedPath::new(format!("/lib/partial_{tag}.mp4")),
                change: ChangeKind::Densify,
                size_bytes: 0,
            }
            .to_payload()
            .expect("encode partial payload")
        };
        seed_file(db, "/lib/partial_1.mp4", 0x01);
        seed_file(db, "/lib/partial_2.mp4", 0x02);
        for tag in [1u8, 2] {
            let id = repo
                .enqueue(&NewTask {
                    kind: "scan".to_owned(),
                    priority: PARTIAL,
                    payload: Some(payload(tag)),
                    enqueued_at: T0,
                    size_bytes: 0,
                })
                .expect("enqueue partial");
            repo.mark_done(id, T0 + 1).expect("mark partial done");
        }
        let skipped = seed_file(db, "/lib/av1_skip.mp4", 0xAB);
        let fps = FingerprintsRepo::new(db.conn());
        fps.upsert(&Fingerprint {
            file_id: skipped,
            tier1_global: vec![0u8; 8],
            tier2_temporal: None,
            format_version: 1,
            created_at: T0,
        })
        .expect("upsert fingerprint");
        fps.set_partial_skip(
            skipped,
            &PartialSkipMarker {
                reason: "unsupported-codec".to_owned(),
                size_bytes: 1024,
                mtime_ns: 0,
            },
        )
        .expect("stamp skip marker");
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let response = client.request(&Request::Progress).await.expect("progress");
    match response {
        Response::Progress(p) => {
            assert_eq!(
                p.partial_done, 1,
                "skip-marked file excluded from the N/M numerator (2 raw DONE − 1 skip)",
            );
            assert_eq!(
                p.partial_skipped.get("unsupported-codec").copied(),
                Some(1),
                "the skip is surfaced under its reason",
            );
            assert_eq!(
                p.partial_skipped.len(),
                1,
                "only the one stamped reason appears",
            );
        }
        other => panic!("expected Progress, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn progress_partial_total_drops_when_folder_soft_deleted() {
    const PARTIAL: i32 = -200;
    let (h, removed_ids) = spawn_seeded_mut(|db| {
        let repo = TaskQueueRepo::new(db.conn());
        let payload = |tag: u8| {
            ChangeTask {
                path: NormalizedPath::new(format!("/lib/keep_{tag}.mp4")),
                change: ChangeKind::Densify,
                size_bytes: 0,
            }
            .to_payload()
            .expect("encode keep payload")
        };
        let removed_payload = |tag: u8| {
            ChangeTask {
                path: NormalizedPath::new(format!("/removed/gone_{tag}.mp4")),
                change: ChangeKind::Densify,
                size_bytes: 0,
            }
            .to_payload()
            .expect("encode removed payload")
        };
        seed_file(db, "/lib/keep_1.mp4", 0x01);
        seed_file(db, "/lib/keep_2.mp4", 0x02);
        let removed_1 = seed_file(db, "/removed/gone_1.mp4", 0x03);
        let removed_2 = seed_file(db, "/removed/gone_2.mp4", 0x04);
        for tag in [1u8, 2] {
            let id = repo
                .enqueue(&NewTask {
                    kind: "scan".to_owned(),
                    priority: PARTIAL,
                    payload: Some(payload(tag)),
                    enqueued_at: T0,
                    size_bytes: 0,
                })
                .expect("enqueue keep partial");
            repo.mark_done(id, T0 + 1).expect("mark keep done");
        }
        for tag in [1u8, 2] {
            let id = repo
                .enqueue(&NewTask {
                    kind: "scan".to_owned(),
                    priority: PARTIAL,
                    payload: Some(removed_payload(tag)),
                    enqueued_at: T0,
                    size_bytes: 0,
                })
                .expect("enqueue removed partial");
            repo.mark_done(id, T0 + 1).expect("mark removed done");
        }
        (removed_1, removed_2)
    });
    let mut client = InProcessClient::new(h.handler.clone());

    match client
        .request(&Request::Progress)
        .await
        .expect("progress before removal")
    {
        Response::Progress(p) => {
            assert_eq!(p.partial_done, 4, "all four partial files active + done");
            assert_eq!(
                p.partial_done + p.partial_pending + p.partial_running,
                4,
                "M = 4 before the folder is removed"
            );
        }
        other => panic!("expected Progress, got {other:?}"),
    }

    {
        let db2 = dupesift_db::open_file(&h.dir.path().join("dupesift.db")).expect("reopen db");
        let files_repo = FilesRepo::new(db2.conn());
        files_repo
            .mark_deleted(removed_ids.0, T0 + 2)
            .expect("soft-delete gone_1");
        files_repo
            .mark_deleted(removed_ids.1, T0 + 2)
            .expect("soft-delete gone_2");
    }

    match client
        .request(&Request::Progress)
        .await
        .expect("progress after removal")
    {
        Response::Progress(p) => {
            assert_eq!(
                p.partial_done, 2,
                "the two soft-deleted files drop out of the numerator"
            );
            assert_eq!(
                p.partial_done + p.partial_pending + p.partial_running,
                2,
                "M falls by exactly the two removed active files (was 4, now 2)"
            );
        }
        other => panic!("expected Progress, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn progress_partial_n_never_exceeds_m() {
    const PARTIAL: i32 = -200;
    let h = spawn_seeded(|db| {
        let repo = TaskQueueRepo::new(db.conn());
        let payload = |tag: &str| {
            ChangeTask {
                path: NormalizedPath::new(format!("/lib/{tag}.mp4")),
                change: ChangeKind::Densify,
                size_bytes: 0,
            }
            .to_payload()
            .expect("encode payload")
        };
        seed_file(db, "/lib/done_active.mp4", 0x01);
        let done_id = repo
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: PARTIAL,
                payload: Some(payload("done_active")),
                enqueued_at: T0,
                size_bytes: 0,
            })
            .expect("enqueue done_active");
        repo.mark_done(done_id, T0 + 1).expect("mark done_active");

        let deleted_id = seed_file(db, "/lib/done_deleted.mp4", 0x02);
        let deleted_task = repo
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: PARTIAL,
                payload: Some(payload("done_deleted")),
                enqueued_at: T0,
                size_bytes: 0,
            })
            .expect("enqueue done_deleted");
        repo.mark_done(deleted_task, T0 + 1)
            .expect("mark done_deleted");
        FilesRepo::new(db.conn())
            .mark_deleted(deleted_id, T0 + 2)
            .expect("soft-delete done_deleted");

        seed_file(db, "/lib/pending_active.mp4", 0x03);
        repo.enqueue(&NewTask {
            kind: "scan".to_owned(),
            priority: PARTIAL,
            payload: Some(payload("pending_active")),
            enqueued_at: T0,
            size_bytes: 0,
        })
        .expect("enqueue pending_active");

        seed_file(db, "/lib/running_active.mp4", 0x04);
        repo.enqueue(&NewTask {
            kind: "scan".to_owned(),
            priority: PARTIAL,
            payload: Some(payload("running_active")),
            enqueued_at: T0,
            size_bytes: 0,
        })
        .expect("enqueue running_active");
        repo.dequeue_next("scan", T0).expect("claim 1");
        repo.dequeue_next("scan", T0).expect("claim 2");
    });
    let mut client = InProcessClient::new(h.handler.clone());
    match client.request(&Request::Progress).await.expect("progress") {
        Response::Progress(p) => {
            let m = p.partial_done + p.partial_pending + p.partial_running;
            assert!(
                p.partial_done <= m,
                "N ({}) must never exceed M ({m})",
                p.partial_done
            );
            assert_eq!(p.partial_done, 1, "only the active DONE file counts");
            assert_eq!(m, 3, "soft-deleted file excluded from M too");
        }
        other => panic!("expected Progress, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn progress_skip_marked_deleted_file_subtracted_once() {
    const PARTIAL: i32 = -200;
    let h = spawn_seeded(|db| {
        let repo = TaskQueueRepo::new(db.conn());
        let payload = |tag: &str| {
            ChangeTask {
                path: NormalizedPath::new(format!("/lib/{tag}.mp4")),
                change: ChangeKind::Densify,
                size_bytes: 0,
            }
            .to_payload()
            .expect("encode payload")
        };
        let fps = FingerprintsRepo::new(db.conn());

        seed_file(db, "/lib/real_done.mp4", 0x01);
        let real_done_task = repo
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: PARTIAL,
                payload: Some(payload("real_done")),
                enqueued_at: T0,
                size_bytes: 0,
            })
            .expect("enqueue real_done");
        repo.mark_done(real_done_task, T0 + 1)
            .expect("mark real_done");

        let skipped_active = seed_file(db, "/lib/skip_active.mp4", 0x02);
        fps.upsert(&Fingerprint {
            file_id: skipped_active,
            tier1_global: vec![0u8; 8],
            tier2_temporal: None,
            format_version: 1,
            created_at: T0,
        })
        .expect("upsert skip_active fingerprint");
        fps.set_partial_skip(
            skipped_active,
            &PartialSkipMarker {
                reason: "unsupported-codec".to_owned(),
                size_bytes: 1024,
                mtime_ns: 0,
            },
        )
        .expect("stamp skip_active marker");
        let skip_active_task = repo
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: PARTIAL,
                payload: Some(payload("skip_active")),
                enqueued_at: T0,
                size_bytes: 0,
            })
            .expect("enqueue skip_active");
        repo.mark_done(skip_active_task, T0 + 1)
            .expect("mark skip_active done");

        let skipped_deleted = seed_file(db, "/lib/skip_deleted.mp4", 0x03);
        fps.upsert(&Fingerprint {
            file_id: skipped_deleted,
            tier1_global: vec![0u8; 8],
            tier2_temporal: None,
            format_version: 1,
            created_at: T0,
        })
        .expect("upsert skip_deleted fingerprint");
        fps.set_partial_skip(
            skipped_deleted,
            &PartialSkipMarker {
                reason: "decode-failed".to_owned(),
                size_bytes: 1024,
                mtime_ns: 0,
            },
        )
        .expect("stamp skip_deleted marker");
        let skip_deleted_task = repo
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: PARTIAL,
                payload: Some(payload("skip_deleted")),
                enqueued_at: T0,
                size_bytes: 0,
            })
            .expect("enqueue skip_deleted");
        repo.mark_done(skip_deleted_task, T0 + 1)
            .expect("mark skip_deleted done");
        FilesRepo::new(db.conn())
            .mark_deleted(skipped_deleted, T0 + 2)
            .expect("soft-delete skip_deleted");
    });
    let mut client = InProcessClient::new(h.handler.clone());
    match client.request(&Request::Progress).await.expect("progress") {
        Response::Progress(p) => {
            assert_eq!(
                p.partial_done, 1,
                "skip-marked-and-deleted file subtracted exactly once (no under-count)"
            );
            assert_eq!(
                p.partial_skipped.get("unsupported-codec").copied(),
                Some(1),
                "the active skip is still surfaced"
            );
        }
        other => panic!("expected Progress, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn progress_partial_done_active_files_are_always_hashed() {
    const PARTIAL: i32 = -200;
    let h = spawn_seeded(|db| {
        let repo = TaskQueueRepo::new(db.conn());
        seed_file(db, "/lib/premise_a.mp4", 0x11);
        seed_file(db, "/lib/premise_b.mp4", 0x12);
        for tag in ["premise_a", "premise_b"] {
            let payload = ChangeTask {
                path: NormalizedPath::new(format!("/lib/{tag}.mp4")),
                change: ChangeKind::PartialFingerprint,
                size_bytes: 0,
            }
            .to_payload()
            .expect("encode payload");
            let id = repo
                .enqueue(&NewTask {
                    kind: "scan".to_owned(),
                    priority: PARTIAL,
                    payload: Some(payload),
                    enqueued_at: T0,
                    size_bytes: 0,
                })
                .expect("enqueue partial");
            repo.mark_done(id, T0 + 1).expect("mark partial done");
        }
    });

    let db2 = dupesift_db::open_file(&h.dir.path().join("dupesift.db")).expect("reopen db");
    let repo = TaskQueueRepo::new(db2.conn());
    let files_repo = FilesRepo::new(db2.conn());
    let done_tasks = repo
        .list_by_priority_state(PARTIAL, TaskState::Done)
        .expect("list partial done tasks");
    assert_eq!(done_tasks.len(), 2, "both partial tasks reached DONE");
    let paths: Vec<NormalizedPath> = done_tasks
        .iter()
        .filter_map(|t| t.payload.as_deref())
        .filter_map(|bytes| ChangeTask::from_payload(bytes).ok())
        .map(|change| change.path)
        .collect();
    assert_eq!(paths.len(), 2, "every DONE row decodes to a path");
    let active_hashed = files_repo
        .active_hashed_paths_in(&paths)
        .expect("active+hashed lookup");
    for path in &paths {
        assert!(
            active_hashed.contains(&path.compare_key()),
            "premise violated: {path:?} has a partial-DONE row but is not an \
             active, hashed file — a partial task outran indexing",
        );
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn progress_reports_current_files_excluding_densify() {
    let h = spawn_seeded(|db| {
        let repo = TaskQueueRepo::new(db.conn());
        let fg = ChangeTask {
            path: NormalizedPath::new("/lib/현재 처리.mp4"),
            change: ChangeKind::Upsert,
            size_bytes: 0,
        }
        .to_payload()
        .expect("encode fg");
        let bg = ChangeTask {
            path: NormalizedPath::new("/lib/배경 densify.mp4"),
            change: ChangeKind::Densify,
            size_bytes: 0,
        }
        .to_payload()
        .expect("encode bg");
        repo.enqueue(&NewTask {
            kind: "scan".to_owned(),
            priority: 0,
            payload: Some(fg),
            enqueued_at: T0,
            size_bytes: 0,
        })
        .expect("enqueue fg");
        repo.enqueue(&NewTask {
            kind: "scan".to_owned(),
            priority: -1,
            payload: Some(bg),
            enqueued_at: T0,
            size_bytes: 0,
        })
        .expect("enqueue bg");
        repo.dequeue_next("scan", T0)
            .expect("dq1")
            .expect("fg running");
        repo.dequeue_next("scan", T0)
            .expect("dq2")
            .expect("bg running");
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let response = client.request(&Request::Progress).await.expect("progress");
    match response {
        Response::Progress(p) => {
            assert_eq!(
                p.running, 1,
                "only the foreground task counts as running (densify excluded)"
            );
            assert_eq!(
                p.current_files,
                vec!["/lib/현재 처리.mp4".to_owned()],
                "only the foreground RUNNING task's path; densify excluded"
            );
        }
        other => panic!("expected Progress, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn force_rescan_in_flight_drops_the_done_count() {
    let h = spawn_seeded(|db| {
        let _f1 = seed_file(db, "/lib/a.mp4", 0xaa);
        let _f2 = seed_file(db, "/lib/b.mp4", 0xbb);
        let repo = TaskQueueRepo::new(db.conn());
        for path in ["/lib/a.mp4", "/lib/b.mp4"] {
            let payload = ChangeTask {
                path: NormalizedPath::new(path),
                change: ChangeKind::ForceUpsert,
                size_bytes: 0,
            }
            .to_payload()
            .expect("encode force payload");
            repo.enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: 0,
                payload: Some(payload),
                enqueued_at: T0,
                size_bytes: 0,
            })
            .expect("enqueue force task");
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let response = client.request(&Request::Progress).await.expect("progress");
    match response {
        Response::Progress(p) => {
            assert_eq!(p.pending, 2, "both forced files are pending");
            assert_eq!(
                p.done, 0,
                "in-flight force-reprocessed files are not counted as 완료"
            );
        }
        other => panic!("expected Progress, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn cluster_summaries_pages_real_duplicate_groups() {
    let h = spawn_bridge();
    let mut client = InProcessClient::new(h.handler.clone());
    let response = client
        .request(&Request::ClusterSummaries {
            trust: None,
            limit: 10,
            offset: 0,
            review: None,
        })
        .await
        .expect("list");
    match response {
        Response::ClusterSummaries(clusters) => {
            assert_eq!(clusters.len(), 1, "one seeded group");
            let c = &clusters[0];
            assert_eq!(c.representative_trust, TrustLevel::Exact);
            assert_eq!(c.members.len(), 2);
            assert!(c.best_file_id.is_some(), "best copy was set");
        }
        other => panic!("expected ClusterSummaries, got {other:?}"),
    }

    let none = client
        .request(&Request::ClusterSummaries {
            trust: Some(TrustLevel::Possible),
            limit: 10,
            offset: 0,
            review: None,
        })
        .await
        .expect("list possible");
    assert_eq!(none, Response::ClusterSummaries(vec![]));

    h.shutdown.trigger();
}

#[tokio::test]
async fn group_detail_projects_member_metadata_and_best_flag() {
    let h = spawn_seeded(|db| {
        let f1 = seed_rich(db, "/lib/a.mp4", 1_000_000, 0xaa);
        let f2 = seed_rich(db, "/lib/b.mp4", 400_000, 0xaa);
        let repo = DuplicateGroupsRepo::new(db.conn());
        let gid = repo.create(DbTrust::Exact, T0).expect("create group");
        repo.add_member(gid, f1).expect("add f1");
        repo.add_member(gid, f2).expect("add f2");
        repo.set_best(gid, Some(f1), T0 + 1).expect("set best");
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let members = fetch_group_detail(&mut client, 1).await;
    {
        assert_eq!(members.len(), 2, "both members projected");
        let a = &members[0];
        assert_eq!(a.file_id, 1);
        assert_eq!(a.path, "/lib/a.mp4");
        assert_eq!(a.size_bytes, 1_000_000);
        assert_eq!(a.width, Some(1920));
        assert_eq!(a.height, Some(1080));
        assert_eq!(a.duration_ms, Some(60_000));
        assert_eq!(a.bitrate_bps, Some(5_000_000));
        assert_eq!(a.codec.as_deref(), Some("h264"));
        assert_eq!(a.container.as_deref(), Some("mp4"));
        assert!(a.is_best, "f1 is the best copy");
        assert!(!members[1].is_best, "f2 is not the best copy");
        assert!(a.thumbnail.is_none(), "no provider ⇒ no thumbnail");
    }

    let unknown = fetch_group_detail(&mut client, 999).await;
    assert!(unknown.is_empty(), "unknown group_id returns an empty list");

    h.shutdown.trigger();
}

#[tokio::test]
async fn cluster_members_defer_cached_thumbnail_to_thumbnail_rpc() {
    let cache = tempfile::tempdir().expect("cache dir");
    let frame = dupesift_daemon::thumbnails::ThumbnailFrame::for_request(None, 60_000);
    let hash_hex = frame
        .key(&Blake3Hash::from_bytes([0xaa; HASH_LEN]))
        .to_hex();
    let pixels = vec![128u8; 32 * 18];
    let jpeg = dupesift_thumb::encode_thumbnail(
        dupesift_thumb::GrayView {
            width: 32,
            height: 18,
            pixels: &pixels,
        },
        dupesift_thumb::ThumbnailOptions::default(),
    )
    .expect("encode fixture jpeg");
    std::fs::write(cache.path().join(format!("{hash_hex}_0_v3.jpg")), &jpeg).expect("seed cache");

    let provider = Arc::new(ThumbnailProvider::new(cache.path().to_path_buf(), None));
    let h = spawn_seeded_with_thumbnails(provider, |db| {
        let f1 = seed_rich(db, "/lib/a.mp4", 1_000_000, 0xaa);
        let f2 = seed_rich(db, "/lib/b.mp4", 400_000, 0xbb);
        let repo = DuplicateGroupsRepo::new(db.conn());
        let gid = repo.create(DbTrust::Exact, T0).expect("create group");
        repo.add_member(gid, f1).expect("add f1");
        repo.add_member(gid, f2).expect("add f2");
        repo.set_best(gid, Some(f1), T0 + 1).expect("set best");
    });

    let mut client = InProcessClient::new(h.handler.clone());
    let members = fetch_group_detail(&mut client, 1).await;
    {
        assert_eq!(members.len(), 2);
        assert!(members.iter().all(|member| member.thumbnail.is_none()));
        let ThumbnailBinaryOutcome::Ok { bytes, .. } = h
            .handler
            .thumbnail_binary_cancellable(members[0].file_id, None, None, None, None)
            .expect("thumbnail")
        else {
            panic!("cached preview must be available from the thumbnail endpoint");
        };
        assert!(
            bytes.starts_with(&[0xFF, 0xD8]),
            "expected JPEG bytes, got {} bytes",
            bytes.len()
        );
        assert!(
            members[1].thumbnail.is_none(),
            "a cache miss without ffmpeg yields no preview"
        );
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn cluster_stats_counts_clusters_and_reclaimable_bytes() {
    let h = spawn_seeded(|db| {
        let repo = DuplicateGroupsRepo::new(db.conn());
        let a1 = seed_rich(db, "/x/a1.mp4", 1_000_000, 0x01);
        let a2 = seed_rich(db, "/x/a2.mp4", 400_000, 0x01);
        let g1 = repo.create(DbTrust::Exact, T0).expect("g1");
        repo.add_member(g1, a1).expect("a1");
        repo.add_member(g1, a2).expect("a2");
        repo.set_best(g1, Some(a1), T0).expect("best g1");

        let b1 = seed_rich(db, "/x/b1.mp4", 500, 0x02);
        let b2 = seed_rich(db, "/x/b2.mp4", 200, 0x02);
        let b3 = seed_rich(db, "/x/b3.mp4", 100, 0x02);
        let g2 = repo.create(DbTrust::VeryLikely, T0).expect("g2");
        repo.add_member(g2, b1).expect("b1");
        repo.add_member(g2, b2).expect("b2");
        repo.add_member(g2, b3).expect("b3");
        repo.set_best(g2, Some(b1), T0).expect("best g2");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let all = client
        .request(&Request::ClusterStats {
            trust: None,
            review: None,
        })
        .await
        .expect("stats all");
    assert_eq!(
        all,
        Response::ClusterStats(dupesift_ipc::ClusterStats {
            cluster_count: 2,
            reclaimable_bytes: 400_300,
        })
    );

    let exact = client
        .request(&Request::ClusterStats {
            trust: Some(TrustLevel::Exact),
            review: None,
        })
        .await
        .expect("stats exact");
    assert_eq!(
        exact,
        Response::ClusterStats(dupesift_ipc::ClusterStats {
            cluster_count: 1,
            reclaimable_bytes: 400_000,
        })
    );

    h.shutdown.trigger();
}

#[tokio::test]
async fn rescan_action_enqueues_a_task() {
    let h = spawn_bridge();
    let mut client = InProcessClient::new(h.handler.clone());
    // 재스캔은 대상 경로를 먼저 확인한다. 없는 경로는 작업을 만들지 않고 오류로 돌려준다.
    let missing = client
        .request(&Request::Action(Action::Rescan {
            path: "/lib/missing-synthetic".to_owned(),
        }))
        .await
        .expect("rescan missing");
    assert!(
        matches!(missing, Response::Error(_)),
        "missing path must be rejected: {missing:?}"
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("new.mp4");
    std::fs::write(&file, b"video").expect("write file");
    let response = client
        .request(&Request::Action(Action::Rescan {
            path: file.display().to_string().replace('\\', "/"),
        }))
        .await
        .expect("rescan");
    match response {
        Response::Action(result) => assert!(result.accepted, "rescan accepted: {}", result.detail),
        other => panic!("expected Action, got {other:?}"),
    }
    let progress = client.request(&Request::Progress).await.expect("progress");
    match progress {
        Response::Progress(p) => {
            assert_eq!(p.pending, 3);
            assert_eq!(p.running, 1);
            assert_eq!(p.done, 2);
            assert_eq!(p.failed, 0);
            assert!(p.rss_bytes > 0);
        }
        other => panic!("expected Progress, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn rescan_action_directory_diff() {
    let base = tempfile::tempdir().expect("tempdir");
    let base_path = base.path();
    let base_str = base_path.display().to_string().replace('\\', "/");

    let h = spawn_seeded(|db| {
        let _f1 = seed_file(db, &format!("{base_str}/existing.mp4"), 0x11);
        let _f2 = seed_file(db, &format!("{base_str}/removed.mp4"), 0x22);
    });

    let existing_path = base_path.join("existing.mp4");
    std::fs::write(&existing_path, b"video data").expect("write existing");
    let new_path = base_path.join("new.mp4");
    std::fs::write(&new_path, b"video data").expect("write new");

    let mut client = InProcessClient::new(h.handler.clone());
    let response = client
        .request(&Request::Action(Action::Rescan {
            path: base_str.clone(),
        }))
        .await
        .expect("rescan");

    match response {
        Response::Action(result) => {
            assert!(result.accepted);
            assert!(
                result.detail.contains("3 tasks enqueued synchronously"),
                "got detail: {}",
                result.detail
            );
        }
        other => panic!("expected Action, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn force_rescan_retries_an_unchanged_decode_failure() {
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join("reserved.mp4");
    std::fs::write(&file, []).unwrap();
    let path = normalized_test_path(&file);
    let h = spawn_seeded(|db| {
        enqueue_failed(db, "scan", &path, "Unsupported input (-129)");
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let response = client
        .request(&Request::Action(Action::ForceRescan { path }))
        .await
        .unwrap();
    match response {
        Response::Action(result) => assert!(
            result.accepted && result.detail.contains("1 task"),
            "{}",
            result.detail
        ),
        other => panic!("expected Action, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn force_rescan_action_reenqueues_every_present_file() {
    let base = tempfile::tempdir().expect("tempdir");
    let base_path = base.path();
    let base_str = base_path.display().to_string().replace('\\', "/");

    let h = spawn_seeded(|db| {
        let _f1 = seed_file(db, &format!("{base_str}/a.mp4"), 0x11);
        let _f2 = seed_file(db, &format!("{base_str}/b.mp4"), 0x22);
    });
    std::fs::write(base_path.join("a.mp4"), b"video a").expect("write a");
    std::fs::write(base_path.join("b.mp4"), b"video b").expect("write b");

    let mut client = InProcessClient::new(h.handler.clone());
    let response = client
        .request(&Request::Action(Action::ForceRescan {
            path: base_str.clone(),
        }))
        .await
        .expect("force rescan");

    match response {
        Response::Action(result) => {
            assert!(result.accepted);
            assert!(
                result.detail.contains("2 tasks enqueued synchronously"),
                "force rescan must re-enqueue every present file; got: {}",
                result.detail
            );
        }
        other => panic!("expected Action, got {other:?}"),
    }

    h.shutdown.trigger();
}

fn seed_trio(db: &Database) {
    let f1 = seed_rich(db, "/lib/best.mp4", 1_000_000, 0xaa);
    let f2 = seed_rich(db, "/lib/dupe1.mp4", 400_000, 0xaa);
    let f3 = seed_rich(db, "/lib/dupe2.mp4", 300_000, 0xaa);
    let repo = DuplicateGroupsRepo::new(db.conn());
    let gid = repo.create(DbTrust::Exact, T0).expect("group");
    repo.add_member(gid, f1).expect("f1");
    repo.add_member(gid, f2).expect("f2");
    repo.add_member(gid, f3).expect("f3");
    repo.set_best(gid, Some(f1), T0).expect("best");
}

#[tokio::test]
async fn move_to_trash_removes_member_and_keeps_group_alive() {
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover.clone(), seed_trio);
    let mut client = InProcessClient::new(h.handler.clone());

    let resp = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    match resp {
        Response::Delete(r) => {
            assert!(r.ok, "delete accepted: {}", r.detail);
            assert_eq!(r.removed_file_ids, vec![2]);
            assert_eq!(r.reclaimed_bytes, 400_000, "f2's on-disk size reclaimed");
        }
        other => panic!("expected Delete, got {other:?}"),
    }

    let recorded = remover.removed.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].0,
        NormalizedPath::new("/lib/dupe1.mp4")
            .to_native_path()
            .to_string_lossy()
    );
    assert_eq!(recorded[0].1, DeleteMode::Trash);
    let db = dupesift_db::open_file(&h.dir.path().join("dupesift.db")).unwrap();
    let batch = dupesift_db::repo::DeleteJournalRepo::new(db.conn())
        .last()
        .unwrap()
        .unwrap();
    let deleted = batch
        .files
        .iter()
        .find(|file| file.role == dupesift_db::repo::BatchFileRole::Deleted)
        .unwrap();
    assert_eq!(
        deleted.path, "/lib/dupe1.mp4",
        "journal readers retain the original library path"
    );

    let members = fetch_group_detail(&mut client, 1).await;
    {
        let ids: Vec<i64> = members.iter().map(|m| m.file_id).collect();
        assert_eq!(ids, vec![1, 3], "f2 dropped; best (1) + f3 remain");
        assert!(
            members.iter().find(|m| m.file_id == 1).unwrap().is_best,
            "best copy unchanged after deleting a non-best member"
        );
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn cluster_locate_finds_the_tab_and_row_of_a_group() {
    let h = spawn_seeded(seed_trio);
    let mut client = InProcessClient::new(h.handler.clone());
    let locate =
        |group_id, reviews: Vec<ReviewStatus>| Request::ClusterLocate { group_id, reviews };

    let found = client
        .request(&locate(
            1,
            vec![ReviewStatus::Done, ReviewStatus::Unreviewed],
        ))
        .await
        .expect("locate");
    let Response::ClusterLocation(Some(location)) = found else {
        panic!("expected a location, got {found:?}");
    };
    assert_eq!(
        location.review,
        ReviewStatus::Unreviewed,
        "not in Done, found in Unreviewed"
    );
    assert_eq!((location.index, location.total), (0, 1));

    let page = client
        .request(&Request::ClusterPage {
            query: dupesift_ipc::protocol::ClusterQuery {
                trust: None,
                review: ReviewStatus::Unreviewed,
                search: None,
                sort: None,
            },
            limit: 10,
            offset: 0,
        })
        .await
        .expect("page");
    let Response::ClusterPage(page) = page else {
        panic!("expected a page")
    };
    assert_eq!(
        page.view_token, location.view_token,
        "the same view a page read gets"
    );

    let missing = client
        .request(&locate(999, vec![ReviewStatus::Unreviewed]))
        .await
        .expect("locate missing");
    assert_eq!(missing, Response::ClusterLocation(None));
    h.shutdown.trigger();
}

#[tokio::test]
async fn handle_actions_runs_each_delete_and_publishes_the_final_view() {
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover.clone(), seed_trio);
    let mut client = InProcessClient::new(h.handler.clone());
    let delete = |file_id| {
        Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![file_id],
            confirm_best: false,
        })
    };

    let handler = h.handler.clone();
    let replies = tokio::task::spawn_blocking(move || {
        handler.handle_actions(vec![delete(2), delete(2), delete(3)])
    })
    .await
    .expect("join");
    let results: Vec<bool> = replies
        .into_iter()
        .map(|reply| match reply.0 {
            Response::Delete(r) => r.ok,
            other => panic!("expected Delete, got {other:?}"),
        })
        .collect();
    assert_eq!(
        results,
        vec![true, false, true],
        "a repeated file is refused, the others still run in order"
    );
    assert_eq!(remover.removed.lock().unwrap().len(), 2);

    // The view read right after the call already reflects every delete in the batch.
    let ids: Vec<i64> = fetch_group_detail(&mut client, 1)
        .await
        .iter()
        .map(|m| m.file_id)
        .collect();
    assert!(
        ids.is_empty() || ids == vec![1],
        "only the best copy can remain: {ids:?}"
    );
    h.shutdown.trigger();
}

#[tokio::test]
async fn trash_mutation_receives_the_original_path_after_identity_staging() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let best = real_file(files_dir.path(), "best.mp4");
    let duplicate = real_file(files_dir.path(), "duplicate.mp4");
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover.clone(), {
        let best = best.clone();
        let duplicate = duplicate.clone();
        move |db| {
            let keep = seed_rich(db, &best, 1_000, 0x43);
            let remove = seed_rich(db, &duplicate, 500, 0x43);
            let groups = DuplicateGroupsRepo::new(db.conn());
            let group = groups.create(DbTrust::Exact, T0).unwrap();
            groups.add_member(group, keep).unwrap();
            groups.add_member(group, remove).unwrap();
            groups.set_best(group, Some(keep), T0).unwrap();
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let response = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("trash");
    assert!(matches!(response, Response::Delete(ref result) if result.ok));

    let recorded = remover.removed.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        std::path::Path::new(&recorded[0].0),
        std::path::Path::new(&duplicate)
    );
    assert_eq!(recorded[0].1, DeleteMode::Trash);
    h.shutdown.trigger();
}

#[tokio::test]
async fn delete_guards_reject_unsafe_requests_server_side() {
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover.clone(), seed_trio);
    let mut client = InProcessClient::new(h.handler.clone());

    let all = client
        .request(&Request::Action(Action::DeletePermanent(DeleteRequest {
            group_id: 1,
            file_ids: vec![1, 2, 3],
            confirm_best: true,
        })))
        .await
        .expect("delete all");
    assert!(matches!(all, Response::Delete(ref r) if !r.ok && r.removed_file_ids.is_empty()));

    let best = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![1],
            confirm_best: false,
        })))
        .await
        .expect("delete best");
    match best {
        Response::Delete(r) => {
            assert!(!r.ok);
            assert_eq!(
                r.reject_code.as_deref(),
                Some("BEST_UNCONFIRMED"),
                "best-copy guard sends the stable reject code"
            );
        }
        other => panic!("expected Delete, got {other:?}"),
    }

    let unknown = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![999],
            confirm_best: false,
        })))
        .await
        .expect("delete unknown");
    assert!(matches!(unknown, Response::Delete(ref r) if !r.ok));

    assert!(
        remover.removed.lock().unwrap().is_empty(),
        "guards block before any file is removed"
    );
    h.shutdown.trigger();
}

#[tokio::test]
async fn delete_rejects_unconfirmed_best_of_another_group() {
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover.clone(), |db| {
        seed_trio(db);
        let f4 = seed_rich(db, "/lib/other.mp4", 200_000, 0xbb);
        let repo = DuplicateGroupsRepo::new(db.conn());
        let gid = repo.create(DbTrust::Exact, T0).expect("group 2");
        repo.add_member(gid, FileId(2)).expect("f2");
        repo.add_member(gid, f4).expect("f4");
        repo.set_best(gid, Some(FileId(2)), T0)
            .expect("best of group 2");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let unconfirmed = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete other group's best");
    match unconfirmed {
        Response::Delete(r) => {
            assert!(
                !r.ok,
                "a file that is another group's best needs confirmation"
            );
            assert_eq!(r.reject_code.as_deref(), Some("BEST_UNCONFIRMED"));
        }
        other => panic!("expected Delete, got {other:?}"),
    }
    assert!(remover.removed.lock().unwrap().is_empty());

    let confirmed = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: true,
        })))
        .await
        .expect("confirmed delete");
    assert!(matches!(confirmed, Response::Delete(ref r) if r.ok && r.removed_file_ids == vec![2]));
    h.shutdown.trigger();
}

#[tokio::test]
async fn deleting_file_in_multiple_groups_cleans_all_groups_and_drops_singletons() {
    let remover = Arc::new(RecordingRemover::default());
    let mut g2_id = 0i64;
    let mut g3_id = 0i64;
    let mut f5_id = FileId(0);
    let mut f6_id = FileId(0);
    let h = spawn_seeded_with(remover.clone(), |db| {
        seed_trio(db);
        let f4 = seed_rich(db, "/lib/other-clip.mp4", 200_000, 0xbb);
        let f5 = seed_rich(db, "/lib/near-a.mp4", 300_000, 0xcc);
        let f6 = seed_rich(db, "/lib/near-b.mp4", 250_000, 0xdd);
        f5_id = f5;
        f6_id = f6;
        let repo = DuplicateGroupsRepo::new(db.conn());
        g2_id = repo.create(DbTrust::Possible, T0).expect("group 2");
        repo.add_member(g2_id, FileId(2)).expect("f2 in g2");
        repo.add_member(g2_id, f4).expect("f4 in g2");
        repo.set_best(g2_id, Some(FileId(2)), T0).expect("best g2");

        g3_id = repo.create(DbTrust::VeryLikely, T0).expect("group 3");
        repo.add_member(g3_id, FileId(2)).expect("f2 in g3");
        repo.add_member(g3_id, f5).expect("f5 in g3");
        repo.add_member(g3_id, f6).expect("f6 in g3");
        repo.set_best(g3_id, Some(FileId(2)), T0).expect("best g3");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let resp = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: true,
        })))
        .await
        .expect("delete");
    assert!(matches!(resp, Response::Delete(ref r) if r.ok && r.removed_file_ids == vec![2]));

    let db = dupesift_db::open_file(&h.dir.path().join("dupesift.db")).unwrap();
    let groups = DuplicateGroupsRepo::new(db.conn());
    assert_eq!(groups.list_members(1).unwrap(), vec![FileId(1), FileId(3)]);
    assert!(
        groups.get(g2_id).unwrap().is_none(),
        "2-member other group must be dropped when shared member is deleted"
    );
    let g3 = groups
        .get(g3_id)
        .unwrap()
        .expect("3-member other group survives");
    assert_eq!(groups.list_members(g3_id).unwrap(), vec![f5_id, f6_id]);
    assert!(
        g3.best_file_id == Some(f5_id) || g3.best_file_id == Some(f6_id),
        "surviving other group best_file_id must be reassigned away from deleted member"
    );
    let regrouped: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM regroup_queue WHERE file_id = 2",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(regrouped, 1, "deleted file must be marked in regroup_queue");
    drop(db);

    let clusters = match client
        .request(&Request::ClusterSummaries {
            trust: None,
            limit: 50,
            offset: 0,
            review: None,
        })
        .await
        .expect("list clusters")
    {
        Response::ClusterSummaries(c) => c,
        other => panic!("expected ClusterSummaries, got {other:?}"),
    };
    assert!(
        clusters.iter().all(|c| c.members.len() >= 2),
        "no 1-member ghost clusters may be emitted"
    );
    assert_eq!(clusters.len(), 2);

    let stats = match client
        .request(&Request::ClusterStats {
            trust: None,
            review: None,
        })
        .await
        .expect("cluster stats")
    {
        Response::ClusterStats(s) => s,
        other => panic!("expected ClusterStats, got {other:?}"),
    };
    assert_eq!(stats.cluster_count, 2);
    h.shutdown.trigger();
}

/// 삭제·일괄 삭제·되돌리기 뒤 영향 그룹만 재선정한 보관 추천이 라이브러리 전체 재선정과 같은지
/// 확인한다. 전체 재선정을 다시 돌려 바뀌는 그룹이 없어야 한다.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn affected_group_best_copy_matches_full_reselection_after_delete_and_undo() {
    use dupesift_matcher::ranking::assign_best_copies;

    fn assert_full_reselection_is_noop(db_path: &Path, step: &str) {
        let mut db = dupesift_db::open_file(db_path).unwrap();
        let outcome = assign_best_copies(&mut db, T0 + 100).unwrap();
        assert_eq!(
            outcome.groups_updated, 0,
            "{step}: full reselection must not change any best copy: {outcome:?}"
        );
        let groups = DuplicateGroupsRepo::new(db.conn());
        let files = FilesRepo::new(db.conn());
        for group in groups.list_all().unwrap() {
            let best = group
                .best_file_id
                .expect("every surviving group has a best");
            assert!(groups.list_members(group.id).unwrap().contains(&best));
            assert!(files.get(best).unwrap().unwrap().deleted_at.is_none());
        }
    }

    let files_dir = tempfile::tempdir().expect("files dir");
    let paths: Vec<String> = (1..=8)
        .map(|i| {
            let path = real_file(files_dir.path(), &format!("v{i}.mp4"));
            // 파일마다 크기를 달리해 보관 추천이 동점 처리에만 기대지 않게 한다.
            std::fs::write(&path, vec![0u8; 1_000 + 97 * ((i * 5) % 8)]).unwrap();
            path
        })
        .collect();
    let mut gids = [0i64; 4];
    let h = spawn_seeded_with(Arc::new(RecordingRemover::default()), |db| {
        let ids: Vec<FileId> = paths
            .iter()
            .enumerate()
            .map(|(i, p)| seed_rich(db, p, 0, 0x10 + u8::try_from(i).unwrap()))
            .collect();
        let repo = DuplicateGroupsRepo::new(db.conn());
        for (slot, members) in [
            vec![ids[0], ids[1], ids[2]],
            vec![ids[0], ids[3]],
            vec![ids[2], ids[4], ids[5]],
            vec![ids[6], ids[7]],
        ]
        .into_iter()
        .enumerate()
        {
            let gid = repo.create(DbTrust::Exact, T0).expect("group");
            for id in members {
                repo.add_member(gid, id).expect("member");
            }
            gids[slot] = gid;
        }
    });
    let db_path = h.dir.path().join("dupesift.db");
    {
        let mut db = dupesift_db::open_file(&db_path).unwrap();
        assign_best_copies(&mut db, T0).unwrap();
    }
    let mut client = InProcessClient::new(h.handler.clone());

    // 일괄 삭제(bulk_delete_files)는 그룹별 삭제 요청을 차례로 보낸다.
    for (gid, file) in [(gids[0], 1), (gids[2], 5)] {
        let resp = client
            .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
                group_id: gid,
                file_ids: vec![file],
                confirm_best: true,
            })))
            .await
            .expect("delete");
        assert!(
            matches!(&resp, Response::Delete(r) if r.ok),
            "delete accepted: {resp:?}"
        );
        assert_full_reselection_is_noop(&db_path, &format!("after deleting {file}"));
    }
    {
        let db = dupesift_db::open_file(&db_path).unwrap();
        let groups = DuplicateGroupsRepo::new(db.conn());
        assert!(
            groups.get(gids[1]).unwrap().is_none(),
            "2-member group drops"
        );
        assert_eq!(
            groups.list_members(gids[2]).unwrap(),
            vec![FileId(3), FileId(6)]
        );
    }

    for step in ["first undo", "second undo"] {
        let undone = client
            .request(&Request::Action(Action::UndoLastDelete {
                expected_batch_id: None,
            }))
            .await
            .expect("undo");
        assert!(
            matches!(&undone, Response::Undo(r) if r.ok),
            "{step}: {undone:?}"
        );
        assert_full_reselection_is_noop(&db_path, step);
    }
    {
        let db = dupesift_db::open_file(&db_path).unwrap();
        let groups = DuplicateGroupsRepo::new(db.conn());
        assert_eq!(
            groups.list_members(gids[0]).unwrap(),
            vec![FileId(1), FileId(2), FileId(3)]
        );
        assert_eq!(
            groups.list_members(gids[2]).unwrap(),
            vec![FileId(3), FileId(5), FileId(6)]
        );
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn deleting_down_to_one_member_drops_the_group() {
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover.clone(), |db| {
        let f1 = seed_rich(db, "/lib/keep.mp4", 1_000, 0xcc);
        let f2 = seed_rich(db, "/lib/gone.mp4", 500, 0xcc);
        let repo = DuplicateGroupsRepo::new(db.conn());
        let gid = repo.create(DbTrust::Exact, T0).expect("group");
        repo.add_member(gid, f1).expect("f1");
        repo.add_member(gid, f2).expect("f2");
        repo.set_best(gid, Some(f1), T0).expect("best");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let resp = client
        .request(&Request::Action(Action::DeletePermanent(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    assert!(matches!(&resp, Response::Delete(r) if r.ok && r.removed_file_ids == vec![2]));
    assert_eq!(
        remover.removed.lock().unwrap()[0].1,
        DeleteMode::Permanent,
        "permanent delete uses the permanent mode"
    );

    let stats = client
        .request(&Request::ClusterStats {
            trust: None,
            review: None,
        })
        .await
        .expect("stats");
    assert_eq!(
        stats,
        Response::ClusterStats(dupesift_ipc::ClusterStats {
            cluster_count: 0,
            reclaimable_bytes: 0,
        })
    );
    h.shutdown.trigger();
}

/// A different file created at the deleted path must not be taken as the restored original:
/// undo keeps the journal, leaves the new file alone, and the record stays deleted.
#[tokio::test]
async fn undo_rejects_a_different_file_created_at_the_deleted_path() {
    let earlier = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    for (case, bytes, mtime) in [
        (
            "different size",
            b"a much longer replacement".as_slice(),
            None,
        ),
        (
            "same size, other mtime",
            b"other payload".as_slice(),
            Some(earlier),
        ),
    ] {
        let dir = tempfile::tempdir().expect("files dir");
        let keeper = real_file(dir.path(), "keeper.mp4");
        let original = real_file(dir.path(), "duplicate.mp4");
        let h = spawn_seeded_with(Arc::new(NoClobberRestoringRemover::default()), {
            let keeper = keeper.clone();
            let original = original.clone();
            move |db| {
                let keep_id = seed_rich(db, &keeper, 0, 0x61);
                let duplicate_id = seed_rich(db, &original, 0, 0x61);
                let groups = DuplicateGroupsRepo::new(db.conn());
                let group = groups.create(DbTrust::Exact, T0).expect("group");
                groups.add_member(group, keep_id).expect("keeper");
                groups.add_member(group, duplicate_id).expect("duplicate");
                groups.set_best(group, Some(keep_id), T0).expect("best");
            }
        });
        let mut client = InProcessClient::new(h.handler.clone());
        let deleted = client
            .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
                group_id: 1,
                file_ids: vec![2],
                confirm_best: false,
            })))
            .await
            .expect("trash");
        assert!(
            matches!(deleted, Response::Delete(ref r) if r.ok),
            "{case}: {deleted:?}"
        );

        std::fs::write(&original, bytes).expect("new file at the deleted path");
        if let Some(mtime) = mtime {
            std::fs::File::options()
                .write(true)
                .open(&original)
                .and_then(|f| f.set_times(std::fs::FileTimes::new().set_modified(mtime)))
                .expect("set mtime");
        }

        let undone = client
            .request(&Request::Action(Action::UndoLastDelete {
                expected_batch_id: None,
            }))
            .await
            .expect("undo");
        assert!(
            matches!(undone, Response::Undo(ref r) if !r.ok && r.restored_file_ids.is_empty() && r.missing_paths.len() == 1),
            "{case}: {undone:?}"
        );
        assert_eq!(
            std::fs::read(&original).unwrap(),
            bytes,
            "{case}: new file untouched"
        );
        h.shutdown.trigger();
        let db = dupesift_db::open_file(&h.dir.path().join("dupesift.db")).unwrap();
        assert!(
            FilesRepo::new(db.conn())
                .get(FileId(2))
                .unwrap()
                .unwrap()
                .deleted_at
                .is_some(),
            "{case}: the deleted record must stay deleted"
        );
    }
}

#[tokio::test]
async fn replace_with_hard_link_is_undoable_and_restores_original_bytes() {
    let dir = tempfile::tempdir().expect("files dir");
    let keeper = real_file(dir.path(), "keeper.mp4");
    let original = real_file(dir.path(), "duplicate.mp4");
    let h = spawn_seeded_with(Arc::new(RestoringRemover::default()), {
        let keeper = keeper.clone();
        let original = original.clone();
        move |db| {
            let keep_id = seed_rich(db, &keeper, 0, 0x61);
            let duplicate_id = seed_rich(db, &original, 0, 0x61);
            let groups = DuplicateGroupsRepo::new(db.conn());
            let group = groups.create(DbTrust::Exact, T0).expect("group");
            groups.add_member(group, keep_id).expect("keeper");
            groups.add_member(group, duplicate_id).expect("duplicate");
            groups.set_best(group, Some(keep_id), T0).expect("best");
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let deleted = client
        .request(&Request::Action(Action::ReplaceWithLink {
            request: DeleteRequest {
                group_id: 1,
                file_ids: vec![2],
                confirm_best: false,
            },
            kind: dupesift_ipc::LinkKind::Hard,
        }))
        .await
        .expect("replace with link");
    assert!(matches!(deleted, Response::Delete(ref result) if result.ok));
    assert_eq!(
        std::fs::read(&original).expect("replacement link reads survivor"),
        b"video payload"
    );

    let undone = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo");
    assert!(
        matches!(undone, Response::Undo(ref result) if result.ok && result.restored_file_ids == vec![2])
    );
    assert_eq!(
        std::fs::read(&original).expect("restored original"),
        b"video payload"
    );
    h.shutdown.trigger();
}

/// Restores like [`RestoringRemover`], then reports it and waits for a release: the undo that
/// called it has put the file back but not yet finished its journal.
struct PausingRestorer {
    inner: RestoringRemover,
    restored: Mutex<std::sync::mpsc::Sender<()>>,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl FileRemover for PausingRestorer {
    fn remove(&self, path: &Path, mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        self.inner.remove(path, mode)
    }

    fn restore(&self, path: &Path) -> std::io::Result<bool> {
        let restored = self.inner.restore(path)?;
        let _ = self.restored.lock().unwrap().send(());
        let _ = self.release.lock().unwrap().recv();
        Ok(restored)
    }
}

/// Codex review 2026-12-11 HIGH: two undos of the same batch must not both succeed. The second
/// one used to pass the newest-batch check while the first was between moving the file back and
/// finishing the journal, saw the file on disk and restored the batch again.
#[tokio::test]
async fn concurrent_undos_of_one_batch_restore_it_once() {
    use dupesift_ipc::RequestHandler;
    let dir = tempfile::tempdir().expect("files dir");
    let keeper = real_file(dir.path(), "keeper.mp4");
    let target = real_file(dir.path(), "target.mp4");
    let (restored_tx, restored_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let remover = Arc::new(PausingRestorer {
        inner: RestoringRemover::default(),
        restored: Mutex::new(restored_tx),
        release: Mutex::new(release_rx),
    });
    let h = spawn_seeded_with(remover, {
        let (keeper, target) = (keeper.clone(), target.clone());
        move |db| {
            let keep_id = seed_rich(db, &keeper, 0, 0x61);
            let target_id = seed_rich(db, &target, 0, 0x61);
            let groups = DuplicateGroupsRepo::new(db.conn());
            let group = groups.create(DbTrust::Exact, T0).expect("group");
            groups.add_member(group, keep_id).expect("keeper");
            groups.add_member(group, target_id).expect("target");
            groups.set_best(group, Some(keep_id), T0).expect("best");
        }
    });
    let batch = match h
        .handler
        .handle(Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .0
    {
        Response::Delete(r) if r.ok => r.batch_id.expect("journaled"),
        other => panic!("expected a successful Delete, got {other:?}"),
    };
    let undo = |handler: Arc<DaemonRequestHandler>| {
        std::thread::spawn(move || {
            handler.handle(Request::Action(Action::UndoLastDelete {
                expected_batch_id: Some(batch),
            }))
        })
    };
    let first = undo(h.handler.clone());
    restored_rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("first undo restores the file");
    let second = undo(h.handler.clone());
    // Give the second undo time to run its check while the first one is paused. With the journal
    // serialized it waits instead; either way it must not restore the batch again.
    std::thread::sleep(std::time::Duration::from_millis(300));
    release_tx.send(()).expect("release first");
    release_tx
        .send(())
        .expect("release a second restore, if any");
    let restored: Vec<Vec<i64>> = [first, second]
        .into_iter()
        .map(|thread| match thread.join().expect("undo thread").0 {
            Response::Undo(r) => r.restored_file_ids,
            other => panic!("expected Undo, got {other:?}"),
        })
        .collect();
    assert_eq!(
        restored.iter().filter(|ids| !ids.is_empty()).count(),
        1,
        "exactly one undo restores the batch: {restored:?}"
    );
    h.shutdown.trigger();
}

struct RacingLinkUndoRemover {
    inner: RestoringRemover,
    replace_before_move: Option<Vec<u8>>,
    fail_restore: bool,
    write_before_rollback: Option<Vec<u8>>,
    backup_path: Mutex<Option<PathBuf>>,
}

impl FileRemover for RacingLinkUndoRemover {
    fn remove(&self, path: &Path, mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        self.inner.remove(path, mode)
    }

    fn restore(&self, path: &Path) -> std::io::Result<bool> {
        if self.fail_restore {
            return Ok(false);
        }
        self.inner.restore(path)
    }

    fn stage_replacement_for_undo(&self, path: &Path, backup: &Path) -> std::io::Result<()> {
        *self.backup_path.lock().unwrap() = Some(backup.to_path_buf());
        if let Some(bytes) = &self.replace_before_move {
            std::fs::remove_file(path)?;
            std::fs::write(path, bytes)?;
        }
        std::fs::rename(path, backup)
    }

    fn rollback_replacement_backup(
        &self,
        backup: &Path,
        destination: &Path,
    ) -> std::io::Result<()> {
        if let Some(bytes) = &self.write_before_rollback {
            std::fs::write(destination, bytes)?;
        }
        OsFileRemover.rollback_replacement_backup(backup, destination)
    }
}

#[tokio::test]
async fn undo_link_replacement_preserves_file_replaced_before_stage() {
    let dir = tempfile::tempdir().expect("files dir");
    let keeper = real_file(dir.path(), "keeper.mp4");
    let original = real_file(dir.path(), "duplicate.mp4");
    let remover = Arc::new(RacingLinkUndoRemover {
        inner: RestoringRemover::default(),
        replace_before_move: Some(b"user file created in window 1".to_vec()),
        fail_restore: false,
        write_before_rollback: None,
        backup_path: Mutex::new(None),
    });
    let h = spawn_seeded_with(remover, {
        let keeper = keeper.clone();
        let original = original.clone();
        move |db| {
            let keep_id = seed_rich(db, &keeper, 0, 0x63);
            let duplicate_id = seed_rich(db, &original, 0, 0x63);
            let groups = DuplicateGroupsRepo::new(db.conn());
            let group = groups.create(DbTrust::Exact, T0).expect("group");
            groups.add_member(group, keep_id).expect("keeper");
            groups.add_member(group, duplicate_id).expect("duplicate");
            groups.set_best(group, Some(keep_id), T0).expect("best");
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let deleted = client
        .request(&Request::Action(Action::ReplaceWithLink {
            request: DeleteRequest {
                group_id: 1,
                file_ids: vec![2],
                confirm_best: false,
            },
            kind: dupesift_ipc::LinkKind::Hard,
        }))
        .await
        .expect("replace with link");
    assert!(matches!(deleted, Response::Delete(ref result) if result.ok));

    let undone = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo");
    assert!(
        matches!(undone, Response::Undo(ref result) if !result.ok && result.restored_file_ids.is_empty() && result.missing_paths.len() == 1),
        "undo must fail cleanly on window 1 identity mismatch: {undone:?}"
    );
    assert_eq!(
        std::fs::read(&original).expect("user file survives"),
        b"user file created in window 1"
    );
    h.shutdown.trigger();
}

#[tokio::test]
async fn undo_link_replacement_preserves_new_file_and_temp_link_on_rollback_conflict() {
    let dir = tempfile::tempdir().expect("files dir");
    let keeper = real_file(dir.path(), "keeper.mp4");
    let original = real_file(dir.path(), "duplicate.mp4");
    let remover = Arc::new(RacingLinkUndoRemover {
        inner: RestoringRemover::default(),
        replace_before_move: None,
        fail_restore: true,
        write_before_rollback: Some(b"user file created in window 2".to_vec()),
        backup_path: Mutex::new(None),
    });
    let h = spawn_seeded_with(remover.clone(), {
        let keeper = keeper.clone();
        let original = original.clone();
        move |db| {
            let keep_id = seed_rich(db, &keeper, 0, 0x64);
            let duplicate_id = seed_rich(db, &original, 0, 0x64);
            let groups = DuplicateGroupsRepo::new(db.conn());
            let group = groups.create(DbTrust::Exact, T0).expect("group");
            groups.add_member(group, keep_id).expect("keeper");
            groups.add_member(group, duplicate_id).expect("duplicate");
            groups.set_best(group, Some(keep_id), T0).expect("best");
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let deleted = client
        .request(&Request::Action(Action::ReplaceWithLink {
            request: DeleteRequest {
                group_id: 1,
                file_ids: vec![2],
                confirm_best: false,
            },
            kind: dupesift_ipc::LinkKind::Hard,
        }))
        .await
        .expect("replace with link");
    assert!(matches!(deleted, Response::Delete(ref result) if result.ok));

    let undone = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo");
    assert!(
        matches!(undone, Response::Undo(ref result) if !result.ok && result.restored_file_ids.is_empty() && result.missing_paths.len() == 1),
        "undo must fail cleanly on window 2 rollback conflict: {undone:?}"
    );
    assert_eq!(
        std::fs::read(&original).expect("concurrent user file survives"),
        b"user file created in window 2"
    );
    let retained = remover
        .backup_path
        .lock()
        .unwrap()
        .clone()
        .expect("backup path recorded");
    assert!(
        retained.exists(),
        "temp replacement link must remain preserved on conflict"
    );
    assert_eq!(
        std::fs::read(&retained).expect("retained link reads keeper"),
        b"video payload"
    );
    h.shutdown.trigger();
}

#[tokio::test]
async fn failed_link_creation_restores_trashed_file_and_returns_reject_code() {
    let dir = tempfile::tempdir().expect("files dir");
    let keeper = real_file(dir.path(), "keeper.mp4");
    let original = real_file(dir.path(), "duplicate.mp4");
    let h = spawn_seeded_with(
        Arc::new(LinkFailingRestorer {
            trashed: Mutex::new(Vec::new()),
        }),
        {
            let keeper = keeper.clone();
            let original = original.clone();
            move |db| {
                let keep_id = seed_rich(db, &keeper, 0, 0x71);
                let duplicate_id = seed_rich(db, &original, 0, 0x71);
                let groups = DuplicateGroupsRepo::new(db.conn());
                let group = groups.create(DbTrust::Exact, T0).expect("group");
                groups.add_member(group, keep_id).expect("keeper");
                groups.add_member(group, duplicate_id).expect("duplicate");
                groups.set_best(group, Some(keep_id), T0).expect("best");
            }
        },
    );
    let mut client = InProcessClient::new(h.handler.clone());
    let result = client
        .request(&Request::Action(Action::ReplaceWithLink {
            request: DeleteRequest {
                group_id: 1,
                file_ids: vec![2],
                confirm_best: false,
            },
            kind: dupesift_ipc::LinkKind::Hard,
        }))
        .await
        .expect("replace with link");
    assert!(
        matches!(result, Response::Delete(ref value) if !value.ok && value.reject_code.as_deref() == Some("FS_UNSUPPORTED"))
    );
    assert_eq!(
        std::fs::read(&original).expect("restored after link failure"),
        b"video payload"
    );
    assert!(
        matches!(result, Response::Delete(ref value) if value.removed_file_ids.is_empty() && value.reclaimed_bytes == 0)
    );
    h.shutdown.trigger();
}

#[tokio::test]
async fn folder_filter_updates_listing_and_cached_totals_without_rematching() {
    let dir = tempfile::tempdir().unwrap();
    let root = normalized_test_path(dir.path());
    let h = spawn_seeded_with(Arc::new(RecordingRemover::default()), move |db| {
        let files: Vec<_> = (0..3)
            .map(|i| seed_rich(db, &format!("{root}/file{i}.mp4"), 0, 0x61))
            .collect();
        let groups = DuplicateGroupsRepo::new(db.conn());
        let group = groups.create(DbTrust::Exact, T0).unwrap();
        for id in &files {
            groups.add_member(group, *id).unwrap();
        }
        groups.set_best(group, Some(files[0]), T0).unwrap();
        let mut settings = dupesift_daemon::settings::load(db);
        settings.scan_folders = vec![root];
        dupesift_daemon::settings::save(db, &settings).unwrap();
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let stats = Request::ClusterStats {
        trust: None,
        review: None,
    };
    assert!(
        matches!(client.request(&stats).await.unwrap(), Response::ClusterStats(value) if value.cluster_count == 1)
    );
    let Response::Settings { mut settings, .. } =
        client.request(&Request::GetSettings).await.unwrap()
    else {
        panic!("settings")
    };
    settings.folder_match_mode = dupesift_ipc::FolderMatchMode::AcrossRootsOnly;
    client
        .request(&Request::Action(Action::SetSettings(vec![
            SettingChange::FolderMatchMode(settings.folder_match_mode),
        ])))
        .await
        .unwrap();
    assert!(
        matches!(client.request(&stats).await.unwrap(), Response::ClusterStats(value) if value.cluster_count == 0 && value.reclaimable_bytes == 0)
    );
    assert!(
        matches!(client.request(&Request::ClusterSummaries { trust: None, review: None, limit: 100, offset: 0 }).await.unwrap(), Response::ClusterSummaries(value) if value.is_empty())
    );
    settings.folder_match_mode = dupesift_ipc::FolderMatchMode::All;
    client
        .request(&Request::Action(Action::SetSettings(vec![
            SettingChange::FolderMatchMode(settings.folder_match_mode),
        ])))
        .await
        .unwrap();
    assert!(
        matches!(client.request(&stats).await.unwrap(), Response::ClusterStats(value) if value.cluster_count == 1)
    );
    h.shutdown.trigger();
}

#[tokio::test]
async fn partial_link_failure_keeps_actual_survivor_for_undo() {
    let dir = tempfile::tempdir().unwrap();
    let best = real_file(dir.path(), "best.mp4");
    let duplicate = real_file(dir.path(), "duplicate.mp4");
    let keeper = real_file(dir.path(), "keeper.mp4");
    std::fs::write(&duplicate, b"original duplicate").unwrap();
    std::fs::write(&keeper, b"survivor").unwrap();
    let h = spawn_seeded_with(Arc::new(BestLinkFailingRestorer::default()), {
        let best = best.clone();
        let duplicate = duplicate.clone();
        let keeper = keeper.clone();
        move |db| {
            let ids: Vec<_> = [&best, &duplicate, &keeper]
                .into_iter()
                .map(|path| seed_rich(db, path, 0, 0x62))
                .collect();
            let groups = DuplicateGroupsRepo::new(db.conn());
            let group = groups.create(DbTrust::Exact, T0).unwrap();
            for id in &ids {
                groups.add_member(group, *id).unwrap();
            }
            groups.set_best(group, Some(ids[0]), T0).unwrap();
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let replaced = client
        .request(&Request::Action(Action::ReplaceWithLink {
            request: DeleteRequest {
                group_id: 1,
                file_ids: vec![1, 2],
                confirm_best: true,
            },
            kind: dupesift_ipc::LinkKind::Hard,
        }))
        .await
        .unwrap();
    assert!(
        matches!(replaced, Response::Delete(value) if !value.ok && value.removed_file_ids == vec![2])
    );
    assert_eq!(std::fs::read(&duplicate).unwrap(), b"survivor");
    let undone = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .unwrap();
    assert!(
        matches!(undone, Response::Undo(value) if value.ok && value.restored_file_ids == vec![2])
    );
    assert_eq!(std::fs::read(&duplicate).unwrap(), b"original duplicate");
    h.shutdown.trigger();
}

#[tokio::test]
async fn filesystem_failure_leaves_the_database_untouched() {
    let remover = Arc::new(RecordingRemover {
        fail: true,
        ..Default::default()
    });
    let h = spawn_seeded_with(remover, seed_trio);
    let mut client = InProcessClient::new(h.handler.clone());

    let resp = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    assert!(
        matches!(resp, Response::Delete(ref r) if !r.ok && r.removed_file_ids.is_empty()),
        "a failed filesystem op reports failure and removes nothing"
    );

    let members = fetch_group_detail(&mut client, 1).await;
    assert_eq!(members.len(), 3, "all three members present; db untouched");
    h.shutdown.trigger();
}

#[cfg(windows)]
#[derive(Default)]
struct NativePathRecordingRemover {
    received: Mutex<Vec<std::path::PathBuf>>,
}

#[cfg(windows)]
impl FileRemover for NativePathRecordingRemover {
    fn remove(&self, path: &Path, mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        self.received.lock().unwrap().push(path.to_path_buf());
        if std::fs::symlink_metadata(path)
            .err()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return Ok(RemoveOutcome::AlreadyAbsent);
        }
        Ok(match mode {
            DeleteMode::Trash => RemoveOutcome::Trashed,
            DeleteMode::Permanent => RemoveOutcome::PermanentlyDeleted,
        })
    }
}

#[cfg(windows)]
#[tokio::test]
async fn ordinary_delete_routes_native_pathbuf_and_trashes() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let best = real_file(files_dir.path(), "best.mp4");
    let dupe = real_file(files_dir.path(), "dupe.mp4");
    let remover = Arc::new(NativePathRecordingRemover::default());
    let h = spawn_seeded_with(remover.clone(), {
        let best = best.clone();
        let dupe = dupe.clone();
        move |db| {
            let f1 = seed_rich(db, &best, 1_000, 0xbb);
            let f2 = seed_rich(db, &dupe, 1_000, 0xbb);
            let repo = DuplicateGroupsRepo::new(db.conn());
            let gid = repo.create(DbTrust::Exact, T0).expect("group");
            repo.add_member(gid, f1).expect("f1");
            repo.add_member(gid, f2).expect("f2");
            repo.set_best(gid, Some(f1), T0).expect("best");
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let resp = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");

    let received = remover.received.lock().unwrap().clone();
    assert_eq!(received.len(), 1);
    let received_str = received[0].to_string_lossy();
    assert_eq!(
        received_str,
        dupe.replace('/', "\\"),
        "trash receives the original native path: {received_str}"
    );
    assert!(
        received[0].exists(),
        "the native path resolves the real on-disk file"
    );
    match resp {
        Response::Delete(r) => {
            assert!(r.ok, "ordinary delete succeeds: {}", r.detail);
            assert_eq!(r.removed_file_ids, vec![2]);
            assert!(
                r.detail.contains("휴지통으로 이동"),
                "a present file is honestly reported as trashed: {}",
                r.detail
            );
            assert_eq!(r.code.as_deref(), Some("DELETE_FILES_COMPLETED"));
            assert_eq!(r.params.get("trashed").map(String::as_str), Some("1"));
            assert_eq!(
                r.params.get("trash_unavailable").map(String::as_str),
                Some("false")
            );
        }
        other => panic!("expected Delete, got {other:?}"),
    }
    h.shutdown.trigger();
}

/// The fallback `.Recycle.Bin` move cannot be undone (undo reads only the OS trash), so the
/// result must count it as trashed without offering undo.
struct FallbackRecycleRemover;

impl FileRemover for FallbackRecycleRemover {
    fn remove(&self, path: &Path, _mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        std::fs::remove_file(path)?;
        Ok(RemoveOutcome::TrashedWithoutUndo)
    }
}

#[tokio::test]
async fn fallback_recycle_bin_delete_is_trashed_but_not_undoable() {
    let dir = tempfile::tempdir().expect("files dir");
    let keeper = real_file(dir.path(), "keeper.mp4");
    let original = real_file(dir.path(), "duplicate.mp4");
    let h = spawn_seeded_with(Arc::new(FallbackRecycleRemover), {
        let keeper = keeper.clone();
        let original = original.clone();
        move |db| {
            let keep_id = seed_rich(db, &keeper, 0, 0x61);
            let duplicate_id = seed_rich(db, &original, 0, 0x61);
            let groups = DuplicateGroupsRepo::new(db.conn());
            let group = groups.create(DbTrust::Exact, T0).expect("group");
            groups.add_member(group, keep_id).expect("keeper");
            groups.add_member(group, duplicate_id).expect("duplicate");
            groups.set_best(group, Some(keep_id), T0).expect("best");
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let resp = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("trash");
    match resp {
        Response::Delete(r) => {
            assert!(r.ok, "{}", r.detail);
            assert_eq!(r.params.get("trashed").map(String::as_str), Some("1"));
            assert_eq!(r.params.get("undoable").map(String::as_str), Some("false"));
        }
        other => panic!("expected Delete, got {other:?}"),
    }
    h.shutdown.trigger();
}

fn real_file(dir: &Path, name: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, b"video payload").expect("write real file");
    path.to_string_lossy().replace('\\', "/")
}

#[tokio::test]
async fn rebuild_history_undo_restores_identity_without_old_automatic_group() {
    use dupesift_db::repo::{
        BatchFileRole, DeleteBatchMode, DeleteJournalRepo, NewDeleteBatch, SystemMetadataRepo,
    };
    let files = tempfile::tempdir().unwrap();
    let restored_path = real_file(files.path(), "restored.mp4");
    let h = spawn_seeded(move |db| {
        // Undo accepts a file already at the path only when it matches the deleted record,
        // content hash included (rebuild history keeps it).
        let id = FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new(&restored_path),
                size_bytes: 13,
                mtime_ns: on_disk_mtime_ns(Path::new(&restored_path)),
                content_hash: Some(
                    dupesift_fingerprint::content_hash::hash_file(Path::new(&restored_path))
                        .unwrap(),
                ),
                ..Default::default()
            })
            .unwrap();
        FilesRepo::new(db.conn()).mark_deleted(id, T0).unwrap();
        DeleteJournalRepo::new(db.conn())
            .record(&NewDeleteBatch {
                group_id: 77,
                trust_level: DbTrust::Possible,
                non_transitive: true,
                best_file_id: None,
                group_dropped: true,
                mode: DeleteBatchMode::Trash,
                files: &[(id, restored_path, BatchFileRole::Deleted)],
                created_at: T0,
            })
            .unwrap();
        SystemMetadataRepo::new(db.conn())
            .set("rebuild_history_group_floor", "77")
            .unwrap();
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let result = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .unwrap();
    assert!(
        matches!(result,Response::Undo(ref r) if r.ok && r.group_id.is_none() && r.restored_file_ids==vec![1]),
        "{result:?}"
    );
    h.shutdown.trigger();
    let db = dupesift_db::open_file(&h.dir.path().join("dupesift.db")).unwrap();
    assert!(
        FilesRepo::new(db.conn())
            .get(FileId(1))
            .unwrap()
            .unwrap()
            .deleted_at
            .is_none()
    );
    assert!(
        DuplicateGroupsRepo::new(db.conn())
            .list_all_with_members()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn undo_restores_a_trashed_member_when_the_file_is_back_on_disk() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let p1 = real_file(files_dir.path(), "best.mp4");
    let p2 = real_file(files_dir.path(), "dupe1.mp4");
    let p3 = real_file(files_dir.path(), "dupe2.mp4");
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover, move |db| {
        let f1 = seed_rich(db, &p1, 1_000_000, 0xaa);
        let f2 = seed_rich(db, &p2, 400_000, 0xaa);
        let f3 = seed_rich(db, &p3, 300_000, 0xaa);
        let repo = DuplicateGroupsRepo::new(db.conn());
        let gid = repo.create(DbTrust::Exact, T0).expect("group");
        repo.add_member(gid, f1).expect("f1");
        repo.add_member(gid, f2).expect("f2");
        repo.add_member(gid, f3).expect("f3");
        repo.set_best(gid, Some(f1), T0).expect("best");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let deleted = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    assert!(matches!(&deleted, Response::Delete(r) if r.ok));

    let undone = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo");
    match undone {
        Response::Undo(r) => {
            assert!(r.ok, "undo accepted: {}", r.detail);
            assert_eq!(r.group_id, Some(1));
            assert_eq!(r.restored_file_ids, vec![2]);
            assert!(r.missing_paths.is_empty());
        }
        other => panic!("expected Undo, got {other:?}"),
    }

    let members = fetch_group_detail(&mut client, 1).await;
    {
        let ids: Vec<i64> = members.iter().map(|m| m.file_id).collect();
        assert_eq!(ids, vec![1, 2, 3], "f2 restored into the group");
    }

    let again = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo again");
    assert!(
        matches!(again, Response::Undo(ref r) if !r.ok && r.missing_paths.is_empty()),
        "the consumed journal leaves nothing to undo"
    );
    h.shutdown.trigger();
}

#[tokio::test]
async fn undo_does_not_take_a_same_size_same_mtime_file_for_the_original() {
    // The trash entry is gone (as after a restore outside dupesift) and the path holds other
    // bytes with the original's size and mtime.
    let files_dir = tempfile::tempdir().expect("files dir");
    let p1 = real_file(files_dir.path(), "best.mp4");
    let p2 = real_file(files_dir.path(), "dupe1.mp4");
    let mtime = std::fs::metadata(&p2).unwrap().modified().unwrap();
    let h = spawn_seeded_with(Arc::new(RecordingRemover::default()), {
        let (p1, p2) = (p1.clone(), p2.clone());
        move |db| {
            let f1 = seed_rich(db, &p1, 0, 0xaa);
            let f2 = seed_rich(db, &p2, 0, 0xaa);
            let repo = DuplicateGroupsRepo::new(db.conn());
            let gid = repo.create(DbTrust::Exact, T0).expect("group");
            repo.add_member(gid, f1).expect("f1");
            repo.add_member(gid, f2).expect("f2");
            repo.set_best(gid, Some(f1), T0).expect("best");
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let deleted = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    assert!(matches!(&deleted, Response::Delete(r) if r.ok));

    let replacement = b"video paylode";
    assert_eq!(replacement.len(), b"video payload".len());
    std::fs::write(&p2, replacement).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&p2)
        .and_then(|f| f.set_times(std::fs::FileTimes::new().set_modified(mtime)))
        .expect("set mtime");

    let undone = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo");
    assert!(
        matches!(undone, Response::Undo(ref r) if !r.ok && r.restored_file_ids.is_empty() && r.missing_paths.len() == 1),
        "{undone:?}"
    );
    assert_eq!(std::fs::read(&p2).unwrap(), replacement, "file untouched");
    h.shutdown.trigger();
    let db = dupesift_db::open_file(&h.dir.path().join("dupesift.db")).unwrap();
    assert!(
        FilesRepo::new(db.conn())
            .get(FileId(2))
            .unwrap()
            .unwrap()
            .deleted_at
            .is_some(),
        "the deleted record stays deleted and its journal entry stays"
    );
}

fn undo_outcomes(replies: Vec<dupesift_ipc::Reply>) -> Vec<(bool, Vec<i64>, Option<String>)> {
    replies
        .into_iter()
        .map(|reply| match reply.0 {
            Response::Undo(r) => (r.ok, r.restored_file_ids, r.code),
            other => panic!("expected Undo, got {other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn undo_delete_batches_goes_newest_first_and_stops_at_the_first_failure() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let names = ["keeper.mp4", "a.mp4", "b.mp4", "c.mp4"];
    let paths: Vec<String> = names
        .iter()
        .map(|name| real_file(files_dir.path(), name))
        .collect();
    let remover = Arc::new(SelectivelyRestoringRemover::new("b.mp4"));
    let h = spawn_seeded_with(remover.clone(), {
        let paths = paths.clone();
        move |db| {
            let ids: Vec<FileId> = paths
                .iter()
                .zip([1_000, 999, 998, 997])
                .map(|(p, size)| seed_rich(db, p, size, 0x71))
                .collect();
            let groups = DuplicateGroupsRepo::new(db.conn());
            let group = groups.create(DbTrust::Exact, T0).unwrap();
            for id in &ids {
                groups.add_member(group, *id).unwrap();
            }
            groups.set_best(group, Some(ids[0]), T0).unwrap();
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let mut batch_ids = Vec::new();
    for file_id in [2, 3, 4] {
        let reply = client
            .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
                group_id: 1,
                file_ids: vec![file_id],
                confirm_best: false,
            })))
            .await
            .expect("delete");
        let Response::Delete(r) = reply else {
            panic!("expected Delete")
        };
        assert!(r.ok, "{}", r.detail);
        batch_ids.push(r.batch_id.expect("trash delete is undoable"));
    }

    // A screen whose newest batch is no longer newest is refused before anything runs.
    let handler = h.handler.clone();
    let stale = batch_ids[..2].to_vec();
    let refused =
        tokio::task::spawn_blocking(move || undo_outcomes(handler.undo_delete_batches(&stale)))
            .await
            .unwrap();
    assert_eq!(
        refused,
        vec![(false, vec![], Some("UNDO_BATCH_SUPERSEDED".to_owned()))]
    );

    // c (newest) restores, b cannot, a is not attempted.
    let handler = h.handler.clone();
    let all = batch_ids.clone();
    let first =
        tokio::task::spawn_blocking(move || undo_outcomes(handler.undo_delete_batches(&all)))
            .await
            .unwrap();
    assert_eq!(first.len(), 2, "stops at the failed batch: {first:?}");
    assert_eq!((first[0].0, first[0].1.clone()), (true, vec![4]));
    assert!(!first[1].0);

    remover.unblock();
    let handler = h.handler.clone();
    let rest = batch_ids[..2].to_vec();
    let second =
        tokio::task::spawn_blocking(move || undo_outcomes(handler.undo_delete_batches(&rest)))
            .await
            .unwrap();
    assert_eq!(
        second
            .iter()
            .map(|(ok, ids, _)| (*ok, ids.clone()))
            .collect::<Vec<_>>(),
        vec![(true, vec![3]), (true, vec![2])]
    );
    let ids: Vec<i64> = fetch_group_detail(&mut client, 1)
        .await
        .iter()
        .map(|m| m.file_id)
        .collect();
    assert_eq!(ids, vec![1, 2, 3, 4], "every file is back in its group");
    h.shutdown.trigger();
}

async fn check_keep_undo(client: &mut InProcessClient) {
    let keep = Request::Action(Action::KeepRedownloads {
        file_ids: vec![2, 2],
    });
    let Response::RedownloadsKept {
        files: 1,
        undo_token,
    } = client.request(&keep).await.unwrap()
    else {
        panic!("expected one kept file")
    };
    let undo = |undo_token| Request::Action(Action::UndoKeepRedownloads { undo_token });
    for (token, expected) in [(String::new(), false), (undo_token.clone(), true)] {
        let result = client.request(&undo(token)).await.unwrap();
        assert!(matches!(result, Response::Action(r) if r.accepted == expected));
    }
    let reused = client.request(&undo(undo_token.clone())).await.unwrap();
    assert!(matches!(reused, Response::Action(r) if !r.accepted));

    let Response::RedownloadsKept {
        undo_token: newer, ..
    } = client.request(&keep).await.unwrap()
    else {
        panic!("expected a new keep")
    };
    let old = client.request(&undo(undo_token)).await.unwrap();
    assert!(matches!(old, Response::Action(r) if !r.accepted));
    let current = client.request(&undo(newer)).await.unwrap();
    assert!(matches!(current, Response::Action(r) if r.accepted));
}

#[tokio::test]
async fn redownload_keep_undo_expires_after_later_journal_requests() {
    let h = spawn_seeded(|db| {
        let old = seed_rich(db, "/synthetic/redownload-old.mp4", 100, 0xaa);
        let returned = [
            seed_rich(db, "/synthetic/redownload-returned-1.mp4", 100, 0xaa),
            seed_rich(db, "/synthetic/redownload-returned-2.mp4", 100, 0xaa),
            seed_rich(db, "/synthetic/redownload-returned-3.mp4", 100, 0xaa),
        ];
        FilesRepo::new(db.conn()).mark_deleted(old, T0).unwrap();
        db.conn()
            .execute(
                "INSERT INTO delete_batches(group_id, trust_level, group_dropped, mode, created_at, status) VALUES (0, 'EXACT', 1, 'TRASH', 1, 'COMMITTED')",
                [],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO delete_batch_files(batch_id, file_id, path, role) VALUES (1, ?1, '/synthetic/redownload-old.mp4', 'DELETED')",
                rusqlite::params![old.0],
            )
            .unwrap();
        assert_eq!(returned.map(|id| id.0), [2, 3, 4]);
    });
    let mut client = InProcessClient::new(h.handler.clone());

    for (file_id, supersede) in [
        (
            2,
            Request::Action(Action::UndoLastDelete {
                expected_batch_id: Some(999),
            }),
        ),
        (
            3,
            Request::Action(Action::DeleteRedownloaded {
                file_ids: vec![999],
                permanent: false,
            }),
        ),
        (
            4,
            Request::Action(Action::KeepRedownloads { file_ids: vec![4] }),
        ),
    ] {
        let Response::RedownloadsKept { undo_token, files } = client
            .request(&Request::Action(Action::KeepRedownloads {
                file_ids: vec![file_id],
            }))
            .await
            .unwrap()
        else {
            panic!("expected keep response")
        };
        assert_eq!(files, 1);
        client.request(&supersede).await.unwrap();
        let undo = client
            .request(&Request::Action(Action::UndoKeepRedownloads { undo_token }))
            .await
            .unwrap();
        assert!(matches!(undo, Response::Action(r) if !r.accepted));
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn redownload_delete_undo_restores_without_creating_a_group() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let old_path = real_file(files_dir.path(), "old.mp4");
    let returned_path = real_file(files_dir.path(), "returned.mp4");
    let returned_path_for_db = returned_path.clone();
    let h = spawn_seeded_with(Arc::new(RestoringRemover::default()), move |db| {
        let old = seed_rich(db, &old_path, 100, 0xaa);
        let returned = seed_rich(db, &returned_path_for_db, 100, 0xaa);
        FilesRepo::new(db.conn())
            .mark_deleted(old, T0)
            .expect("soft delete old");
        db.conn().execute(
            "INSERT INTO delete_batches(group_id, trust_level, group_dropped, mode, created_at, status) VALUES (0, 'EXACT', 1, 'TRASH', 1, 'COMMITTED')",
            [],
        ).expect("batch");
        db.conn().execute(
            "INSERT INTO delete_batch_files(batch_id, file_id, path, role) VALUES (1, ?1, ?2, 'DELETED')",
            rusqlite::params![old.0, old_path],
        ).expect("batch file");
        assert_eq!(returned.0, 2);
        let keeper = seed_file(db, "/synthetic/redownload-keeper.mp4", 0xbb);
        let groups = DuplicateGroupsRepo::new(db.conn());
        let group = groups.create(DbTrust::VeryLikely, T0).unwrap();
        groups.add_member(group, returned).unwrap();
        groups.add_member(group, keeper).unwrap();
        groups.set_best(group, Some(returned), T0).unwrap();
    });
    let mut client = InProcessClient::new(h.handler.clone());
    check_keep_undo(&mut client).await;
    let listed = client
        .request(&Request::ListRedownloads)
        .await
        .expect("list");
    assert!(
        matches!(listed, Response::Redownloads(ref rows) if rows.len() == 1 && rows[0].file_id == 2)
    );
    let counted = client
        .request(&Request::CountRedownloads)
        .await
        .expect("count");
    assert_eq!(
        counted,
        Response::RedownloadCount(1),
        "count matches the list"
    );
    let rejected = client
        .request(&Request::Action(Action::DeleteRedownloaded {
            file_ids: vec![999],
            permanent: false,
        }))
        .await
        .expect("reject stale id");
    assert!(
        matches!(rejected, Response::Delete(ref result) if !result.ok && result.reject_code.as_deref() == Some("NOT_REDOWNLOADED"))
    );
    let before_delete = groups_revision(&mut client).await;
    let deleted = client
        .request(&Request::Action(Action::DeleteRedownloaded {
            file_ids: vec![2],
            permanent: false,
        }))
        .await
        .expect("delete");
    assert!(matches!(deleted, Response::Delete(ref result) if result.ok));
    let after_delete = groups_revision(&mut client).await;
    assert!(
        after_delete > before_delete,
        "redownload deletion must invalidate published views"
    );
    {
        let db = dupesift_db::open_file(&h.dir.path().join("dupesift.db")).unwrap();
        assert!(
            DuplicateGroupsRepo::new(db.conn())
                .find_groups_containing(FileId(2))
                .unwrap()
                .is_empty()
        );
        assert!(
            DuplicateGroupsRepo::new(db.conn())
                .list_all()
                .unwrap()
                .is_empty()
        );
    }
    assert!(!std::path::Path::new(&returned_path).exists());
    let undone = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo");
    assert!(
        matches!(undone, Response::Undo(ref result) if result.ok && result.group_id.is_none() && result.restored_file_ids == vec![2])
    );
    assert!(std::path::Path::new(&returned_path).exists());
    assert!(
        groups_revision(&mut client).await > after_delete,
        "redownload undo must refresh notices"
    );
    let listed = client
        .request(&Request::ListRedownloads)
        .await
        .expect("list after undo");
    assert!(matches!(listed, Response::Redownloads(ref rows) if rows.is_empty()));
    h.shutdown.trigger();
}

#[tokio::test]
async fn undo_last_delete_does_not_cross_a_latest_permanent_batch() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let keep1 = real_file(files_dir.path(), "keep1.mp4");
    let trashed = real_file(files_dir.path(), "trashed.mp4");
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover, {
        let keep1 = keep1.clone();
        let trashed = trashed.clone();
        move |db| {
            let f1 = seed_rich(db, &keep1, 1_000, 0xaa);
            let f2 = seed_rich(db, &trashed, 500, 0xaa);
            let repo = DuplicateGroupsRepo::new(db.conn());
            let gid1 = repo.create(DbTrust::Exact, T0).expect("group 1");
            repo.add_member(gid1, f1).expect("f1");
            repo.add_member(gid1, f2).expect("f2");
            repo.set_best(gid1, Some(f1), T0).expect("best1");

            // 영구 삭제될 그룹 — 경로가 애초에 디스크에 없어 절대 복원 불가.
            let f3 = seed_file(db, "/nas/keep2.mp4", 0xbb);
            let f4 = seed_file(db, "/nas/gone.mp4", 0xbb);
            let gid2 = repo.create(DbTrust::Exact, T0 + 1).expect("group 2");
            repo.add_member(gid2, f3).expect("f3");
            repo.add_member(gid2, f4).expect("f4");
            repo.set_best(gid2, Some(f3), T0 + 1).expect("best2");
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let trash_delete = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("trash delete");
    assert!(matches!(&trash_delete, Response::Delete(r) if r.ok));

    let permanent_delete = client
        .request(&Request::Action(Action::DeletePermanent(DeleteRequest {
            group_id: 2,
            file_ids: vec![4],
            confirm_best: false,
        })))
        .await
        .expect("permanent delete");
    assert!(matches!(&permanent_delete, Response::Delete(r) if r.ok));

    let undone = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo");
    match undone {
        Response::Undo(r) => {
            assert!(
                !r.ok && r.group_id.is_none(),
                "must stop at the latest irreversible batch: {r:?}"
            );
            assert!(r.restored_file_ids.is_empty());
        }
        other => panic!("expected Undo, got {other:?}"),
    }

    let members = fetch_group_detail(&mut client, 1).await;
    let ids: Vec<i64> = members.iter().map(|m| m.file_id).collect();
    assert_eq!(
        ids,
        Vec::<i64>::new(),
        "group 1's older trash batch remains dropped"
    );

    let undone_again = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo again");
    assert!(
        matches!(&undone_again, Response::Undo(r) if !r.ok),
        "the irreversible latest action remains a barrier: {undone_again:?}"
    );

    h.shutdown.trigger();
}

/// C-1: a screen that undoes "its" delete must not restore a newer delete made on another
/// screen. With the batch id it got from the delete reply, the undo is refused once a newer
/// batch exists, and nothing is restored.
#[tokio::test]
async fn undo_with_a_superseded_batch_id_restores_nothing() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let keep1 = real_file(files_dir.path(), "keep1.mp4");
    let first = real_file(files_dir.path(), "first.mp4");
    let keep2 = real_file(files_dir.path(), "keep2.mp4");
    let second = real_file(files_dir.path(), "second.mp4");
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover, {
        let (keep1, first, keep2, second) =
            (keep1.clone(), first.clone(), keep2.clone(), second.clone());
        move |db| {
            let repo = DuplicateGroupsRepo::new(db.conn());
            let f1 = seed_rich(db, &keep1, 1_000, 0xaa);
            let f2 = seed_rich(db, &first, 500, 0xaa);
            let gid1 = repo.create(DbTrust::Exact, T0).expect("group 1");
            repo.add_member(gid1, f1).expect("f1");
            repo.add_member(gid1, f2).expect("f2");
            repo.set_best(gid1, Some(f1), T0).expect("best1");
            let f3 = seed_rich(db, &keep2, 1_000, 0xbb);
            let f4 = seed_rich(db, &second, 500, 0xbb);
            let gid2 = repo.create(DbTrust::Exact, T0 + 1).expect("group 2");
            repo.add_member(gid2, f3).expect("f3");
            repo.add_member(gid2, f4).expect("f4");
            repo.set_best(gid2, Some(f3), T0 + 1).expect("best2");
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let mut trash = async |group_id: i64, file_id: i64| -> i64 {
        match client
            .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
                group_id,
                file_ids: vec![file_id],
                confirm_best: false,
            })))
            .await
            .expect("trash delete")
        {
            Response::Delete(r) if r.ok => r.batch_id.expect("journaled delete reports its batch"),
            other => panic!("expected a successful Delete, got {other:?}"),
        }
    };
    let first_batch = trash(1, 2).await;
    let second_batch = trash(2, 4).await;
    assert_ne!(first_batch, second_batch);

    let stale = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: Some(first_batch),
        }))
        .await
        .expect("stale undo");
    match stale {
        Response::Undo(r) => {
            assert!(!r.ok, "a superseded batch must not be undone: {r:?}");
            assert_eq!(r.code.as_deref(), Some("UNDO_BATCH_SUPERSEDED"));
            assert!(
                r.restored_file_ids.is_empty(),
                "nothing may be restored: {r:?}"
            );
        }
        other => panic!("expected Undo, got {other:?}"),
    }

    // LIFO with matching ids still restores both, newest first.
    for (batch, restored) in [(second_batch, 4), (first_batch, 2)] {
        match client
            .request(&Request::Action(Action::UndoLastDelete {
                expected_batch_id: Some(batch),
            }))
            .await
            .expect("undo")
        {
            Response::Undo(r) => {
                assert!(r.ok, "undo of the newest batch {batch}: {r:?}");
                assert_eq!(r.restored_file_ids, vec![restored]);
            }
            other => panic!("expected Undo, got {other:?}"),
        }
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn permanent_delete_preserves_a_replacement_created_before_mutation() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let keeper = real_file(files_dir.path(), "keeper.mp4");
    let target = real_file(files_dir.path(), "target.mp4");
    let replacement =
        vec![0x42; usize::try_from(std::fs::metadata(&target).unwrap().len()).unwrap()];
    let h = spawn_seeded_with(
        Arc::new(ReplacingOriginalRemover {
            original: PathBuf::from(&target),
            replacement: replacement.clone(),
        }),
        {
            let keeper = keeper.clone();
            let target = target.clone();
            move |db| {
                let keep = seed_rich(db, &keeper, 1_000, 0x31);
                let duplicate = seed_rich(db, &target, 1_000, 0x31);
                let groups = DuplicateGroupsRepo::new(db.conn());
                let group = groups.create(DbTrust::Exact, T0).unwrap();
                groups.add_member(group, keep).unwrap();
                groups.add_member(group, duplicate).unwrap();
                groups.set_best(group, Some(keep), T0).unwrap();
            }
        },
    );
    let mut client = InProcessClient::new(h.handler.clone());

    let response = client
        .request(&Request::Action(Action::DeletePermanent(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");

    assert!(
        matches!(response, Response::Delete(ref result) if result.ok),
        "{response:?}"
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        replacement,
        "a pathname replacement created before mutation must not be deleted"
    );
    h.shutdown.trigger();
}

#[tokio::test]
async fn delete_rejects_a_path_replaced_between_open_and_stage() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let keeper = real_file(files_dir.path(), "keeper.mp4");
    let target = real_file(files_dir.path(), "target.mp4");
    let replacement =
        vec![0x7c; usize::try_from(std::fs::metadata(&target).unwrap().len()).unwrap()];
    let h = spawn_seeded_with(
        Arc::new(ReplacingAtStageRemover {
            replacement: replacement.clone(),
        }),
        {
            let keeper = keeper.clone();
            let target = target.clone();
            move |db| {
                let keep = seed_rich(db, &keeper, 1_000, 0x51);
                let duplicate = seed_rich(db, &target, 1_000, 0x51);
                let groups = DuplicateGroupsRepo::new(db.conn());
                let group = groups.create(DbTrust::Exact, T0).unwrap();
                groups.add_member(group, keep).unwrap();
                groups.add_member(group, duplicate).unwrap();
                groups.set_best(group, Some(keep), T0).unwrap();
            }
        },
    );
    let mut client = InProcessClient::new(h.handler.clone());

    let response = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");

    assert!(
        matches!(response, Response::Delete(ref result) if !result.ok && result.removed_file_ids.is_empty()),
        "{response:?}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), replacement);
    let members = fetch_group_detail(&mut client, 1).await;
    assert_eq!(
        members
            .iter()
            .map(|member| member.file_id)
            .collect::<Vec<_>>(),
        vec![1, 2],
        "identity mismatch must leave the database unchanged"
    );
    h.shutdown.trigger();
}

#[tokio::test]
async fn partial_group_undo_retains_the_unrestored_file_for_retry() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let keeper = real_file(files_dir.path(), "keeper.mp4");
    let first = real_file(files_dir.path(), "first.mp4");
    let second = real_file(files_dir.path(), "second.mp4");
    let remover = Arc::new(SelectivelyRestoringRemover::new("second.mp4"));
    let h = spawn_seeded_with(remover.clone(), {
        let keeper = keeper.clone();
        let first = first.clone();
        let second = second.clone();
        move |db| {
            let keep = seed_rich(db, &keeper, 1_000, 0x61);
            let f1 = seed_rich(db, &first, 500, 0x61);
            let f2 = seed_rich(db, &second, 400, 0x61);
            let groups = DuplicateGroupsRepo::new(db.conn());
            let group = groups.create(DbTrust::Exact, T0).unwrap();
            groups.add_member(group, keep).unwrap();
            groups.add_member(group, f1).unwrap();
            groups.add_member(group, f2).unwrap();
            groups.set_best(group, Some(keep), T0).unwrap();
        }
    });
    let mut client = InProcessClient::new(h.handler.clone());

    client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2, 3],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    let partial = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("partial undo");
    assert!(
        matches!(partial, Response::Undo(ref result)
            if !result.ok
                && result.restored_file_ids == vec![2]
                && result.missing_paths.len() == 1),
        "{partial:?}"
    );

    remover.unblock();
    let retried = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("retry undo");
    assert!(
        matches!(retried, Response::Undo(ref result)
            if result.ok
                && result.restored_file_ids == vec![3]
                && result.missing_paths.is_empty()),
        "{retried:?}"
    );
    let members = fetch_group_detail(&mut client, 1).await;
    assert_eq!(
        members
            .iter()
            .map(|member| member.file_id)
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    h.shutdown.trigger();
}

#[tokio::test]
async fn undo_recreates_a_group_the_delete_batch_dropped() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let p1 = real_file(files_dir.path(), "keep.mp4");
    let p2 = real_file(files_dir.path(), "gone.mp4");
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover, move |db| {
        let f1 = seed_rich(db, &p1, 1_000, 0xcc);
        let f2 = seed_rich(db, &p2, 500, 0xcc);
        let repo = DuplicateGroupsRepo::new(db.conn());
        let gid = repo.create(DbTrust::Exact, T0).expect("group");
        repo.add_member(gid, f1).expect("f1");
        repo.add_member(gid, f2).expect("f2");
        repo.set_best(gid, Some(f1), T0).expect("best");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let deleted = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    assert!(matches!(&deleted, Response::Delete(r) if r.ok));
    let stats = client
        .request(&Request::ClusterStats {
            trust: None,
            review: None,
        })
        .await
        .expect("stats");
    assert!(matches!(stats, Response::ClusterStats(s) if s.cluster_count == 0));

    let undone = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo");
    assert!(
        matches!(&undone, Response::Undo(r) if r.ok && r.group_id == Some(1)),
        "undo recreates the dropped group: {undone:?}"
    );
    let members = fetch_group_detail(&mut client, 1).await;
    {
        let ids: Vec<i64> = members.iter().map(|m| m.file_id).collect();
        assert_eq!(ids, vec![1, 2], "both members back in the restored group");
    }
    h.shutdown.trigger();
}

#[tokio::test]
#[allow(clippy::used_underscore_binding)]
async fn undo_recreates_a_non_transitive_group_with_the_flag_still_set() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let p1 = real_file(files_dir.path(), "keep.mp4");
    let p2 = real_file(files_dir.path(), "gone.mp4");
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover, move |db| {
        let f1 = seed_rich(db, &p1, 1_000, 0xcc);
        let f2 = seed_rich(db, &p2, 500, 0xcc);
        let repo = DuplicateGroupsRepo::new(db.conn());
        let gid = repo
            .create_non_transitive(DbTrust::VeryLikely, T0)
            .expect("non-transitive group");
        repo.add_member(gid, f1).expect("f1");
        repo.add_member(gid, f2).expect("f2");
        repo.set_best(gid, Some(f1), T0).expect("best");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let deleted = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    assert!(matches!(&deleted, Response::Delete(r) if r.ok));

    let undone = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo");
    assert!(
        matches!(&undone, Response::Undo(r) if r.ok && r.group_id == Some(1)),
        "undo recreates the dropped group: {undone:?}"
    );

    let db2 = dupesift_db::open_file(&h.dir.path().join("dupesift.db")).expect("reopen db");
    let restored = DuplicateGroupsRepo::new(db2.conn())
        .get(1)
        .expect("get")
        .expect("group restored by undo");
    assert!(
        restored.non_transitive,
        "restored group must keep non_transitive=1 after undo, not revert to transitive"
    );

    h.shutdown.trigger();
}

#[tokio::test]
async fn undo_refuses_while_the_files_are_still_gone_and_keeps_the_journal() {
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover, seed_trio);
    let mut client = InProcessClient::new(h.handler.clone());

    let deleted = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    assert!(matches!(&deleted, Response::Delete(r) if r.ok));

    for attempt in 0..2 {
        let undone = client
            .request(&Request::Action(Action::UndoLastDelete {
                expected_batch_id: None,
            }))
            .await
            .expect("undo");
        match undone {
            Response::Undo(r) => {
                assert!(!r.ok, "no on-disk file → refuse (attempt {attempt})");
                assert_eq!(
                    r.missing_paths,
                    vec!["/lib/dupe1.mp4".to_owned()],
                    "the still-missing file is named (attempt {attempt})"
                );
                assert!(r.restored_file_ids.is_empty());
            }
            other => panic!("expected Undo, got {other:?}"),
        }
    }

    let members = fetch_group_detail(&mut client, 1).await;
    assert_eq!(
        members.len(),
        2,
        "a refused undo leaves the post-delete state untouched"
    );
    h.shutdown.trigger();
}

#[tokio::test]
async fn undo_with_an_empty_journal_reports_nothing_to_undo() {
    let h = spawn_bridge();
    let mut client = InProcessClient::new(h.handler.clone());
    let undone = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo");
    match undone {
        Response::Undo(r) => {
            assert!(!r.ok);
            assert!(r.restored_file_ids.is_empty());
            assert!(r.missing_paths.is_empty());
            assert!(
                r.detail.contains("되돌릴"),
                "empty-journal message names the cause: {}",
                r.detail
            );
        }
        other => panic!("expected Undo, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn partial_overlaps_is_empty_for_a_non_partial_group() {
    let h = spawn_bridge();
    let mut client = InProcessClient::new(h.handler.clone());
    let resp = client
        .request(&Request::PartialOverlaps { group_ids: vec![1] })
        .await
        .expect("overlaps");
    assert_eq!(resp, Response::PartialOverlaps(vec![]));
    h.shutdown.trigger();
}

fn rt_clip_of(source: &Tier2Fingerprint, start: usize, len: usize) -> Tier2Fingerprint {
    let scenes = source.scenes[start..start + len]
        .iter()
        .enumerate()
        .map(|(i, s)| SceneHash {
            timestamp_ms: i as u64 * 1000,
            phash: s.phash ^ 0b1111,
        })
        .collect();
    Tier2Fingerprint { scenes }
}

fn seed_partial_fp(db: &Database, path: &str, fp: &Tier2Fingerprint) -> FileId {
    let t1 = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash: fp.scenes.first().map_or(0, |s| s.phash),
    };
    let tier2_blob = fp_format::encode_tier2(fp).expect("encode tier2");
    let tier1_blob = fp_format::encode_tier1_with_crops(&t1, None).expect("encode tier1");
    let id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(path),
            size_bytes: 1024,
            mtime_ns: 1,
            inode: None,
            content_hash: None,
            codec: Some(Codec::H264),
            container: None,
            duration: None,
            fps_x1000: None,
            bitrate_bps: None,
            resolution: None,
            first_seen_at: T0,
            last_seen_at: T0,
            ..Default::default()
        })
        .expect("insert file");
    let fps = FingerprintsRepo::new(db.conn());
    fps.upsert(&Fingerprint {
        file_id: id,
        tier1_global: tier1_blob,
        tier2_temporal: Some(tier2_blob.clone()),
        format_version: u32::from(fp_format::FORMAT_VERSION),
        created_at: T0,
    })
    .expect("upsert fp");
    fps.set_partial(id, &tier2_blob).expect("set_partial");
    id
}

#[tokio::test]
async fn partial_overlaps_reads_persisted_span_without_recompute() {
    let h = spawn_seeded(|db| {
        let source = seed_file(db, "/lib/src.mp4", 0x10);
        let clip = seed_file(db, "/lib/clip.mp4", 0x11);
        let groups = DuplicateGroupsRepo::new(db.conn());
        let gid = groups
            .create(DbTrust::Possible, T0)
            .expect("create possible group");
        groups.add_member(gid, source).expect("add source");
        groups.add_member(gid, clip).expect("add clip");
        let pmih = PartialMihRepo::new(db.conn());
        pmih.set_scene_count(source, 40)
            .expect("source scene count");
        pmih.set_scene_count(clip, 6).expect("clip scene count");
        SimilarityEdgesRepo::new(db.conn())
            .insert(&SimilarityEdge {
                group_id: gid,
                file_a: clip,
                file_b: source,
                score_x1000: 600,
                partial_span: Some(PartialEdgeSpan {
                    clip_start_ms: 0,
                    clip_end_ms: 5_000,
                    source_start_ms: 10_000,
                    source_end_ms: 15_000,
                    matched_scenes: 6,
                    clip_scenes: 6,
                }),
                intro_outro: false,
            })
            .expect("insert spanned edge");
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let resp = client
        .request(&Request::PartialOverlaps { group_ids: vec![1] })
        .await
        .expect("overlaps");
    assert_eq!(
        resp,
        Response::PartialOverlaps(vec![ClipOverlap {
            clip_file_id: 2,
            source_file_id: 1,
            matched_scenes: 6,
            clip_scenes: 6,
            start_ms: 10_000,
            end_ms: 15_000,
            clip_start_ms: 0,
            clip_end_ms: 5_000,
            intro_outro: false,
        }]),
        "persisted span must be read back with correct orientation, no recompute",
    );
    h.shutdown.trigger();
}

#[tokio::test]
async fn partial_overlaps_legacy_null_span_recomputes_full_corpus() {
    let h = spawn_seeded(|db| {
        let source = source_seq(0xABCD_1234_5678_9F01, 40);
        let clip = rt_clip_of(&source, 10, 6);
        let source_id = seed_partial_fp(db, "/lib/legacy_src.mp4", &source);
        let clip_id = seed_partial_fp(db, "/lib/legacy_clip.mp4", &clip);
        let groups = DuplicateGroupsRepo::new(db.conn());
        let gid = groups
            .create(DbTrust::Possible, T0)
            .expect("create possible group");
        groups.add_member(gid, source_id).expect("add source");
        groups.add_member(gid, clip_id).expect("add clip");
        SimilarityEdgesRepo::new(db.conn())
            .insert(&SimilarityEdge {
                group_id: gid,
                file_a: clip_id,
                file_b: source_id,
                score_x1000: 600,
                partial_span: None,
                intro_outro: false,
            })
            .expect("insert legacy edge");
    });
    let mut client = InProcessClient::new(h.handler.clone());
    let resp = client
        .request(&Request::PartialOverlaps { group_ids: vec![1] })
        .await
        .expect("overlaps");
    match resp {
        Response::PartialOverlaps(overlaps) => {
            assert_eq!(
                overlaps.len(),
                1,
                "legacy fallback recompute finds the overlap"
            );
            assert_eq!(overlaps[0].clip_file_id, 2, "clip is the shorter video");
            assert_eq!(overlaps[0].source_file_id, 1, "source is the longer video");
            assert!(
                overlaps[0].clip_scenes > 0,
                "recompute produced a real alignment"
            );
        }
        other => panic!("expected PartialOverlaps, got {other:?}"),
    }
    h.shutdown.trigger();
}

/// span이 없는 그룹의 재계산은 구성원 지문만 색인한다. 라이브러리 전체 색인(이전 동작)에서
/// 구성원 쌍만 고른 결과와 같아야 한다. 구성원이 아닌 사본·클립이 있어도 마찬가지다.
#[tokio::test]
async fn partial_overlaps_member_only_recompute_matches_library_wide_corpus() {
    use dupesift_matcher::partial::{is_intro_outro, partial_clip_params_with, plan_partial_clips};

    let source = source_seq(0xABCD_1234_5678_9F01, 40);
    let clip = rt_clip_of(&source, 10, 6);
    let other_clip = rt_clip_of(&source, 25, 7);
    let library = [
        ("/lib/src.mp4", source.clone()),
        ("/lib/clip.mp4", clip),
        ("/lib/src_copy.mp4", source.clone()),
        ("/lib/other_clip.mp4", other_clip),
        ("/lib/unrelated.mp4", source_seq(0x1357_9BDF_2468_ACE0, 30)),
    ];
    for trust in [DbTrust::Possible, DbTrust::VeryLikely] {
        let h = spawn_seeded(|db| {
            let ids: Vec<FileId> = library
                .iter()
                .map(|(path, fp)| seed_partial_fp(db, path, fp))
                .collect();
            let groups = DuplicateGroupsRepo::new(db.conn());
            let gid = groups.create(trust, T0).expect("create group");
            groups.add_member(gid, ids[0]).expect("add source");
            groups.add_member(gid, ids[1]).expect("add clip");
        });

        let expected: Vec<ClipOverlap> = {
            let corpus: Vec<_> = library
                .iter()
                .enumerate()
                .map(|(i, (_, fp))| (FileId(i64::try_from(i).unwrap() + 1), fp.clone()))
                .collect();
            let plan = plan_partial_clips(
                corpus,
                partial_clip_params_with(dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE),
            );
            assert!(
                plan.matches
                    .iter()
                    .any(|m| m.clip.0 > 2 || m.alignment.source.0 > 2),
                "non-members produce library-wide matches that must be filtered out"
            );
            plan.matches
                .iter()
                .filter(|m| m.clip.0 <= 2 && m.alignment.source.0 <= 2)
                .map(|m| ClipOverlap {
                    clip_file_id: m.clip.0,
                    source_file_id: m.alignment.source.0,
                    matched_scenes: u32::try_from(m.alignment.matched_scenes).unwrap(),
                    clip_scenes: u32::try_from(m.alignment.clip_scenes).unwrap(),
                    start_ms: m.alignment.start_ms,
                    end_ms: m.alignment.end_ms,
                    clip_start_ms: m.alignment.clip_start_ms,
                    clip_end_ms: m.alignment.clip_end_ms,
                    intro_outro: is_intro_outro(&m.alignment, m.explained_x1000, None, None),
                })
                .collect()
        };
        assert_eq!(
            expected.len(),
            1,
            "the member clip overlaps the member source"
        );

        let mut client = InProcessClient::new(h.handler.clone());
        let resp = client
            .request(&Request::PartialOverlaps { group_ids: vec![1] })
            .await
            .expect("overlaps");
        assert_eq!(
            resp,
            Response::PartialOverlaps(expected),
            "{trust:?}: member-only recompute equals the library-wide result"
        );
        h.shutdown.trigger();
    }
}

#[tokio::test]
async fn legacy_null_span_stays_null_across_durable_rebuild_and_recomputes() {
    let (h, group_id) = spawn_seeded_mut(|db| {
        let source = source_seq(0xABCD_1234_5678_9F01, 40);
        let clip = rt_clip_of(&source, 10, 6);
        seed_partial_fp(db, "/lib/legacy_src.mp4", &source);
        seed_partial_fp(db, "/lib/legacy_clip.mp4", &clip);

        let params = partial_clip_params();
        let empty = std::collections::BTreeSet::new();

        let mut index = PartialClipIndex::new_with_source(params, BlobSource::Partial);
        rebuild_partial_clip_groups_durable(&mut index, db, T0, &empty)
            .expect("cold build groups the pair + sets the reconciled marker");

        db.conn()
            .execute(
                "UPDATE similarity_edges SET clip_start_ms = NULL, clip_end_ms = NULL, \
                 source_start_ms = NULL, source_end_ms = NULL, matched_scenes = NULL, \
                 clip_scenes = NULL",
                [],
            )
            .expect("null out the span (legacy pre-V013 row)");

        let mut restarted = PartialClipIndex::new_with_source(params, BlobSource::Partial);
        rebuild_partial_clip_groups_durable(&mut restarted, db, T0 + 1, &empty)
            .expect("restart reloads + re-persists the legacy edge");

        let edges = SimilarityEdgesRepo::new(db.conn())
            .list_by_trust(DbTrust::Possible)
            .expect("list possible edges");
        assert_eq!(edges.len(), 1, "exactly one carried-forward POSSIBLE edge");
        assert!(
            edges[0].partial_span.is_none(),
            "legacy NULL span must stay NULL across the rebuild, not become Some(zeros)",
        );
        edges[0].group_id
    });

    let mut client = InProcessClient::new(h.handler.clone());
    let resp = client
        .request(&Request::PartialOverlaps {
            group_ids: vec![group_id],
        })
        .await
        .expect("overlaps");
    match resp {
        Response::PartialOverlaps(overlaps) => {
            assert_eq!(
                overlaps.len(),
                1,
                "recompute fallback finds the legacy overlap"
            );
            assert_eq!(overlaps[0].clip_file_id, 2, "clip is the shorter video");
            assert_eq!(overlaps[0].source_file_id, 1, "source is the longer video");
            assert!(
                overlaps[0].clip_scenes > 0,
                "recompute produced a real alignment, not a degenerate zero span",
            );
        }
        other => panic!("expected PartialOverlaps, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn partial_overlaps_for_many_groups_equals_per_group_requests() {
    let (h, group_ids) = spawn_seeded_mut(|db| {
        for (seed, name) in [
            (0x1357_9BDF_2468_ACE0_u64, "one"),
            (0x0F1E_2D3C_4B5A_6978, "two"),
        ] {
            let source = source_seq(seed, 40);
            let clip = rt_clip_of(&source, 10, 6);
            seed_partial_fp(db, &format!("/lib/{name}_src.mp4"), &source);
            seed_partial_fp(db, &format!("/lib/{name}_clip.mp4"), &clip);
        }
        let mut index =
            PartialClipIndex::new_with_source(partial_clip_params(), BlobSource::Partial);
        rebuild_partial_clip_groups_durable(&mut index, db, T0, &std::collections::BTreeSet::new())
            .expect("cold build groups both pairs");
        let mut ids: Vec<i64> = SimilarityEdgesRepo::new(db.conn())
            .list_by_trust(DbTrust::Possible)
            .expect("list possible edges")
            .into_iter()
            .map(|edge| edge.group_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    });
    assert_eq!(group_ids.len(), 2, "two separate POSSIBLE groups");

    let mut client = InProcessClient::new(h.handler.clone());
    let mut per_group = Vec::new();
    for &group_id in &group_ids {
        match client
            .request(&Request::PartialOverlaps {
                group_ids: vec![group_id],
            })
            .await
            .expect("overlaps")
        {
            Response::PartialOverlaps(overlaps) => per_group.extend(overlaps),
            other => panic!("expected PartialOverlaps, got {other:?}"),
        }
    }
    assert_eq!(per_group.len(), 2, "one overlap per group");
    let together = client
        .request(&Request::PartialOverlaps {
            group_ids: group_ids.clone(),
        })
        .await
        .expect("overlaps");
    assert_eq!(
        together,
        Response::PartialOverlaps(per_group),
        "one read for all groups returns the per-group results in request order"
    );
    h.shutdown.trigger();
}

fn seed_merged_clusters(db: &Database) {
    let repo = DuplicateGroupsRepo::new(db.conn());
    let f1 = seed_rich(db, "/lib/a.mp4", 1_000_000, 0x01);
    let f2 = seed_rich(db, "/lib/b.mp4", 400_000, 0x01);
    let f3 = seed_rich(db, "/lib/c.mp4", 300_000, 0x02);
    let g1 = repo.create(DbTrust::Exact, T0).expect("g1");
    repo.add_member(g1, f1).expect("f1");
    repo.add_member(g1, f2).expect("f2");
    repo.set_best(g1, Some(f1), T0).expect("best g1");
    let g2 = repo.create(DbTrust::VeryLikely, T0).expect("g2");
    repo.add_member(g2, f2).expect("f2 in g2");
    repo.add_member(g2, f3).expect("f3");
    repo.set_best(g2, Some(f3), T0).expect("best g2");

    let f4 = seed_rich(db, "/lib/d.mp4", 500, 0x03);
    let f5 = seed_rich(db, "/lib/e.mp4", 200, 0x03);
    let g3 = repo.create(DbTrust::Exact, T0).expect("g3");
    repo.add_member(g3, f4).expect("f4");
    repo.add_member(g3, f5).expect("f5");
    repo.set_best(g3, Some(f4), T0).expect("best g3");
}

async fn summaries(
    client: &mut InProcessClient,
    review: Option<ReviewStatus>,
) -> Vec<(i64, u32, ReviewStatus)> {
    match client
        .request(&Request::ClusterSummaries {
            trust: None,
            limit: 10,
            offset: 0,
            review,
        })
        .await
        .expect("clusters")
    {
        Response::ClusterSummaries(clusters) => clusters
            .iter()
            .map(|c| (c.cluster_id, summary_member_count(c), c.review_status))
            .collect(),
        other => panic!("expected ClusterSummaries, got {other:?}"),
    }
}

async fn decide(client: &mut InProcessClient, action: Action) -> ActionResult {
    match client
        .request(&Request::Action(action))
        .await
        .expect("action")
    {
        Response::Action(result) => result,
        other => panic!("expected Action, got {other:?}"),
    }
}

/// 리뷰 판단은 저장 즉시 묶음 목록에 반영된다: 검토 상태·필터, "중복 아님" 쌍 거르기, 판단 지우기.
#[tokio::test]
async fn review_decisions_drive_cluster_status_filter_and_not_duplicate_hiding() {
    let h = spawn_seeded(seed_merged_clusters);
    let mut client = InProcessClient::new(h.handler.clone());
    let unreviewed = ReviewStatus::Unreviewed;
    let initial = summaries(&mut client, None).await;
    let (a, b) = (initial[0].0, initial[1].0);
    assert_eq!(initial, vec![(a, 3, unreviewed), (b, 2, unreviewed)]);

    let kept = decide(
        &mut client,
        Action::SetReviewDecision {
            file_ids: vec![1, 2, 3],
            decision: ReviewDecision::KeepBoth,
        },
    )
    .await;
    assert!(kept.accepted, "{}", kept.detail);
    assert_eq!(
        summaries(&mut client, Some(ReviewStatus::Done)).await,
        vec![(a, 3, ReviewStatus::Done)]
    );
    assert_eq!(
        summaries(&mut client, Some(unreviewed)).await,
        vec![(b, 2, unreviewed)]
    );

    decide(
        &mut client,
        Action::SetReviewDecision {
            file_ids: vec![4, 5],
            decision: ReviewDecision::NotDuplicate,
        },
    )
    .await;
    assert_eq!(
        summaries(&mut client, None).await,
        vec![(a, 3, ReviewStatus::Done)],
        "a two-file cluster whose only pair is not a duplicate disappears"
    );

    decide(
        &mut client,
        Action::ClearReviewDecision {
            file_ids: vec![4, 5],
        },
    )
    .await;
    assert_eq!(
        summaries(&mut client, None).await.len(),
        2,
        "clearing brings it back"
    );

    let rejected = decide(
        &mut client,
        Action::ClearReviewDecision { file_ids: vec![4] },
    )
    .await;
    assert!(!rejected.accepted, "a decision needs at least two files");

    h.shutdown.trigger();
}

#[tokio::test]
async fn cluster_summaries_merge_trust_levels_and_keep_disjoint_separate() {
    let h = spawn_seeded(seed_merged_clusters);
    let mut client = InProcessClient::new(h.handler.clone());

    let resp = client
        .request(&Request::ClusterSummaries {
            trust: None,
            limit: 10,
            offset: 0,
            review: None,
        })
        .await
        .expect("clusters");
    match resp {
        Response::ClusterSummaries(clusters) => {
            assert_eq!(clusters.len(), 2, "merged {{1,2,3}} + disjoint {{4,5}}");
            let merged = &clusters[0];
            assert!(merged.cluster_id > 0);
            assert_eq!(
                summary_member_count(merged),
                3,
                "f2 shared → one cluster of 3"
            );
            assert_eq!(merged.representative_trust, TrustLevel::Exact);
            assert_eq!(
                summary_member_trust_levels(merged),
                vec![TrustLevel::Exact, TrustLevel::VeryLikely],
                "card shows EXACT and VERY_LIKELY badges simultaneously"
            );
            assert_eq!(merged.best_file_id, Some(1), "representative group's best");

            let disjoint = &clusters[1];
            assert_ne!(disjoint.cluster_id, merged.cluster_id);
            assert_eq!(summary_member_count(disjoint), 2);
            assert_eq!(
                summary_member_trust_levels(disjoint),
                vec![TrustLevel::Exact]
            );
        }
        other => panic!("expected ClusterSummaries, got {other:?}"),
    }

    let very_likely = client
        .request(&Request::ClusterSummaries {
            trust: Some(TrustLevel::VeryLikely),
            limit: 10,
            offset: 0,
            review: None,
        })
        .await
        .expect("filter");
    assert_eq!(very_likely, Response::ClusterSummaries(vec![]));

    h.shutdown.trigger();
}

/// 매칭 패스는 그룹을 지우고 새 ID로 다시 만든다. 묶음 ID는 구성원 파일 집합에서 만들므로 그대로여야 UI의
/// 선택·카드·목록 순서가 유지된다(예전에는 첫 그룹 ID라 매칭 중 계속 바뀌었다).
#[tokio::test]
async fn cluster_ids_stay_the_same_when_groups_are_recreated() {
    let h = spawn_seeded(seed_merged_clusters);
    let mut client = InProcessClient::new(h.handler.clone());
    let before = summaries(&mut client, None).await;
    assert_eq!(before.len(), 2);
    {
        let db = dupesift_db::open_file(&h.dir.path().join("dupesift.db")).expect("db");
        let repo = DuplicateGroupsRepo::new(db.conn());
        for (group, members) in repo.list_all_with_members().expect("groups") {
            repo.delete(group.id).expect("delete");
            let fresh = repo.create(group.trust_level, T0 + 1).expect("recreate");
            assert_ne!(fresh, group.id, "a new group id like a matching pass");
            for file_id in members {
                repo.add_member(fresh, file_id).expect("member");
            }
            repo.set_best(fresh, group.best_file_id, T0 + 1)
                .expect("best");
        }
        dupesift_db::repo::SystemMetadataRepo::new(db.conn())
            .bump_groups_revision()
            .expect("bump");
    }
    assert_eq!(summaries(&mut client, None).await, before);

    h.shutdown.trigger();
}

#[tokio::test]
async fn cluster_detail_projects_per_member_trust_and_routing_group() {
    let h = spawn_seeded(seed_merged_clusters);
    let mut client = InProcessClient::new(h.handler.clone());

    let merged_id = summaries(&mut client, None)
        .await
        .into_iter()
        .find(|(_, count, _)| *count == 3)
        .map(|(id, _, _)| id)
        .expect("merged cluster");
    let members = fetch_cluster_detail(&mut client, merged_id).await;
    {
        assert_eq!(members.len(), 3, "all three cluster members");
        let by_id = |id: i64| members.iter().find(|m| m.file.file_id == id).unwrap();

        let m1 = by_id(1);
        assert_eq!(m1.trust, TrustLevel::Exact);
        assert!(m1.file.is_best, "cluster best is f1");
        assert_eq!(m1.group_id, 1, "routed through the EXACT group g1");

        let m2 = by_id(2);
        assert_eq!(m2.trust, TrustLevel::Exact, "strongest whole-file trust");
        assert!(!m2.file.is_best);
        assert_eq!(m2.group_id, 1);

        let m3 = by_id(3);
        assert_eq!(m3.trust, TrustLevel::VeryLikely);
        assert_eq!(m3.group_id, 2, "routed through the VERY_LIKELY group g2");
    }

    let unknown = fetch_cluster_detail(&mut client, 9_999).await;
    assert!(
        unknown.is_empty(),
        "unknown cluster_id returns an empty list"
    );

    h.shutdown.trigger();
}

fn prime_thumb_cache(cache_dir: &std::path::Path, hash: Blake3Hash) {
    let pixels = vec![128u8; 32 * 18];
    let jpeg = dupesift_thumb::encode_thumbnail(
        dupesift_thumb::GrayView {
            width: 32,
            height: 18,
            pixels: &pixels,
        },
        dupesift_thumb::ThumbnailOptions::default(),
    )
    .expect("encode fixture jpeg");
    let frame = dupesift_daemon::thumbnails::ThumbnailFrame::for_request(None, 60_000);
    std::fs::write(
        cache_dir.join(format!("{}_0_v3.jpg", frame.key(&hash).to_hex())),
        &jpeg,
    )
    .expect("seed thumbnail cache");
}

#[tokio::test]
async fn cluster_detail_omits_thumbnails_for_fast_first_paint() {
    let cache = tempfile::tempdir().expect("cache dir");
    prime_thumb_cache(cache.path(), Blake3Hash::from_bytes([0x01; HASH_LEN]));

    let provider = Arc::new(ThumbnailProvider::new(cache.path().to_path_buf(), None));
    let h = spawn_seeded_with_thumbnails(provider, seed_merged_clusters);
    let mut client = InProcessClient::new(h.handler.clone());

    let merged_id = summaries(&mut client, None).await[0].0;
    let members = fetch_cluster_detail(&mut client, merged_id).await;
    assert_eq!(members.len(), 3, "all three cluster members still render");
    for m in &members {
        assert!(
            m.file.thumbnail.is_none(),
            "cluster_detail must not carry a thumbnail; file {} had one",
            m.file.file_id
        );
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn thumbnail_binary_serves_a_cached_member_preview_lazily() {
    let cache = tempfile::tempdir().expect("cache dir");
    prime_thumb_cache(cache.path(), Blake3Hash::from_bytes([0x01; HASH_LEN]));

    let provider = Arc::new(ThumbnailProvider::new(cache.path().to_path_buf(), None));
    let h = spawn_seeded_with_thumbnails(provider, seed_merged_clusters);

    match h
        .handler
        .thumbnail_binary_cancellable(1, None, None, None, None)
        .expect("thumbnail")
    {
        ThumbnailBinaryOutcome::Ok { bytes, .. } => assert!(
            bytes.starts_with(&[0xFF, 0xD8]),
            "expected JPEG bytes, got {} bytes",
            bytes.len()
        ),
        _ => panic!("expected a cached preview"),
    }

    assert!(
        matches!(
            h.handler
                .thumbnail_binary_cancellable(9_999, None, None, None, None)
                .expect("thumbnail"),
            ThumbnailBinaryOutcome::NotFound
        ),
        "unknown file id must yield NotFound"
    );

    h.shutdown.trigger();
}

#[tokio::test]
async fn cluster_stats_counts_partial_clusters_and_reclaimable_bytes() {
    let h = spawn_seeded(seed_merged_clusters);
    let mut client = InProcessClient::new(h.handler.clone());

    let stats = client
        .request(&Request::ClusterStats {
            trust: None,
            review: None,
        })
        .await
        .expect("stats");
    assert_eq!(
        stats,
        Response::ClusterStats(dupesift_ipc::ClusterStats {
            cluster_count: 2,
            reclaimable_bytes: 700_200,
        })
    );

    h.shutdown.trigger();
}

#[tokio::test]
async fn cluster_summaries_keep_possible_clips_as_their_own_cluster() {
    let h = spawn_seeded(|db| {
        let repo = DuplicateGroupsRepo::new(db.conn());
        let f1 = seed_rich(db, "/lib/whole-a.mp4", 1_000, 0x11);
        let f2 = seed_rich(db, "/lib/whole-b.mp4", 800, 0x11);
        let g1 = repo.create(DbTrust::Exact, T0).expect("g1");
        repo.add_member(g1, f1).expect("f1");
        repo.add_member(g1, f2).expect("f2");
        let f3 = seed_rich(db, "/lib/source.mp4", 5_000, 0x22);
        let f4 = seed_rich(db, "/lib/clip.mp4", 900, 0x33);
        let g2 = repo.create(DbTrust::Possible, T0).expect("g2");
        repo.add_member(g2, f3).expect("f3");
        repo.add_member(g2, f4).expect("f4");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let resp = client
        .request(&Request::ClusterSummaries {
            trust: Some(TrustLevel::Possible),
            limit: 10,
            offset: 0,
            review: None,
        })
        .await
        .expect("possible clusters");
    match resp {
        Response::ClusterSummaries(clusters) => {
            assert_eq!(clusters.len(), 1, "the POSSIBLE group is its own cluster");
            assert_eq!(clusters[0].representative_trust, TrustLevel::Possible);
            assert_eq!(
                summary_member_trust_levels(&clusters[0]),
                vec![TrustLevel::Possible]
            );
        }
        other => panic!("expected ClusterSummaries, got {other:?}"),
    }

    h.shutdown.trigger();
}

fn seed_colliding_clusters(db: &Database) {
    let repo = DuplicateGroupsRepo::new(db.conn());
    let c1 = seed_rich(db, "/lib/copy1.mp4", 1_000_000, 0x01);
    let c2 = seed_rich(db, "/lib/copy2.mp4", 1_000_000, 0x01);
    let c3 = seed_rich(db, "/lib/copy3.mp4", 1_000_000, 0x01);
    let g_exact = repo.create(DbTrust::Exact, T0).expect("g_exact");
    repo.add_member(g_exact, c1).expect("c1");
    repo.add_member(g_exact, c2).expect("c2");
    repo.add_member(g_exact, c3).expect("c3");
    repo.set_best(g_exact, Some(c1), T0).expect("best");
    let clip = seed_rich(db, "/lib/clip.mp4", 300_000, 0x02);
    for copy in [c1, c2, c3] {
        let gp = repo.create(DbTrust::Possible, T0).expect("possible pair");
        repo.add_member(gp, clip).expect("clip");
        repo.add_member(gp, copy).expect("copy");
    }
}

#[tokio::test]
async fn cluster_ids_disambiguate_possible_fanout_from_transitive_sharing_a_member() {
    let h = spawn_seeded(seed_colliding_clusters);
    let mut client = InProcessClient::new(h.handler.clone());

    let resp = client
        .request(&Request::ClusterSummaries {
            trust: None,
            limit: 10,
            offset: 0,
            review: None,
        })
        .await
        .expect("clusters");
    let (transitive_id, possible_id) = match resp {
        Response::ClusterSummaries(clusters) => {
            assert_eq!(
                clusters.len(),
                2,
                "transitive {{1,2,3}} + POSSIBLE fan-out {{1,2,3,4}}"
            );
            let transitive = clusters
                .iter()
                .find(|c| c.representative_trust == TrustLevel::Exact)
                .expect("transitive cluster");
            let possible = clusters
                .iter()
                .find(|c| c.representative_trust == TrustLevel::Possible)
                .expect("POSSIBLE fan-out cluster");
            assert_ne!(
                transitive.cluster_id, possible.cluster_id,
                "the two clusters share a smallest member id but must NOT collide \
                 on one cluster id"
            );
            assert_eq!(
                summary_member_count(transitive),
                3,
                "the three exact copies"
            );
            assert_eq!(
                summary_member_count(possible),
                4,
                "fan-out card = clip + all three matched copies"
            );
            (transitive.cluster_id, possible.cluster_id)
        }
        other => panic!("expected ClusterSummaries, got {other:?}"),
    };

    let possible_members = fetch_cluster_detail(&mut client, possible_id).await;
    let mut ids: Vec<i64> = possible_members.iter().map(|m| m.file.file_id).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![1, 2, 3, 4],
        "cluster_detail(possible_id) returns the fan-out incl. the clip"
    );

    let transitive_members = fetch_cluster_detail(&mut client, transitive_id).await;
    let mut t_ids: Vec<i64> = transitive_members.iter().map(|m| m.file.file_id).collect();
    t_ids.sort_unstable();
    assert_eq!(t_ids, vec![1, 2, 3], "transitive detail excludes the clip");

    h.shutdown.trigger();
}

#[tokio::test]
async fn settings_get_set_round_trip_over_real_socket() {
    use dupesift_ipc::DaemonSettings;

    let h = spawn_bridge();
    let mut client = InProcessClient::new(h.handler.clone());

    let live_cores = dupesift_daemon::settings::live_cores();
    let roots = tempfile::tempdir().expect("settings roots");
    let initial = client
        .request(&Request::GetSettings)
        .await
        .expect("get settings");
    assert_eq!(
        initial,
        Response::Settings {
            settings: DaemonSettings {
                cpu_cores: live_cores,
                ..DaemonSettings::default()
            },
            log_filter: dupesift_ipc::LogFilterStatus::default(),
        }
    );

    let want = DaemonSettings {
        scan_folders: vec![
            normalized_test_path(&roots.path().join("clips")),
            normalized_test_path(&roots.path().join("raw")),
        ],
        auto_index: false,
        exclude_rules: vec![".trash".to_owned()],
        run_on_boot: true,
        cpu_throttle: dupesift_ipc::CpuThrottle::Eco,
        best_copy_mode: dupesift_ipc::BestCopyMode::SpaceSaving,
        idle_worker_count: Some(2),
        cpu_cores: live_cores,
        indexing_enabled: true,
        hwaccel_decode: false,
        gpu_inference: false,
        decode_file_budget_minutes: dupesift_core::DEFAULT_DECODE_FILE_BUDGET_MINUTES,
        folder_match_mode: dupesift_ipc::FolderMatchMode::All,
        hwaccel_device: None,
        learned_analysis_enabled: true,
        log_level: None,
    };
    let stored = client
        .request(&Request::Action(Action::SetSettings(vec![
            SettingChange::AddFolders(want.scan_folders.clone()),
            SettingChange::AutoIndex(false),
            SettingChange::ExcludeRules(want.exclude_rules.clone()),
            SettingChange::RunOnBoot(true),
            SettingChange::CpuThrottle(want.cpu_throttle),
            SettingChange::BestCopyMode(want.best_copy_mode),
            SettingChange::IdleWorkerCount(Some(2)),
            SettingChange::LearnedAnalysisEnabled(true),
        ])))
        .await
        .expect("set settings");
    assert_eq!(
        stored,
        Response::Settings {
            settings: want.clone(),
            log_filter: dupesift_ipc::LogFilterStatus::default(),
        }
    );

    let reread = client
        .request(&Request::GetSettings)
        .await
        .expect("re-read settings");
    assert_eq!(
        reread,
        Response::Settings {
            settings: want,
            log_filter: dupesift_ipc::LogFilterStatus::default(),
        }
    );

    h.shutdown.trigger();
}

#[tokio::test]
async fn set_settings_persist_failure_surfaces_as_error_not_false_echo() {
    use dupesift_ipc::DaemonSettings;

    let h = spawn_bridge();
    let mut client = InProcessClient::new(h.handler.clone());

    let bad = DaemonSettings {
        run_on_boot: true,
        scan_folders: vec!["relative/path".to_owned()],
        ..DaemonSettings::default()
    };
    let resp = client
        .request(&Request::Action(Action::SetSettings(vec![
            SettingChange::AddFolders(bad.scan_folders),
            SettingChange::RunOnBoot(true),
        ])))
        .await
        .expect("set settings");
    match resp {
        Response::Error(err) => {
            assert!(!err.message.is_empty(), "error reply should carry a reason");
        }
        other => panic!(
            "expected Response::Error on a persist failure, got {other:?} \
             (false echo of the unchanged persisted value)"
        ),
    }

    let reread = client
        .request(&Request::GetSettings)
        .await
        .expect("re-read settings");
    match reread {
        Response::Settings { settings, .. } => assert!(
            !settings.run_on_boot,
            "a rejected write must not persist any part of its payload"
        ),
        other => panic!("expected Response::Settings, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn changing_best_copy_mode_waits_for_task_boundary_before_repicking() {
    use dupesift_ipc::{BestCopyMode, DaemonSettings};

    let h = spawn_seeded(|db| {
        let big = seed_rich(db, "/lib/big.mp4", 100_000_000, 0xaa);
        let small = seed_rich(db, "/lib/small.mp4", 10_000_000, 0xaa);
        let repo = DuplicateGroupsRepo::new(db.conn());
        let gid = repo.create(DbTrust::Exact, T0).expect("create group");
        repo.add_member(gid, big).expect("add big");
        repo.add_member(gid, small).expect("add small");
        repo.set_best(gid, Some(big), T0 + 1)
            .expect("seed best = big");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let settings = DaemonSettings {
        best_copy_mode: BestCopyMode::MinSize,
        ..DaemonSettings::default()
    };
    client
        .request(&Request::Action(Action::SetSettings(vec![
            SettingChange::BestCopyMode(settings.best_copy_mode),
        ])))
        .await
        .expect("set settings");

    let resp = client
        .request(&Request::ClusterSummaries {
            trust: None,
            limit: 10,
            offset: 0,
            review: None,
        })
        .await
        .expect("clusters");
    match resp {
        Response::ClusterSummaries(clusters) => {
            assert_eq!(clusters.len(), 1, "one EXACT group → one cluster");
            assert_eq!(
                clusters[0].best_file_id,
                Some(1),
                "SetSettings must not re-pick best copies before the next task boundary"
            );
        }
        other => panic!("expected ClusterSummaries, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn adding_a_scan_folder_enqueues_an_initial_scan() {
    use dupesift_ipc::DaemonSettings;

    let lib = tempfile::tempdir().expect("lib dir");
    std::fs::write(lib.path().join("clip.mp4"), b"not a real video").expect("write video");
    std::fs::write(lib.path().join("notes.txt"), b"ignored").expect("write txt");
    let folder = lib.path().to_string_lossy().replace('\\', "/");

    let h = spawn_seeded(|_db| {});
    let mut client = InProcessClient::new(h.handler.clone());

    let before = client.request(&Request::Progress).await.expect("progress");
    match before {
        Response::Progress(p) => {
            assert_eq!(p.pending, 0);
            assert_eq!(p.running, 0);
            assert_eq!(p.done, 0);
            assert_eq!(p.failed, 0);
            assert!(p.rss_bytes > 0);
        }
        other => panic!("expected Progress, got {other:?}"),
    }

    let settings = DaemonSettings {
        scan_folders: vec![folder],
        ..DaemonSettings::default()
    };
    let stored = client
        .request(&Request::Action(Action::SetSettings(vec![
            SettingChange::AddFolders(settings.scan_folders.clone()),
        ])))
        .await
        .expect("set settings");
    assert_eq!(
        stored,
        Response::Settings {
            settings: DaemonSettings {
                cpu_cores: dupesift_daemon::settings::live_cores(),
                ..settings
            },
            log_filter: dupesift_ipc::LogFilterStatus::default(),
        }
    );

    let after = client.request(&Request::Progress).await.expect("progress");
    match after {
        Response::Progress(p) => assert_eq!(
            p.pending, 1,
            "the one video file is queued for indexing; the .txt is filtered out",
        ),
        other => panic!("expected Progress, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn re_saving_settings_without_new_folders_enqueues_nothing() {
    use dupesift_ipc::DaemonSettings;

    let lib = tempfile::tempdir().expect("lib dir");
    std::fs::write(lib.path().join("clip.mp4"), b"x").expect("write video");
    let folder = lib.path().to_string_lossy().replace('\\', "/");

    let h = spawn_seeded(|_db| {});
    let mut client = InProcessClient::new(h.handler.clone());

    let settings = DaemonSettings {
        scan_folders: vec![folder],
        ..DaemonSettings::default()
    };
    client
        .request(&Request::Action(Action::SetSettings(vec![
            SettingChange::AddFolders(settings.scan_folders.clone()),
        ])))
        .await
        .expect("first save");
    let unchanged_folders = DaemonSettings {
        auto_index: false,
        ..settings
    };
    client
        .request(&Request::Action(Action::SetSettings(vec![
            SettingChange::AutoIndex(unchanged_folders.auto_index),
        ])))
        .await
        .expect("second save");

    let after = client.request(&Request::Progress).await.expect("progress");
    match after {
        Response::Progress(p) => assert_eq!(
            p.pending, 1,
            "the folder was already known; re-saving must not re-enqueue it",
        ),
        other => panic!("expected Progress, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn removing_a_scan_folder_queues_removal_of_its_indexed_files() {
    use dupesift_ipc::DaemonSettings;

    let roots = tempfile::tempdir().expect("scan roots");
    let lib_root = normalized_test_path(&roots.path().join("lib"));
    let keep_root = normalized_test_path(&roots.path().join("keep"));
    let lib_a = format!("{lib_root}/a.mp4");
    let lib_b = format!("{lib_root}/b.mp4");
    let keep_c = format!("{keep_root}/c.mp4");
    let h = spawn_seeded(|db| {
        seed_file(db, &lib_a, 0x11);
        seed_file(db, &lib_b, 0x22);
        seed_file(db, &keep_c, 0x33);
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let before = client.request(&Request::Progress).await.expect("progress");
    match before {
        Response::Progress(p) => {
            assert_eq!(p.done, 3, "three indexed files before any removal");
            assert_eq!(p.pending, 0, "nothing queued yet");
        }
        other => panic!("expected Progress, got {other:?}"),
    }

    let both = DaemonSettings {
        scan_folders: vec![lib_root.clone(), keep_root],
        ..DaemonSettings::default()
    };
    let registered_settings = client
        .request(&Request::Action(Action::SetSettings(vec![
            SettingChange::AddFolders(both.scan_folders),
        ])))
        .await
        .expect("register folders");
    assert!(matches!(registered_settings, Response::Settings { .. }));
    let registered = client.request(&Request::Progress).await.expect("progress");
    match registered {
        Response::Progress(p) => assert_eq!(p.pending, 0, "registering folders queues no work"),
        other => panic!("expected Progress, got {other:?}"),
    }

    let removed = client
        .request(&Request::Action(Action::SetSettings(vec![
            SettingChange::RemoveFolders(vec![lib_root]),
        ])))
        .await
        .expect("remove a folder");
    assert!(matches!(removed, Response::Settings { .. }));

    let after = client.request(&Request::Progress).await.expect("progress");
    match after {
        Response::Progress(p) => assert_eq!(
            p.pending, 2,
            "the two files under the removed folder are queued for removal; \
             the kept folder's file is not",
        ),
        other => panic!("expected Progress, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn removing_a_scan_folder_clears_its_failed_tasks() {
    use dupesift_ipc::DaemonSettings;

    let roots = tempfile::tempdir().expect("scan roots");
    let lib_root = normalized_test_path(&roots.path().join("lib"));
    let keep_root = normalized_test_path(&roots.path().join("keep"));
    let lib_failed = format!("{lib_root}/broken.mp4");
    let keep_failed = format!("{keep_root}/broken.mp4");
    let h = spawn_seeded(|db| {
        enqueue_failed(db, "scan", &lib_failed, "decode error");
        enqueue_failed(db, "scan", &keep_failed, "decode error");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let before = client.request(&Request::Progress).await.expect("progress");
    match before {
        Response::Progress(p) => assert_eq!(p.failed, 2, "two failed tasks to start"),
        other => panic!("expected Progress, got {other:?}"),
    }

    let both = DaemonSettings {
        scan_folders: vec![lib_root.clone(), keep_root],
        ..DaemonSettings::default()
    };
    let registered = client
        .request(&Request::Action(Action::SetSettings(vec![
            SettingChange::AddFolders(both.scan_folders),
        ])))
        .await
        .expect("register folders");
    assert!(matches!(registered, Response::Settings { .. }));
    let removed = client
        .request(&Request::Action(Action::SetSettings(vec![
            SettingChange::RemoveFolders(vec![lib_root]),
        ])))
        .await
        .expect("remove a folder");
    assert!(matches!(removed, Response::Settings { .. }));

    let after = client.request(&Request::Progress).await.expect("progress");
    match after {
        Response::Progress(p) => assert_eq!(
            p.failed, 1,
            "only the removed folder's failed task is cleared",
        ),
        other => panic!("expected Progress, got {other:?}"),
    }
    match client
        .request(&Request::FailedTasks { limit: 10 })
        .await
        .expect("failed tasks")
    {
        Response::FailedTasks(tasks) => {
            assert_eq!(tasks.len(), 1, "one failure remains");
            assert_eq!(tasks[0].path, keep_failed, "the kept folder's file");
        }
        other => panic!("expected FailedTasks, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[test]
fn setting_cpu_throttle_is_queued_until_the_task_boundary() {
    use dupesift_daemon::ThrottleControl;
    use dupesift_ipc::{CpuThrottle, DaemonSettings, RequestHandler};
    use std::time::Duration;

    let control = Arc::new(ThrottleControl::default());
    let db = Arc::new(Mutex::new(
        dupesift_db::open_in_memory().expect("in-memory db"),
    ));
    let handler = DaemonRequestHandler::new(
        db,
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(RecordingRemover::default()),
    )
    .with_throttle_control(Arc::clone(&control));

    assert!(!control.is_max_performance());
    assert_eq!(control.level(), CpuThrottle::Balanced);
    assert_eq!(control.effective_cooldown(Duration::ZERO), Duration::ZERO,);

    let eco = DaemonSettings {
        cpu_throttle: CpuThrottle::Eco,
        ..DaemonSettings::default()
    };
    let _ = handler.handle(Request::Action(Action::SetSettings(vec![
        SettingChange::CpuThrottle(eco.cpu_throttle),
    ])));
    assert_eq!(control.level(), CpuThrottle::Balanced);
    assert_eq!(
        control.effective_cooldown(Duration::ZERO),
        Duration::ZERO,
        "SetSettings must not change the live throttle before the task boundary",
    );
    let (_, pending) = take_pending_settings(&control).expect("Eco update queued");
    // A field change applies to the stored settings; cpu_cores is the host's detected value.
    assert_eq!(
        pending,
        DaemonSettings {
            cpu_cores: pending.cpu_cores,
            ..eco.clone()
        }
    );

    let full = DaemonSettings {
        cpu_throttle: CpuThrottle::Full,
        ..DaemonSettings::default()
    };
    let _ = handler.handle(Request::Action(Action::SetSettings(vec![
        SettingChange::CpuThrottle(full.cpu_throttle),
    ])));
    assert!(!control.is_max_performance());
    let (_, pending) = take_pending_settings(&control).expect("Full update queued");
    assert_eq!(
        pending,
        DaemonSettings {
            cpu_cores: pending.cpu_cores,
            ..full.clone()
        }
    );
}

#[test]
fn stop_retains_running_ownership_until_drain_and_resume_keeps_cancellation() {
    use dupesift_daemon::{RunController, ThrottleControl};
    use dupesift_ipc::{RequestHandler, protocol::RunState};

    let control = Arc::new(ThrottleControl::default());
    let controller = Arc::new(RunController::new_idle(Arc::clone(&control)));
    let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(RecordingRemover::default()),
    )
    .with_throttle_control(Arc::clone(&control))
    .with_run_controller(Arc::clone(&controller));
    let task_id = {
        let db = db.lock().unwrap();
        let repo = TaskQueueRepo::new(db.conn());
        let id = repo
            .enqueue(&NewTask {
                kind: "scan".into(),
                priority: 0,
                payload: None,
                enqueued_at: T0,
                size_bytes: 0,
            })
            .unwrap();
        repo.dequeue_next("scan", T0).unwrap().unwrap();
        id
    };
    handler.handle(Request::Action(Action::StartAll));
    let registration = control.register_decode(&NormalizedPath::new("/synthetic/active.mp4"));
    handler.handle(Request::Action(Action::StopAll));
    assert_eq!(controller.state(), RunState::Stopping);
    assert!(registration.token().load(Ordering::Relaxed));
    {
        let db = db.lock().unwrap();
        let repo = TaskQueueRepo::new(db.conn());
        assert_eq!(
            repo.list_by_state(TaskState::Running).unwrap()[0].id,
            task_id
        );
        assert!(repo.dequeue_next("scan", T0).unwrap().is_none());
    }
    handler.handle(Request::Action(Action::StartAll));
    assert_eq!(controller.state(), RunState::Stopping);
    assert!(!control.indexing_enabled());
    // 실행 루프의 회수 완료 후에만 다음 실행을 허용한다.
    controller.finish_stop();
    handler.handle(Request::Action(Action::StartAll));
    assert_eq!(controller.state(), RunState::Running);
    assert!(registration.token().load(Ordering::Relaxed));
    assert!(
        !control
            .register_decode(&NormalizedPath::new("/synthetic/next.mp4"))
            .token()
            .load(Ordering::Relaxed)
    );
}

#[test]
fn saving_unrelated_settings_does_not_clobber_a_live_pause() {
    use dupesift_daemon::{RunController, ThrottleControl};
    use dupesift_ipc::{Action, CpuThrottle, DaemonSettings, RequestHandler};

    let control = Arc::new(ThrottleControl::default());
    let run_controller = Arc::new(RunController::new_idle(Arc::clone(&control)));
    let db = Arc::new(Mutex::new(
        dupesift_db::open_in_memory().expect("in-memory db"),
    ));
    let handler = DaemonRequestHandler::new(
        db,
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(RecordingRemover::default()),
    )
    .with_throttle_control(Arc::clone(&control))
    .with_run_controller(Arc::clone(&run_controller));

    let _ = handler.handle(Request::Action(Action::StartAll));
    assert!(control.indexing_enabled(), "StartAll must open the gate");
    let _ = handler.handle(Request::Action(Action::PauseAll));
    assert!(!control.indexing_enabled(), "PauseAll must close the gate");

    // 일시정지와 전혀 무관한 설정(CPU 스로틀)을 저장해도 일시정지가 풀리면 안
    // 된다 — DB에 저장된 indexing_enabled 값(기본값 true)이 이 저장을 타고
    // ThrottleControl로 다시 흘러들어서는 안 된다.
    let unrelated = DaemonSettings {
        cpu_throttle: CpuThrottle::Eco,
        ..DaemonSettings::default()
    };
    assert!(
        unrelated.indexing_enabled,
        "fixture assumes the default true"
    );
    let _ = handler.handle(Request::Action(Action::SetSettings(vec![
        SettingChange::CpuThrottle(unrelated.cpu_throttle),
    ])));
    assert!(
        !control.indexing_enabled(),
        "saving unrelated settings must not silently resume a live pause"
    );
}

#[test]
fn reset_all_wipes_index_data_and_registered_scan_folders() {
    use dupesift_db::repo::{PartialMihRepo, WholeIndexRepo};
    use dupesift_ipc::{DaemonSettings, RequestHandler};

    let roots = tempfile::tempdir().expect("scan roots");
    let lib_root = normalized_test_path(&roots.path().join("lib"));
    let lib_file = format!("{lib_root}/a.mp4");
    let db = Arc::new(Mutex::new(
        dupesift_db::open_in_memory().expect("in-memory db"),
    ));
    {
        let guard = db.lock().unwrap();
        let file_id = seed_file(&guard, &lib_file, 0x11);
        PartialMihRepo::new(guard.conn())
            .set_scene_count(file_id, 3)
            .unwrap();
        WholeIndexRepo::new(guard.conn())
            .add_files([file_id])
            .unwrap();
        DuplicateGroupsRepo::new(guard.conn())
            .create(DbTrust::Exact, T0)
            .expect("seed group");
    }

    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(RecordingRemover::default()),
    );

    let seeded = DaemonSettings {
        scan_folders: vec![lib_root],
        ..DaemonSettings::default()
    };
    assert!(matches!(
        handler.handle(Request::Action(Action::SetSettings(vec![
            SettingChange::AddFolders(seeded.scan_folders)
        ]))),
        dupesift_ipc::Reply(Response::Settings { .. })
    ));

    match handler.handle(Request::Action(Action::ResetAll)) {
        dupesift_ipc::Reply(Response::Action(result)) => {
            assert!(result.accepted, "reset-all must be accepted");
        }
        _ => panic!("expected Reply(Response::Action(_))"),
    }

    {
        let guard = db.lock().unwrap();
        assert_eq!(
            FilesRepo::new(guard.conn()).count_active().expect("count"),
            0,
            "reset-all must clear indexed files",
        );
        assert!(
            PartialMihRepo::new(guard.conn())
                .load_all_scene_counts()
                .unwrap()
                .is_empty()
        );
        assert!(!WholeIndexRepo::new(guard.conn()).has_files().unwrap());
        assert!(
            DuplicateGroupsRepo::new(guard.conn())
                .list_all()
                .expect("list groups")
                .is_empty(),
            "reset-all must clear duplicate groups",
        );
    }

    match handler.handle(Request::GetSettings) {
        dupesift_ipc::Reply(Response::Settings { settings, .. }) => {
            assert!(
                settings.scan_folders.is_empty(),
                "reset-all must clear registered scan folders, got {:?}",
                settings.scan_folders,
            );
        }
        _ => panic!("expected Reply(Response::Settings {{ .. }})"),
    }
}

#[test]
fn setting_idle_worker_count_is_queued_until_the_task_boundary() {
    use dupesift_daemon::ThrottleControl;
    use dupesift_ipc::{DaemonSettings, RequestHandler};

    let control = Arc::new(ThrottleControl::default());
    let db = Arc::new(Mutex::new(
        dupesift_db::open_in_memory().expect("in-memory db"),
    ));
    let handler = DaemonRequestHandler::new(
        db,
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(RecordingRemover::default()),
    )
    .with_throttle_control(Arc::clone(&control));

    assert_eq!(control.idle_workers_override(), None);

    let two = DaemonSettings {
        idle_worker_count: Some(2),
        ..DaemonSettings::default()
    };
    let _ = handler.handle(Request::Action(Action::SetSettings(vec![
        SettingChange::IdleWorkerCount(two.idle_worker_count),
    ])));
    assert_eq!(control.idle_workers_override(), None);
    let (_, pending) = take_pending_settings(&control).expect("two-worker update queued");
    // A field change applies to the stored settings; cpu_cores is the host's detected value.
    assert_eq!(
        pending,
        DaemonSettings {
            cpu_cores: pending.cpu_cores,
            ..two.clone()
        }
    );

    let huge = DaemonSettings {
        idle_worker_count: Some(u32::MAX),
        ..DaemonSettings::default()
    };
    let _ = handler.handle(Request::Action(Action::SetSettings(vec![
        SettingChange::IdleWorkerCount(huge.idle_worker_count),
    ])));
    assert_eq!(control.idle_workers_override(), None);
    let (_, pending) = take_pending_settings(&control).expect("huge update queued");
    assert_eq!(
        pending,
        DaemonSettings {
            cpu_cores: pending.cpu_cores,
            ..huge.clone()
        }
    );

    let auto = DaemonSettings {
        idle_worker_count: None,
        ..DaemonSettings::default()
    };
    let _ = handler.handle(Request::Action(Action::SetSettings(vec![
        SettingChange::IdleWorkerCount(auto.idle_worker_count),
    ])));
    assert_eq!(control.idle_workers_override(), None);
    let (_, pending) = take_pending_settings(&control).expect("auto update queued");
    assert_eq!(
        pending,
        DaemonSettings {
            cpu_cores: pending.cpu_cores,
            ..auto.clone()
        }
    );
}

fn seed_cross_group_conflict(db: &Database) -> (i64, i64, FileId) {
    let shared = seed_file(db, "/lib/shared.mp4", 0x11);
    let b = seed_file(db, "/lib/exact_other.mp4", 0x11);
    let c = seed_file(db, "/lib/clip.mp4", 0x22);
    let repo = DuplicateGroupsRepo::new(db.conn());
    let exact = repo.create(DbTrust::Exact, T0).expect("create exact");
    repo.add_member(exact, shared).expect("exact + shared");
    repo.add_member(exact, b).expect("exact + b");
    repo.set_best(exact, Some(shared), T0 + 1)
        .expect("set best");
    let possible = repo.create(DbTrust::Possible, T0).expect("create possible");
    repo.add_member(possible, shared)
        .expect("possible + shared");
    repo.add_member(possible, c).expect("possible + c");
    (exact, possible, shared)
}

#[tokio::test]
async fn cross_group_conflicts_surfaces_a_file_kept_here_but_a_candidate_elsewhere() {
    let mut shared_id = FileId(0);
    let mut exact_gid = 0;
    let mut possible_gid = 0;
    let h = spawn_seeded(|db| {
        let (exact, possible, shared) = seed_cross_group_conflict(db);
        exact_gid = exact;
        possible_gid = possible;
        shared_id = shared;
    });
    let mut client = InProcessClient::new(h.handler.clone());

    match client
        .request(&Request::CrossGroupConflicts {
            group_ids: vec![exact_gid],
        })
        .await
        .expect("conflicts")
    {
        Response::CrossGroupConflicts(conflicts) => {
            assert_eq!(conflicts.len(), 1, "only `shared` is conflicted");
            let conflict = &conflicts[0];
            assert_eq!(conflict.file_id, shared_id.0);
            assert_eq!(conflict.path, "/lib/shared.mp4");
            assert_eq!(conflict.memberships.len(), 2);
            let exact_role = conflict
                .memberships
                .iter()
                .find(|r| r.group_id == exact_gid)
                .expect("exact role");
            let possible_role = conflict
                .memberships
                .iter()
                .find(|r| r.group_id == possible_gid)
                .expect("possible role");
            assert!(exact_role.is_best, "kept in the EXACT group");
            assert_eq!(exact_role.trust, TrustLevel::Exact);
            assert!(
                !possible_role.is_best,
                "deletion candidate in the POSSIBLE group",
            );
            assert_eq!(possible_role.trust, TrustLevel::Possible);
        }
        other => panic!("expected CrossGroupConflicts, got {other:?}"),
    }

    match client
        .request(&Request::CrossGroupConflicts {
            group_ids: vec![possible_gid],
        })
        .await
        .expect("conflicts")
    {
        Response::CrossGroupConflicts(conflicts) => {
            assert_eq!(conflicts.len(), 1);
            assert_eq!(conflicts[0].file_id, shared_id.0);
        }
        other => panic!("expected CrossGroupConflicts, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn cross_group_conflicts_is_empty_when_no_member_spans_groups() {
    let mut gid = 0;
    let h = spawn_seeded(|db| {
        let f1 = seed_file(db, "/lib/a.mp4", 0xaa);
        let f2 = seed_file(db, "/lib/b.mp4", 0xaa);
        let repo = DuplicateGroupsRepo::new(db.conn());
        gid = repo.create(DbTrust::Exact, T0).expect("create");
        repo.add_member(gid, f1).expect("add f1");
        repo.add_member(gid, f2).expect("add f2");
        repo.set_best(gid, Some(f1), T0 + 1).expect("set best");
    });
    let mut client = InProcessClient::new(h.handler.clone());
    match client
        .request(&Request::CrossGroupConflicts {
            group_ids: vec![gid],
        })
        .await
        .expect("conflicts")
    {
        Response::CrossGroupConflicts(conflicts) => assert!(conflicts.is_empty()),
        other => panic!("expected CrossGroupConflicts, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn cross_group_conflicts_ignores_benign_multi_membership() {
    let mut gid_a = 0;
    let h = spawn_seeded(|db| {
        let shared = seed_file(db, "/lib/shared.mp4", 0x33);
        let x = seed_file(db, "/lib/x.mp4", 0x33);
        let y = seed_file(db, "/lib/y.mp4", 0x44);
        let repo = DuplicateGroupsRepo::new(db.conn());
        gid_a = repo.create(DbTrust::VeryLikely, T0).expect("create a");
        repo.add_member(gid_a, shared).expect("a + shared");
        repo.add_member(gid_a, x).expect("a + x");
        let gid_b = repo.create(DbTrust::Possible, T0).expect("create b");
        repo.add_member(gid_b, shared).expect("b + shared");
        repo.add_member(gid_b, y).expect("b + y");
    });
    let mut client = InProcessClient::new(h.handler.clone());
    match client
        .request(&Request::CrossGroupConflicts {
            group_ids: vec![gid_a],
        })
        .await
        .expect("conflicts")
    {
        Response::CrossGroupConflicts(conflicts) => assert!(
            conflicts.is_empty(),
            "candidate-in-both is not a conflict, got {conflicts:?}",
        ),
        other => panic!("expected CrossGroupConflicts, got {other:?}"),
    }
    h.shutdown.trigger();
}

fn seed_real_group(db: &Database, specs: &[(&std::path::Path, i64, bool)]) {
    let repo = DuplicateGroupsRepo::new(db.conn());
    let gid = repo.create(DbTrust::Exact, T0).expect("create group");
    let mut best: Option<FileId> = None;
    for (path, size, is_best) in specs {
        let id = seed_rich(db, &path.to_string_lossy(), *size, 0xaa);
        repo.add_member(gid, id).expect("add member");
        if *is_best {
            best = Some(id);
        }
    }
    repo.set_best(gid, best, T0 + 1).expect("set best");
}

/// Permanent delete that loses one file: its staged copy disappears and the remove fails, so
/// the staging rollback cannot put it back (`recovered == false`).
struct LosingRemover {
    victim: &'static str,
    side: PathBuf,
}

impl FileRemover for LosingRemover {
    fn remove(&self, path: &Path, _mode: DeleteMode) -> std::io::Result<RemoveOutcome> {
        if path.file_name().is_some_and(|name| name == self.victim) {
            std::fs::rename(path, &self.side)?;
            return Err(std::io::Error::other("synthetic lost file"));
        }
        std::fs::remove_file(path)?;
        Ok(RemoveOutcome::PermanentlyDeleted)
    }
}

/// One file that could not be put back used to return before the DB commit, so a file that
/// really was deleted in the same request stayed listed (and grouped) until the next start.
#[tokio::test]
async fn unrecovered_file_does_not_hold_back_files_already_removed() {
    use dupesift_db::repo::{BatchFileRole, DeleteJournalRepo};

    let files = tempfile::tempdir().expect("files dir");
    let keep = files.path().join("best.mp4");
    let deleted_copy = files.path().join("dupe1.mp4");
    let lost = files.path().join("dupe2.mp4");
    for p in [&keep, &deleted_copy, &lost] {
        std::fs::write(p, b"payload").expect("write file");
    }
    let remover = Arc::new(LosingRemover {
        victim: "dupe2.mp4",
        side: files.path().join("elsewhere.bin"),
    });
    let h = spawn_seeded_with(remover, |db| {
        seed_real_group(
            db,
            &[
                (&keep, 7, true),
                (&deleted_copy, 7, false),
                (&lost, 7, false),
            ],
        );
    });
    let mut client = InProcessClient::new(h.handler.clone());

    match client
        .request(&Request::Action(Action::DeletePermanent(DeleteRequest {
            group_id: 1,
            file_ids: vec![2, 3],
            confirm_best: false,
        })))
        .await
        .expect("delete")
    {
        Response::Delete(r) => {
            assert_eq!(r.removed_file_ids, vec![2], "{}", r.detail);
            assert!(r.batch_id.is_some());
        }
        other => panic!("expected Delete, got {other:?}"),
    }
    assert!(!deleted_copy.exists());

    let db = dupesift_db::open_file(&h.dir.path().join("dupesift.db")).unwrap();
    let files_repo = FilesRepo::new(db.conn());
    assert!(
        files_repo
            .get(FileId(2))
            .unwrap()
            .unwrap()
            .deleted_at
            .is_some()
    );
    assert!(
        files_repo
            .get(FileId(3))
            .unwrap()
            .unwrap()
            .deleted_at
            .is_none()
    );
    let journal = DeleteJournalRepo::new(db.conn());
    let pending = journal.list_pending().unwrap();
    assert_eq!(
        pending.len(),
        1,
        "the unrecovered file keeps its recovery journal"
    );
    let pending_files: Vec<FileId> = pending[0].files.iter().map(|f| f.file_id).collect();
    assert_eq!(pending_files, vec![FileId(3)]);
    let committed = journal.last().unwrap().expect("removed file committed");
    let deleted: Vec<FileId> = committed
        .files
        .iter()
        .filter(|f| f.role == BatchFileRole::Deleted)
        .map(|f| f.file_id)
        .collect();
    assert_eq!(deleted, vec![FileId(2)]);
    h.shutdown.trigger();
}

/// A kept copy that left disk without a watcher event (NAS) is still active in the DB. An
/// ordinary delete of the remaining member would remove the last real copy, so it is rejected.
#[tokio::test]
async fn ordinary_delete_rejects_when_no_kept_copy_is_on_disk() {
    let files = tempfile::tempdir().expect("files dir");
    let keep = files.path().join("best.mp4");
    let dupe = files.path().join("dupe.mp4");
    for p in [&keep, &dupe] {
        std::fs::write(p, b"payload").expect("write file");
    }
    let h = spawn_seeded_with(Arc::new(OsFileRemover), |db| {
        seed_real_group(db, &[(&keep, 7, true), (&dupe, 7, false)]);
    });
    std::fs::remove_file(&keep).expect("kept copy vanishes behind the watcher's back");
    let mut client = InProcessClient::new(h.handler.clone());

    for permanent in [false, true] {
        let request = DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        };
        let action = if permanent {
            Action::DeletePermanent(request)
        } else {
            Action::MoveToTrash(request)
        };
        match client
            .request(&Request::Action(action))
            .await
            .expect("delete")
        {
            Response::Delete(r) => {
                assert!(!r.ok, "must not delete the last copy: {}", r.detail);
                assert_eq!(r.reject_code.as_deref(), Some("DELETE_ALL"));
                assert!(r.removed_file_ids.is_empty());
            }
            other => panic!("expected Delete, got {other:?}"),
        }
    }
    assert!(dupe.exists(), "the only copy left on disk is untouched");
    h.shutdown.trigger();
}

#[tokio::test]
async fn os_remover_permanently_deletes_a_real_file_and_updates_the_db() {
    let files = tempfile::tempdir().expect("files dir");
    let keep = files.path().join("best.mp4");
    let dupe1 = files.path().join("dupe1.mp4");
    let dupe2 = files.path().join("dupe2.mp4");
    for p in [&keep, &dupe1, &dupe2] {
        std::fs::write(p, b"payload").expect("write file");
    }

    let h = spawn_seeded_with(Arc::new(OsFileRemover), |db| {
        seed_real_group(
            db,
            &[
                (&keep, 1_000_000, true),
                (&dupe1, 400_000, false),
                (&dupe2, 300_000, false),
            ],
        );
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let resp = client
        .request(&Request::Action(Action::DeletePermanent(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    match resp {
        Response::Delete(r) => {
            assert!(r.ok, "real delete succeeded: {}", r.detail);
            assert_eq!(r.removed_file_ids, vec![2]);
        }
        other => panic!("expected Delete, got {other:?}"),
    }
    assert!(!dupe1.exists(), "the file is gone from disk");
    assert!(keep.exists() && dupe2.exists(), "the others are untouched");

    {
        let members = fetch_group_detail(&mut client, 1).await;
        let ids: Vec<i64> = members.iter().map(|m| m.file_id).collect();
        assert_eq!(ids, vec![1, 3], "removed member soft-deleted + un-grouped");
    }
    h.shutdown.trigger();
}

async fn groups_revision(client: &mut InProcessClient) -> u64 {
    match client.request(&Request::Progress).await.expect("progress") {
        Response::Progress(p) => p.groups_revision,
        other => panic!("expected Progress, got {other:?}"),
    }
}

#[tokio::test]
async fn deleting_a_file_bumps_groups_revision() {
    let files = tempfile::tempdir().expect("files dir");
    let keep = files.path().join("best.mp4");
    let dupe1 = files.path().join("dupe1.mp4");
    for p in [&keep, &dupe1] {
        std::fs::write(p, b"payload").expect("write file");
    }

    let h = spawn_seeded_with(Arc::new(OsFileRemover), |db| {
        seed_real_group(db, &[(&keep, 1_000_000, true), (&dupe1, 400_000, false)]);
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let before = groups_revision(&mut client).await;

    let resp = client
        .request(&Request::Action(Action::DeletePermanent(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    match resp {
        Response::Delete(r) => assert!(r.ok, "real delete succeeded: {}", r.detail),
        other => panic!("expected Delete, got {other:?}"),
    }

    let after = groups_revision(&mut client).await;
    assert!(
        after > before,
        "a completed delete must bump groups_revision so the UI can skip a stale-list \
         refresh no-op (before={before}, after={after})",
    );

    h.shutdown.trigger();
}

#[tokio::test]
async fn undo_bumps_groups_revision() {
    let files_dir = tempfile::tempdir().expect("files dir");
    let p1 = real_file(files_dir.path(), "best.mp4");
    let p2 = real_file(files_dir.path(), "dupe1.mp4");
    let remover = Arc::new(RecordingRemover::default());
    let h = spawn_seeded_with(remover, move |db| {
        let f1 = seed_rich(db, &p1, 1_000_000, 0xaa);
        let f2 = seed_rich(db, &p2, 400_000, 0xaa);
        let repo = DuplicateGroupsRepo::new(db.conn());
        let gid = repo.create(DbTrust::Exact, T0).expect("group");
        repo.add_member(gid, f1).expect("f1");
        repo.add_member(gid, f2).expect("f2");
        repo.set_best(gid, Some(f1), T0).expect("best");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    let after_delete = groups_revision(&mut client).await;

    let resp = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo");
    match resp {
        Response::Undo(r) => assert!(r.ok, "undo succeeded: {}", r.detail),
        other => panic!("expected Undo, got {other:?}"),
    }

    let after_undo = groups_revision(&mut client).await;
    assert!(
        after_undo > after_delete,
        "a completed undo must bump groups_revision too (after_delete={after_delete}, \
         after_undo={after_undo})",
    );

    h.shutdown.trigger();
}

#[tokio::test]
async fn os_remover_is_idempotent_when_the_file_already_vanished() {
    let files = tempfile::tempdir().expect("files dir");
    let keep = files.path().join("best.mp4");
    let vanished = files.path().join("gone.mp4");
    std::fs::write(&keep, b"payload").expect("write best");

    let h = spawn_seeded_with(Arc::new(OsFileRemover), |db| {
        seed_real_group(db, &[(&keep, 1_000, true), (&vanished, 500, false)]);
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let resp = client
        .request(&Request::Action(Action::DeletePermanent(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    assert!(
        matches!(&resp, Response::Delete(r) if r.ok && r.removed_file_ids == vec![2]),
        "deleting an already-vanished file is idempotent success, got {resp:?}"
    );

    let stats = client
        .request(&Request::ClusterStats {
            trust: None,
            review: None,
        })
        .await
        .expect("stats");
    assert_eq!(
        stats,
        Response::ClusterStats(dupesift_ipc::ClusterStats {
            cluster_count: 0,
            reclaimable_bytes: 0,
        })
    );
    h.shutdown.trigger();
}

#[cfg(windows)]
#[tokio::test]
async fn os_remover_continues_past_a_locked_file() {
    use std::os::windows::fs::OpenOptionsExt;

    let files = tempfile::tempdir().expect("files dir");
    let keep = files.path().join("best.mp4");
    let deletable = files.path().join("deletable.mp4");
    let locked = files.path().join("locked.mp4");
    for p in [&keep, &deletable, &locked] {
        std::fs::write(p, b"payload").expect("write file");
    }
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&locked)
        .expect("hold exclusive handle");

    let h = spawn_seeded_with(Arc::new(OsFileRemover), |db| {
        seed_real_group(
            db,
            &[
                (&keep, 1_000_000, true),
                (&deletable, 400_000, false),
                (&locked, 300_000, false),
            ],
        );
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let resp = client
        .request(&Request::Action(Action::DeletePermanent(DeleteRequest {
            group_id: 1,
            file_ids: vec![2, 3],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    match resp {
        Response::Delete(r) => {
            assert!(r.ok, "the batch made progress: {}", r.detail);
            assert_eq!(r.removed_file_ids, vec![2], "only the unlocked file went");
            assert!(
                r.detail.contains("1개 실패"),
                "the locked file is reported as a failure: {}",
                r.detail
            );
        }
        other => panic!("expected Delete, got {other:?}"),
    }
    assert!(!deletable.exists(), "the unlocked file is gone");
    assert!(locked.exists(), "the locked file stays on disk");

    {
        let members = fetch_group_detail(&mut client, 1).await;
        let ids: Vec<i64> = members.iter().map(|m| m.file_id).collect();
        assert_eq!(ids, vec![1, 3], "best + locked remain; deletable dropped");
    }

    drop(handle);
    h.shutdown.trigger();
}

#[tokio::test]
async fn toctou_guard_refuses_a_changed_file_and_leaves_it_on_disk() {
    let files = tempfile::tempdir().expect("files dir");
    let keep = files.path().join("best.mp4");
    let dupe = files.path().join("dupe.mp4");
    std::fs::write(&keep, b"payload").expect("write best");
    std::fs::write(&dupe, b"payload").expect("write dupe");

    let h = spawn_seeded_with(Arc::new(OsFileRemover), |db| {
        seed_real_group(db, &[(&keep, 7, true), (&dupe, 7, false)]);
    });

    std::fs::write(&dupe, b"a much larger payload than before").expect("grow dupe");

    let mut client = InProcessClient::new(h.handler.clone());
    let resp = client
        .request(&Request::Action(Action::DeletePermanent(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    match resp {
        Response::Delete(r) => {
            assert!(!r.ok, "a changed-file batch removed nothing: {}", r.detail);
            assert!(r.removed_file_ids.is_empty(), "nothing was removed");
            assert!(
                r.detail
                    .contains(dupesift_daemon::delete::DeleteTargetError::Changed.message()),
                "the changed file is reported, not silently deleted: {}",
                r.detail
            );
        }
        other => panic!("expected Delete, got {other:?}"),
    }
    assert!(dupe.exists(), "the changed file must remain on disk");
    assert!(keep.exists(), "the best copy is untouched");

    {
        let members = fetch_group_detail(&mut client, 1).await;
        let ids: Vec<i64> = members.iter().map(|m| m.file_id).collect();
        assert_eq!(ids, vec![1, 2], "both members survive a refused delete");
    }
    h.shutdown.trigger();
}

#[cfg(windows)]
#[tokio::test]
async fn verbatim_path_is_refused_and_never_ghost_deleted() {
    let files = tempfile::tempdir().expect("files dir");
    let keep = files.path().join("best.mp4");
    std::fs::write(&keep, b"payload").expect("write best");
    let verbatim = std::path::PathBuf::from("//?/C:/never/remote-dupe.mp4");

    let h = spawn_seeded_with(Arc::new(OsFileRemover), |db| {
        seed_real_group(db, &[(&keep, 7, true), (&verbatim, 500, false)]);
    });

    let mut client = InProcessClient::new(h.handler.clone());
    let resp = client
        .request(&Request::Action(Action::DeletePermanent(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    match resp {
        Response::Delete(r) => {
            assert!(
                !r.ok,
                "a refused verbatim batch removed nothing: {}",
                r.detail
            );
            assert!(r.removed_file_ids.is_empty(), "nothing was removed");
            assert!(
                r.detail.contains("지원하지 않는 경로"),
                "the verbatim path is reported as unsupported: {}",
                r.detail
            );
        }
        other => panic!("expected Delete, got {other:?}"),
    }
    assert!(keep.exists(), "the real best copy is untouched");

    {
        let members = fetch_group_detail(&mut client, 1).await;
        let ids: Vec<i64> = members.iter().map(|m| m.file_id).collect();
        assert_eq!(
            ids,
            vec![1, 2],
            "the verbatim member stays grouped, not ghost-deleted"
        );
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn trash_that_hard_deletes_is_reported_as_permanent() {
    let h = spawn_seeded_with(Arc::new(HardDeleteFallbackRemover), |db| {
        let f1 = seed_file(db, "/nas/best.mp4", 0xaa);
        let f2 = seed_file(db, "/nas/dupe.mp4", 0xaa);
        let repo = DuplicateGroupsRepo::new(db.conn());
        let gid = repo.create(DbTrust::Exact, T0).expect("create group");
        repo.add_member(gid, f1).expect("add f1");
        repo.add_member(gid, f2).expect("add f2");
        repo.set_best(gid, Some(f1), T0 + 1).expect("set best");
    });

    let mut client = InProcessClient::new(h.handler.clone());
    let resp = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    match resp {
        Response::Delete(r) => {
            assert!(r.ok, "the delete made progress: {}", r.detail);
            assert_eq!(r.removed_file_ids, vec![2]);
            assert!(
                r.detail.contains("영구 삭제") && r.detail.contains("휴지통 이동 불가"),
                "a trash that hard-deleted is reported as permanent: {}",
                r.detail
            );
            assert_eq!(r.code.as_deref(), Some("DELETE_FILES_COMPLETED"));
            assert_eq!(
                r.params.get("permanently_deleted").map(String::as_str),
                Some("1")
            );
            assert_eq!(
                r.params.get("trash_unavailable").map(String::as_str),
                Some("true")
            );
            assert!(
                !r.detail.contains("휴지통으로 이동했습니다"),
                "must not claim a recoverable trash that did not happen: {}",
                r.detail
            );
        }
        other => panic!("expected Delete, got {other:?}"),
    }
    h.shutdown.trigger();
}

#[tokio::test]
async fn trash_of_an_already_absent_file_is_not_reported_as_permanent_delete() {
    let h = spawn_seeded_with(Arc::new(AlwaysAbsentRemover), |db| {
        let f1 = seed_file(db, "/nas/best.mp4", 0xaa);
        let f2 = seed_file(db, "/nas/dupe.mp4", 0xaa);
        let repo = DuplicateGroupsRepo::new(db.conn());
        let gid = repo.create(DbTrust::Exact, T0).expect("create group");
        repo.add_member(gid, f1).expect("add f1");
        repo.add_member(gid, f2).expect("add f2");
        repo.set_best(gid, Some(f1), T0 + 1).expect("set best");
    });

    let mut client = InProcessClient::new(h.handler.clone());
    let resp = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 1,
            file_ids: vec![2],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    match resp {
        Response::Delete(r) => {
            assert!(r.ok, "the delete made progress: {}", r.detail);
            assert_eq!(r.removed_file_ids, vec![2]);
            assert!(
                !r.detail.contains("영구 삭제"),
                "a file that was already gone must not be reported as a permanent delete: {}",
                r.detail
            );
            assert!(
                !r.detail.contains("휴지통으로 이동했습니다"),
                "an already-absent file was not actually moved to trash either: {}",
                r.detail
            );
            assert!(
                r.detail.contains("이미 존재하지 않"),
                "the detail should honestly say the file was already gone: {}",
                r.detail
            );
        }
        other => panic!("expected Delete, got {other:?}"),
    }
    h.shutdown.trigger();
}

fn seed_partial_edge(db: &Database, gid: i64, a: FileId, b: FileId, intro_outro: bool) {
    SimilarityEdgesRepo::new(db.conn())
        .insert(&SimilarityEdge {
            group_id: gid,
            file_a: a,
            file_b: b,
            score_x1000: 700,
            partial_span: None,
            intro_outro,
        })
        .expect("insert edge");
}

#[tokio::test]
async fn list_groups_and_clusters_flag_possible_group_when_every_edge_is_tagged() {
    let h = spawn_seeded(|db| {
        let repo = DuplicateGroupsRepo::new(db.conn());
        let f1 = seed_rich(db, "/lib/tagged-a.mp4", 5_000, 0x41);
        let f2 = seed_rich(db, "/lib/tagged-b.mp4", 900, 0x42);
        let gid = repo.create(DbTrust::Possible, T0).expect("create group");
        repo.add_member(gid, f1).expect("add f1");
        repo.add_member(gid, f2).expect("add f2");
        seed_partial_edge(db, gid, f1, f2, true);
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let clusters_resp = client
        .request(&Request::ClusterSummaries {
            trust: None,
            limit: 10,
            offset: 0,
            review: None,
        })
        .await
        .expect("list clusters");
    match clusters_resp {
        Response::ClusterSummaries(clusters) => {
            assert_eq!(clusters.len(), 1);
            assert!(
                clusters[0].intro_outro,
                "POSSIBLE cluster mirrors its one group"
            );
        }
        other => panic!("expected ClusterSummaries, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn list_groups_and_clusters_do_not_flag_a_partially_tagged_group() {
    let h = spawn_seeded(|db| {
        let repo = DuplicateGroupsRepo::new(db.conn());
        let f1 = seed_rich(db, "/lib/mixed-a.mp4", 5_000, 0x51);
        let f2 = seed_rich(db, "/lib/mixed-b.mp4", 900, 0x52);
        let f3 = seed_rich(db, "/lib/mixed-c.mp4", 800, 0x53);
        let gid = repo.create(DbTrust::Possible, T0).expect("create group");
        repo.add_member(gid, f1).expect("add f1");
        repo.add_member(gid, f2).expect("add f2");
        repo.add_member(gid, f3).expect("add f3");
        seed_partial_edge(db, gid, f1, f2, true);
        seed_partial_edge(db, gid, f1, f3, false);
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let clusters_resp = client
        .request(&Request::ClusterSummaries {
            trust: None,
            limit: 10,
            offset: 0,
            review: None,
        })
        .await
        .expect("list clusters");
    match clusters_resp {
        Response::ClusterSummaries(clusters) => {
            assert_eq!(clusters.len(), 1);
            assert!(!clusters[0].intro_outro);
        }
        other => panic!("expected ClusterSummaries, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn list_groups_and_clusters_never_flag_a_non_partial_group() {
    let h = spawn_seeded(|db| {
        let repo = DuplicateGroupsRepo::new(db.conn());
        let f1 = seed_rich(db, "/lib/exact-a.mp4", 1_000_000, 0x61);
        let f2 = seed_rich(db, "/lib/exact-b.mp4", 1_000_000, 0x61);
        let gid = repo.create(DbTrust::Exact, T0).expect("create group");
        repo.add_member(gid, f1).expect("add f1");
        repo.add_member(gid, f2).expect("add f2");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let clusters_resp = client
        .request(&Request::ClusterSummaries {
            trust: None,
            limit: 10,
            offset: 0,
            review: None,
        })
        .await
        .expect("list clusters");
    match clusters_resp {
        Response::ClusterSummaries(clusters) => {
            assert_eq!(clusters.len(), 1);
            assert!(!clusters[0].intro_outro);
        }
        other => panic!("expected ClusterSummaries, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn list_groups_and_clusters_do_not_flag_a_possible_group_with_no_edges() {
    let h = spawn_seeded(|db| {
        let repo = DuplicateGroupsRepo::new(db.conn());
        let f1 = seed_rich(db, "/lib/noedge-a.mp4", 5_000, 0x71);
        let f2 = seed_rich(db, "/lib/noedge-b.mp4", 900, 0x72);
        let gid = repo.create(DbTrust::Possible, T0).expect("create group");
        repo.add_member(gid, f1).expect("add f1");
        repo.add_member(gid, f2).expect("add f2");
    });
    let mut client = InProcessClient::new(h.handler.clone());

    let clusters_resp = client
        .request(&Request::ClusterSummaries {
            trust: None,
            limit: 10,
            offset: 0,
            review: None,
        })
        .await
        .expect("list clusters");
    match clusters_resp {
        Response::ClusterSummaries(clusters) => {
            assert_eq!(clusters.len(), 1);
            assert!(!clusters[0].intro_outro);
        }
        other => panic!("expected ClusterSummaries, got {other:?}"),
    }

    h.shutdown.trigger();
}

#[tokio::test]
async fn server_i18n_codes_are_populated_for_delete_undo_and_actions() {
    let h = spawn_bridge();
    let mut client = InProcessClient::new(h.handler.clone());

    // 1. UndoLastDelete on empty history -> UNDO_NO_HISTORY
    let undo = client
        .request(&Request::Action(Action::UndoLastDelete {
            expected_batch_id: None,
        }))
        .await
        .expect("undo");
    match undo {
        Response::Undo(r) => {
            assert!(!r.ok);
            assert_eq!(r.code.as_deref(), Some("UNDO_NO_HISTORY"));
        }
        other => panic!("expected Undo, got {other:?}"),
    }

    // 2. MoveToTrash with unknown member -> UNKNOWN_MEMBER
    let delete = client
        .request(&Request::Action(Action::MoveToTrash(DeleteRequest {
            group_id: 9999,
            file_ids: vec![1],
            confirm_best: false,
        })))
        .await
        .expect("delete");
    match delete {
        Response::Delete(r) => {
            assert!(!r.ok);
            assert_eq!(r.code.as_deref(), Some("UNKNOWN_MEMBER"));
            assert_eq!(r.reject_code.as_deref(), Some("UNKNOWN_MEMBER"));
        }
        other => panic!("expected Delete, got {other:?}"),
    }

    h.shutdown.trigger();
}

/// Seeds one active file under an existing empty directory and records the hold.
fn spawn_missing_hold(empty_dir: &Path) -> (Harness, String) {
    let dir = NormalizedPath::new(empty_dir);
    let key = dir.compare_key();
    let file = format!("{}/gone.mp4", dir.as_str());
    let h = spawn_seeded(move |db| {
        seed_file(db, &file, 0x51);
        MissingHoldsRepo::new(db.conn())
            .observe(&dir, &dir, T0)
            .expect("observe hold");
    });
    (h, key)
}

async fn list_holds(client: &mut InProcessClient) -> Vec<dupesift_ipc::MissingHold> {
    match client
        .request(&Request::ListMissingHolds)
        .await
        .expect("list")
    {
        Response::MissingHolds(rows) => rows,
        other => panic!("expected MissingHolds, got {other:?}"),
    }
}

async fn resolve_hold(
    client: &mut InProcessClient,
    dir_key: &str,
    revision: i64,
    action: MissingHoldAction,
) -> ActionResult {
    let request = Request::Action(Action::ResolveMissingHold {
        dir_key: dir_key.to_owned(),
        revision,
        action,
    });
    match client.request(&request).await.expect("resolve") {
        Response::Action(result) => result,
        other => panic!("expected Action, got {other:?}"),
    }
}

fn remove_tasks(h: &Harness) -> i64 {
    let db = dupesift_db::open_file(&h.dir.path().join("dupesift.db")).expect("reopen db");
    db.conn()
        .query_row(
            "SELECT COUNT(*) FROM task_queue WHERE path LIKE '%gone.mp4'",
            [],
            |row| row.get(0),
        )
        .expect("count tasks")
}

#[tokio::test]
async fn missing_hold_keep_hides_it_and_stale_revision_changes_nothing() {
    let empty = tempfile::tempdir().expect("empty dir");
    let (h, key) = spawn_missing_hold(empty.path());
    let mut client = InProcessClient::new(h.handler.clone());

    let holds = list_holds(&mut client).await;
    assert_eq!(holds.len(), 1);
    assert_eq!(holds[0].file_count, 1);
    match client.request(&Request::Progress).await.expect("progress") {
        Response::Progress(snapshot) => assert_eq!(snapshot.missing_holds, 1),
        other => panic!("expected Progress, got {other:?}"),
    }

    let stale = resolve_hold(
        &mut client,
        &key,
        holds[0].revision + 1,
        MissingHoldAction::Keep,
    )
    .await;
    assert!(!stale.accepted);
    assert_eq!(stale.code.as_deref(), Some("MISSING_HOLD_STALE"));
    assert_eq!(list_holds(&mut client).await.len(), 1);

    let kept = resolve_hold(
        &mut client,
        &key,
        holds[0].revision,
        MissingHoldAction::Keep,
    )
    .await;
    assert!(kept.accepted, "{kept:?}");
    assert!(list_holds(&mut client).await.is_empty());
    assert_eq!(remove_tasks(&h), 0, "keep must not remove files");
    h.shutdown.trigger();
}

#[tokio::test]
async fn missing_hold_confirm_enqueues_removal_of_exactly_the_held_files() {
    let empty = tempfile::tempdir().expect("empty dir");
    let (h, key) = spawn_missing_hold(empty.path());
    let mut client = InProcessClient::new(h.handler.clone());
    let revision = list_holds(&mut client).await[0].revision;

    let confirmed = resolve_hold(
        &mut client,
        &key,
        revision,
        MissingHoldAction::ConfirmRemoved,
    )
    .await;
    assert!(confirmed.accepted, "{confirmed:?}");
    assert_eq!(confirmed.params.get("files").map(String::as_str), Some("1"));
    assert_eq!(remove_tasks(&h), 1);
    assert!(list_holds(&mut client).await.is_empty());
    h.shutdown.trigger();
}

#[tokio::test]
async fn missing_hold_refilled_directory_is_stale() {
    let empty = tempfile::tempdir().expect("empty dir");
    let (h, key) = spawn_missing_hold(empty.path());
    let mut client = InProcessClient::new(h.handler.clone());
    let revision = list_holds(&mut client).await[0].revision;
    std::fs::write(empty.path().join("back.mp4"), b"x").expect("refill");

    let stale = resolve_hold(
        &mut client,
        &key,
        revision,
        MissingHoldAction::ConfirmRemoved,
    )
    .await;
    assert_eq!(stale.code.as_deref(), Some("MISSING_HOLD_STALE"));
    assert_eq!(remove_tasks(&h), 0);
    assert_eq!(list_holds(&mut client).await.len(), 1);
    h.shutdown.trigger();
}
