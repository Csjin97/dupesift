use crate::common;
use common::resolve_ffmpeg;
use std::path::Path;
use std::sync::Arc;

use dupesift_core::types::{Blake3Hash, NormalizedPath};
use dupesift_daemon::thumbnails::{ThumbnailFrame, ThumbnailProvider, ThumbnailPurpose};
use dupesift_daemon::{
    ChangeKind, ChangeTask, Daemon, DaemonConfig, IndexingHandler, enqueue_changes,
};
use dupesift_db::repo::FilesRepo;
use dupesift_synth::render_source;
use dupesift_thumb::ThumbnailCache;
use tempfile::tempdir;

const NOW: i64 = 1_700_000_000;

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Keep the real decode, cache-only replay, revision and ETag lifecycle in one fixture."
)]
fn null_duration_representative_uses_probe_policy_and_stable_cache_etag() {
    use dupesift_daemon::{DaemonRequestHandler, ShutdownToken, ThumbnailBinaryOutcome};
    use dupesift_db::repo::NewFile;
    // Same skip as the other FFmpeg tests here; the runner sets DUPESIFT_REQUIRE_FFMPEG so a
    // missing bundle fails there instead of skipping.
    let Some(bins) = resolve_ffmpeg() else {
        eprintln!(
            "[SKIPPED] null_duration_representative_uses_probe_policy_and_stable_cache_etag: ffmpeg binary NOT found"
        );
        return;
    };
    let dir = tempdir().unwrap();
    let clip = render_source(
        &bins,
        dir.path(),
        "representative",
        "testsrc2",
        6000,
        160,
        90,
        29,
        6,
    )
    .unwrap();
    let metadata = std::fs::metadata(&clip).unwrap();
    let hash = Blake3Hash::from_bytes([48; 32]);
    let db = dupesift_db::open_in_memory().unwrap();
    let id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(&clip),
            size_bytes: i64::try_from(metadata.len()).unwrap(),
            mtime_ns: dupesift_core::metadata_mtime_nanos(&metadata).unwrap(),
            content_hash: Some(hash),
            duration: None,
            ..NewFile::default()
        })
        .unwrap();
    let frame = dupesift_parser::fallback::decode_thumb_frame_at_cancel(
        &bins,
        &clip,
        600,
        160,
        90,
        false,
        dupesift_parser::cancel::Cancel::default(),
    )
    .unwrap();
    let expected = dupesift_thumb::encode_thumbnail(
        dupesift_thumb::GrayView {
            width: frame.width,
            height: frame.height,
            pixels: &frame.pixels,
        },
        dupesift_thumb::ThumbnailOptions::default(),
    )
    .unwrap();
    let cache = dir.path().join("thumbs");
    let db = Arc::new(std::sync::Mutex::new(db));
    let revision = dupesift_daemon::thumbnails::thumbnail_revision(
        &hash,
        ThumbnailFrame::for_request(None, 0),
    );
    let handler = DaemonRequestHandler::new(
        Arc::clone(&db),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(dupesift_daemon::delete::OsFileRemover),
    )
    .with_thumbnails(Arc::new(ThumbnailProvider::new(cache.clone(), Some(bins))));
    let ThumbnailBinaryOutcome::Ok { bytes, etag } = handler
        .thumbnail_binary_cancellable(id.0, None, Some(&revision), None, None)
        .unwrap()
    else {
        panic!("expected a representative decoded using the NULL-duration probe");
    };
    assert_eq!(
        bytes, expected,
        "a six-second video must use 600ms, never an unknown-duration 0ms fallback"
    );
    db.lock()
        .unwrap()
        .conn()
        .execute("UPDATE files SET duration_ms = 6000 WHERE id = ?1", [id.0])
        .unwrap();
    let cache_only = DaemonRequestHandler::new(
        db,
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(dupesift_daemon::delete::OsFileRemover),
    )
    .with_thumbnails(Arc::new(ThumbnailProvider::new(cache, None)));
    let ThumbnailBinaryOutcome::Ok {
        bytes: again,
        etag: again_tag,
    } = cache_only
        .thumbnail_binary_cancellable(id.0, None, Some(&revision), None, None)
        .unwrap()
    else {
        panic!("a representative cache hit must not need a metadata probe or decoder");
    };
    assert_eq!(again, bytes);
    assert_eq!(again_tag, etag);
    assert!(matches!(
        handler
            .thumbnail_binary_cancellable(id.0, Some(3000), None, None, None)
            .unwrap(),
        ThumbnailBinaryOutcome::Ok { .. }
    ));
    assert!(
        matches!(
            cache_only
                .thumbnail_binary_cancellable(id.0, Some(3000), None, None, None)
                .unwrap(),
            ThumbnailBinaryOutcome::Ok { .. }
        ),
        "the stale-revision check must reject an otherwise warm eligible evidence image"
    );
    assert!(matches!(
        cache_only
            .thumbnail_binary_cancellable(id.0, None, Some(&revision), Some(&etag), None)
            .unwrap(),
        ThumbnailBinaryOutcome::NotModified
    ));
    assert!(matches!(
        cache_only
            .thumbnail_binary_cancellable(id.0, Some(3000), Some("stale-evidence"), None, None)
            .unwrap(),
        ThumbnailBinaryOutcome::NotFound
    ));
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Keep the zero-duration fixture, its probe preconditions and the served image together."
)]
fn zero_duration_representative_uses_the_ffprobe_fallback_duration() {
    use dupesift_daemon::{DaemonRequestHandler, ShutdownToken, ThumbnailBinaryOutcome};
    use dupesift_db::repo::NewFile;
    use dupesift_parser::cancel::Cancel;
    let Some(bins) = resolve_ffmpeg() else {
        eprintln!(
            "[SKIPPED] zero_duration_representative_uses_the_ffprobe_fallback_duration: ffmpeg binary NOT found"
        );
        return;
    };
    let dir = tempdir().unwrap();
    let clip = render_source(
        &bins,
        dir.path(),
        "zero-duration",
        "testsrc2",
        6000,
        160,
        90,
        29,
        6,
    )
    .unwrap();
    // An empty-moov fragmented MP4 carries a zero track duration in its header.
    let fragmented = dir.path().join("fragmented.mp4");
    let remux = std::process::Command::new(bins.ffmpeg())
        .args(["-v", "error", "-hide_banner", "-nostdin", "-y", "-i"])
        .arg(&clip)
        .args(["-c", "copy", "-movflags", "frag_keyframe+empty_moov"])
        .arg(&fragmented)
        .status()
        .unwrap();
    assert!(remux.success());
    let native = dupesift_parser::probe(&fragmented).unwrap();
    assert_eq!(
        native
            .duration
            .map_or(0, dupesift_core::types::VideoDuration::as_millis),
        0,
        "precondition: the native probe reports a zero duration"
    );
    let probed =
        dupesift_parser::decode::probe_for_decode(&bins, &fragmented, Cancel::default()).unwrap();
    let duration_ms = probed
        .duration
        .map_or(0, dupesift_core::types::VideoDuration::as_millis);
    assert!(
        (5900..=6100).contains(&duration_ms),
        "the representative probe falls back to ffprobe: {duration_ms}ms"
    );
    let representative_ms = (duration_ms / 10).min(5000);
    let frame = dupesift_parser::fallback::decode_thumb_frame_at_cancel(
        &bins,
        &fragmented,
        representative_ms,
        160,
        90,
        false,
        Cancel::default(),
    )
    .unwrap();
    let expected = dupesift_thumb::encode_thumbnail(
        dupesift_thumb::GrayView {
            width: frame.width,
            height: frame.height,
            pixels: &frame.pixels,
        },
        dupesift_thumb::ThumbnailOptions::default(),
    )
    .unwrap();

    let metadata = std::fs::metadata(&fragmented).unwrap();
    let hash = Blake3Hash::from_bytes([49; 32]);
    let db = dupesift_db::open_in_memory().unwrap();
    let id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(&fragmented),
            size_bytes: i64::try_from(metadata.len()).unwrap(),
            mtime_ns: dupesift_core::metadata_mtime_nanos(&metadata).unwrap(),
            content_hash: Some(hash),
            duration: None,
            ..NewFile::default()
        })
        .unwrap();
    let revision = dupesift_daemon::thumbnails::thumbnail_revision(
        &hash,
        ThumbnailFrame::for_request(None, 0),
    );
    let handler = DaemonRequestHandler::new(
        Arc::new(std::sync::Mutex::new(db)),
        ShutdownToken::new(),
        "scan".to_owned(),
        Arc::new(dupesift_daemon::delete::OsFileRemover),
    )
    .with_thumbnails(Arc::new(ThumbnailProvider::new(
        dir.path().join("thumbs"),
        Some(bins),
    )));
    let ThumbnailBinaryOutcome::Ok { bytes, .. } = handler
        .thumbnail_binary_cancellable(id.0, None, Some(&revision), None, None)
        .unwrap()
    else {
        panic!("a zero-duration header must not block the representative");
    };
    assert_eq!(
        bytes, expected,
        "the representative uses the ffprobe duration ({representative_ms}ms), never 0ms"
    );
}

