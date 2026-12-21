#![allow(dead_code)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use dupesift_core::{Error, Result};
use dupesift_daemon::{ChangeKind, ChangeTask, DaemonConfig, ShutdownToken, TaskHandler};
use dupesift_db::Database;
use dupesift_db::repo::{NewTask, Task, TaskQueueRepo, TaskState};
use dupesift_parser::fallback::FfmpegBinaries;

pub const FAKE_NOW: i64 = 1_700_000_000;

pub const KIND: &str = "scan";

pub fn pending_partial_paths(db: &Database) -> Vec<String> {
    let mut paths: Vec<String> = TaskQueueRepo::new(db.conn())
        .list_by_state(TaskState::Pending)
        .expect("list pending")
        .iter()
        .filter_map(|t| ChangeTask::from_payload(t.payload.as_ref()?).ok())
        .filter(|c| c.change == ChangeKind::PartialFingerprint)
        .map(|c| c.path.as_str().to_owned())
        .collect();
    paths.sort();
    paths
}

pub fn mark_all_pending_partial_done(db: &Database, when: i64) -> usize {
    let repo = TaskQueueRepo::new(db.conn());
    let tasks = repo
        .list_by_state(TaskState::Pending)
        .expect("list pending");
    let mut marked = 0;
    for t in tasks {
        let Some(payload) = t.payload.as_ref() else {
            continue;
        };
        let Ok(change) = ChangeTask::from_payload(payload) else {
            continue;
        };
        if change.change == ChangeKind::PartialFingerprint {
            repo.mark_done(t.id, when).expect("mark done");
            marked += 1;
        }
    }
    marked
}

/// 조건을 기다리는 테스트가 영원히 멈추지 않게 하는 안전 한도. 순서를 맞추는 데 쓰지 않는다.
pub const CONDITION_DEADLINE: Duration = Duration::from_secs(30);

/// 조건이 참이 될 때까지 5ms마다 다시 본다. 경과 시간 대신 상태로 순서를 맞추기 위한 도구이며,
/// 한도 안에 조건에 도달했는지 돌려준다.
pub fn wait_until(deadline: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let start = std::time::Instant::now();
    loop {
        if cond() {
            return true;
        }
        if start.elapsed() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Stops a background worker when the test ends, including by a failed assertion: without it a
/// panicking test leaves the worker running against a database whose temp folder is being removed.
pub struct ShutdownOnDrop(pub ShutdownToken);

impl Drop for ShutdownOnDrop {
    fn drop(&mut self) {
        self.0.trigger();
    }
}

#[must_use]
pub fn config() -> DaemonConfig {
    DaemonConfig {
        kind: KIND.to_owned(),
        poll_interval: Duration::from_millis(5),
        ..DaemonConfig::default()
    }
}

#[must_use]
pub fn config_with_control(
    control: std::sync::Arc<dupesift_daemon::ThrottleControl>,
) -> DaemonConfig {
    DaemonConfig {
        kind: KIND.to_owned(),
        poll_interval: Duration::from_millis(5),
        throttle_control: control,
        ..DaemonConfig::default()
    }
}

pub fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

pub fn source_seq(seed: u64, n: usize) -> dupesift_fingerprint::tier2::Tier2Fingerprint {
    let mut state = seed;
    let scenes = (0..n)
        .map(|i| dupesift_fingerprint::tier2::SceneHash {
            timestamp_ms: i as u64 * 1000,
            phash: splitmix64(&mut state) | 1,
        })
        .collect();
    dupesift_fingerprint::tier2::Tier2Fingerprint { scenes }
}

pub fn seed_indexed_file(db: &Database, path: &str, hash_byte: u8) -> dupesift_core::types::FileId {
    use dupesift_core::types::{Blake3Hash, Codec, HASH_LEN, NormalizedPath};
    use dupesift_db::repo::{FilesRepo, Fingerprint, FingerprintsRepo, NewFile};
    use dupesift_fingerprint::format::{self, FORMAT_VERSION};
    use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};

    let hash = Blake3Hash::from_bytes([hash_byte; HASH_LEN]);
    let id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(path),
            size_bytes: 4096,
            mtime_ns: 1_700_000_000_000_000_000,
            content_hash: Some(hash),
            codec: Some(Codec::H264),
            first_seen_at: FAKE_NOW,
            last_seen_at: FAKE_NOW,
            ..Default::default()
        })
        .expect("insert file");
    let t1 = Tier1Fingerprint {
        duration_ms: 10_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash: 1,
    };
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id: id,
            tier1_global: format::encode_tier1(&t1).expect("encode tier1"),
            tier2_temporal: Some(vec![0u8; 8]),
            format_version: u32::from(FORMAT_VERSION),
            created_at: FAKE_NOW,
        })
        .expect("upsert fingerprint");
    id
}

pub fn enqueue_scan(db: &Database, n: usize) -> Vec<i64> {
    let repo = TaskQueueRepo::new(db.conn());
    (0..n)
        .map(|_| {
            repo.enqueue(&NewTask {
                kind: KIND.to_owned(),
                priority: 0,
                payload: None,
                enqueued_at: FAKE_NOW,
                size_bytes: 0,
            })
            .expect("enqueue")
        })
        .collect()
}

pub struct RecordingHandler {
    pub seen: Vec<i64>,
    stop_after: usize,
    token: ShutdownToken,
    fail_ids: Vec<i64>,
}

impl RecordingHandler {
    #[must_use]
    pub fn new(token: ShutdownToken) -> Self {
        Self {
            seen: Vec::new(),
            stop_after: usize::MAX,
            token,
            fail_ids: Vec::new(),
        }
    }