#[test]
fn evidence_thumbnail_is_the_canonical_sparse_sample_and_cache_hit_is_identical() {
    let Some(bins) = resolve_ffmpeg() else {
        eprintln!(
            "[SKIPPED] evidence_thumbnail_is_the_canonical_sparse_sample_and_cache_hit_is_identical: ffmpeg binary NOT found"
        );
        return;
    };
    let dir = tempdir().unwrap();
    let clip = render_source(
        &bins,
        dir.path(),
        "canonical",
        "testsrc2",
        8000,
        160,
        90,
        29,
        6,
    )
    .unwrap();
    let mut expected = None;
    dupesift_parser::decode::probe_and_decode_sparse_budgets_streaming_planned_with_hwaccel(
        &bins,
        &clip,
        dupesift_daemon::indexing::DEFAULT_FALLBACK_DECODE_BUDGET,
        &dupesift_parser::fallback::DecodeConcurrency::new(1),
        dupesift_parser::cancel::Cancel::default(),
        false,
        |frame, _| {
            if frame.timestamp_ms == 3000 {
                expected = Some(
                    dupesift_thumb::encode_thumbnail(
                        dupesift_thumb::GrayView {
                            width: frame.width,
                            height: frame.height,
                            pixels: &frame.pixels,
                        },
                        dupesift_thumb::ThumbnailOptions::default(),
                    )
                    .unwrap(),
                );
            }
            Ok(())
        },
    )
    .unwrap();
    let cache = dir.path().join("thumbs");
    let provider = ThumbnailProvider::new(cache.clone(), Some(bins));
    let key = Blake3Hash::from_bytes([47; 32]);
    let frame = ThumbnailFrame::for_request(Some(3000), 0);
    let started = std::time::Instant::now();
    let cold = provider
        .image_bytes_cancellable(&clip, &key, frame, None)
        .unwrap();
    let cold_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(
        Some(&cold),
        expected.as_ref(),
        "must reproduce the sample's JPEG bytes, not keyframe seek output"
    );
    let started = std::time::Instant::now();
    assert_eq!(
        provider
            .image_bytes_cancellable(&clip, &key, frame, None)
            .unwrap(),
        cold
    );
    let hit_ms = started.elapsed().as_secs_f64() * 1000.0;
    let second = ThumbnailFrame::for_request(Some(5000), 0);
    let other = provider
        .image_bytes_cancellable(&clip, &key, second, None)
        .unwrap();
    assert_ne!(cold, other);
    let bytes: u64 = std::fs::read_dir(cache)
        .unwrap()
        .map(|entry| entry.unwrap().metadata().unwrap().len())
        .sum();
    eprintln!(
        "[MEASURED] two evidence timestamps: cold_3000_ms={cold_ms:.3}, hit_3000_ms={hit_ms:.3}, cache_bytes={bytes}"
    );
    assert!(
        provider
            .image_bytes_cancellable(
                &clip,
                &key,
                ThumbnailFrame::for_request(Some(100_000), 0),
                None
            )
            .is_none(),
        "unavailable evidence must not fall back to a representative"
    );
}

fn repo_tempdir(prefix: &str) -> tempfile::TempDir {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .join("test-results")
        .join("_tmp");
    std::fs::create_dir_all(&root).expect("create test-results/_tmp");
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(&root)
        .expect("create tempdir in test-results/_tmp")
}

fn timed_evidence_request(
    bins: &dupesift_parser::fallback::FfmpegBinaries,
    cache_dir: &Path,
    path: &Path,
    key_byte: u8,
    timestamp_ms: u64,
) -> (Vec<u8>, f64) {
    let provider = ThumbnailProvider::new(cache_dir.to_owned(), Some(bins.clone()));
    let started = std::time::Instant::now();
    let bytes = provider
        .image_bytes_cancellable(
            path,
            &Blake3Hash::from_bytes([key_byte; 32]),
            ThumbnailFrame::for_request(Some(timestamp_ms), 12_000),
            None,
        )
        .expect("cache-miss evidence request");
    (bytes, started.elapsed().as_secs_f64() * 1000.0)
}

fn timed_canonical_replay_jpeg(
    bins: &dupesift_parser::fallback::FfmpegBinaries,
    path: &Path,
    timestamp_ms: u64,
) -> (Vec<u8>, f64) {
    let started = std::time::Instant::now();
    let metadata = dupesift_parser::decode::probe_for_decode(
        bins,
        path,
        dupesift_parser::cancel::Cancel::default(),
    )
    .expect("probe replay input");
    let mut captured = None;
    let result = dupesift_parser::decode::decode_sparse_budgets_streaming_preprobed_with_hwaccel(
        bins,
        path,
        &metadata,
        dupesift_daemon::indexing::DEFAULT_FALLBACK_DECODE_BUDGET,
        &dupesift_parser::fallback::DecodeConcurrency::new(1),
        dupesift_parser::cancel::Cancel::default(),
        false,
        |frame| {
            if frame.timestamp_ms == timestamp_ms {
                captured = Some(frame.clone());
                return Err(dupesift_core::Error::Cancelled);
            }
            Ok(())
        },
    );
    let frame = captured.unwrap_or_else(|| {
        panic!("canonical replay missed t={timestamp_ms}ms: {result:?}");
    });
    let bytes = dupesift_thumb::encode_thumbnail(
        dupesift_thumb::GrayView {
            width: frame.width,
            height: frame.height,
            pixels: &frame.pixels,
        },
        dupesift_thumb::ThumbnailOptions::default(),
    )
    .expect("encode replay JPEG");
    (bytes, started.elapsed().as_secs_f64() * 1000.0)
}