    #[must_use]
    pub fn stop_after(mut self, n: usize) -> Self {
        self.stop_after = n;
        self
    }

    #[must_use]
    pub fn failing(mut self, ids: Vec<i64>) -> Self {
        self.fail_ids = ids;
        self
    }
}

impl TaskHandler for RecordingHandler {
    fn handle(&mut self, task: &Task) -> Result<()> {
        self.seen.push(task.id);
        if self.seen.len() >= self.stop_after {
            self.token.trigger();
        }
        if self.fail_ids.contains(&task.id) {
            return Err(Error::Decode(format!(
                "synthetic failure for task {}",
                task.id
            )));
        }
        Ok(())
    }
}

pub fn resolve_ffmpeg() -> Option<FfmpegBinaries> {
    if let Ok(bins) = FfmpegBinaries::resolve() {
        return Some(bins);
    }
    // 지정한 도구가 잘못됐을 때 다른 번들로 검증 대상을 바꾸지 않는다.
    let explicit = std::env::var_os("DUPESIFT_FFMPEG_DIR").is_some();
    assert!(
        !explicit,
        "explicit FFmpeg test override could not be resolved"
    );
    // The pinned bundle for this platform (CI fetches vendor/ffmpeg/linux-x86_64 on Linux).
    let platform = if cfg!(windows) {
        "windows-x86_64"
    } else {
        "linux-x86_64"
    };
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let candidates = [
        manifest_dir.join("../../vendor/ffmpeg").join(platform),
        manifest_dir.join("../vendor/ffmpeg").join(platform),
        manifest_dir.join("vendor/ffmpeg").join(platform),
        Path::new("vendor/ffmpeg").join(platform),
    ];
    for candidate in candidates {
        let bins = FfmpegBinaries::from_dir(&candidate);
        if bins.ffmpeg().is_file() && bins.ffprobe().is_file() {
            return Some(bins);
        }
    }
    // 실행기의 FFmpeg 필수 단계는 SKIP을 통과로 남기지 않는다.
    assert!(
        std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none(),
        "DUPESIFT_REQUIRE_FFMPEG is set but ffmpeg was not found"
    );
    None
}

/// FFmpeg for `encode_clip`, which needs libx264. The pinned LGPL bundle (what `resolve()` returns
/// under the test runner) has none, so this looks only at the generation-only FFmpeg:
/// `DUPESIFT_GEN_FFMPEG_DIR`, else `data/eval/ffmpeg`.
pub fn resolve_synth_ffmpeg() -> Option<FfmpegBinaries> {
    let bins = if let Some(dir) = std::env::var_os("DUPESIFT_GEN_FFMPEG_DIR") {
        let bins = FfmpegBinaries::from_dir(Path::new(&dir));
        assert!(
            bins.ffmpeg().is_file(),
            "explicit synthesis FFmpeg is missing"
        );
        Some(bins)
    } else {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/eval/ffmpeg");
        let bins = FfmpegBinaries::from_dir(&dir);
        (bins.ffmpeg().is_file() && bins.ffprobe().is_file()).then_some(bins)
    };
    assert!(
        bins.is_some() || std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none(),
        "DUPESIFT_REQUIRE_FFMPEG is set but synthesis FFmpeg is unavailable"
    );
    bins
}

/// 대기/실행 중인 **태스크** 수. 파일 수를 세는 쪽과 구분된다.
pub fn pending_count(db: &dupesift_db::Database) -> usize {
    TaskQueueRepo::new(db.conn())
        .list_by_state(TaskState::Pending)
        .expect("list pending")
        .len()
}

pub fn running_count(db: &dupesift_db::Database) -> usize {
    TaskQueueRepo::new(db.conn())
        .list_by_state(TaskState::Running)
        .expect("list running")
        .len()
}

/// `testsrc` 합성 클립을 인코딩한다. 프레임레이트와 GOP 길이를 함께 맞춘다.
///
/// libx264를 요구하는 on-demand 테스트 전용이다. 호출하는 테스트는 모두
/// `#[ignore]`로 게이트돼 있고, 필요한 ffmpeg 조건을 각자 메시지에 밝힌다.
pub fn encode_clip(
    ffmpeg: &Path,
    out: &Path,
    duration_secs: u32,
    width: u32,
    height: u32,
    fps: u32,
) {
    let lavfi = format!("testsrc=duration={duration_secs}:size={width}x{height}:rate={fps}");
    let gop = fps.to_string();
    let status = Command::new(ffmpeg)
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &lavfi,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-g",
            &gop,
            "-an",
        ])
        .arg(out)
        .status()
        .expect("spawn ffmpeg");
    assert!(
        status.success(),
        "ffmpeg encode failed ({status}) for {}",
        out.display()
    );
    assert!(out.exists(), "encoded clip missing: {}", out.display());
}

/// Calls the request bridge in process, the way `dupesift-server` does. The handler blocks, so it
/// runs on the blocking pool like the server's dispatch.
pub struct InProcessClient(std::sync::Arc<dupesift_daemon::DaemonRequestHandler>);

impl InProcessClient {
    pub fn new(handler: std::sync::Arc<dupesift_daemon::DaemonRequestHandler>) -> Self {
        Self(handler)
    }

    pub async fn request(
        &mut self,
        request: &dupesift_ipc::Request,
    ) -> Result<dupesift_ipc::Response> {
        use dupesift_ipc::RequestHandler;
        let handler = std::sync::Arc::clone(&self.0);
        let request = request.clone();
        tokio::task::spawn_blocking(move || handler.handle(request).0)
            .await
            .map_err(|e| Error::Database(format!("bridge task failed: {e}")))
    }
}