fn rotation_copy(
    bins: &dupesift_parser::fallback::FfmpegBinaries,
    source: &Path,
    output: &Path,
    degrees: i16,
) {
    let deg = degrees.to_string();
    let result = std::process::Command::new(bins.ffmpeg())
        .args([
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-display_rotation",
            &deg,
            "-i",
        ])
        .arg(source)
        .args(["-c", "copy"])
        .arg(output)
        .output()
        .expect("attach display rotation");
    assert!(
        result.status.success(),
        "rotation remux failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn evidence_cache_miss_measures_replay_and_seek_wall_with_cancel_retry() {
    const NAME: &str = "evidence_cache_miss_measures_replay_and_seek_wall_with_cancel_retry";
    let Some(bins) = common::resolve_ffmpeg() else {
        eprintln!("[SKIPPED] {NAME}: ffmpeg binary NOT found");
        return;
    };
    let dir = repo_tempdir("daemon-evidence-perf-");
    let plain = render_source(
        &bins,
        dir.path(),
        "evidence-perf-plain",
        "testsrc2",
        12_000,
        160,
        90,
        10,
        100,
    )
    .unwrap();
    let rotated_90 = dir.path().join("source.evidence-perf-rotated-90.mp4");
    rotation_copy(&bins, &plain, &rotated_90, 90);
    let rotated_270 = dir.path().join("source.evidence-perf-rotated-270.mp4");
    rotation_copy(&bins, &plain, &rotated_270, 270);

    for (label, path, key_byte) in [
        ("plain", plain.as_path(), 71),
        ("rotation90", rotated_90.as_path(), 72),
        ("rotation270", rotated_270.as_path(), 75),
    ] {
        for (position, timestamp_ms) in [
            ("start", 2_000_u64),
            ("middle", 6_000_u64),
            ("end", 11_000_u64),
        ] {
            let (replay, replay_ms) = timed_canonical_replay_jpeg(&bins, path, timestamp_ms);
            let (seek, seek_ms) = timed_evidence_request(
                &bins,
                &dir.path().join(format!("{label}-{position}-seek-cache")),
                path,
                key_byte,
                timestamp_ms,
            );
            assert_eq!(seek, replay, "{label} {position}: evidence JPEG parity");
            eprintln!(
                "[MEASURED] evidence cache miss {label} {position} t={timestamp_ms}ms: \
                 replay_ms={replay_ms:.3}, seek_ms={seek_ms:.3}, \
                 delta_ms={:.3}",
                seek_ms - replay_ms
            );
        }
    }

    let provider = Arc::new(ThumbnailProvider::new(
        dir.path().join("cancel-retry-cache"),
        Some(bins.clone()),
    ));
    let key = Blake3Hash::from_bytes([73; 32]);
    let frame = ThumbnailFrame::for_request(Some(11_000), 12_000);
    let waiter_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let request_provider = Arc::clone(&provider);
    let request_cancel = Arc::clone(&waiter_cancel);
    let request_path = plain.clone();
    let request = std::thread::spawn(move || {
        request_provider.image_bytes_cancellable(&request_path, &key, frame, Some(request_cancel))
    });
    // Cancel as soon as the request runs. It may still finish first on a fast machine, so the
    // contract checked is "nothing or the whole image", never a partial one (no fixed sleep).
    waiter_cancel.store(true, std::sync::atomic::Ordering::Release);
    provider.notify_any_waiter_cancelled();
    let cancelled = request.join().unwrap();
    let (uncancelled, _) = timed_evidence_request(
        &bins,
        &dir.path().join("cancel-retry-expected-cache"),
        &plain,
        74,
        11_000,
    );
    assert!(
        cancelled.is_none() || cancelled.as_ref() == Some(&uncancelled),
        "cancelled cache-miss seek must return no partial image"
    );

    let started = std::time::Instant::now();
    let retry = provider
        .image_bytes_cancellable(&plain, &key, frame, None)
        .expect("retry after cancellation");
    let retry_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(retry, uncancelled, "retry must match an uncancelled miss");
    eprintln!("[MEASURED] evidence cancel retry_ms={retry_ms:.3}");
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Keep M4 canonical PTS selection, alternating samples and parity checks in one fixture."
)]
fn evidence_cache_miss_real_file_benchmark() {
    const ENV: &str = "DUPESIFT_EVIDENCE_BENCH_FILES";
    let Some(paths) = std::env::var_os(ENV) else {
        eprintln!("[SKIPPED] evidence real-file M4 benchmark: set {ENV}");
        return;
    };
    let Some(bins) = common::resolve_ffmpeg() else {
        eprintln!("[SKIPPED] evidence real-file M4 benchmark: ffmpeg not found");
        return;
    };
    let dir = repo_tempdir("daemon-evidence-m4-");
    for (index, path) in std::env::split_paths(&paths).enumerate() {
        let metadata = dupesift_parser::decode::probe_for_decode(
            &bins,
            &path,
            dupesift_parser::cancel::Cancel::default(),
        )
        .unwrap_or_else(|error| panic!("probe benchmark input {}: {error}", index + 1));
        let duration_ms = metadata.duration.expect("benchmark duration").as_millis();
        let mut samples = Vec::new();
        dupesift_parser::decode::decode_sparse_budgets_streaming_preprobed_with_hwaccel(
            &bins,
            &path,
            &metadata,
            dupesift_daemon::indexing::DEFAULT_FALLBACK_DECODE_BUDGET,
            &dupesift_parser::fallback::DecodeConcurrency::new(1),
            dupesift_parser::cancel::Cancel::default(),
            false,
            |frame| {
                samples.push(frame.timestamp_ms);
                Ok(())
            },
        )
        .expect("collect benchmark canonical PTS");
        let desired = [
            ("start", 2_000),
            ("middle", (duration_ms / 2_000) * 1_000),
            ("end", duration_ms.saturating_sub(1_000) / 1_000 * 1_000),
        ];
        let targets = desired.map(|(position, wanted)| {
            let timestamp_ms = samples
                .iter()
                .copied()
                .min_by_key(|timestamp| timestamp.abs_diff(wanted))
                .expect("benchmark canonical samples");
            (position, timestamp_ms)
        });
        for (position, timestamp_ms) in targets {
            let decoded = dupesift_parser::decode::decode_canonical_sample_at_cancel(
                &bins,
                &path,
                &metadata,
                dupesift_daemon::indexing::DEFAULT_FALLBACK_DECODE_BUDGET,
                timestamp_ms,
                dupesift_parser::cancel::Cancel::default(),
            )
            .expect("verify fast path");
            assert!(
                decoded.used_seek(),
                "benchmark input {} ({:?}/{:?}) {position} t={timestamp_ms}ms fell back to replay",
                index + 1,
                metadata.codec,
                metadata.container,
            );
            let key_byte = 80_u8.wrapping_add(u8::try_from(index).unwrap_or(0));
            let mut replay_samples = Vec::new();
            let mut seek_samples = Vec::new();
            for round in 0..3 {
                let (replay, replay_ms, seek, seek_ms) = if round % 2 == 0 {
                    let (replay, replay_ms) =
                        timed_canonical_replay_jpeg(&bins, &path, timestamp_ms);
                    let (seek, seek_ms) = timed_evidence_request(
                        &bins,
                        &dir.path()
                            .join(format!("real-{index}-{position}-seek-{round}")),
                        &path,
                        key_byte,
                        timestamp_ms,
                    );
                    (replay, replay_ms, seek, seek_ms)
                } else {
                    let (seek, seek_ms) = timed_evidence_request(
                        &bins,
                        &dir.path()
                            .join(format!("real-{index}-{position}-seek-{round}")),
                        &path,
                        key_byte,
                        timestamp_ms,
                    );
                    let (replay, replay_ms) =
                        timed_canonical_replay_jpeg(&bins, &path, timestamp_ms);
                    (replay, replay_ms, seek, seek_ms)
                };
                assert_eq!(
                    seek,
                    replay,
                    "real input {} {position} round {round}: JPEG",
                    index + 1
                );
                replay_samples.push(replay_ms);
                seek_samples.push(seek_ms);
            }
            replay_samples.sort_by(f64::total_cmp);
            seek_samples.sort_by(f64::total_cmp);
            let replay_ms = replay_samples[1];
            let seek_ms = seek_samples[1];
            eprintln!(
                "[MEASURED-REAL] input={} file={:?} codec={:?} container={:?} duration_ms={} \
                 {position} t={timestamp_ms}ms: replay_p50_ms={replay_ms:.3}, \
                 seek_p50_ms={seek_ms:.3}, delta_ms={:.3}, \
                 replay_runs={replay_samples:?}, seek_runs={seek_samples:?}",
                index + 1,
                path.file_name().unwrap_or_default(),
                metadata.codec,
                metadata.container,
                duration_ms,
                seek_ms - replay_ms
            );
        }
    }
}

fn now() -> i64 {
    NOW
}

#[test]
fn returns_none_on_a_cache_miss_without_a_decoder() {
    let dir = tempdir().unwrap();
    let provider = ThumbnailProvider::new(dir.path().to_path_buf(), None);
    let hash = Blake3Hash::from_bytes([3u8; 32]);
    assert!(
        provider
            .data_uri(
                Path::new("clip.mp4"),
                &hash,
                ThumbnailFrame::for_request(None, 0)
            )
            .is_none()
    );
}

#[test]
fn serves_a_cache_hit_without_a_decoder() {
    let dir = tempdir().unwrap();
    let hash = Blake3Hash::from_bytes([7u8; 32]);
    let frame = ThumbnailFrame::for_request(None, 0);
    let hex = frame.key(&hash).to_hex();
    ThumbnailCache::new(dir.path().to_path_buf())
        .load_or_store(&hex, 0, || Ok(vec![0xFF, 0xD8, 0xFF, 0xD9]))
        .unwrap();

    let provider = ThumbnailProvider::new(dir.path().to_path_buf(), None);
    let uri = provider
        .data_uri(Path::new("clip.mp4"), &hash, frame)
        .expect("a cache hit serves a preview even without a decoder");
    assert!(uri.starts_with("data:image/jpeg;base64,"));
}

#[test]
fn indexing_caches_only_the_captured_timestamp() {
    let Some(bins) = resolve_ffmpeg() else {
        eprintln!(
            "[SKIPPED] indexing_caches_the_thumbnail_so_display_needs_no_cold_decode: ffmpeg binary NOT found"
        );
        return;
    };
    eprintln!(
        "[EXECUTED] indexing_caches_the_thumbnail_so_display_needs_no_cold_decode using {:?}",
        bins.ffmpeg()
    );
    let tmp = tempdir().expect("tempdir");
    let dir = tmp.path();
    let db_path = dir.join("index.db");
    let cache_dir = dir.join("thumbs");

    let clip =
        render_source(&bins, dir, "clip", "testsrc", 2000, 320, 180, 30, 6).expect("render clip");

    {
        let mut db = dupesift_db::open_file(&db_path).expect("open db");
        let n = enqueue_changes(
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
        .expect("enqueue");
        assert_eq!(n, 1, "the clip is enqueued");
    }

    let provider = Arc::new(ThumbnailProvider::new(cache_dir.clone(), None));
    let handler_db = dupesift_db::open_file(&db_path).expect("open handler db");
    let mut handler =
        IndexingHandler::new(handler_db, bins, now).with_thumbnails(Arc::clone(&provider));
    let worker_db = dupesift_db::open_file(&db_path).expect("open worker db");
    let daemon = Daemon::new(DaemonConfig::default());
    while daemon
        .step(&worker_db, &mut handler, NOW)
        .expect("step")
        .is_some()
    {}

    let verify = dupesift_db::open_file(&db_path).expect("reopen db");
    let active = FilesRepo::new(verify.conn()).list_active().expect("list");
    assert_eq!(active.len(), 1, "the clip is indexed");
    // 크기가 유일한 파일은 해시를 읽지 않으므로 썸네일 키는 thumbnail_key가 정한다.
    let key = dupesift_daemon::thumbnails::thumbnail_key(
        active[0].path.as_str(),
        active[0].size_bytes,
        active[0].mtime_ns,
        active[0].content_hash.as_ref(),
        active[0].quick_hash.as_ref(),
    );

    let display = ThumbnailProvider::new(cache_dir, None);
    let captured = ThumbnailFrame {
        timestamp_ms: 1000,
        purpose: ThumbnailPurpose::Representative,
        source_revision: None,
    };
    let uri = display.data_uri(&clip, &key, captured);
    assert!(
        uri.is_some(),
        "indexing-time L1 tee must have cached the thumbnail: a no-decoder provider \
         returns Some only on a cache hit"
    );
    assert!(
        uri.expect("cache hit")
            .starts_with("data:image/jpeg;base64,")
    );
    assert!(
        display
            .data_uri(&clip, &key, ThumbnailFrame::for_request(None, 2000))
            .is_some(),
        "the indexing capture fills the representative slot independently of the fallback hint"
    );
    assert!(
        display
            .data_uri(&clip, &key, ThumbnailFrame::for_request(Some(2000), 0))
            .is_none(),
        "an indexing capture must not populate evidence timestamps"
    );
    assert!(
        display
            .data_uri(&clip, &key, ThumbnailFrame::for_request(Some(1000), 0))
            .is_none()
    );
}

#[test]
fn hwaccel_toggle_both_produce_valid_thumbnails() {
    let Some(bins) = resolve_ffmpeg() else {
        eprintln!(
            "[SKIPPED] hwaccel_toggle_both_produce_valid_thumbnails: ffmpeg binary NOT found"
        );
        return;
    };
    eprintln!(
        "[EXECUTED] hwaccel_toggle_both_produce_valid_thumbnails using {:?}",
        bins.ffmpeg()
    );

    let tmp = tempdir().expect("tempdir");
    let clip = render_source(
        &bins,
        tmp.path(),
        "hw_test",
        "testsrc",
        2000,
        320,
        180,
        30,
        6,
    )
    .expect("render clip");

    // Pure SW decode
    let sw_frame = dupesift_parser::fallback::decode_thumb_frame_at_cancel(
        &bins,
        &clip,
        100,
        320,
        180,
        false,
        dupesift_parser::cancel::Cancel::default(),
    )
    .expect("sw thumb decode must succeed");

    assert_eq!(sw_frame.width, 320);
    assert_eq!(sw_frame.height, 180);
    assert_eq!(sw_frame.pixels.len(), 320 * 180);

    // HW decode attempt. A machine without a usable decoder device (Windows CI runners: "No device
    // available for decoder") returns a decode error; the product then retries in software
    // (parser `decode_thumb_with_fallback`, "hardware thumbnail decode failed; retrying in software").
    match dupesift_parser::fallback::decode_thumb_frame_at_cancel(
        &bins,
        &clip,
        100,
        320,
        180,
        true,
        dupesift_parser::cancel::Cancel::default(),
    ) {
        Ok(hw_frame) => {
            assert_eq!(hw_frame.width, 320);
            assert_eq!(hw_frame.height, 180);
            assert_eq!(hw_frame.pixels.len(), 320 * 180);
        }
        Err(dupesift_core::Error::Decode(msg)) => {
            eprintln!("hw thumb decode unavailable here, product falls back to software: {msg}");
        }
        Err(other) => panic!("hw thumb decode must succeed or fail as a decode error: {other}"),
    }
}

#[test]
fn thumbnail_cancel_terminates_immediately() {
    let Some(bins) = resolve_ffmpeg() else {
        eprintln!("[SKIPPED] thumbnail_cancel_terminates_immediately: ffmpeg binary NOT found");
        return;
    };
    eprintln!(
        "[EXECUTED] thumbnail_cancel_terminates_immediately using {:?}",
        bins.ffmpeg()
    );

    let tmp = tempdir().expect("tempdir");
    let clip = render_source(
        &bins,
        tmp.path(),
        "cancel_test",
        "testsrc",
        2000,
        320,
        180,
        30,
        6,
    )
    .expect("render clip");

    let cancel_token = std::sync::atomic::AtomicBool::new(true);
    let cancel = dupesift_parser::cancel::Cancel {
        pause: Some(&cancel_token),
        removal: None,
        read_throttle: None,
    };

    let res = dupesift_parser::fallback::decode_thumb_frame_at_cancel(
        &bins, &clip, 100, 320, 180, false, cancel,
    );

    assert!(
        matches!(res, Err(dupesift_core::Error::Cancelled)),
        "pre-cancelled decode must immediately return Cancelled"
    );
}
