use super::find_test_ffmpeg_binaries;
/// 세 하위 테스트 모듈이 함께 쓰는 Tier1 시드. 같은 본문이 세 벌 있던 것을 합쳤다.
fn seed_tier1(db: &super::Database, path: &str, global_phash: u64, now: i64) -> super::FileId {
    use dupesift_core::types::{Codec, NormalizedPath};
    use dupesift_db::repo::{FilesRepo, Fingerprint, FingerprintsRepo, NewFile, RegroupQueueRepo};
    use dupesift_fingerprint::format::{FORMAT_VERSION, encode_tier1_with_crops};
    use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
    let id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new(path),
            ..Default::default()
        })
        .expect("insert file row");
    let t1 = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash,
    };
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id: id,
            tier1_global: encode_tier1_with_crops(&t1, None).expect("encode tier1"),
            tier2_temporal: None,
            format_version: u32::from(FORMAT_VERSION),
            created_at: now,
        })
        .expect("upsert fingerprint");
    RegroupQueueRepo::new(db.conn())
        .mark(id, now)
        .expect("mark regroup");
    id
}

use super::{
    Cancel, DEFAULT_DECODE_SLOW_MS, DEFAULT_GATE_HOLD_WARN_MS, DEFAULT_OVERDECODE_FACTOR,
    SingleFlight, assess_decode, gate_hold_is_excessive, isolate_decode_panic, panic_message,
    update_captured_thumb,
};
use std::path::Path;

#[test]
fn indexing_thumbnail_warms_representative_without_decoding() {
    use super::*;
    use crate::thumbnails::ThumbnailFrame;
    let dir = tempfile::tempdir().unwrap();
    let provider = ThumbnailProvider::new(dir.path().join("thumbs"), None)
        .with_test_decode_hook(|| Err(dupesift_core::Error::Decode("unexpected decode".into())));
    let path = NormalizedPath::new(dir.path().join("synthetic.mp4"));
    let hash = Blake3Hash::from_bytes([71; 32]);
    store_index_thumbnails(
        &provider,
        vec![(
            path.clone(),
            hash,
            CapturedThumbFrame {
                timestamp_ms: 3000,
                width: 4,
                height: 4,
                pixels: vec![64; 16],
            },
        )],
    );
    assert!(
        provider
            .data_uri(
                &path.to_native_path(),
                &hash,
                ThumbnailFrame::for_request(None, 90_000)
            )
            .is_some()
    );
}

#[test]
fn prepared_file_keeps_its_volume_permit_until_decode_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let mut handler = super::IndexingHandler::new(
        dupesift_db::open_in_memory().unwrap(),
        dupesift_parser::fallback::FfmpegBinaries::new("missing".into(), "missing".into()),
        || 100,
    );
    let storage_key = crate::storage::storage_key(dir.path());
    *handler.worker.volume_read_gates.roots.lock().unwrap() = vec![super::StorageRoot::plain(
        dupesift_core::types::NormalizedPath::new(dir.path()),
        storage_key,
        crate::storage::StorageClass::Hdd,
    )];
    handler.worker.volume_read_gates.set_ceiling(1);
    let first = dir.path().join("first.mp4");
    let second = dir.path().join("second.mp4");
    std::fs::write(&first, b"first file").unwrap();
    std::fs::write(&second, b"unique file size").unwrap();
    let first_path = dupesift_core::types::NormalizedPath::new(&first);
    let second_path = dupesift_core::types::NormalizedPath::new(&second);

    let prepared = handler.worker.prepare_index(&first_path, false).unwrap();
    let (_, gate) = handler.worker.volume_read_gates.gate_for(&first);
    assert_eq!(gate.snapshot(), (1, 1));
    assert!(matches!(
        handler.worker.prepare_index(&second_path, false),
        Err(dupesift_core::Error::Busy(
            dupesift_core::BusyKind::SequentialReadGate
        ))
    ));

    drop(prepared);
    assert_eq!(gate.snapshot(), (0, 1));
    let retried = handler
        .worker
        .prepare_index(&second_path, false)
        .unwrap()
        .unwrap();
    assert!(
        retried.quick_hash.is_some() && retried.content_hash.is_none(),
        "a unique file gets a change witness but no full content hash"
    );
}

#[test]
fn concurrent_hdd_decode_slots_release_the_permit_after_hashing() {
    use crate::TaskHandler;

    let dir = tempfile::tempdir().unwrap();
    let mut handler = super::IndexingHandler::new(
        dupesift_db::open_in_memory().unwrap(),
        dupesift_parser::fallback::FfmpegBinaries::new("missing".into(), "missing".into()),
        || 100,
    );
    let storage_key = crate::storage::storage_key(dir.path());
    *handler.worker.volume_read_gates.roots.lock().unwrap() = vec![super::StorageRoot::plain(
        dupesift_core::types::NormalizedPath::new(dir.path()),
        storage_key,
        crate::storage::StorageClass::Hdd,
    )];
    handler.set_hdd_decode_slots(crate::storage::default_hdd_decode_slot_cap(16));
    handler.set_decode_budget(2);
    let first = dir.path().join("first.mp4");
    let second = dir.path().join("second.mp4");
    std::fs::write(&first, b"first file").unwrap();
    std::fs::write(&second, b"unique file size").unwrap();

    let first_prepared = handler
        .worker
        .prepare_index(&dupesift_core::types::NormalizedPath::new(&first), false)
        .unwrap()
        .unwrap();
    assert!(first_prepared.volume_read.is_none());
    let (_, gate) = handler.worker.volume_read_gates.gate_for(&first);
    assert_eq!(gate.snapshot(), (0, 1), "hashing stays one stream per HDD");
    let second_prepared = handler
        .worker
        .prepare_index(&dupesift_core::types::NormalizedPath::new(&second), false)
        .unwrap()
        .unwrap();
    assert!(second_prepared.volume_read.is_none());
    assert_eq!(
        handler.base_decode_gate.snapshot().1,
        crate::storage::default_hdd_decode_slot_cap(16),
        "the decode gate admits all configured HDD slots"
    );

    handler.set_hdd_decode_slots(0);
    handler.set_decode_budget(2);
    let third = dir.path().join("third.mp4");
    std::fs::write(&third, b"third, serial lane").unwrap();
    let serial = handler
        .worker
        .prepare_index(&dupesift_core::types::NormalizedPath::new(&third), false)
        .unwrap()
        .unwrap();
    assert!(
        serial.volume_read.is_some(),
        "the serial lane keeps the permit"
    );
}

#[test]
fn prepared_ssd_or_unknown_file_does_not_hold_the_decode_permit() {
    for class in [
        crate::storage::StorageClass::Ssd,
        crate::storage::StorageClass::Unknown,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut handler = super::IndexingHandler::new(
            dupesift_db::open_in_memory().unwrap(),
            dupesift_parser::fallback::FfmpegBinaries::new("missing".into(), "missing".into()),
            || 100,
        );
        let storage_key = crate::storage::storage_key(dir.path());
        *handler.worker.volume_read_gates.roots.lock().unwrap() = vec![super::StorageRoot::plain(
            dupesift_core::types::NormalizedPath::new(dir.path()),
            storage_key,
            class,
        )];
        let path = dir.path().join("clip.mp4");
        std::fs::write(&path, b"synthetic clip").unwrap();

        let _prepared = handler
            .worker
            .prepare_index(&dupesift_core::types::NormalizedPath::new(&path), false)
            .unwrap();
        let (_, gate) = handler.worker.volume_read_gates.gate_for(&path);
        assert_eq!(gate.snapshot().0, 0, "{class:?}");
    }
}

#[test]
fn prepared_file_releases_volume_permit_on_cancel_or_file_change() {
    use crate::TaskHandler;

    for cancel_before_analyze in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut handler = super::IndexingHandler::new(
            dupesift_db::open_in_memory().unwrap(),
            dupesift_parser::fallback::FfmpegBinaries::new("missing".into(), "missing".into()),
            || 100,
        );
        let control = std::sync::Arc::new(crate::ThrottleControl::default());
        handler.link_cancel_source(std::sync::Arc::clone(&control));
        let storage_key = crate::storage::storage_key(dir.path());
        *handler.worker.volume_read_gates.roots.lock().unwrap() = vec![super::StorageRoot::plain(
            dupesift_core::types::NormalizedPath::new(dir.path()),
            storage_key,
            crate::storage::StorageClass::Hdd,
        )];
        handler.worker.volume_read_gates.set_ceiling(1);
        let path = dir.path().join("clip.mp4");
        std::fs::write(&path, b"synthetic clip").unwrap();
        let normalized = dupesift_core::types::NormalizedPath::new(&path);
        let task = dupesift_db::repo::TaskQueueRepo::new(handler.worker.db.conn())
            .enqueue(&dupesift_db::repo::NewTask {
                kind: "scan".into(),
                priority: 0,
                enqueued_at: 100,
                payload: None,
                size_bytes: 0,
            })
            .unwrap();
        let prepared = handler
            .worker
            .prepare_index(&normalized, false)
            .unwrap()
            .unwrap();
        let (_, gate) = handler.worker.volume_read_gates.gate_for(&path);
        assert_eq!(gate.snapshot(), (1, 1));

        if cancel_before_analyze {
            control.set_indexing_enabled(false);
        } else {
            std::fs::write(&path, b"changed clip").unwrap();
        }
        let expected = handler.worker.analyze_index(prepared, task);
        assert!(expected.is_err());
        assert_eq!(gate.snapshot(), (0, 1));
    }
}

#[test]
fn unchanged_partial_pass_skips_replay_until_results_or_settings_change() {
    use super::*;
    use tracing_subscriber::prelude::*;
    let mut handler = IndexingHandler::new(
        dupesift_db::open_in_memory().unwrap(),
        FfmpegBinaries::new("missing".into(), "missing".into()),
        || 100,
    )
    .with_partial_clips(true);
    let log = crate::LogBuffer::new(256);
    dupesift_core::tracing_init::with_test_subscriber(
        tracing_subscriber::registry().with(log.layer()),
        || {
            handler.rebuild_phash_matches().unwrap();
            // A fresh in-memory index must leave the durable result untouched.
            handler.configure_partial_index(true);
            handler.rebuild_phash_matches().unwrap();
            handler.rebuild_phash_matches().unwrap();
            DuplicateGroupsRepo::new(handler.worker.db.conn())
                .create(TrustLevel::Possible, 100)
                .unwrap();
            handler.rebuild_phash_matches().unwrap();
            handler.partial_max_distance += 1;
            handler.configure_partial_index(true);
            handler.rebuild_phash_matches().unwrap();
        },
    );
    assert_eq!(
        log.snapshot(256)
            .iter()
            .filter(|entry| entry.message.contains("partial rebuild outcome"))
            .count(),
        3
    );
}

#[test]
fn last_indexed_latency_is_logged_once_per_new_completion() {
    use crate::TaskHandler;
    use tracing_subscriber::prelude::*;
    let db = dupesift_db::open_in_memory().unwrap();
    let mut handler = super::IndexingHandler::new(
        db,
        dupesift_parser::fallback::FfmpegBinaries::new("missing".into(), "missing".into()),
        || 100,
    )
    .with_partial_clips(false);
    let log = crate::LogBuffer::new(256);
    dupesift_core::tracing_init::with_test_subscriber(
        tracing_subscriber::registry().with(log.layer()),
        || {
            handler.record_indexed_completion(std::time::Instant::now());
            handler.rebuild_matches().unwrap();
            handler.rebuild_matches().unwrap();
        },
    );
    assert_eq!(
        log.snapshot(256)
            .iter()
            .filter(|entry| entry.message.contains("last_file_to_match_start_ms"))
            .count(),
        1
    );
}

#[test]
fn default_drain_stops_full_backfill_query_once_settled() {
    use dupesift_db::repo::{FilesRepo, NewFile, TaskQueueRepo, TaskState};
    let mut handler = super::IndexingHandler::new(
        dupesift_db::open_in_memory().unwrap(),
        dupesift_parser::fallback::FfmpegBinaries::new("missing".into(), "missing".into()),
        || 100,
    )
    .with_partial_clips(false);
    let insert = |handler: &super::IndexingHandler, name: &str| {
        FilesRepo::new(handler.worker.db.conn())
            .insert(&NewFile {
                path: dupesift_core::types::NormalizedPath::new(format!("/synthetic/{name}.mp4")),
                size_bytes: 42,
                mtime_ns: 1,
                ..Default::default()
            })
            .unwrap();
    };
    let pending = |handler: &super::IndexingHandler| {
        TaskQueueRepo::new(handler.worker.db.conn())
            .list_by_state(TaskState::Pending)
            .unwrap()
            .len()
    };
    insert(&handler, "first");
    handler.backfill_partial_on_drain().unwrap();
    assert_eq!(pending(&handler), 1, "첫 drain은 미확보 기본 분석을 넣는다");
    let repo = TaskQueueRepo::new(handler.worker.db.conn());
    let task = repo.dequeue_next("scan", 100).unwrap().unwrap();
    repo.mark_failed(task.id, 100, "synthetic decode failure")
        .unwrap();
    handler.backfill_partial_on_drain().unwrap();
    assert_eq!(pending(&handler), 0);
    // 더 넣을 것이 없으면 같은 요구 세대에서는 drain마다 전체 후보 조회를 다시 하지 않는다.
    // 새 파일은 스캔이 기본 분석으로 넣는다.
    insert(&handler, "second");
    handler.backfill_partial_on_drain().unwrap();
    assert_eq!(pending(&handler), 0);
    // 요구 세대가 바뀌면 다시 본다.
    let mut next = handler.worker.analysis_requirements;
    next.generation += 1;
    handler.worker.set_analysis_requirements(next);
    handler.backfill_partial_on_drain().unwrap();
    assert_eq!(pending(&handler), 1);
}

#[test]
fn partial_drain_stops_full_backfill_query_once_settled() {
    use crate::TaskHandler;
    let mut handler = super::IndexingHandler::new(
        dupesift_db::open_in_memory().unwrap(),
        dupesift_parser::fallback::FfmpegBinaries::new("missing".into(), "missing".into()),
        || 100,
    )
    .with_partial_clips(true);
    handler.set_analysis_requirements(crate::AnalysisRequirements::new(true, true, true).unwrap());
    handler.backfill_partial_on_drain().unwrap();
    assert_eq!(
        handler.base_backfill_settled,
        Some(handler.worker.analysis_requirements)
    );
}

#[test]
fn reset_discards_matching_cache_before_next_pass() {
    use crate::TaskHandler;
    let control = std::sync::Arc::new(crate::ThrottleControl::default());
    let mut handler = super::IndexingHandler::new(
        dupesift_db::open_in_memory().unwrap(),
        dupesift_parser::fallback::FfmpegBinaries::new(
            "missing-ffmpeg".into(),
            "missing-ffprobe".into(),
        ),
        || 100,
    );
    handler.link_cancel_source(std::sync::Arc::clone(&control));
    handler
        .partial_index
        .upsert(dupesift_core::types::FileId(1), vec![]);
    handler.last_foreground_delta_high_water = 10;
    handler.last_partial_delta_high_water = 10;
    assert!(!handler.partial_index.is_empty());
    let reset = control.work_barrier.begin_reset().unwrap();
    assert!(reset.wait_drained(std::time::Duration::ZERO));
    reset.invalidate_caches();
    drop(reset);
    handler.after_burst_chunk(0, false).unwrap();
    assert!(handler.partial_index.is_empty());
    assert_eq!(handler.last_foreground_delta_high_water, 0);
    assert_eq!(handler.last_partial_delta_high_water, 0);
}

#[test]
fn file_snapshot_rejects_size_and_timestamp_changes() {
    let dir = tempfile::tempdir().expect("임시 폴더");
    let path = dir.path().join("snapshot.mp4");
    std::fs::write(&path, b"original").expect("파일 생성");
    let original = std::fs::metadata(&path).expect("원본 메타데이터");
    super::ensure_file_unchanged(&path, &original, Cancel::default()).expect("변경 없는 파일");
    std::fs::write(&path, b"longer replacement").expect("크기 변경");
    assert!(matches!(
        super::ensure_file_unchanged(&path, &original, Cancel::default()),
        Err(dupesift_core::Error::Busy(_))
    ));

    let original = std::fs::metadata(&path).expect("새 메타데이터");
    let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(42);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("파일 열기")
        .set_times(std::fs::FileTimes::new().set_modified(modified))
        .expect("동일 크기에서 수정 시각 변경");
    assert!(matches!(
        super::ensure_file_unchanged(&path, &original, Cancel::default()),
        Err(dupesift_core::Error::Busy(_))
    ));
}

#[test]
fn file_snapshot_checks_cancellation_before_reading_metadata() {
    let dir = tempfile::tempdir().expect("임시 폴더");
    let path = dir.path().join("removed.mp4");
    std::fs::write(&path, b"original").expect("파일 생성");
    let original = std::fs::metadata(&path).expect("메타데이터");
    std::fs::remove_file(&path).expect("파일 제거");
    let removed = std::sync::atomic::AtomicBool::new(true);
    let cancel = Cancel {
        pause: None,
        removal: Some(&removed),
        read_throttle: None,
    };
    assert!(matches!(
        super::ensure_file_unchanged(&path, &original, cancel),
        Err(dupesift_core::Error::Cancelled)
    ));
}

#[test]
fn captured_thumbnail_reuses_its_pixel_buffer_and_stops_at_the_target_frame() {
    use dupesift_parser::sparse::GrayscaleFrame;

    let mut captured = None;
    let mut done = false;
    let frame = |timestamp_ms, value| GrayscaleFrame {
        timestamp_ms,
        width: 2,
        height: 2,
        pixels: vec![value; 4],
    };

    update_captured_thumb(&mut captured, &mut done, &frame(0, 1));
    let allocation = captured
        .as_ref()
        .expect("first frame captured")
        .pixels
        .as_ptr();
    update_captured_thumb(&mut captured, &mut done, &frame(100, 2));
    assert_eq!(
        captured
            .as_ref()
            .expect("second frame captured")
            .pixels
            .as_ptr(),
        allocation,
        "same-sized candidates reuse the existing allocation"
    );
    assert_eq!(captured.as_ref().unwrap().pixels, vec![2; 4]);
    assert_eq!(captured.as_ref().unwrap().timestamp_ms, 100);

    update_captured_thumb(
        &mut captured,
        &mut done,
        &frame(super::THUMB_CAPTURE_MIN_TS_MS, 3),
    );
    assert!(done);
    assert_eq!(
        captured.as_ref().unwrap().timestamp_ms,
        super::THUMB_CAPTURE_MIN_TS_MS
    );
    update_captured_thumb(
        &mut captured,
        &mut done,
        &frame(super::THUMB_CAPTURE_MIN_TS_MS + 100, 4),
    );
    assert_eq!(
        captured.as_ref().unwrap().pixels,
        vec![3; 4],
        "the first candidate at the target timestamp remains selected"
    );
}
use dupesift_core::Error;

#[test]
fn gate_hold_excessive_above_threshold_only() {
    assert!(
        gate_hold_is_excessive(90_000, DEFAULT_GATE_HOLD_WARN_MS),
        "a 90 s hold past a 60 s threshold is a head-of-line risk"
    );
    assert!(!gate_hold_is_excessive(
        DEFAULT_GATE_HOLD_WARN_MS,
        DEFAULT_GATE_HOLD_WARN_MS
    ));
    assert!(!gate_hold_is_excessive(1_200, DEFAULT_GATE_HOLD_WARN_MS));
}

#[test]
fn assess_decode_flags_slow_above_threshold_only() {
    let h = assess_decode(
        10,
        10,
        12_000,
        DEFAULT_DECODE_SLOW_MS,
        DEFAULT_OVERDECODE_FACTOR,
    );
    assert!(h.slow, "1200 ms/frame should be slow: {h:?}");
    assert_eq!(h.ms_per_frame, 1200);
    assert!(!h.over_decode, "emitted == planned is not over-decode");

    let at = assess_decode(
        10,
        10,
        10_000,
        DEFAULT_DECODE_SLOW_MS,
        DEFAULT_OVERDECODE_FACTOR,
    );
    assert!(!at.slow, "at-threshold must not fire: {at:?}");
    assert_eq!(at.ms_per_frame, 1000);
}

#[test]
fn assess_decode_flags_over_decode_above_factor_only() {
    let h = assess_decode(41, 10, 0, DEFAULT_DECODE_SLOW_MS, DEFAULT_OVERDECODE_FACTOR);
    assert!(h.over_decode, "41 > 10*4 should over-decode: {h:?}");

    let at = assess_decode(40, 10, 0, DEFAULT_DECODE_SLOW_MS, DEFAULT_OVERDECODE_FACTOR);
    assert!(!at.over_decode, "at-factor must not fire: {at:?}");
}

#[test]
fn assess_decode_zero_frames_is_not_pathological() {
    let h = assess_decode(
        0,
        10,
        999_999,
        DEFAULT_DECODE_SLOW_MS,
        DEFAULT_OVERDECODE_FACTOR,
    );
    assert_eq!(h.ms_per_frame, 0);
    assert!(
        !h.is_pathological(),
        "no frames decoded must not warn: {h:?}"
    );
}

#[test]
fn assess_decode_catches_105_mkv_pathology() {
    let grid = 32usize;
    let h = assess_decode(
        grid,
        grid,
        5270 * grid as u64,
        DEFAULT_DECODE_SLOW_MS,
        DEFAULT_OVERDECODE_FACTOR,
    );
    assert!(h.slow, "5270 ms/frame must trip the slow rule: {h:?}");
    assert!(h.is_pathological(), "case must warrant a WARN: {h:?}");
    assert_eq!(h.ms_per_frame, 5270);
}

#[test]
fn panic_in_decode_becomes_decode_error_not_unwind() {
    let path = Path::new("corrupt/clip.mp4");
    let result = isolate_decode_panic(path, || {
        panic!("synthetic decoder panic");
    });
    match result {
        Err(Error::Decode(msg)) => {
            assert!(!msg.contains("corrupt/clip.mp4"), "raw path leaked: {msg}");
            assert!(msg.contains(".mp4"), "redacted ext missing: {msg}");
            assert!(
                msg.contains("synthetic decoder panic"),
                "panic message missing: {msg}"
            );
        }
        other => panic!("expected Error::Decode from a panicking decode, got {other:?}"),
    }
}

#[test]
fn seq_read_cap_env_parses_and_zero_means_ungated() {
    use super::{SEQ_READ_CONCURRENCY, seq_read_cap_from};
    assert_eq!(
        seq_read_cap_from(None, SEQ_READ_CONCURRENCY),
        SEQ_READ_CONCURRENCY
    );
    assert_eq!(seq_read_cap_from(Some("2"), SEQ_READ_CONCURRENCY), 2);
    assert_eq!(seq_read_cap_from(Some(" 8 "), SEQ_READ_CONCURRENCY), 8);
    assert_eq!(
        seq_read_cap_from(Some("0"), SEQ_READ_CONCURRENCY),
        usize::MAX
    );
    assert_eq!(
        seq_read_cap_from(Some("lots"), SEQ_READ_CONCURRENCY),
        SEQ_READ_CONCURRENCY
    );
    assert_eq!(
        seq_read_cap_from(None, 17),
        17,
        "falls back to the given default"
    );
}

#[test]
fn prewarm_fan_out_workers_reuses_thumbnail_budget_and_target_count() {
    use super::prewarm_fan_out_workers;
    assert_eq!(
        prewarm_fan_out_workers(0, 4),
        1,
        "must never return zero workers, even for an empty target list"
    );
    assert_eq!(
        prewarm_fan_out_workers(1, 4),
        1,
        "a single target never needs more than one worker"
    );
    assert_eq!(
        prewarm_fan_out_workers(1_000_000, 8),
        8,
        "a huge target list must respect the shared thumbnail budget"
    );
    assert_eq!(prewarm_fan_out_workers(2, 8), 2);
    assert_eq!(prewarm_fan_out_workers(8, 1), 1);
}

#[test]
fn seq_read_gate_caps_reads_independently_of_decode_gate() {
    use super::BaseDecodeGate;
    let seq = BaseDecodeGate::new(2);
    let base = BaseDecodeGate::new(2);
    let r1 = seq.try_acquire().expect("read slot 1");
    let _r2 = seq.try_acquire().expect("read slot 2");
    assert!(
        seq.try_acquire().is_none(),
        "3rd concurrent read must be refused"
    );
    assert!(
        base.try_acquire().is_some(),
        "a full read gate must not block the decode gate"
    );
    drop(r1);
    assert!(
        seq.try_acquire().is_some(),
        "released read slot must be reusable"
    );
}

#[test]
fn single_flight_gates_same_hash_and_frees_distinct() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    let flight = Arc::new(SingleFlight::default());
    let hash = (7_i64, None);
    let other = (9_i64, None);

    let held = flight.begin(hash, || false);

    drop(flight.begin(other, || false));

    let entered = Arc::new(AtomicBool::new(false));
    let flight2 = Arc::clone(&flight);
    let entered2 = Arc::clone(&entered);
    let waiter = thread::spawn(move || {
        let _g = flight2.begin(hash, || false);
        entered2.store(true, Ordering::SeqCst);
    });

    thread::sleep(Duration::from_millis(50));
    assert!(
        !entered.load(Ordering::SeqCst),
        "a second claim on the same hash must block while it is held in-flight"
    );

    drop(held);
    waiter.join().expect("waiter thread");
    assert!(
        entered.load(Ordering::SeqCst),
        "waiter proceeds after the in-flight claim is released"
    );
}

#[test]
fn single_flight_shutdown_unblocks_a_parked_waiter() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    let flight = Arc::new(SingleFlight::default());
    let shutdown = Arc::new(AtomicBool::new(false));
    flight.link_shutdown(Arc::clone(&shutdown));
    let hash = (3_i64, None);

    let held = flight.begin(hash, || false);

    let flight2 = Arc::clone(&flight);
    let waiter = thread::spawn(move || {
        let start = Instant::now();
        let cancelled = flight2.begin(hash, || false).is_none();
        (start.elapsed(), cancelled)
    });

    thread::sleep(Duration::from_millis(20));
    shutdown.store(true, Ordering::SeqCst);

    let (elapsed, cancelled) = waiter.join().expect("waiter thread");
    assert!(
        cancelled,
        "종료 중인 대기자는 콘텐츠 점유권을 얻으면 안 된다"
    );
    assert!(
        elapsed < Duration::from_millis(2_000),
        "shutdown-set waiter must unblock within the poll bound, took {elapsed:?}"
    );
    drop(held);
}

#[test]
fn single_flight_cancelled_waiter_preserves_the_current_owner() {
    let flight = std::sync::Arc::new(SingleFlight::default());
    let hash = (13_i64, None);
    let held = flight.begin(hash, || false).expect("기존 콘텐츠 점유");
    assert!(flight.begin(hash, || true).is_none());
    assert!(flight.in_flight.lock().expect("점유 상태").contains(hash));
    drop(held);
    assert!(flight.in_flight.lock().expect("해제 상태").is_empty());
    assert!(flight.begin(hash, || true).is_none());
    assert!(flight.in_flight.lock().expect("취소 상태").is_empty());
}

#[test]
fn flight_conflict_rules() {
    use super::flight_conflicts;
    use dupesift_core::types::Blake3Hash;
    let q1 = Some(Blake3Hash::from_bytes([1; 32]));
    let q2 = Some(Blake3Hash::from_bytes([2; 32]));
    assert!(
        !flight_conflicts(&[q1], q2),
        "빠른 해시가 다르면 동시에 분석한다"
    );
    assert!(flight_conflicts(&[q1], q1), "빠른 해시가 같으면 직렬화한다");
    assert!(
        flight_conflicts(&[None], q2),
        "빠른 해시 없는 보유자가 있으면 같은 크기 누구도 진행하지 않는다"
    );
    assert!(
        flight_conflicts(&[q1], None),
        "빠른 해시 없는 새 파일은 같은 크기 보유자가 끝나길 기다린다"
    );
    assert!(!flight_conflicts(&[], None));
    assert!(!flight_conflicts(&[], q1));
}

#[test]
fn note_size_reports_only_the_first_preparation_of_a_size() {
    let flight = SingleFlight::default();
    assert!(flight.note_size(10), "처음 보는 크기");
    assert!(
        !flight.note_size(10),
        "같은 크기 두 번째는 빠른 해시를 미리 읽는다"
    );
    assert!(flight.note_size(11));
    flight.forget_sizes();
    assert!(
        flight.note_size(10),
        "대기열이 다 빠진 뒤에는 다시 첫 준비로 본다"
    );
}

#[test]
fn flight_set_tracks_duplicate_keys_per_size() {
    use super::FlightSet;
    use dupesift_core::types::Blake3Hash;
    let q1 = Some(Blake3Hash::from_bytes([1; 32]));
    let q2 = Some(Blake3Hash::from_bytes([2; 32]));
    let mut set = FlightSet::default();
    set.insert((10, q1));
    set.insert((10, q2));
    assert_eq!(set.len(), 2);
    assert!(set.has_size(10));
    assert!(!set.conflicts((11, None)), "크기가 다르면 충돌하지 않는다");
    set.remove((10, q1));
    assert!(set.contains((10, q2)) && !set.contains((10, q1)));
    set.remove((10, q2));
    assert!(set.is_empty() && !set.has_size(10));
}

#[test]
fn single_flight_without_shutdown_still_serializes() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    let flight = Arc::new(SingleFlight::default());
    let hash = (5_i64, None);
    let held = flight.begin(hash, || false);

    let entered = Arc::new(AtomicBool::new(false));
    let flight2 = Arc::clone(&flight);
    let entered2 = Arc::clone(&entered);
    let waiter = thread::spawn(move || {
        let _g = flight2.begin(hash, || false);
        entered2.store(true, Ordering::SeqCst);
    });

    thread::sleep(Duration::from_millis(200));
    assert!(
        !entered.load(Ordering::SeqCst),
        "same-hash claim must stay blocked while held with no shutdown",
    );

    drop(held);
    waiter.join().expect("waiter thread");
    assert!(
        entered.load(Ordering::SeqCst),
        "waiter proceeds after the in-flight claim is released",
    );
}

#[test]
fn non_panicking_error_passes_through_unchanged() {
    let path = Path::new("clip.mkv");
    let result = isolate_decode_panic(path, || Err(Error::Parse("ordinary parse failure".into())));
    match result {
        Err(Error::Parse(msg)) => assert_eq!(msg, "ordinary parse failure"),
        other => panic!("expected the original Error::Parse, got {other:?}"),
    }
}

#[test]
fn review_staging_is_restored_after_files_are_indexed() {
    assert_staging_after_indexing(false);
}

#[test]
fn review_staging_is_restored_when_soft_deleted_file_returns() {
    assert_staging_after_indexing(true);
}

fn assert_staging_after_indexing(restore_deleted: bool) {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.mp4");
    let b = dir
        .path()
        .join(if restore_deleted { "b.mkv" } else { "b.mp4" });
    std::fs::copy(parser_fixture("black_320x180_30fps_1s.mp4"), &a).unwrap();
    if restore_deleted {
        std::fs::copy(parser_fixture("black_320x180_30fps_1s.mkv"), &b).unwrap();
    } else {
        std::fs::copy(&a, &b).unwrap();
    }
    let ma = std::fs::metadata(&a).unwrap();
    let mb = std::fs::metadata(&b).unwrap();
    let db = dupesift_db::open_in_memory().unwrap();
    let hash = blake3::hash(&std::fs::read(&a).unwrap())
        .as_bytes()
        .to_vec();
    let hash_b = blake3::hash(&std::fs::read(&b).unwrap())
        .as_bytes()
        .to_vec();
    ReviewDecisionsRepo::new(db.conn())
        .insert_staging(&[dupesift_db::repo::StagingReviewDecision {
            path_a: NormalizedPath::new(&a).as_str().to_owned(),
            path_b: NormalizedPath::new(&b).as_str().to_owned(),
            decision: dupesift_db::repo::ReviewDecision::Hold,
            a_size_bytes: i64::try_from(ma.len()).unwrap(),
            a_mtime_ns: mtime_nanos(&ma),
            b_size_bytes: i64::try_from(mb.len()).unwrap(),
            b_mtime_ns: mtime_nanos(&mb),
            a_hash: Some(hash.clone()),
            b_hash: Some(hash_b),
            decided_at: 1,
            status: "pending".to_owned(),
            applied_at: None,
        }])
        .unwrap();
    let mut worker = IndexingWorker::new(
        db,
        test_ffmpeg_or_path(),
        16,
        16,
        "scan".to_owned(),
        || 100,
        Arc::new(SingleFlight::default()),
    );
    for (index, path) in [&a, &b].into_iter().enumerate() {
        let task_id = TaskQueueRepo::new(worker.db.conn())
            .enqueue(&dupesift_db::repo::NewTask {
                kind: "scan".to_owned(),
                priority: 0,
                enqueued_at: 100,
                size_bytes: 0,
                payload: None,
            })
            .unwrap();
        worker
            .index_file(&NormalizedPath::new(path), false, task_id)
            .unwrap();
        if restore_deleted && index == 0 {
            let files = FilesRepo::new(worker.db.conn());
            let row = files
                .find_by_path(&NormalizedPath::new(path))
                .unwrap()
                .unwrap();
            files.mark_deleted(row.id, 101).unwrap();
        }
    }
    if restore_deleted {
        assert!(
            worker
                .prepare_index(&NormalizedPath::new(&a), false)
                .unwrap()
                .is_none()
        );
    }
    let decisions = ReviewDecisionsRepo::new(worker.db.conn())
        .list_valid()
        .unwrap();
    assert_eq!(
        decisions.len(),
        1,
        "인덱싱 이후 별도 수동 호출 없이 판단을 복원한다"
    );
    assert_eq!(
        decisions[0].decision,
        dupesift_db::repo::ReviewDecision::Hold
    );
}

#[test]
fn review_staging_hash_is_requested_for_a_unique_size_file() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unique.mp4");
    let bytes = b"synthetic unique-size pending review content";
    std::fs::write(&path, bytes).unwrap();
    let normalized = NormalizedPath::new(&path);
    let meta = std::fs::metadata(&path).unwrap();
    let db = dupesift_db::open_in_memory().unwrap();
    dupesift_db::repo::ReviewDecisionsRepo::new(db.conn())
        .insert_staging(&[dupesift_db::repo::StagingReviewDecision {
            path_a: normalized.as_str().to_owned(),
            path_b: NormalizedPath::new(dir.path().join("other.mp4"))
                .as_str()
                .to_owned(),
            decision: dupesift_db::repo::ReviewDecision::Hold,
            a_size_bytes: i64::try_from(bytes.len()).unwrap(),
            a_mtime_ns: mtime_nanos(&meta),
            b_size_bytes: 999,
            b_mtime_ns: 1,
            a_hash: Some(blake3::hash(bytes).as_bytes().to_vec()),
            b_hash: None,
            decided_at: 1,
            status: "pending".to_owned(),
            applied_at: None,
        }])
        .unwrap();
    let mut worker = IndexingWorker::new(
        db,
        FfmpegBinaries::new("unused-ffmpeg".into(), "unused-ffprobe".into()),
        16,
        16,
        "scan".to_owned(),
        || 1,
        Arc::new(SingleFlight::default()),
    );
    let prepared = worker.prepare_index(&normalized, false).unwrap().unwrap();
    assert_eq!(
        prepared.content_hash,
        Some(Blake3Hash::from_bytes(*blake3::hash(bytes).as_bytes())),
        "동일 크기 peer가 없어도 보존 판단 검증에 필요한 해시는 접수한다"
    );
}

#[test]
fn unchanged_file_is_reused_even_while_the_commit_lock_is_briefly_held() {
    check_metadata_reuse(false);
}

#[test]
fn same_size_replacement_with_restored_mtime_is_reanalyzed() {
    check_metadata_reuse(true);
}

fn check_metadata_reuse(replace: bool) {
    use super::{
        DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET, FORMAT_VERSION, FfmpegBinaries,
        FilesRepo, Fingerprint, FingerprintsRepo, IndexingWorker, NewFile, NormalizedPath,
        SingleFlight, encode_tier1_with_crops,
    };
    use dupesift_core::types::Codec;
    use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    let dir = tempfile::tempdir().expect("tempdir");
    let file_path = dir.path().join("unchanged.mp4");
    std::fs::write(&file_path, b"already indexed bytes").expect("write temp file");
    let norm = NormalizedPath::new(file_path.to_string_lossy().as_ref());
    let meta = std::fs::metadata(&file_path).expect("fixture metadata");

    let db = dupesift_db::open_in_memory().expect("open db");
    let id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: norm.clone(),
            size_bytes: i64::try_from(meta.len()).expect("fixture size"),
            mtime_ns: super::mtime_nanos(&meta),
            quick_hash: Some(
                dupesift_fingerprint::quick_hash_file(&file_path, meta.len(), || false, |_| {})
                    .unwrap(),
            ),
            quick_hash_version: Some(dupesift_fingerprint::QUICK_HASH_VERSION),
            ..Default::default()
        })
        .expect("insert file row");
    let t1 = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash: 0x1234,
    };
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id: id,
            tier1_global: encode_tier1_with_crops(&t1, None).expect("encode tier1"),
            tier2_temporal: None,
            format_version: u32::from(FORMAT_VERSION),
            created_at: 0,
        })
        .expect("upsert fingerprint");

    let flight = Arc::new(SingleFlight::default());
    let mut worker = IndexingWorker::new(
        db,
        FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
        DEFAULT_DECODE_BUDGET,
        DEFAULT_FALLBACK_DECODE_BUDGET,
        "scan".to_owned(),
        || 0_i64,
        Arc::clone(&flight),
    );

    if replace {
        let replacement = vec![0x55; usize::try_from(meta.len()).unwrap()];
        std::fs::write(&file_path, &replacement).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file_path)
            .unwrap()
            .set_modified(meta.modified().unwrap())
            .unwrap();
        let updated = std::fs::metadata(&file_path).unwrap();
        assert_eq!(updated.modified().unwrap(), meta.modified().unwrap());
        assert_eq!(updated.len(), meta.len());
        assert_eq!(std::fs::read(&file_path).unwrap(), replacement);
        assert!(worker.prepare_index(&norm, false).unwrap().is_some());
        return;
    }

    // 저장 스레드가 배치를 반영하는 중인 것처럼 commit 잠금을 잠시 잡고 있다.
    let held = flight.commit.lock().expect("hold commit lock");
    let (tx, rx) = mpsc::channel();
    let worker_thread = std::thread::spawn(move || {
        let result = worker.prepare_index(&norm, false).map(|p| p.is_none());
        tx.send(result).expect("report");
    });
    std::thread::sleep(Duration::from_millis(100));
    drop(held);
    let result = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("prepare finished");
    worker_thread.join().expect("join");
    assert!(
        matches!(result, Ok(true)),
        "변경 없는 파일은 잠금이 잠시 잡혀 있어도 다시 읽지 않고 메타를 재사용한다: {result:?}"
    );
}

#[test]
fn partial_fingerprint_yields_busy_while_the_gate_is_held() {
    use super::{
        DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET, FfmpegBinaries, FilesRepo,
        IndexingWorker, NewFile, NormalizedPath, PartialDecodeGate, SingleFlight,
    };
    use std::sync::Arc;

    let dir = tempfile::tempdir().expect("tempdir");
    let file_path = dir.path().join("clip.mp4");
    std::fs::write(&file_path, b"stub bytes").expect("write temp file");
    let norm = NormalizedPath::new(file_path.to_string_lossy().as_ref());
    assert!(
        norm.to_native_path().exists(),
        "temp fixture must resolve on disk"
    );

    let db = dupesift_db::open_in_memory().expect("open db");
    // 부분 분석은 시작 전에 DB 행과 디스크의 크기·mtime이 같은지 확인한다(ensure_derived_current).
    // 행이 실제 파일과 다르면 "파일 변경"으로 Busy가 되므로 실제 메타데이터로 맞춘다.
    let meta = std::fs::metadata(&file_path).expect("fixture metadata");
    FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: norm.clone(),
            size_bytes: i64::try_from(meta.len()).expect("fixture size"),
            mtime_ns: super::mtime_nanos(&meta),
            ..Default::default()
        })
        .expect("insert file row");

    let id = FilesRepo::new(db.conn())
        .find_by_path(&norm)
        .unwrap()
        .unwrap()
        .id;
    super::FingerprintsRepo::new(db.conn())
        .upsert(&super::Fingerprint {
            file_id: id,
            tier1_global: vec![1],
            tier2_temporal: None,
            format_version: 1,
            created_at: 0,
        })
        .unwrap();
    let gate = Arc::new(PartialDecodeGate::new(1));
    let mut worker = IndexingWorker::new(
        db,
        FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
        DEFAULT_DECODE_BUDGET,
        DEFAULT_FALLBACK_DECODE_BUDGET,
        "scan".to_owned(),
        || 0_i64,
        Arc::new(SingleFlight::default()),
    );
    worker.set_partial_clips_enabled(true);
    worker.set_partial_gate(Arc::clone(&gate));

    let held = gate.try_acquire().expect("occupy the only gate slot");
    let result = worker.partial_fingerprint_file(&norm);
    drop(held);

    assert!(
        matches!(result, Err(Error::Busy(_))),
        "partial pass must yield Busy while the gate is held, got {result:?}"
    );

    let result_free = worker.partial_fingerprint_file(&norm);
    assert!(
        !matches!(result_free, Err(Error::Busy(_))),
        "an uncontended gate must not yield Busy, got {result_free:?}"
    );
}

#[test]
fn partial_decode_gate_admits_capacity_concurrent_and_refuses_overflow() {
    use super::PartialDecodeGate;

    let gate = PartialDecodeGate::new(3);
    let a = gate.try_acquire().expect("1st slot");
    let b = gate.try_acquire().expect("2nd slot");
    let c = gate.try_acquire().expect("3rd slot");
    assert!(
        gate.try_acquire().is_none(),
        "a 4th acquire must be refused while three slots are held"
    );

    drop(b);
    let d = gate.try_acquire().expect("a freed slot is reusable");
    assert!(
        gate.try_acquire().is_none(),
        "still at capacity after reusing the freed slot"
    );
    drop((a, c, d));
    assert!(
        gate.try_acquire().is_some(),
        "all slots released → the gate admits again"
    );

    let gate = PartialDecodeGate::new(1);
    let held = gate.try_acquire().expect("slot at capacity 1");
    gate.set_capacity(2);
    let _second = gate.try_acquire().expect("raised capacity opens a slot");
    assert!(
        gate.try_acquire().is_none(),
        "capacity 2 with two held refuses a third"
    );
    drop(held);
    gate.set_capacity(1);
    assert!(
        gate.try_acquire().is_none(),
        "a shrink below the in-flight count refuses without preempting"
    );
}

#[test]
fn partial_gate_has_capacity_tracks_free_slots() {
    use super::PartialDecodeGate;

    let gate = PartialDecodeGate::new(2);
    assert!(gate.has_capacity(), "fresh gate has free slots");
    let a = gate.try_acquire().expect("1st slot");
    assert!(gate.has_capacity(), "one of two slots free");
    let b = gate.try_acquire().expect("2nd slot");
    assert!(!gate.has_capacity(), "full gate reports no capacity");
    assert!(
        gate.try_acquire().is_none(),
        "has_capacity()==false agrees with try_acquire()==None",
    );
    drop(b);
    assert!(gate.has_capacity(), "releasing a slot restores capacity");
    gate.set_capacity(1);
    assert!(!gate.has_capacity(), "shrunk-below-in-flight reads as full");
    drop(a);
    assert!(gate.has_capacity(), "capacity 1, none held → free again");
}

#[test]
fn legacy_unsupported_codec_marker_is_retried() {
    use super::{
        DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET, FfmpegBinaries, FilesRepo,
        Fingerprint, FingerprintsRepo, IndexingWorker, NewFile, NormalizedPath, PartialSkipMarker,
        SingleFlight,
    };
    use dupesift_core::types::Codec;
    use dupesift_fingerprint::format::FORMAT_VERSION;
    use std::sync::Arc;

    let norm = NormalizedPath::new("/synthetic/clip.mpg");
    let db = dupesift_db::open_in_memory().expect("open db");
    let file_id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: norm.clone(),
            size_bytes: 4_000_000,
            mtime_ns: 12_345,
            codec: Some(Codec::Mpeg2),
            ..Default::default()
        })
        .expect("insert MPEG-2 file row");
    let fingerprints = FingerprintsRepo::new(db.conn());
    fingerprints
        .upsert(&Fingerprint {
            file_id,
            tier1_global: vec![1, 2, 3],
            tier2_temporal: None,
            format_version: u32::from(FORMAT_VERSION),
            created_at: 0,
        })
        .expect("seed fingerprint row");
    let marker = |reason: &str| PartialSkipMarker {
        reason: reason.into(),
        size_bytes: 4_000_000,
        mtime_ns: 12_345,
    };
    fingerprints
        .set_partial_skip(
            file_id,
            &marker(super::PARTIAL_SKIP_REASON_UNSUPPORTED_CODEC),
        )
        .expect("seed legacy marker");

    let worker = IndexingWorker::new(
        db,
        FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
        DEFAULT_DECODE_BUDGET,
        DEFAULT_FALLBACK_DECODE_BUDGET,
        "scan".to_owned(),
        || 0_i64,
        Arc::new(SingleFlight::default()),
    );
    let existing = FilesRepo::new(worker.db.conn())
        .find_by_path(&norm)
        .expect("find")
        .expect("row");
    // 균일 시간 표본은 코덱과 무관하다: 이전의 코덱 건너뜀 표시는 무시하고 다시 만든다.
    assert!(
        !worker
            .partial_skip_hazard(&existing, &norm)
            .expect("hazard")
    );
    // 다른 건너뜀 표시는 같은 파일이면 그대로 지킨다.
    FingerprintsRepo::new(worker.db.conn())
        .set_partial_skip(file_id, &marker(super::PARTIAL_SKIP_REASON_DECODE_FAILED))
        .expect("decode-failed marker");
    assert!(
        worker
            .partial_skip_hazard(&existing, &norm)
            .expect("hazard")
    );
}

#[test]
fn confirmed_exact_full_dup_gate_stamps_marker() {
    use super::{
        DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET, DuplicateGroupsRepo, FfmpegBinaries,
        FilesRepo, Fingerprint, FingerprintsRepo, IndexingWorker, NewFile, NormalizedPath,
        SingleFlight, TrustLevel,
    };
    use dupesift_fingerprint::format::FORMAT_VERSION;
    use std::sync::Arc;

    let dir = tempfile::tempdir().expect("tempdir");
    let file_path = dir.path().join("clip.mp4");
    std::fs::write(&file_path, b"stub bytes").expect("write temp file");
    let norm = NormalizedPath::new(file_path.to_string_lossy().as_ref());

    let db = dupesift_db::open_in_memory().expect("open db");
    let file_id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: norm.clone(),
            size_bytes: 123_456,
            mtime_ns: 7_777,
            ..Default::default()
        })
        .expect("insert file row");
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: vec![1, 2, 3],
            tier2_temporal: None,
            format_version: u32::from(FORMAT_VERSION),
            created_at: 0,
        })
        .expect("seed fingerprint row");
    let other_id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new("/lib/other.mp4"),
            ..Default::default()
        })
        .expect("insert other member");
    let hash = dupesift_core::types::Blake3Hash::from_bytes([7; 32]);
    for id in [file_id, other_id] {
        db.conn()
            .execute(
                "UPDATE files SET content_hash=?1 WHERE id=?2",
                rusqlite::params![hash.as_bytes().as_slice(), id.0],
            )
            .unwrap();
    }
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id: other_id,
            tier1_global: vec![1],
            tier2_temporal: None,
            format_version: 1,
            created_at: 0,
        })
        .unwrap();
    FingerprintsRepo::new(db.conn())
        .set_partial(other_id, &[1])
        .unwrap();
    let groups = DuplicateGroupsRepo::new(db.conn());
    let gid = groups
        .create(TrustLevel::Exact, 0)
        .expect("create EXACT group");
    groups.add_member(gid, file_id).expect("add member");
    groups.add_member(gid, other_id).expect("add other member");

    let mut worker = IndexingWorker::new(
        db,
        FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
        DEFAULT_DECODE_BUDGET,
        DEFAULT_FALLBACK_DECODE_BUDGET,
        "scan".to_owned(),
        || 0_i64,
        Arc::new(SingleFlight::default()),
    );
    worker.set_partial_clips_enabled(true);

    worker
        .partial_fingerprint_file(&norm)
        .expect("exact full-dup gate returns Ok");
    let marker = FingerprintsRepo::new(worker.db.conn())
        .get_partial_skip(file_id)
        .expect("get marker")
        .expect("marker stamped");
    assert_eq!(marker.reason, super::PARTIAL_SKIP_REASON_EXACT_FULL_DUP);
    assert_eq!(marker.size_bytes, 123_456);
    assert_eq!(marker.mtime_ns, 7_777);
    assert!(
        FingerprintsRepo::new(worker.db.conn())
            .get_active_partial(file_id)
            .expect("get partial")
            .is_none(),
        "the gate skip must not populate partial_temporal",
    );
}

#[test]
fn twin_copy_stamps_marker_atomically_with_fingerprint_copy() {
    use super::{
        Blake3Hash, DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET, FfmpegBinaries,
        FilesRepo, Fingerprint, FingerprintsRepo, IndexingWorker, NewFile, NormalizedPath,
        SingleFlight,
    };
    use dupesift_core::types::HASH_LEN;
    use dupesift_fingerprint::format::FORMAT_VERSION;
    use std::sync::Arc;

    let db = dupesift_db::open_in_memory().expect("open db");
    let hash = Blake3Hash::from_bytes([0x42u8; HASH_LEN]);
    let twin_path = NormalizedPath::new("/lib/twin_original.mp4");
    let twin_id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: twin_path.clone(),
            size_bytes: 55_000,
            mtime_ns: 111,
            content_hash: Some(hash),
            ..Default::default()
        })
        .expect("insert twin file row");
    let twin_fp = Fingerprint {
        file_id: twin_id,
        tier1_global: vec![9, 9, 9],
        tier2_temporal: Some(vec![1, 1]),
        format_version: u32::from(FORMAT_VERSION),
        created_at: 0,
    };
    FingerprintsRepo::new(db.conn())
        .upsert(&twin_fp)
        .expect("seed twin fingerprint row");
    let twin = FilesRepo::new(db.conn())
        .find_by_path(&twin_path)
        .expect("find twin")
        .expect("twin row");

    let mut worker = IndexingWorker::new(
        db,
        FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
        DEFAULT_DECODE_BUDGET,
        DEFAULT_FALLBACK_DECODE_BUDGET,
        "scan".to_owned(),
        || 0_i64,
        Arc::new(SingleFlight::default()),
    );

    let copy_path = NormalizedPath::new("/lib/twin_copy.mp4");
    worker
        .index_as_twin_copy(
            &copy_path,
            &twin,
            &twin_fp,
            (55_000, 222),
            (hash, None),
            None,
        )
        .expect("index_as_twin_copy succeeds");

    let copy_id = FilesRepo::new(worker.db.conn())
        .find_by_path(&copy_path)
        .expect("find copy")
        .expect("copy row")
        .id;
    let fingerprints = FingerprintsRepo::new(worker.db.conn());
    let copied_fp = fingerprints
        .get(copy_id)
        .expect("get fp")
        .expect("fp row exists");
    assert_eq!(copied_fp.tier1_global, vec![9, 9, 9]);
    let marker = fingerprints
        .get_partial_skip(copy_id)
        .expect("get marker")
        .expect("marker stamped on the twin copy");
    assert_eq!(marker.reason, super::PARTIAL_SKIP_REASON_EXACT_FULL_DUP);
    assert_eq!(marker.size_bytes, 55_000);
    assert_eq!(marker.mtime_ns, 222);
}

#[test]
fn partial_skip_hazard_exempts_exact_full_dup_marker_even_with_matching_identity() {
    use super::{
        DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET, FfmpegBinaries, FilesRepo,
        Fingerprint, FingerprintsRepo, IndexingWorker, NewFile, NormalizedPath, PartialSkipMarker,
        SingleFlight,
    };
    use dupesift_fingerprint::format::FORMAT_VERSION;
    use std::sync::Arc;

    let db = dupesift_db::open_in_memory().expect("open db");
    let norm = NormalizedPath::new("/lib/stranded_twin.mp4");
    let file_id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: norm.clone(),
            size_bytes: 999_000,
            mtime_ns: 55_555,
            ..Default::default()
        })
        .expect("insert file row");
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: vec![1, 2, 3],
            tier2_temporal: None,
            format_version: u32::from(FORMAT_VERSION),
            created_at: 0,
        })
        .expect("seed fingerprint row");
    FingerprintsRepo::new(db.conn())
        .set_partial_skip(
            file_id,
            &PartialSkipMarker {
                reason: super::PARTIAL_SKIP_REASON_EXACT_FULL_DUP.into(),
                size_bytes: 999_000,
                mtime_ns: 55_555,
            },
        )
        .expect("seed exact-full-dup marker at current identity");
    let existing = FilesRepo::new(db.conn())
        .find_by_path(&norm)
        .expect("find")
        .expect("file row");

    let worker = IndexingWorker::new(
        db,
        FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
        DEFAULT_DECODE_BUDGET,
        DEFAULT_FALLBACK_DECODE_BUDGET,
        "scan".to_owned(),
        || 0_i64,
        Arc::new(SingleFlight::default()),
    );

    assert!(
        !worker
            .partial_skip_hazard(&existing, &norm)
            .expect("hazard check"),
        "an identity-matched exact-full-dup marker must NOT be treated as a \
             hazard — it must fall through to a live is_confirmed_full_dup re-check",
    );
}

#[test]
fn partial_retry_budget_reason_fires_only_at_the_budget() {
    use super::{
        ChangeKind, ChangeTask, NormalizedPath, PARTIAL_RETRY_BUDGET,
        PARTIAL_SKIP_REASON_RETRY_EXHAUSTED, partial_retry_budget_reason,
    };
    use dupesift_db::repo::TaskQueueRepo;

    let db = dupesift_db::open_in_memory().expect("open db");
    let kind = "scan";
    let path = NormalizedPath::new("/lib/flaky.mp4");
    let payload = ChangeTask {
        path: path.clone(),
        change: ChangeKind::PartialFingerprint,
        size_bytes: 0,
    }
    .to_payload()
    .expect("encode payload");

    assert_eq!(
        partial_retry_budget_reason(&db, kind, &path).expect("q"),
        None,
        "zero prior FAILED rows must never exhaust the budget"
    );

    let repo = TaskQueueRepo::new(db.conn());
    for _ in 0..(PARTIAL_RETRY_BUDGET - 1) {
        let id = repo
            .enqueue(&dupesift_db::repo::NewTask {
                kind: kind.to_owned(),
                priority: -200,
                payload: Some(payload.clone()),
                enqueued_at: 0,
                size_bytes: 0,
            })
            .expect("enqueue");
        repo.dequeue_next(kind, 0).expect("dq").expect("task");
        repo.mark_failed(id, 0, "io error").expect("fail");
    }
    assert_eq!(
        partial_retry_budget_reason(&db, kind, &path).expect("q"),
        None,
        "below-budget FAILED rows must keep retrying"
    );

    let id = repo
        .enqueue(&dupesift_db::repo::NewTask {
            kind: kind.to_owned(),
            priority: -200,
            payload: Some(payload.clone()),
            enqueued_at: 0,
            size_bytes: 0,
        })
        .expect("enqueue");
    repo.dequeue_next(kind, 0).expect("dq").expect("task");
    repo.mark_failed(id, 0, "io error").expect("fail");
    assert_eq!(
        partial_retry_budget_reason(&db, kind, &path).expect("q"),
        Some(PARTIAL_SKIP_REASON_RETRY_EXHAUSTED),
        "reaching PARTIAL_RETRY_BUDGET FAILED rows must exhaust the budget"
    );

    let other = NormalizedPath::new("/lib/unrelated.mp4");
    assert_eq!(
        partial_retry_budget_reason(&db, kind, &other).expect("q"),
        None,
        "an unrelated path's FAILED rows must not leak across payloads"
    );
}

#[test]
fn enqueue_partial_if_missing_triggers_only_when_on_and_absent() {
    use super::{
        ChangeKind, ChangeTask, DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET,
        FfmpegBinaries, FilesRepo, Fingerprint, FingerprintsRepo, IndexingWorker, NewFile,
        NormalizedPath, SingleFlight,
    };
    use dupesift_db::repo::{TaskQueueRepo, TaskState};
    use dupesift_fingerprint::format::FORMAT_VERSION;
    use std::sync::Arc;

    fn pending_partial_count(worker: &IndexingWorker) -> usize {
        TaskQueueRepo::new(worker.db.conn())
            .list_by_state(TaskState::Pending)
            .expect("pending tasks")
            .iter()
            .filter(|t| {
                t.payload
                    .as_deref()
                    .and_then(|p| ChangeTask::from_payload(p).ok())
                    .is_some_and(|c| c.change == ChangeKind::PartialFingerprint)
            })
            .count()
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let file_path = dir.path().join("clip.mp4");
    std::fs::write(&file_path, b"stub bytes").expect("write temp file");
    let norm = NormalizedPath::new(file_path.to_string_lossy().as_ref());

    let db = dupesift_db::open_in_memory().expect("open db");
    let file_id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: norm.clone(),
            ..Default::default()
        })
        .expect("insert file row");
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: vec![1, 2, 3],
            tier2_temporal: None,
            format_version: u32::from(FORMAT_VERSION),
            created_at: 0,
        })
        .expect("seed fingerprint row");

    let mut worker = IndexingWorker::new(
        db,
        FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
        DEFAULT_DECODE_BUDGET,
        DEFAULT_FALLBACK_DECODE_BUDGET,
        "scan".to_owned(),
        || 0_i64,
        Arc::new(SingleFlight::default()),
    );

    worker.set_partial_clips_enabled(false);
    worker
        .enqueue_partial_if_missing(&norm, file_id)
        .expect("off no-op");
    assert_eq!(pending_partial_count(&worker), 0, "OFF enqueues nothing");

    worker.set_partial_clips_enabled(true);
    worker
        .enqueue_partial_if_missing(&norm, file_id)
        .expect("on + missing enqueues");
    assert_eq!(
        pending_partial_count(&worker),
        1,
        "ON with no partial fingerprint enqueues exactly one PartialFingerprint",
    );

    worker
        .enqueue_partial_if_missing(&norm, file_id)
        .expect("re-call dedups");
    assert_eq!(
        pending_partial_count(&worker),
        1,
        "an already-queued PartialFingerprint is deduped, not duplicated",
    );

    for task in TaskQueueRepo::new(worker.db.conn())
        .list_by_state(TaskState::Pending)
        .expect("pending")
    {
        TaskQueueRepo::new(worker.db.conn())
            .mark_done(task.id, 0)
            .expect("mark done");
    }
    FingerprintsRepo::new(worker.db.conn())
        .set_partial(file_id, &[9, 9, 9])
        .expect("seed an existing partial fingerprint");
    worker
        .enqueue_partial_if_missing(&norm, file_id)
        .expect("on + present is a no-op");
    assert_eq!(
        pending_partial_count(&worker),
        0,
        "a file that already has a partial fingerprint is not re-enqueued",
    );
}

#[test]
fn partial_distance_change_rebuilds_the_partial_index_only_while_enabled() {
    use crate::TaskHandler as _;
    use crate::indexing::{FfmpegBinaries, IndexingHandler};
    let db = dupesift_db::open_in_memory().expect("open db");
    let mut handler = IndexingHandler::new(
        db,
        FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
        || 0_i64,
    )
    .with_partial_clips(true);
    assert_eq!(
        handler.partial_index.params().max_distance(),
        dupesift_core::DEFAULT_PARTIAL_MAX_DISTANCE
    );
    handler.set_partial_max_distance_live(7);
    assert_eq!(handler.partial_index.params().max_distance(), 7);

    handler.set_partial_clips_live(false);
    handler.set_partial_max_distance_live(12);
    handler.set_partial_clips_live(true);
    assert_eq!(
        handler.partial_index.params().max_distance(),
        12,
        "a distance changed while off is used when partial clips turn back on",
    );
}

#[test]
fn drain_backfill_recovers_files_missed_by_stale_off_flag() {
    use super::{
        ChangeKind, ChangeTask, FfmpegBinaries, FilesRepo, Fingerprint, FingerprintsRepo,
        IndexingHandler, NewFile, NormalizedPath, TaskHandler, encode_tier1_with_crops,
        encode_tier2,
    };
    use dupesift_core::types::Codec;
    use dupesift_db::repo::{TaskQueueRepo, TaskState};
    use dupesift_fingerprint::format::FORMAT_VERSION;
    use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
    use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};

    fn pending_partial_count(db: &dupesift_db::Database) -> usize {
        TaskQueueRepo::new(db.conn())
            .list_by_state(TaskState::Pending)
            .expect("pending tasks")
            .iter()
            .filter(|t| {
                t.payload
                    .as_deref()
                    .and_then(|p| ChangeTask::from_payload(p).ok())
                    .is_some_and(|c| c.change == ChangeKind::PartialFingerprint)
            })
            .count()
    }

    let db = dupesift_db::open_in_memory().expect("open db");
    let file_id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new("/v/missed.mp4"),
            ..Default::default()
        })
        .expect("insert active file row");
    let t1 = Tier1Fingerprint {
        duration_ms: 60_000,
        codec: Codec::H264,
        gop: GopSignature::from_durations(&[]),
        global_phash: 0x1234,
    };
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: encode_tier1_with_crops(&t1, None).expect("encode tier1"),
            tier2_temporal: None,
            format_version: u32::from(FORMAT_VERSION),
            created_at: 0,
        })
        .expect("seed fingerprint row (no partial blob)");

    let mut handler = IndexingHandler::new(
        db,
        FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
        || 0_i64,
    );

    handler.set_partial_clips_live(false);
    handler.trailing_rebuild().expect("drain rebuild (off)");
    assert_eq!(
        pending_partial_count(&handler.worker.db),
        0,
        "live OFF: drain backfill enqueues nothing",
    );

    handler.set_partial_clips_live(true);
    handler.trailing_rebuild().expect("drain rebuild (on)");
    assert_eq!(
        pending_partial_count(&handler.worker.db),
        1,
        "live ON: drain backfill recovers the file missed by the stale OFF flag",
    );

    handler
        .trailing_rebuild()
        .expect("drain rebuild (on, re-call)");
    assert_eq!(
        pending_partial_count(&handler.worker.db),
        1,
        "an already-queued PartialFingerprint is deduped, not duplicated",
    );

    for task in TaskQueueRepo::new(handler.worker.db.conn())
        .list_by_state(TaskState::Pending)
        .expect("pending")
    {
        TaskQueueRepo::new(handler.worker.db.conn())
            .mark_done(task.id, 0)
            .expect("mark done");
    }
    let partial = Tier2Fingerprint {
        scenes: vec![SceneHash {
            timestamp_ms: 0,
            phash: 0xABCD,
        }],
    };
    FingerprintsRepo::new(handler.worker.db.conn())
        .set_partial(
            file_id,
            &encode_tier2(&partial).expect("encode partial tier2"),
        )
        .expect("seed an existing partial fingerprint");
    handler
        .trailing_rebuild()
        .expect("drain rebuild (on, have_partial)");
    assert_eq!(
        pending_partial_count(&handler.worker.db),
        0,
        "have_partial converges: a file with a partial fingerprint is not re-enqueued",
    );
}

#[test]
fn drain_backfill_loop_converges_once_a_skip_marker_is_stamped() {
    use super::{FilesRepo, Fingerprint, FingerprintsRepo, NewFile, NormalizedPath};
    use crate::watcher::{ChangeKind, ChangeTask};
    use dupesift_db::repo::{PartialSkipMarker, TaskQueueRepo, TaskState};
    use dupesift_fingerprint::format::FORMAT_VERSION;

    fn pending_partial_count(db: &dupesift_db::Database) -> usize {
        TaskQueueRepo::new(db.conn())
            .list_by_state(TaskState::Pending)
            .expect("pending tasks")
            .iter()
            .filter(|t| {
                t.payload
                    .as_deref()
                    .and_then(|p| ChangeTask::from_payload(p).ok())
                    .is_some_and(|c| c.change == ChangeKind::PartialFingerprint)
            })
            .count()
    }

    let mut db = dupesift_db::open_in_memory().expect("open db");
    let file_id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new("/v/broken-stss.mp4"),
            ..Default::default()
        })
        .expect("insert active file row");
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: vec![1, 2, 3],
            tier2_temporal: None,
            format_version: u32::from(FORMAT_VERSION),
            created_at: 0,
        })
        .expect("seed fingerprint row (base index succeeded)");

    let n1 =
        crate::watcher::enqueue_partial_backfill(&mut db, "scan", 0).expect("backfill cycle 1");
    assert_eq!(
        n1, 1,
        "cycle 1: the FAILED-with-no-marker file is (re)enqueued"
    );
    assert_eq!(
        pending_partial_count(&db),
        1,
        "cycle 1 reproduces the defect: no failure memory ⇒ re-enqueued",
    );

    for task in TaskQueueRepo::new(db.conn())
        .list_by_state(TaskState::Pending)
        .expect("pending")
    {
        TaskQueueRepo::new(db.conn())
            .mark_failed(task.id, 0, "container parse error: truncated stss box")
            .expect("mark failed (mirrors task_queue after handle_change Err(e))");
    }
    assert_eq!(
        pending_partial_count(&db),
        0,
        "FAILED task leaves PENDING queue"
    );

    FingerprintsRepo::new(db.conn())
        .set_partial_skip(
            file_id,
            &PartialSkipMarker {
                reason: super::PARTIAL_SKIP_REASON_DECODE_FAILED.into(),
                size_bytes: 0,
                mtime_ns: 0,
            },
        )
        .expect("stamp skip marker");

    let n2 =
        crate::watcher::enqueue_partial_backfill(&mut db, "scan", 1).expect("backfill cycle 2");
    assert_eq!(n2, 0, "cycle 2 (GREEN): a marked file is never re-enqueued");
    assert_eq!(
        pending_partial_count(&db),
        0,
        "fix converges: the loop stops once the failure is remembered",
    );
}

#[test]
fn decode_failed_marker_self_heals_when_file_is_replaced() {
    use super::{
        FilesRepo, Fingerprint, FingerprintsRepo, IndexingWorker, NewFile, NormalizedPath,
    };
    use dupesift_db::repo::PartialSkipMarker;

    let dir = tempfile::tempdir().expect("tempdir");
    let file_path = dir.path().join("broken-stss.mp4");
    std::fs::write(&file_path, b"stub bytes").expect("write temp file");
    let norm = NormalizedPath::new(file_path.to_string_lossy().as_ref());

    let db = dupesift_db::open_in_memory().expect("open db");
    let file_id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: norm.clone(),
            size_bytes: 500_000,
            mtime_ns: 111,
            ..Default::default()
        })
        .expect("insert file row");
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: vec![1, 2, 3],
            tier2_temporal: None,
            format_version: u32::from(dupesift_fingerprint::format::FORMAT_VERSION),
            created_at: 0,
        })
        .expect("seed fingerprint row");
    FingerprintsRepo::new(db.conn())
        .set_partial_skip(
            file_id,
            &PartialSkipMarker {
                reason: super::PARTIAL_SKIP_REASON_DECODE_FAILED.into(),
                size_bytes: 500_000,
                mtime_ns: 111,
            },
        )
        .expect("stamp decode-failed marker");

    let worker = IndexingWorker::new(
        db,
        super::FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
        super::DEFAULT_DECODE_BUDGET,
        super::DEFAULT_FALLBACK_DECODE_BUDGET,
        "scan".to_owned(),
        || 0_i64,
        std::sync::Arc::new(super::SingleFlight::default()),
    );

    let unchanged = FilesRepo::new(worker.db.conn())
        .find_by_path(&norm)
        .expect("find")
        .expect("row exists");
    assert!(
        worker
            .partial_skip_hazard(&unchanged, &norm)
            .expect("hazard check"),
        "an unchanged (size, mtime) identity keeps the decode-failed marker valid",
    );

    FilesRepo::new(worker.db.conn())
        .update_metadata(
            file_id,
            &NewFile {
                path: norm.clone(),
                size_bytes: 999_999,
                mtime_ns: 222,
                ..Default::default()
            },
        )
        .expect("update_metadata replace");
    let replaced = FilesRepo::new(worker.db.conn())
        .find_by_path(&norm)
        .expect("find")
        .expect("row exists");
    assert!(
        !worker
            .partial_skip_hazard(&replaced, &norm)
            .expect("hazard check"),
        "a replaced file's drifted identity invalidates the stale decode-failed marker",
    );
}

#[test]
fn cadence_deadline_fires_before_64_slow_files_and_preserves_spacing() {
    let mut c = super::RebuildCadence {
        min_files: 16,
        min_interval_secs: 10,
        files_since: 0,
        last_rebuild_at: 0,
        last_pass_secs: 0,
    };
    for completed in 0..16 {
        assert_eq!(c.next_due_at(completed), None);
    }
    assert_eq!(c.next_due_at(16), Some(10));
    c.record_indexed(16);
    assert!(c.should_rebuild(16));
    c.reset(16, 6);
    assert_eq!(c.next_due_at(16), Some(46));
    c.record_indexed(16);
    assert!(!c.should_rebuild(45));
    assert!(c.should_rebuild(46));
}

#[test]
fn cadence_executor_reports_pass_cost_and_pending_counts() {
    use crate::TaskHandler;
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
        mpsc,
    };
    struct SlowMatcher {
        cadence: super::RebuildCadence,
        now: Arc<AtomicI64>,
        passes: mpsc::Sender<usize>,
    }
    impl TaskHandler for SlowMatcher {
        fn handle(&mut self, _: &dupesift_db::repo::Task) -> dupesift_core::Result<()> {
            unreachable!()
        }
        fn matching_cadence(&self) -> Option<super::RebuildCadence> {
            Some(self.cadence)
        }
        fn after_burst_chunk(&mut self, processed: usize, _: bool) -> dupesift_core::Result<()> {
            self.cadence.record_indexed(processed);
            let now = self.now.load(Ordering::Relaxed);
            if self.cadence.should_rebuild(now) {
                self.passes.send(self.cadence.files_since).unwrap();
                self.cadence.reset(now, 6);
            }
            Ok(())
        }
    }
    let now = Arc::new(AtomicI64::new(0));
    let (passes, seen) = mpsc::channel();
    let control = Arc::new(crate::ThrottleControl::default());
    let mut worker = crate::matching_exec::MatchingExecutor::spawn(
        Box::new(SlowMatcher {
            cadence: super::RebuildCadence {
                min_files: 16,
                min_interval_secs: 10,
                files_since: 0,
                last_rebuild_at: 0,
                last_pass_secs: 0,
            },
            now: Arc::clone(&now),
            passes,
        }),
        Arc::clone(&control),
        crate::ShutdownToken::new(),
    )
    .unwrap();
    // 파일마다 가상 시계가 1초 전진한다. 64개 전에 16개째에서 제출한다.
    for count in 1..=16 {
        now.store(count, Ordering::Relaxed);
        let due = worker
            .cadence()
            .unwrap()
            .next_due_at(usize::try_from(count).unwrap());
        assert_eq!(due.is_some_and(|due| count >= due), count == 16);
    }
    worker
        .submit(16, false, control.matching_settings())
        .unwrap();
    assert_eq!(
        seen.recv_timeout(std::time::Duration::from_secs(2))
            .unwrap(),
        16
    );
    let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while worker.is_busy() && std::time::Instant::now() < end {
        worker.collect().unwrap();
        std::thread::yield_now();
    }
    assert!(!worker.is_busy());
    assert_eq!(worker.cadence().unwrap().next_due_at(16), Some(46));
    assert_eq!(worker.cadence().unwrap().next_due_at(0), None);
    assert!(seen.try_recv().is_err());
}

#[test]
fn cadence_deadline_retains_counts_from_a_skipped_request() {
    let mut c = super::RebuildCadence {
        min_files: 16,
        min_interval_secs: 10,
        files_since: 0,
        last_rebuild_at: 100,
        last_pass_secs: 0,
    };
    c.record_indexed(12);
    assert!(!c.should_rebuild(110));
    assert_eq!(c.next_due_at(4), Some(110));
    assert_eq!(c.files_since, 12);
}

#[test]
fn full_pass_logs_wait_since_last_indexed_file() {
    use crate::TaskHandler;
    use tracing_subscriber::prelude::*;
    let log = crate::LogBuffer::new(100);
    let mut handler = super::IndexingHandler::new(
        dupesift_db::open_in_memory().unwrap(),
        super::FfmpegBinaries::new("missing-ffmpeg".into(), "missing-ffprobe".into()),
        || 100,
    );
    handler.record_indexed_completion(
        std::time::Instant::now()
            .checked_sub(std::time::Duration::from_millis(25))
            .unwrap(),
    );
    dupesift_core::tracing_init::with_test_subscriber(
        tracing_subscriber::registry().with(log.layer()),
        || {
            handler.after_match_request(1, true, false).unwrap();
        },
    );
    let records = log.snapshot(100);
    let wait = records
        .iter()
        .find_map(|record| {
            record
                .message
                .split("last_file_to_match_start_ms=")
                .nth(1)
                .and_then(|value| value.split_whitespace().next())
                .and_then(|value| value.parse::<u64>().ok())
        })
        .unwrap();
    assert!(wait >= 25);
}

#[test]
fn cadence_coordinator_respects_busy_retry_backoff() {
    use crate::TaskHandler;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct BusyPass(Arc<AtomicUsize>);
    impl TaskHandler for BusyPass {
        fn handle(&mut self, _: &dupesift_db::repo::Task) -> dupesift_core::Result<()> {
            unreachable!()
        }
        fn matching_cadence(&self) -> Option<super::RebuildCadence> {
            Some(super::RebuildCadence {
                min_files: 16,
                min_interval_secs: 10,
                files_since: 16,
                last_rebuild_at: 0,
                last_pass_secs: 0,
            })
        }
        fn after_burst_chunk(&mut self, _: usize, _: bool) -> dupesift_core::Result<()> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(dupesift_core::Error::Busy(dupesift_core::BusyKind::Other(
                "synthetic conflict".into(),
            )))
        }
    }
    struct Source(crate::ParallelWorkerConfig, Arc<AtomicUsize>);
    impl TaskHandler for Source {
        fn handle(&mut self, _: &dupesift_db::repo::Task) -> dupesift_core::Result<()> {
            unreachable!()
        }
        fn as_parallel_worker(&self) -> Option<crate::ParallelWorkerConfig> {
            Some(self.0.clone())
        }
        fn matching_handler(&self) -> dupesift_core::Result<Option<Box<dyn TaskHandler + Send>>> {
            Ok(Some(Box::new(BusyPass(Arc::clone(&self.1)))))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("backoff.db");
    let handler = super::IndexingHandler::new(
        dupesift_db::open_file(&path).unwrap(),
        super::FfmpegBinaries::new("missing-ffmpeg".into(), "missing-ffprobe".into()),
        || 100,
    );
    let attempts = Arc::new(AtomicUsize::new(0));
    let mut source = Source(handler.as_parallel_worker().unwrap(), Arc::clone(&attempts));
    let shutdown = crate::ShutdownToken::new();
    let stop = shutdown.clone();
    let thread = std::thread::spawn(move || {
        crate::Daemon::new(crate::DaemonConfig::default())
            .run(
                &mut dupesift_db::open_file(&path).unwrap(),
                &mut source,
                &stop,
                || 100,
            )
            .unwrap();
    });
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while attempts.load(Ordering::Relaxed) < 9 && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    shutdown.trigger();
    thread.join().unwrap();
    assert_eq!(
        attempts.load(Ordering::Relaxed),
        9,
        "완료 0개인 주기 타이머가 5초 재시도를 우회하면 안 된다"
    );
}

#[test]
fn cadence_requires_both_file_and_time_thresholds() {
    use super::RebuildCadence;
    let mut c = RebuildCadence {
        min_files: 3,
        min_interval_secs: 10,
        files_since: 0,
        last_rebuild_at: 100,
        last_pass_secs: 0,
    };
    assert!(!c.should_rebuild(105), "neither threshold met");
    c.record_indexed(3);
    assert!(
        !c.should_rebuild(105),
        "files met but time threshold not yet"
    );
    assert!(c.should_rebuild(110), "both thresholds met");

    c.reset(110, 0);
    assert!(
        !c.should_rebuild(200),
        "files threshold not met after reset"
    );
    c.record_indexed(2);
    assert!(!c.should_rebuild(200), "still below min_files");
    c.record_indexed(1);
    assert!(
        c.should_rebuild(200),
        "min_files reached and interval elapsed"
    );
}

#[test]
fn cadence_spaces_periodic_rebuilds_by_last_pass_cost() {
    use super::RebuildCadence;
    // 라이브러리가 커져 매칭 한 번이 30초 걸리면 10초마다 다시 돌리지 않는다.
    let mut c = RebuildCadence {
        min_files: 1,
        min_interval_secs: 10,
        files_since: 0,
        last_rebuild_at: 0,
        last_pass_secs: 0,
    };
    c.reset(1_000, 30);
    c.record_indexed(100);
    assert!(!c.should_rebuild(1_010), "min interval alone is not enough");
    assert!(
        !c.should_rebuild(1_149),
        "next pass waits 5× the last pass cost"
    );
    assert!(c.should_rebuild(1_150), "due once 5× the pass cost elapsed");

    c.reset(2_000, 0);
    c.record_indexed(1);
    assert!(
        c.should_rebuild(2_010),
        "cheap passes keep the plain minimum interval"
    );
}

#[test]
fn cadence_reset_clears_file_count_and_advances_clock() {
    use super::RebuildCadence;
    let mut c = RebuildCadence {
        min_files: 1,
        min_interval_secs: 0,
        files_since: 5,
        last_rebuild_at: 0,
        last_pass_secs: 0,
    };
    assert!(
        c.should_rebuild(0),
        "5 files, zero interval → due immediately"
    );
    c.reset(50, 0);
    assert_eq!(c.files_since, 0, "reset clears the file count");
    assert_eq!(c.last_rebuild_at, 50, "reset advances the interval clock");
    assert!(!c.should_rebuild(50), "no files indexed since reset");
}

#[test]
fn panic_message_extracts_str_and_string_payloads() {
    let str_payload: Box<dyn std::any::Any + Send> = Box::new("boom");
    assert_eq!(panic_message(str_payload.as_ref()), "boom");

    let string_payload: Box<dyn std::any::Any + Send> = Box::new(String::from("kaboom"));
    assert_eq!(panic_message(string_payload.as_ref()), "kaboom");

    let other_payload: Box<dyn std::any::Any + Send> = Box::new(42u32);
    assert_eq!(
        panic_message(other_payload.as_ref()),
        "unknown panic payload"
    );
}

#[test]
fn partial_failure_skip_reason_content_failure_returns_reason() {
    use super::{PARTIAL_SKIP_REASON_DECODE_FAILED, partial_failure_skip_reason};
    let err = dupesift_core::Error::Decode("ffmpeg decode failed: invalid NAL unit".into());
    assert_eq!(
        partial_failure_skip_reason(&err),
        Some(PARTIAL_SKIP_REASON_DECODE_FAILED),
        "a genuine content-decode failure must be skip-marked",
    );
}

#[test]
fn partial_failure_skip_reason_timeout_returns_none() {
    use super::partial_failure_skip_reason;
    let timeout_msg = format!(
        "ffmpeg/ffprobe {} {:.1} s — child killed and reaped",
        dupesift_parser::fallback::TIMEOUT_TOKEN,
        0.3_f64,
    );
    let err = dupesift_core::Error::Decode(timeout_msg);
    assert!(
        partial_failure_skip_reason(&err).is_none(),
        "a timeout-class Decode error must never be skip-marked (recall guard)",
    );
}

#[test]
fn partial_failure_skip_reason_io_error_returns_none() {
    use super::partial_failure_skip_reason;
    let err = dupesift_core::Error::Io(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "ffmpeg not found",
    ));
    assert!(
        partial_failure_skip_reason(&err).is_none(),
        "an I/O error must never be skip-marked",
    );
}

#[test]
fn partial_failure_skip_reason_parse_and_busy_return_none() {
    use super::partial_failure_skip_reason;
    assert!(
        partial_failure_skip_reason(&dupesift_core::Error::Parse("bad ebml".into())).is_none(),
        "Parse error must not be skip-marked",
    );
    assert!(
        partial_failure_skip_reason(&dupesift_core::Error::Busy(dupesift_core::BusyKind::Other(
            "gate at capacity".into()
        )))
        .is_none(),
        "Busy must not be skip-marked",
    );
}

#[test]
fn partial_failure_skip_reason_after_retry_covers_post_retry_parse_only() {
    use super::{PARTIAL_SKIP_REASON_DECODE_FAILED, partial_failure_skip_reason_after_retry};

    assert!(
        partial_failure_skip_reason_after_retry(
            &dupesift_core::Error::Parse("truncated stss box".into()),
            false,
        )
        .is_none(),
        "a Parse error must not be skip-marked before a retry has been attempted",
    );

    assert_eq!(
        partial_failure_skip_reason_after_retry(
            &dupesift_core::Error::Parse("truncated stss box".into()),
            true,
        ),
        Some(PARTIAL_SKIP_REASON_DECODE_FAILED),
        "a Parse error that survives the pure-ffmpeg retry must converge to a skip marker",
    );

    assert!(
        partial_failure_skip_reason_after_retry(
            &dupesift_core::Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "ffmpeg not found",
            )),
            true,
        )
        .is_none(),
        "an I/O error must never be skip-marked, even after a retry attempt",
    );
    assert!(
        partial_failure_skip_reason_after_retry(
            &dupesift_core::Error::Busy(dupesift_core::BusyKind::Other("gate at capacity".into())),
            true,
        )
        .is_none(),
        "Busy must never be skip-marked, even after a retry attempt",
    );

    assert_eq!(
        partial_failure_skip_reason_after_retry(
            &dupesift_core::Error::Decode("ffmpeg decode failed: invalid NAL unit".into()),
            false,
        ),
        Some(PARTIAL_SKIP_REASON_DECODE_FAILED),
        "a Decode content failure skip-marks regardless of retried",
    );
}

#[test]
fn partial_failure_skip_reason_untokened_unsupported_returns_none() {
    use super::partial_failure_skip_reason;
    assert!(
        partial_failure_skip_reason(&dupesift_core::Error::Unsupported(
            "native HEVC: tiles not supported".into()
        ))
        .is_none(),
        "a mid-stream native feature gap must retry, not skip-mark a fast-path file",
    );
    assert!(
        partial_failure_skip_reason(&dupesift_core::Error::Unsupported(
            "ffprobe binary not available".into()
        ))
        .is_none(),
        "a missing-binary Unsupported is environmental and must retry, not skip-mark",
    );
}

#[test]
fn classify_reindex_failure_timeout_is_transient_suppressed() {
    use super::{ReindexFailureClass, classify_reindex_failure};
    let last_error = format!(
        "decode error: ffmpeg/ffprobe {} {:.1} s — child killed and reaped",
        dupesift_parser::fallback::TIMEOUT_TOKEN,
        90.0_f64,
    );
    assert_eq!(
        classify_reindex_failure(&last_error, 3),
        ReindexFailureClass::TransientSuppressed,
        "a timeout reindex failure must stay suppressed, \
             never surfaced as permanent",
    );
}

#[test]
fn classify_reindex_failure_corrupt_content_is_permanent_surface() {
    use super::{ReindexFailureClass, classify_reindex_failure};
    let last_error = "decode error: ffmpeg decode failed: invalid NAL unit (corrupt)";
    assert_eq!(
        classify_reindex_failure(last_error, 1),
        ReindexFailureClass::PermanentSurface,
        "a genuine non-timeout decode failure on stable content must be surfaced",
    );
}

#[test]
fn classify_reindex_failure_lock_and_busy_are_transient() {
    use super::{
        BASE_DECODE_GATE_BUSY_REASON, PARTIAL_GATE_BUSY_REASON, ReindexFailureClass,
        classify_reindex_failure,
    };
    for last_error in [
        "resource busy or locked: file is being written".to_owned(),
        "database error: database is locked".to_owned(),
        format!("decode error: {BASE_DECODE_GATE_BUSY_REASON}"),
        format!("decode error: {PARTIAL_GATE_BUSY_REASON}"),
    ] {
        assert_eq!(
            classify_reindex_failure(&last_error, 5),
            ReindexFailureClass::TransientSuppressed,
            "a lock/Busy reindex failure must stay suppressed: {last_error}",
        );
    }
}

#[test]
fn classify_reindex_failure_non_token_residual_defaults_permanent() {
    use super::{QUARANTINE_ATTEMPT_THRESHOLD, ReindexFailureClass, classify_reindex_failure};
    for last_error in [
        "container parse error: bad ebml header",
        "I/O error: permission denied",
        "unsupported: vp9 container variant",
        "",
        "task failed",
    ] {
        assert_eq!(
            classify_reindex_failure(last_error, QUARANTINE_ATTEMPT_THRESHOLD),
            ReindexFailureClass::PermanentSurface,
            "an ambiguous non-token residual must default to permanent/surface: {last_error:?}",
        );
    }
}

#[test]
fn classify_reindex_failure_below_threshold_is_transient() {
    use super::{ReindexFailureClass, classify_reindex_failure};
    assert_eq!(
        classify_reindex_failure("decode error: invalid NAL", 0),
        ReindexFailureClass::TransientSuppressed,
        "below the stability threshold a non-token failure is not yet permanent",
    );
}

fn parser_fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("dupesift-parser")
        .join("tests")
        .join("fixtures")
        .join(name)
}

/// 실제 외부 미디어 도구가 필요한 테스트는 개발자 환경의 우연한 설치 상태에 의존하지 않는다.
/// 명시적 override가 없으면 체크섬으로 고정된 저장소 vendor 번들을 먼저 사용하고,
/// 번들이 아직 내려받아지지 않은 환경에서만 일반 실행 파일 탐색으로 넘어간다.
// The hwaccel flag is per thread in test builds (thumbnails::set_hwaccel_enabled), so another test
// turning it on cannot mix GPU decode into this one and no lock is needed.
fn test_ffmpeg_binaries() -> Option<super::FfmpegBinaries> {
    find_test_ffmpeg_binaries()
}

/// 테스트용 FFmpeg. 번들·환경 변수에서 찾지 못하면 PATH의 `ffmpeg`를 쓴다. `DUPESIFT_REQUIRE_FFMPEG`가
/// 있으면 `find_test_ffmpeg_binaries`가 먼저 실패하므로 `PATH`의 다른 실행 파일로 넘어가지 않는다.
fn test_ffmpeg_or_path() -> super::FfmpegBinaries {
    find_test_ffmpeg_binaries()
        .unwrap_or_else(|| super::FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()))
}

/// 원본(키프레임) 디코더 경로를 검사하는 테스트는 균일 시간 표본(기본값)에서는 그 경로를 타지 않는다.

#[test]
fn retry_partial_via_pure_ffmpeg_fallback_matches_manual_fallback_fold() {
    use super::{DecodeConcurrency, PartialBuilder, retry_partial_via_pure_ffmpeg_fallback};
    use dupesift_parser::fallback::{
        decode_sparse_strided_with_streaming, probe_fallback_cancellable,
    };

    let Some(bins) = test_ffmpeg_binaries() else {
        eprintln!(concat!(
            "SKIP retry_partial_via_pure_ffmpeg_fallback: FFmpeg unavailable; ",
            "run scripts/fetch-ffmpeg.ps1 or set DUPESIFT_FFMPEG_DIR",
        ));
        return;
    };
    let budget = 16usize;
    let conc = DecodeConcurrency::serial();
    let path = parser_fixture("black_320x180_30fps_1s.mp4");
    assert!(
        path.exists(),
        "retry_partial_via_pure_ffmpeg_fallback: fixture missing"
    );

    let retried =
        retry_partial_via_pure_ffmpeg_fallback(&bins, &path, budget, &conc, Cancel::default())
            .expect("resolved FFmpeg retry decode must succeed");
    let super::PartialBuildOutcome::Built(retried_blob) = retried else {
        panic!("content fixture must yield a partial fingerprint");
    };

    let meta = probe_fallback_cancellable(&bins, &path, Cancel::default())
        .expect("resolved ffprobe reference probe must succeed");
    let duration_ms = meta.duration.unwrap().as_millis();
    let mut builder = PartialBuilder::default();
    decode_sparse_strided_with_streaming(
        &bins,
        &path,
        duration_ms,
        meta.resolution.width,
        meta.resolution.height,
        budget,
        &meta.codec,
        meta.fps_x1000,
        meta.has_b_frames,
        meta.display_rotation_degrees,
        &conc,
        Cancel::default(),
        false,
        |frame| {
            builder.push(frame.timestamp_ms, frame.width, frame.height, &frame.pixels);
            Ok(())
        },
    )
    .expect("reference direct-fallback decode must succeed");
    let (reference, crops, mirrors) = builder.builder.finish_with_views();
    let reference_blob = builder.motion.append(
        dupesift_fingerprint::format::encode_tier2_with_views(&reference, &crops, &mirrors)
            .expect("reference encode must succeed")
            .0,
    );

    assert_eq!(
        retried_blob, reference_blob,
        "§J: retry-path partial fingerprint must be byte-identical to a manual \
             pure-fallback fold using the same trim + Tier2Builder",
    );
}

#[test]
fn exact_only_indexes_without_probe_decode_or_audio() {
    let dir = tempfile::tempdir().unwrap();
    let path = super::NormalizedPath::new(dir.path().join("synthetic.mp4"));
    std::fs::write(path.to_native_path(), b"not a video").unwrap();
    let mut worker = super::IndexingWorker::new(
        dupesift_db::open_in_memory().unwrap(),
        super::FfmpegBinaries::new("missing-ffmpeg".into(), "missing-ffprobe".into()),
        8,
        8,
        "scan".into(),
        || 0,
        std::sync::Arc::new(super::SingleFlight::default()),
    );
    worker.set_analysis_requirements(crate::AnalysisRequirements::new(true, false, false).unwrap());
    let task = dupesift_db::repo::TaskQueueRepo::new(worker.db.conn())
        .enqueue(&dupesift_db::repo::NewTask {
            kind: "scan".into(),
            priority: 0,
            payload: None,
            enqueued_at: 0,
            size_bytes: 0,
        })
        .unwrap();
    worker.index_file(&path, false, task).unwrap();
    let file = super::FilesRepo::new(worker.db.conn())
        .find_by_path(&path)
        .unwrap()
        .unwrap();
    assert!(file.codec.is_none());
    assert!(
        super::FingerprintsRepo::new(worker.db.conn())
            .get(file.id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn index_file_cancelled_writes_no_fingerprint() {
    use super::{
        DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET, FfmpegBinaries, FilesRepo,
        IndexingWorker, NormalizedPath, SingleFlight,
    };
    use crate::throttle::ThrottleControl;
    use crate::watcher::{ChangeKind, ChangeTask};
    use std::sync::Arc;

    let fixture = parser_fixture("black_320x180_30fps_1s.mp4");
    assert!(
        fixture.exists(),
        "index_file_cancelled_writes_no_fingerprint: fixture missing"
    );
    let norm = NormalizedPath::new(&fixture);
    assert!(
        norm.to_native_path().exists(),
        "index_file_cancelled_writes_no_fingerprint: path round-trip failed"
    );

    let db = dupesift_db::open_in_memory().expect("open db");
    let mut worker = IndexingWorker::new(
        db,
        FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
        DEFAULT_DECODE_BUDGET,
        DEFAULT_FALLBACK_DECODE_BUDGET,
        "scan".to_owned(),
        || 0_i64,
        Arc::new(SingleFlight::default()),
    );
    let ctrl = Arc::new(ThrottleControl::default());
    ctrl.set_indexing_enabled(false);
    worker.set_cancel_source(Arc::clone(&ctrl));

    let task_id = dupesift_db::repo::TaskQueueRepo::new(worker.db.conn())
        .enqueue(&dupesift_db::repo::NewTask {
            kind: "scan".to_owned(),
            priority: 0,
            payload: None,
            enqueued_at: 0,
            size_bytes: 0,
        })
        .expect("enqueue task");
    let change = ChangeTask {
        path: norm.clone(),
        change: ChangeKind::Upsert,
        size_bytes: 0,
    };
    match worker.handle_change(&change, task_id) {
        Err(Error::Cancelled) => {}
        Err(other) => {
            panic!("index_file_cancelled_writes_no_fingerprint: {other}");
        }
        Ok(()) => panic!("a paused Upsert must not complete the index"),
    }
    assert!(
        FilesRepo::new(worker.db.conn())
            .find_by_path(&norm)
            .expect("find_by_path")
            .is_none(),
        "a cancelled base-index decode must not write a files row (or fingerprint)",
    );
}

#[test]
fn densify_cancelled_preserves_existing_fingerprint() {
    use super::{
        DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET, FfmpegBinaries, FilesRepo,
        Fingerprint, FingerprintsRepo, IndexingWorker, NewFile, NormalizedPath, SingleFlight,
    };
    use crate::throttle::ThrottleControl;
    use crate::watcher::{ChangeKind, ChangeTask};
    use dupesift_fingerprint::format::FORMAT_VERSION;
    use std::sync::Arc;

    let fixture = parser_fixture("black_320x180_30fps_1s.mp4");
    assert!(
        fixture.exists(),
        "densify_cancelled_preserves_existing_fingerprint: fixture missing"
    );
    let norm = NormalizedPath::new(&fixture);
    assert!(
        norm.to_native_path().exists(),
        "densify_cancelled_preserves_existing_fingerprint: path round-trip"
    );

    let db = dupesift_db::open_in_memory().expect("open db");
    let file_id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: norm.clone(),
            size_bytes: 1_000,
            ..Default::default()
        })
        .expect("insert file row");
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: vec![9, 9, 9],
            tier2_temporal: Some(vec![7, 7, 7]),
            format_version: u32::from(FORMAT_VERSION),
            created_at: 0,
        })
        .expect("seed fingerprint");

    let mut legacy_partial = dupesift_fingerprint::format::encode_tier2(
        &dupesift_fingerprint::Tier2Fingerprint::default(),
    )
    .unwrap();
    legacy_partial[4] = FORMAT_VERSION - 1;
    FingerprintsRepo::new(db.conn())
        .set_partial(file_id, &legacy_partial)
        .unwrap();

    let mut worker = IndexingWorker::new(
        db,
        FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
        DEFAULT_DECODE_BUDGET,
        DEFAULT_FALLBACK_DECODE_BUDGET,
        "scan".to_owned(),
        || 0_i64,
        Arc::new(SingleFlight::default()),
    );
    let ctrl = Arc::new(ThrottleControl::default());
    ctrl.set_indexing_enabled(false);
    worker.set_cancel_source(Arc::clone(&ctrl));
    worker.set_partial_clips_enabled(true);

    let change = ChangeTask {
        path: norm.clone(),
        change: ChangeKind::Densify,
        size_bytes: 0,
    };
    match worker.handle_change(&change, 0) {
        Err(Error::Cancelled) => {}
        Err(other) => {
            panic!("densify_cancelled_preserves_existing_fingerprint: {other}");
        }
        Ok(()) => panic!("a paused densify must not complete"),
    }
    let fp = FingerprintsRepo::new(worker.db.conn())
        .get(file_id)
        .expect("get fingerprint")
        .expect("fingerprint still present");
    assert_eq!(
        fp.tier1_global,
        vec![9, 9, 9],
        "tier1 must be the seeded blob (untouched)"
    );
    assert_eq!(
        fp.tier2_temporal,
        Some(vec![7, 7, 7]),
        "tier2 must be the seeded blob (untouched)",
    );
    assert!(matches!(
        worker.partial_fingerprint_file(&norm),
        Err(Error::Cancelled)
    ));
    assert_eq!(
        FingerprintsRepo::new(worker.db.conn())
            .get_active_partial(file_id)
            .unwrap(),
        Some(legacy_partial),
        "cancelled v3-to-v4 partial refresh retains usable old evidence",
    );
}

#[test]
fn index_file_liveness_gate_rolls_back_when_task_deleted() {
    use super::{
        DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET, FilesRepo, IndexingWorker,
        NormalizedPath, SingleFlight,
    };
    use crate::watcher::{ChangeKind, ChangeTask};
    use std::sync::Arc;

    let fixture = parser_fixture("black_320x180_30fps_1s.mp4");
    assert!(
        fixture.exists(),
        "index_file_liveness_gate: fixture missing"
    );
    let norm = NormalizedPath::new(&fixture);
    assert!(
        norm.to_native_path().exists(),
        "index_file_liveness_gate: path round-trip failed"
    );

    let db = dupesift_db::open_in_memory().expect("open db");
    let mut worker = IndexingWorker::new(
        db,
        test_ffmpeg_or_path(),
        DEFAULT_DECODE_BUDGET,
        DEFAULT_FALLBACK_DECODE_BUDGET,
        "scan".to_owned(),
        || 0_i64,
        Arc::new(SingleFlight::default()),
    );
    let change = ChangeTask {
        path: norm.clone(),
        change: ChangeKind::Upsert,
        size_bytes: 0,
    };
    match worker.handle_change(&change, 999) {
        Err(Error::Cancelled) => {}
        Err(other) => {
            panic!("index_file_liveness_gate: {other}");
        }
        Ok(()) => panic!("a deleted task must roll the base store back, not complete"),
    }
    assert!(
        FilesRepo::new(worker.db.conn())
            .find_by_path(&norm)
            .expect("find_by_path")
            .is_none(),
        "the liveness gate must prevent a phantom active files row",
    );
}

#[cfg(test)]
mod purge_ungroups_removed_file {
    use super::super::{
        DuplicateGroupsRepo, FfmpegBinaries, FilesRepo, Fingerprint, FingerprintsRepo,
        IndexingHandler, NewFile, TrustLevel,
    };
    use dupesift_core::types::{Blake3Hash, FileId, NormalizedPath};
    use dupesift_db::Database;

    const T0: i64 = 1_700_000_000;

    fn now_t0() -> i64 {
        T0
    }

    fn seed_hashed(db: &Database, path: &str, tag: u8) -> FileId {
        let id = FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new(path),
                size_bytes: 1_000,
                content_hash: Some(Blake3Hash::from_bytes([tag; 32])),
                ..Default::default()
            })
            .expect("insert file row");
        FingerprintsRepo::new(db.conn())
            .upsert(&Fingerprint {
                file_id: id,
                tier1_global: vec![tag, tag, tag],
                tier2_temporal: None,
                format_version: 1,
                created_at: T0,
            })
            .expect("upsert fingerprint");
        id
    }

    fn handler_over(db: Database) -> IndexingHandler {
        IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
    }

    fn assert_cache_preserved(db: &Database, id: FileId, tag: u8) {
        let file = FilesRepo::new(db.conn())
            .get(id)
            .expect("get file")
            .expect("file row survives soft-delete");
        assert_eq!(
            file.content_hash,
            Some(Blake3Hash::from_bytes([tag; 32])),
            "content_hash must be preserved for re-add efficiency",
        );
        assert!(
            FingerprintsRepo::new(db.conn())
                .get(id)
                .expect("get fingerprint")
                .is_some(),
            "fingerprint row must be preserved",
        );
    }

    fn register_folders(db: &Database, folders: Vec<String>) {
        let settings = dupesift_ipc::DaemonSettings {
            scan_folders: folders,
            ..Default::default()
        };
        crate::settings::save(db, &settings).expect("save settings");
    }

    fn is_active(db: &Database, path: &NormalizedPath) -> bool {
        FilesRepo::new(db.conn())
            .find_by_path(path)
            .expect("find")
            .is_some_and(|f| f.deleted_at.is_none())
    }

    #[test]
    fn stale_remove_for_a_file_in_a_re_registered_folder_keeps_the_index_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("clip.mp4");
        std::fs::write(&file, b"video").expect("write file");
        let root = NormalizedPath::new(dir.path());
        let path = NormalizedPath::new(&file);
        let db = dupesift_db::open_in_memory().expect("open db");
        seed_hashed(&db, path.as_str(), 0xc1);
        register_folders(&db, vec![root.as_str().to_owned()]);

        let mut handler = handler_over(db);
        handler.worker.purge_file(&path).expect("purge");
        assert!(
            is_active(&handler.worker.db, &path),
            "a Remove left over from before the folder was re-added must not soft-delete a file that is still there",
        );
    }

    #[test]
    fn remove_for_an_excluded_folder_soft_deletes_an_existing_file_under_a_registered_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("skip")).expect("mkdir");
        let file = dir.path().join("skip").join("clip.mp4");
        std::fs::write(&file, b"video").expect("write file");
        let path = NormalizedPath::new(&file);
        let db = dupesift_db::open_in_memory().expect("open db");
        seed_hashed(&db, path.as_str(), 0xc4);
        let settings = dupesift_ipc::DaemonSettings {
            scan_folders: vec![NormalizedPath::new(dir.path()).as_str().to_owned()],
            exclude_rules: vec!["skip".to_owned()],
            ..dupesift_ipc::DaemonSettings::default()
        };
        crate::settings::save(&db, &settings).expect("save settings");

        let mut handler = handler_over(db);
        handler.worker.purge_file(&path).expect("purge");
        assert!(
            !is_active(&handler.worker.db, &path),
            "a file under a newly excluded folder leaves the index although it is on disk",
        );
    }

    #[test]
    fn remove_for_an_unregistered_folder_still_soft_deletes_an_existing_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("clip.mp4");
        std::fs::write(&file, b"video").expect("write file");
        let path = NormalizedPath::new(&file);
        let db = dupesift_db::open_in_memory().expect("open db");
        seed_hashed(&db, path.as_str(), 0xc2);
        register_folders(&db, Vec::new());

        let mut handler = handler_over(db);
        handler.worker.purge_file(&path).expect("purge");
        assert!(
            !is_active(&handler.worker.db, &path),
            "a removed (unregistered) folder's files leave the index even though they exist on disk",
        );
    }

    #[test]
    fn remove_for_a_missing_file_soft_deletes_even_under_a_registered_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = NormalizedPath::new(dir.path().join("gone.mp4"));
        let db = dupesift_db::open_in_memory().expect("open db");
        seed_hashed(&db, path.as_str(), 0xc3);
        register_folders(
            &db,
            vec![NormalizedPath::new(dir.path()).as_str().to_owned()],
        );

        let mut handler = handler_over(db);
        handler.worker.purge_file(&path).expect("purge");
        assert!(
            !is_active(&handler.worker.db, &path),
            "a deleted file leaves the index"
        );
    }

    #[test]
    fn purging_one_of_two_members_deletes_the_now_undersized_group() {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");
        let f1 = seed_hashed(&db, "/lib/a.mp4", 0xa1);
        let f2 = seed_hashed(&db, "/lib/b.mp4", 0xb2);
        let gid = {
            let groups = DuplicateGroupsRepo::new(db.conn());
            let gid = groups.create(TrustLevel::Exact, T0).expect("create group");
            groups.add_member(gid, f1).expect("add f1");
            groups.add_member(gid, f2).expect("add f2");
            gid
        };

        let mut handler = handler_over(db);
        handler
            .worker
            .purge_file(&NormalizedPath::new("/lib/a.mp4"))
            .expect("purge removed file");

        let db = &handler.worker.db;
        let groups = DuplicateGroupsRepo::new(db.conn());
        assert!(
            groups.get(gid).expect("get group").is_none(),
            "the EXACT group drops once it falls below two members",
        );
        assert!(
            groups
                .find_groups_containing(f2)
                .expect("groups of survivor")
                .is_empty(),
            "the surviving member is no longer attached to the dropped group",
        );
        assert_cache_preserved(db, f1, 0xa1);
        assert_cache_preserved(db, f2, 0xb2);
    }

    #[test]
    fn purging_one_of_three_members_keeps_the_still_valid_group() {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");
        let f1 = seed_hashed(&db, "/lib/a.mp4", 0xa1);
        let f2 = seed_hashed(&db, "/lib/b.mp4", 0xb2);
        let f3 = seed_hashed(&db, "/lib/c.mp4", 0xc3);
        let gid = {
            let groups = DuplicateGroupsRepo::new(db.conn());
            let gid = groups.create(TrustLevel::Exact, T0).expect("create group");
            groups.add_member(gid, f1).expect("add f1");
            groups.add_member(gid, f2).expect("add f2");
            groups.add_member(gid, f3).expect("add f3");
            gid
        };

        let mut handler = handler_over(db);
        handler
            .worker
            .purge_file(&NormalizedPath::new("/lib/a.mp4"))
            .expect("purge removed file");

        let db = &handler.worker.db;
        let groups = DuplicateGroupsRepo::new(db.conn());
        assert_eq!(
            groups.list_members(gid).expect("members"),
            vec![f2, f3],
            "only the removed file is unlinked; the 2-member group survives",
        );
        assert_cache_preserved(db, f1, 0xa1);
    }
}

#[cfg(test)]
mod force_rescan_eager_teardown {
    use super::super::{
        DuplicateGroupsRepo, FfmpegBinaries, FilesRepo, IndexingHandler, NewFile, RegroupQueueRepo,
        TrustLevel,
    };
    use crate::bridge::force_rescan_teardown;
    use crate::watcher::{ChangeKind, ChangeTask};
    use dupesift_core::types::{Blake3Hash, NormalizedPath};

    const T0: i64 = 1_700_000_000;

    fn now_t0() -> i64 {
        T0
    }

    fn exact_groups(db: &dupesift_db::Database) -> Vec<Vec<i64>> {
        let repo = DuplicateGroupsRepo::new(db.conn());
        let mut out: Vec<Vec<i64>> = repo
            .list_all()
            .expect("list groups")
            .into_iter()
            .filter(|g| g.trust_level == TrustLevel::Exact)
            .map(|g| {
                let mut members: Vec<i64> = repo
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
    fn teardown_blocks_resurrection_then_reverify_reforms() {
        let db = dupesift_db::open_in_memory().expect("open db");
        let (a, b) = {
            let files = FilesRepo::new(db.conn());
            let a = files
                .insert(&NewFile {
                    path: NormalizedPath::new("/v/fr_a.mp4"),
                    size_bytes: 7,
                    content_hash: Some(Blake3Hash::from_bytes([0xCC; 32])),
                    ..Default::default()
                })
                .expect("insert a");
            let b = files
                .insert(&NewFile {
                    path: NormalizedPath::new("/v/fr_b.mp4"),
                    size_bytes: 7,
                    content_hash: Some(Blake3Hash::from_bytes([0xCC; 32])),
                    ..Default::default()
                })
                .expect("insert b");
            let groups = DuplicateGroupsRepo::new(db.conn());
            let gid = groups.create(TrustLevel::Exact, T0).expect("create group");
            groups.add_member(gid, a).expect("add a");
            groups.add_member(gid, b).expect("add b");
            (a, b)
        };

        let changes: Vec<ChangeTask> = ["/v/fr_a.mp4", "/v/fr_b.mp4"]
            .iter()
            .map(|p| ChangeTask {
                path: NormalizedPath::new(p),
                change: ChangeKind::ForceUpsert,
                size_bytes: 7,
            })
            .collect();
        let mut db = db;
        let revision = |db: &dupesift_db::Database| {
            dupesift_db::repo::SystemMetadataRepo::new(db.conn())
                .groups_revision()
                .expect("groups revision")
        };
        let before = revision(&db);
        force_rescan_teardown(&mut db, &changes).expect("teardown");
        assert!(
            exact_groups(&db).is_empty(),
            "teardown drops the group immediately",
        );
        // 화면·클러스터 캐시는 groups_revision 변화로만 다시 읽는다. 일시정지로 다음 매칭 패스가
        // 늦으면 지워진 그룹이 계속 보였다.
        assert!(
            revision(&db) > before,
            "teardown must bump groups_revision in the same transaction"
        );
        let after = revision(&db);
        force_rescan_teardown(&mut db, &changes).expect("teardown without groups");
        assert_eq!(
            revision(&db),
            after,
            "a teardown that changes no group leaves the revision alone"
        );

        let mut handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_partial_clips(false);
        handler.rebuild_matches().expect("rebuild before re-verify");
        assert!(
            exact_groups(&handler.worker.db).is_empty(),
            "a rebuild before re-verification must not resurrect the \
                 group from stale artefacts",
        );

        {
            let files = FilesRepo::new(handler.worker.db.conn());
            files
                .set_content_hash(a, Blake3Hash::from_bytes([0xDD; 32]))
                .expect("rehash a");
            files
                .set_content_hash(b, Blake3Hash::from_bytes([0xDD; 32]))
                .expect("rehash b");
            let regroup = RegroupQueueRepo::new(handler.worker.db.conn());
            regroup.mark(a, T0).expect("mark a");
            regroup.mark(b, T0).expect("mark b");
        }
        handler.rebuild_matches().expect("rebuild after re-verify");
        assert_eq!(
            exact_groups(&handler.worker.db),
            vec![vec![a.0, b.0]],
            "re-verified evidence must re-form the group (progressive \
                 repopulate, )",
        );
    }
}

#[cfg(test)]
mod force_rescan_ungroups_content_change {
    use super::super::{
        DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET, DuplicateGroupsRepo, FilesRepo,
        IndexingWorker, NewFile, NormalizedPath, SingleFlight, TrustLevel,
    };
    use crate::watcher::{ChangeKind, ChangeTask};
    use dupesift_core::types::{Blake3Hash, FileId};
    use dupesift_db::repo::{NewTask, TaskQueueRepo};
    use std::sync::Arc;

    fn fresh_worker(db: dupesift_db::Database) -> IndexingWorker {
        IndexingWorker::new(
            db,
            super::test_ffmpeg_or_path(),
            DEFAULT_DECODE_BUDGET,
            DEFAULT_FALLBACK_DECODE_BUDGET,
            "scan".to_owned(),
            || 0_i64,
            Arc::new(SingleFlight::default()),
        )
    }

    fn live_task(worker: &IndexingWorker) -> i64 {
        TaskQueueRepo::new(worker.db.conn())
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: 0,
                payload: None,
                enqueued_at: 0,
                size_bytes: 0,
            })
            .expect("enqueue task")
    }

    fn try_index(
        worker: &mut IndexingWorker,
        norm: &NormalizedPath,
        force: bool,
        task: i64,
    ) -> bool {
        let kind = if force {
            ChangeKind::ForceUpsert
        } else {
            ChangeKind::Upsert
        };
        let change = ChangeTask {
            path: norm.clone(),
            change: kind,
            size_bytes: 0,
        };
        match worker.handle_change(&change, task) {
            Ok(()) => true,
            Err(other) => panic!("force_rescan_ungroups_content_change: {other}"),
        }
    }

    fn seed_exact_group(
        db: &dupesift_db::Database,
        primary: FileId,
        hash: Option<Blake3Hash>,
    ) -> (i64, FileId) {
        let sibling = FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new("/lib/exact-twin.mp4"),
                size_bytes: 1_000,
                content_hash: hash,
                ..Default::default()
            })
            .expect("insert sibling row");
        let groups = DuplicateGroupsRepo::new(db.conn());
        let gid = groups.create(TrustLevel::Exact, 0).expect("create group");
        groups.add_member(gid, primary).expect("add primary");
        groups.add_member(gid, sibling).expect("add sibling");
        (gid, sibling)
    }

    #[test]
    fn content_change_unlinks_member_and_drops_undersized_group() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("clip.mp4");
        let fixture_a = super::parser_fixture("black_320x180_30fps_1s.mp4");
        let fixture_b = super::parser_fixture("h264-native-e2e/testsrc2_160_90.mp4");
        assert!(
            fixture_a.exists() && fixture_b.exists(),
            "content_change_unlinks_member: fixtures missing"
        );
        std::fs::copy(&fixture_a, &p).expect("seed clip with content A");
        let norm = NormalizedPath::new(&p);
        assert!(
            norm.to_native_path().exists(),
            "content_change_unlinks_member: path round-trip failed"
        );

        let db = dupesift_db::open_in_memory().expect("open db");
        let mut worker = fresh_worker(db);
        let task = live_task(&worker);
        if !try_index(&mut worker, &norm, false, task) {
            return;
        }

        let file = FilesRepo::new(worker.db.conn())
            .find_by_path(&norm)
            .expect("find_by_path")
            .expect("indexed file row");
        let (gid, _sibling) = seed_exact_group(&worker.db, file.id, file.content_hash);

        std::fs::copy(&fixture_b, &p).expect("overwrite clip with content B");
        if !try_index(&mut worker, &norm, true, task) {
            return;
        }

        let groups = DuplicateGroupsRepo::new(worker.db.conn());
        assert!(
            groups
                .find_groups_containing(file.id)
                .expect("groups of changed file")
                .is_empty(),
            "a force re-scan whose content changed must un-group the file",
        );
        assert!(
            groups.get(gid).expect("get group").is_none(),
            "the stale EXACT group drops once it falls below two members",
        );
    }

    #[test]
    fn unchanged_force_reindex_leaves_the_group_intact() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("clip.mp4");
        let fixture_a = super::parser_fixture("black_320x180_30fps_1s.mp4");
        assert!(
            fixture_a.exists(),
            "unchanged_force_reindex: fixture missing"
        );
        std::fs::copy(&fixture_a, &p).expect("seed clip");
        let norm = NormalizedPath::new(&p);
        assert!(
            norm.to_native_path().exists(),
            "unchanged_force_reindex: path round-trip failed"
        );

        let db = dupesift_db::open_in_memory().expect("open db");
        let mut worker = fresh_worker(db);
        let task = live_task(&worker);
        if !try_index(&mut worker, &norm, false, task) {
            return;
        }

        let file = FilesRepo::new(worker.db.conn())
            .find_by_path(&norm)
            .expect("find_by_path")
            .expect("indexed file row");
        let (gid, sibling) = seed_exact_group(&worker.db, file.id, file.content_hash);

        if !try_index(&mut worker, &norm, true, task) {
            return;
        }

        let groups = DuplicateGroupsRepo::new(worker.db.conn());
        assert!(
            groups.get(gid).expect("get group").is_some(),
            "the group must survive an unchanged force re-index",
        );
        assert_eq!(
            groups.list_members(gid).expect("members"),
            vec![file.id, sibling],
            "an unchanged force re-index must not disturb group membership",
        );
    }
}

#[cfg(test)]
mod force_rescan_purges_deleted_member {
    use super::super::{
        DEFAULT_DECODE_BUDGET, DEFAULT_FALLBACK_DECODE_BUDGET, DuplicateGroupsRepo, FfmpegBinaries,
        FilesRepo, IndexingWorker, NewFile, NormalizedPath, SingleFlight, TrustLevel,
    };
    use crate::bridge::reconcile_deleted_under_root;
    use crate::watcher::ChangeKind;
    use dupesift_core::types::{Blake3Hash, FileId};
    use std::collections::HashSet;
    use std::sync::Arc;

    fn fresh_worker(db: dupesift_db::Database) -> IndexingWorker {
        IndexingWorker::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            DEFAULT_DECODE_BUDGET,
            DEFAULT_FALLBACK_DECODE_BUDGET,
            "scan".to_owned(),
            || 0_i64,
            Arc::new(SingleFlight::default()),
        )
    }

    fn seed_file(db: &dupesift_db::Database, path: &NormalizedPath, tag: u8) -> FileId {
        FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: path.clone(),
                size_bytes: 1_000,
                content_hash: Some(Blake3Hash::from_bytes([tag; 32])),
                ..Default::default()
            })
            .expect("insert file row")
    }

    fn seed_exact_group_ab(db: &dupesift_db::Database, a: FileId, b: FileId) -> i64 {
        let groups = DuplicateGroupsRepo::new(db.conn());
        let gid = groups.create(TrustLevel::Exact, 0).expect("create group");
        groups.add_member(gid, a).expect("add member a");
        groups.add_member(gid, b).expect("add member b");
        gid
    }

    #[test]
    fn disk_deleted_member_removed_from_exact_group() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path_a = dir.path().join("a.mp4");
        let path_b = dir.path().join("b.mp4");
        std::fs::write(&path_a, b"dummy-a").expect("write a");
        std::fs::write(&path_b, b"dummy-b").expect("write b");
        let norm_a = NormalizedPath::new(&path_a);
        let norm_b = NormalizedPath::new(&path_b);
        let norm_root = NormalizedPath::new(dir.path());

        let db = dupesift_db::open_in_memory().expect("open db");
        let mut worker = fresh_worker(db);
        let id_a = seed_file(&worker.db, &norm_a, 0xAA);
        let id_b = seed_file(&worker.db, &norm_b, 0xBB);
        let gid = seed_exact_group_ab(&worker.db, id_a, id_b);

        std::fs::remove_file(&path_b).expect("remove b");

        let on_disk: HashSet<String> = [norm_a.as_str().to_owned()].into_iter().collect();
        let removes =
            reconcile_deleted_under_root(&worker.db, &norm_root, &on_disk).expect("reconcile");

        assert_eq!(removes.len(), 1, "reconcile must detect one missing file");
        assert_eq!(
            removes[0].path.as_str(),
            norm_b.as_str(),
            "the missing path must be B",
        );
        assert_eq!(removes[0].change, ChangeKind::Remove, "task must be Remove");

        worker.handle_change(&removes[0], 0).expect("handle Remove");

        let groups = DuplicateGroupsRepo::new(worker.db.conn());
        assert!(
            groups
                .find_groups_containing(id_b)
                .expect("groups of b")
                .is_empty(),
            "purge must un-group B",
        );
        assert!(
            groups.get(gid).expect("get group").is_none(),
            "stale EXACT group must be deleted when it falls below two members",
        );
    }

    #[test]
    fn transient_inaccessible_does_not_purge() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path_a = dir.path().join("a.mp4");
        let path_b = dir.path().join("b.mp4");
        std::fs::write(&path_a, b"dummy-a").expect("write a");
        std::fs::write(&path_b, b"dummy-b").expect("write b");
        let norm_a = NormalizedPath::new(&path_a);
        let norm_b = NormalizedPath::new(&path_b);
        let norm_root = NormalizedPath::new(dir.path());

        let db = dupesift_db::open_in_memory().expect("open db");
        let worker = fresh_worker(db);
        let id_a = seed_file(&worker.db, &norm_a, 0xAA);
        let id_b = seed_file(&worker.db, &norm_b, 0xBB);
        let gid = seed_exact_group_ab(&worker.db, id_a, id_b);

        let on_disk: HashSet<String> = HashSet::new();
        let removes =
            reconcile_deleted_under_root(&worker.db, &norm_root, &on_disk).expect("reconcile");

        assert!(
            removes.is_empty(),
            "files that still exist on disk must not be purged (non-ENOENT guard)",
        );

        let groups = DuplicateGroupsRepo::new(worker.db.conn());
        assert!(
            groups.get(gid).expect("get group").is_some(),
            "group must survive when no files are confirmed gone from disk",
        );
        assert_eq!(
            groups.list_members(gid).expect("members").len(),
            2,
            "both members must remain intact",
        );
    }

    #[test]
    fn missing_child_is_confirmed_by_online_ancestor() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path_a = dir.path().join("a.mp4");
        std::fs::write(&path_a, b"dummy-a").expect("write a");
        let norm_a = NormalizedPath::new(&path_a);

        let missing_sub = dir.path().join("nonexistent_subdir").join("c.mp4");
        let norm_missing = NormalizedPath::new(&missing_sub);

        let db = dupesift_db::open_in_memory().expect("open db");
        let worker = fresh_worker(db);
        let id_a = seed_file(&worker.db, &norm_a, 0xAA);
        let id_c = seed_file(&worker.db, &norm_missing, 0xCC);
        let gid = seed_exact_group_ab(&worker.db, id_a, id_c);

        let on_disk: HashSet<String> = [norm_a.as_str().to_owned()].into_iter().collect();

        assert!(!missing_sub.exists(), "c.mp4 must not exist on disk");
        assert!(
            !missing_sub.parent().is_some_and(std::path::Path::is_dir),
            "parent subdir must not be accessible",
        );

        let norm_root = NormalizedPath::new(dir.path());
        let removes =
            reconcile_deleted_under_root(&worker.db, &norm_root, &on_disk).expect("reconcile");

        assert!(
            removes.len() == 1 && removes[0].path == norm_missing,
            "열거에 성공한 루트에서 하위 디렉터리의 부재를 확인할 수 있다",
        );

        let groups = DuplicateGroupsRepo::new(worker.db.conn());
        assert!(
            groups.get(gid).expect("get group").is_some(),
            "group must survive when parent-inaccessible guard fires",
        );
        assert_eq!(
            groups.list_members(gid).expect("members").len(),
            2,
            "both members must remain intact after parent-guard no-op",
        );
    }

    #[test]
    fn folder_remove_purges_every_indexed_file_under_it() {
        let db = dupesift_db::open_in_memory().expect("open db");
        let mut worker = fresh_worker(db);

        let inside_a = NormalizedPath::new("C:/lib/clips/a.mp4");
        let inside_b = NormalizedPath::new("C:/lib/clips/b.mp4");
        let inside_c = NormalizedPath::new("C:/lib/clips/sub/c.mp4");
        let outside = NormalizedPath::new("C:/lib/other/z.mp4");
        let id_a = seed_file(&worker.db, &inside_a, 0xA1);
        let id_b = seed_file(&worker.db, &inside_b, 0xB2);
        let _id_c = seed_file(&worker.db, &inside_c, 0xC3);
        let _id_out = seed_file(&worker.db, &outside, 0xD4);
        seed_exact_group_ab(&worker.db, id_a, id_b);
        let revision_before = dupesift_db::repo::SystemMetadataRepo::new(worker.db.conn())
            .groups_revision()
            .expect("revision before");

        let remove = crate::watcher::ChangeTask {
            path: NormalizedPath::new("C:/lib/clips"),
            change: ChangeKind::Remove,
            size_bytes: 0,
        };
        worker
            .handle_change(&remove, 0)
            .expect("handle folder Remove");
        assert!(
            dupesift_db::repo::SystemMetadataRepo::new(worker.db.conn())
                .groups_revision()
                .expect("revision after")
                > revision_before,
            "그룹이 바뀌면 리뷰 화면이 새로 읽도록 갱신 번호를 올린다",
        );

        let active: HashSet<String> = FilesRepo::new(worker.db.conn())
            .list_active()
            .expect("list active")
            .into_iter()
            .map(|f| f.path.as_str().to_owned())
            .collect();
        assert!(!active.contains(inside_a.as_str()), "a purged");
        assert!(!active.contains(inside_b.as_str()), "b purged");
        assert!(!active.contains(inside_c.as_str()), "nested c purged");
        assert!(
            active.contains(outside.as_str()),
            "a sibling video outside the deleted folder must survive",
        );

        let groups = DuplicateGroupsRepo::new(worker.db.conn());
        assert!(
            groups
                .find_groups_containing(id_a)
                .expect("groups a")
                .is_empty(),
            "member A must be un-grouped",
        );
        assert!(
            groups
                .find_groups_containing(id_b)
                .expect("groups b")
                .is_empty(),
            "member B must be un-grouped",
        );
    }
}

#[cfg(test)]
mod prewarm_candidate_selection {
    use super::super::{
        DuplicateGroupsRepo, FilesRepo, NewFile, NormalizedPath, TrustLevel,
        order_members_for_prewarm, select_prewarm_targets,
    };
    use dupesift_core::types::{Blake3Hash, FileId, Resolution};

    fn file_map(
        db: &dupesift_db::Database,
        cluster: &dupesift_matcher::cluster::Cluster,
    ) -> std::collections::HashMap<FileId, dupesift_db::repo::FilePreviewRecord> {
        let ids = cluster.member_ids();
        FilesRepo::new(db.conn())
            .list_active_previews_by_ids(&ids)
            .expect("load cluster members")
            .into_iter()
            .map(|record| (record.id, record))
            .collect()
    }

    fn seed(
        db: &dupesift_db::Database,
        path: &str,
        hash_tag: Option<u8>,
        resolution: Option<Resolution>,
        size_bytes: i64,
    ) -> FileId {
        FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new(path),
                size_bytes,
                content_hash: hash_tag.map(|t| Blake3Hash::from_bytes([t; 32])),
                resolution,
                ..Default::default()
            })
            .expect("insert file row")
    }

    fn hd() -> Resolution {
        Resolution::new(1920, 1080)
    }
    fn sd() -> Resolution {
        Resolution::new(640, 360)
    }

    #[test]
    fn best_first_then_by_pixel_count_descending() {
        let db = dupesift_db::open_in_memory().expect("open db");
        let low = seed(&db, "/c/low.mp4", Some(1), Some(sd()), 100);
        let high = seed(&db, "/c/high.mp4", Some(2), Some(hd()), 200);
        let mid = seed(&db, "/c/mid.mp4", Some(3), Some(sd()), 500);
        db.conn()
            .execute("UPDATE files SET duration_ms = 6000 WHERE id = ?1", [low.0])
            .unwrap();

        let groups = DuplicateGroupsRepo::new(db.conn());
        let gid = groups
            .create(TrustLevel::VeryLikely, 0)
            .expect("create group");
        groups.add_member(gid, low).expect("add low");
        groups.add_member(gid, high).expect("add high");
        groups.add_member(gid, mid).expect("add mid");
        groups.set_best(gid, Some(low), 0).expect("set best");

        let clusters = super::super::build_clusters(&db).expect("build clusters");
        assert_eq!(clusters.len(), 1, "one transitive cluster expected");
        let cluster = &clusters[0];

        let best = crate::bridge::cluster_best(&groups, cluster)
            .expect("cluster_best")
            .expect("a best pick exists");
        assert_eq!(best, low.0, "cluster_best must surface the server's pick");

        let files = file_map(&db, cluster);
        let ordered = order_members_for_prewarm(&files, cluster, Some(best));
        assert_eq!(
            ordered[0].2.timestamp_ms, 600,
            "prewarm must retain the selected DB duration"
        );
        let ordered_ids: Vec<i64> = ordered
            .iter()
            .map(|(path, _, _)| {
                if path.as_str().contains("low") {
                    low.0
                } else if path.as_str().contains("high") {
                    high.0
                } else {
                    mid.0
                }
            })
            .collect();
        assert_eq!(
            ordered_ids,
            vec![low.0, high.0, mid.0],
            "best-pick first, then pixel-count descending (high 1920x1080 > mid/low 640x360, \
                 mid/low tie broken by size desc: mid=500 > low=100)",
        );
    }

    #[test]
    fn members_without_a_content_hash_are_prewarmed_too() {
        let db = dupesift_db::open_in_memory().expect("open db");
        let hashed = seed(&db, "/c/hashed.mp4", Some(9), None, 100);
        let unhashed = seed(&db, "/c/unhashed.mp4", None, None, 100);

        let groups = DuplicateGroupsRepo::new(db.conn());
        let gid = groups.create(TrustLevel::Exact, 0).expect("create group");
        groups.add_member(gid, hashed).expect("add hashed");
        groups.add_member(gid, unhashed).expect("add unhashed");

        let clusters = super::super::build_clusters(&db).expect("build clusters");
        let files = file_map(&db, &clusters[0]);
        let ordered = order_members_for_prewarm(&files, &clusters[0], None);
        // 해시 지연 뒤에는 해시 없는 인덱싱 파일도 경로·크기 키로 썸네일을 가진다.
        assert_eq!(ordered.len(), 2, "hashless members are prewarmed too");
        assert_ne!(
            ordered[0].1, ordered[1].1,
            "each member gets its own cache key"
        );
    }

    #[test]
    fn caps_at_four_members_per_cluster() {
        let db = dupesift_db::open_in_memory().expect("open db");
        let groups = DuplicateGroupsRepo::new(db.conn());
        let gid = groups
            .create(TrustLevel::VeryLikely, 0)
            .expect("create group");
        for i in 0..6u8 {
            let id = seed(
                &db,
                &format!("/c/m{i}.mp4"),
                Some(i + 1),
                Some(sd()),
                i64::from(i) * 10,
            );
            groups.add_member(gid, id).expect("add member");
        }

        let targets = select_prewarm_targets(&db).expect("select targets");
        assert_eq!(
            targets.len(),
            4,
            "6-member cluster capped at 4 prewarm targets"
        );
    }

    #[test]
    fn covers_every_current_cluster() {
        let db = dupesift_db::open_in_memory().expect("open db");
        let groups = DuplicateGroupsRepo::new(db.conn());

        let gid_a = groups.create(TrustLevel::Exact, 0).expect("create a");
        let a1 = seed(&db, "/c/a1.mp4", Some(1), None, 100);
        let a2 = seed(&db, "/c/a2.mp4", Some(2), None, 100);
        groups.add_member(gid_a, a1).expect("add a1");
        groups.add_member(gid_a, a2).expect("add a2");

        let gid_b = groups.create(TrustLevel::Exact, 0).expect("create b");
        let b1 = seed(&db, "/c/b1.mp4", Some(3), None, 100);
        let b2 = seed(&db, "/c/b2.mp4", Some(4), None, 100);
        groups.add_member(gid_b, b1).expect("add b1");
        groups.add_member(gid_b, b2).expect("add b2");

        let targets = select_prewarm_targets(&db).expect("select targets");
        assert_eq!(
            targets.len(),
            4,
            "both 2-member clusters fully covered (2+2)"
        );
    }
}

#[cfg(test)]
mod prewarm_in_flight_guard {
    use super::super::{
        DuplicateGroupsRepo, FfmpegBinaries, FilesRepo, IndexingHandler, NewFile, NormalizedPath,
        PrewarmInFlightGuard, TrustLevel,
    };
    use crate::thumbnails::ThumbnailProvider;
    use dupesift_core::types::Blake3Hash;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    const T0: i64 = 1_700_000_000;

    fn now_t0() -> i64 {
        T0
    }

    #[test]
    fn skips_a_second_trigger_while_a_pass_is_in_flight() {
        let db = dupesift_db::open_in_memory().expect("open db");
        let groups = DuplicateGroupsRepo::new(db.conn());
        let gid = groups.create(TrustLevel::Exact, 0).expect("create group");
        let files = FilesRepo::new(db.conn());
        for (i, tag) in [1u8, 2u8].into_iter().enumerate() {
            let id = files
                .insert(&NewFile {
                    path: NormalizedPath::new(format!("/c/m{i}.mp4")),
                    size_bytes: 100,
                    content_hash: Some(Blake3Hash::from_bytes([tag; 32])),
                    ..Default::default()
                })
                .expect("insert member");
            groups.add_member(gid, id).expect("add member");
        }

        let provider = Arc::new(ThumbnailProvider::new(std::env::temp_dir(), None));
        let handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_thumbnails(Arc::clone(&provider));

        handler.prewarm_in_flight.store(true, Ordering::Release);

        let before = Arc::strong_count(&provider);
        handler.maybe_prewarm_thumbnails();
        let after = Arc::strong_count(&provider);

        assert_eq!(
            after, before,
            "a second trigger while a pass is in flight must never clone \
                 the provider into a new spawned pass (observed before={before}, \
                 after={after})",
        );
        assert!(
            handler.prewarm_in_flight.load(Ordering::Acquire),
            "the guarded call must leave the in-flight flag exactly as \
                 the (still-running) first pass left it",
        );
    }

    #[test]
    fn prewarm_in_flight_guard_releases_the_flag_on_drop() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(true));
        {
            let _guard = PrewarmInFlightGuard {
                flag: Arc::clone(&flag),
            };
            assert!(
                flag.load(Ordering::Acquire),
                "flag must stay set while the guard is alive"
            );
        }
        assert!(
            !flag.load(Ordering::Acquire),
            "guard must release the flag when it drops"
        );
    }

    #[test]
    fn prewarm_in_flight_guard_releases_the_flag_even_on_panic_unwind() {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let flag_for_thread = Arc::clone(&flag);
        let result = std::thread::spawn(move || {
            let _guard = PrewarmInFlightGuard {
                flag: flag_for_thread,
            };
            panic!("simulated failure partway through a prewarm pass");
        })
        .join();

        assert!(
            result.is_err(),
            "sanity: the panic must have actually propagated"
        );
        assert!(
            !flag.load(Ordering::Acquire),
            "a panic partway through the spawned pass must still release \
                 prewarm_in_flight via Drop — the old bare store(false, ...) \
                 at the end of the closure would never run here, wedging the \
                 flag at true forever"
        );
    }
}

#[cfg(test)]
mod partial_off_inertness_guards {
    use super::super::{
        DuplicateGroupsRepo, FORMAT_VERSION, FfmpegBinaries, FilesRepo, Fingerprint,
        FingerprintsRepo, IndexingHandler, NewFile, RegroupQueueRepo, TrustLevel,
        encode_tier1_with_crops, encode_tier2,
    };
    use crate::TaskHandler;
    use dupesift_core::types::{Codec, FileId, NormalizedPath};
    use dupesift_db::Database;
    use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
    use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};

    const T0: i64 = 1_700_000_000;

    fn now_t0() -> i64 {
        T0
    }

    use dupesift_core::splitmix64;

    fn flip_low_bits(h: u64, n: u32) -> u64 {
        if n == 0 {
            return h;
        }
        let mask = if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
        h ^ mask
    }

    fn source_seq(seed: u64, n: usize) -> Tier2Fingerprint {
        let mut state = seed;
        let scenes = (0..n)
            .map(|i| SceneHash {
                timestamp_ms: i as u64 * 1000,
                phash: splitmix64(&mut state) | 1,
            })
            .collect();
        Tier2Fingerprint { scenes }
    }

    fn clip_of(
        source: &Tier2Fingerprint,
        start: usize,
        len: usize,
        perturb: u32,
    ) -> Tier2Fingerprint {
        let scenes = source.scenes[start..start + len]
            .iter()
            .enumerate()
            .map(|(i, s)| SceneHash {
                timestamp_ms: i as u64 * 1000,
                phash: flip_low_bits(s.phash, perturb),
            })
            .collect();
        Tier2Fingerprint { scenes }
    }

    fn seed_tier2(db: &Database, path: &str, tier2: &Tier2Fingerprint) -> FileId {
        let id = FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new(path),
                ..Default::default()
            })
            .expect("insert file row");
        let t1 = Tier1Fingerprint {
            duration_ms: 60_000,
            codec: Codec::H264,
            gop: GopSignature::from_durations(&[]),
            global_phash: tier2.scenes.first().map_or(0, |s| s.phash),
        };
        FingerprintsRepo::new(db.conn())
            .upsert(&Fingerprint {
                file_id: id,
                tier1_global: encode_tier1_with_crops(&t1, None).expect("encode tier1"),
                tier2_temporal: Some(encode_tier2(tier2).expect("encode tier2")),
                format_version: u32::from(FORMAT_VERSION),
                created_at: T0,
            })
            .expect("upsert fingerprint");
        RegroupQueueRepo::new(db.conn())
            .mark(id, T0)
            .expect("mark regroup");
        id
    }

    fn set_partial(db: &Database, id: FileId, tier2: &Tier2Fingerprint) {
        let written = FingerprintsRepo::new(db.conn())
            .set_partial(id, &encode_tier2(tier2).expect("encode partial"))
            .expect("set partial");
        assert_eq!(written, 1, "partial blob must land on the existing row");
    }

    fn sorted_pair(a: FileId, b: FileId) -> Vec<i64> {
        let mut v = vec![a.0, b.0];
        v.sort_unstable();
        v
    }

    fn possible_groups(db: &Database) -> Vec<Vec<i64>> {
        let repo = DuplicateGroupsRepo::new(db.conn());
        let mut out: Vec<Vec<i64>> = repo
            .list_all()
            .expect("list groups")
            .into_iter()
            .filter(|g| g.trust_level == TrustLevel::Possible)
            .map(|g| {
                let mut members: Vec<i64> = repo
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

    fn seed_dual_signal_corpus(enabled: bool) -> (IndexingHandler, FileId, FileId, FileId, FileId) {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");

        let src_ab = source_seq(0x1234, 40);
        let clip_ab = clip_of(&src_ab, 10, 6, 3);
        let a = seed_tier2(&db, "/v/a.mp4", &src_ab);
        let b = seed_tier2(&db, "/v/b.mp4", &clip_ab);

        let c = seed_tier2(&db, "/v/c.mp4", &source_seq(0xAAAA, 40));
        let d = seed_tier2(&db, "/v/d.mp4", &source_seq(0xBBBB, 40));
        let src_cd = source_seq(0x5678, 40);
        let clip_cd = clip_of(&src_cd, 10, 6, 3);
        set_partial(&db, c, &src_cd);
        set_partial(&db, d, &clip_cd);

        let handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_partial_clips(enabled);
        (handler, a, b, c, d)
    }

    #[test]
    fn off_produces_no_possible_groups_from_either_signal() {
        let (mut handler, _a, _b, _c, _d) = seed_dual_signal_corpus(false);
        handler.rebuild_matches().expect("rebuild with partial OFF");

        assert!(
            possible_groups(&handler.worker.db).is_empty(),
            "partial OFF: 부분 클립 매칭을 하지 않는다. tier2 쌍(a⊃b)도, \
                 남은 partial 행(c⊃d)도 POSSIBLE 그룹이 되지 않는다",
        );
    }

    #[test]
    fn on_groups_possible_from_partial_fingerprints() {
        let (mut handler, _a, _b, c, d) = seed_dual_signal_corpus(true);
        handler.rebuild_matches().expect("rebuild with partial ON");

        assert_eq!(
            possible_groups(&handler.worker.db),
            vec![sorted_pair(c, d)],
            "partial ON: the POSSIBLE group must come from the frame-accurate \
                 partial fingerprints (c⊃d); a/b carry only a tier2 signal the \
                 partial path does not consume",
        );
    }

    #[test]
    fn partial_reuse_matches_forced_replay_row_for_row() {
        fn hashes(db: &Database) -> [blake3::Hash; 3] {
            [
                "SELECT * FROM similarity_edges ORDER BY group_id, file_a, file_b",
                "SELECT * FROM duplicate_groups ORDER BY id",
                "SELECT * FROM duplicate_group_members ORDER BY group_id, file_id",
            ]
            .map(|sql| {
                let mut stmt = db.conn().prepare(sql).unwrap();
                let columns = stmt.column_count();
                let mut rows = stmt.query([]).unwrap();
                let mut hash = blake3::Hasher::new();
                while let Some(row) = rows.next().unwrap() {
                    for i in 0..columns {
                        hash.update(format!("{:?}\n", row.get_ref(i).unwrap()).as_bytes());
                    }
                }
                hash.finalize()
            })
        }
        let (mut handler, _, _, c, d) = seed_dual_signal_corpus(true);
        handler.rebuild_matches().unwrap();
        assert_eq!(possible_groups(&handler.worker.db), vec![sorted_pair(c, d)]);
        let original = hashes(&handler.worker.db);
        handler.configure_partial_index(true);
        handler.rebuild_matches().unwrap();
        assert!(handler.partial_index.matches().is_empty());
        assert_eq!(hashes(&handler.worker.db), original);

        dupesift_db::repo::SystemMetadataRepo::new(handler.worker.db.conn())
            .set("operation_id", "force-replay")
            .unwrap();
        handler.rebuild_matches().unwrap();
        assert!(!handler.partial_index.matches().is_empty());
        assert_eq!(hashes(&handler.worker.db), original);
    }

    #[test]
    fn failed_partial_pass_cannot_publish_reuse_key() {
        let (mut handler, ..) = seed_dual_signal_corpus(true);
        handler
            .worker
            .db
            .conn()
            .execute_batch(
                "CREATE TEMP TRIGGER fail_ack BEFORE DELETE ON regroup_queue
             BEGIN SELECT RAISE(ABORT, 'injected acknowledgement failure'); END;",
            )
            .unwrap();
        assert!(handler.rebuild_matches().is_err());
        assert!(
            !dupesift_db::repo::PartialMihRepo::new(handler.worker.db.conn())
                .results_current()
                .unwrap()
        );
        handler
            .worker
            .db
            .conn()
            .execute_batch("DROP TRIGGER fail_ack")
            .unwrap();
        handler.rebuild_matches().unwrap();
        assert!(
            dupesift_db::repo::PartialMihRepo::new(handler.worker.db.conn())
                .results_current()
                .unwrap()
        );
    }

    #[test]
    fn live_toggle_round_trip_reshapes_possible_groups() {
        let (mut handler, _a, _b, c, d) = seed_dual_signal_corpus(false);

        handler.rebuild_matches().expect("OFF rebuild");
        assert!(
            possible_groups(&handler.worker.db).is_empty(),
            "OFF: no partial matching at all",
        );

        handler.set_partial_clips_live(true);
        handler.rebuild_matches().expect("ON rebuild after toggle");
        assert_eq!(
            possible_groups(&handler.worker.db),
            vec![sorted_pair(c, d)],
            "ON after toggle: only the partial pair (c⊃d); the tier2 a⊃b group is gone",
        );

        handler.set_partial_clips_live(false);
        handler
            .rebuild_matches()
            .expect("OFF rebuild after toggle back");
        assert!(
            possible_groups(&handler.worker.db).is_empty(),
            "OFF again: ON 때 만든 부분 클립 그룹은 지워지고 다시 만들지 않는다",
        );
        assert!(
            !dupesift_db::repo::PartialMihRepo::new(handler.worker.db.conn())
                .results_current()
                .unwrap()
        );
        handler.set_partial_clips_live(true);
        handler.rebuild_matches().unwrap();
        assert_eq!(possible_groups(&handler.worker.db), vec![sorted_pair(c, d)]);
    }
}

#[cfg(test)]
mod foreground_drain_surfaces_near_exact {
    use super::super::{
        DuplicateGroupsRepo, FfmpegBinaries, IndexingHandler, PARTIAL_PRIORITY, TrustLevel,
    };
    use crate::TaskHandler;

    use dupesift_db::Database;
    use dupesift_db::repo::{NewTask, TaskQueueRepo, TaskState};

    const T0: i64 = 1_700_000_000;

    fn now_t0() -> i64 {
        T0
    }

    fn very_likely_groups(db: &Database) -> Vec<Vec<i64>> {
        let repo = DuplicateGroupsRepo::new(db.conn());
        let mut out: Vec<Vec<i64>> = repo
            .list_all()
            .expect("list groups")
            .into_iter()
            .filter(|g| g.trust_level == TrustLevel::VeryLikely)
            .map(|g| {
                let mut members: Vec<i64> = repo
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
    fn pending_partial_does_not_block_near_exact_on_foreground_drain() {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");

        let a = super::seed_tier1(&db, "/v/reencode_a.mp4", 0x0000_0000_0000_0F00, T0);
        let b = super::seed_tier1(&db, "/v/reencode_b.mp4", 0x0000_0000_0000_0F07, T0);

        TaskQueueRepo::new(db.conn())
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: PARTIAL_PRIORITY,
                payload: Some(b"partial-task".to_vec()),
                enqueued_at: T0,
                size_bytes: 0,
            })
            .expect("enqueue a low-priority partial task");

        let mut handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        );

        handler
            .after_burst_chunk(2, false)
            .expect("after_burst_chunk with partial still pending");

        assert_eq!(
            very_likely_groups(&handler.worker.db),
            vec![vec![a.0, b.0]],
            "foreground drain must surface the near/exact (VERY_LIKELY) group even \
                 while a low-priority partial task is still PENDING in the queue",
        );

        assert_eq!(
            TaskQueueRepo::new(handler.worker.db.conn())
                .list_by_state(TaskState::Pending)
                .expect("pending")
                .len(),
            1,
            "the low-priority partial task is untouched, only deferred",
        );
    }
}

#[cfg(test)]
mod best_copy_and_high_water {
    use super::super::{
        DuplicateGroupsRepo, FfmpegBinaries, FingerprintsRepo, IndexingHandler, PARTIAL_PRIORITY,
        TrustLevel, encode_tier2,
    };
    use crate::TaskHandler;
    use dupesift_core::types::FileId;
    use dupesift_db::Database;
    use dupesift_db::repo::{NewTask, TaskQueueRepo};

    use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};

    const T0: i64 = 1_700_000_000;

    fn now_t0() -> i64 {
        T0
    }

    use dupesift_core::splitmix64;

    fn source_seq(seed: u64, n: usize) -> Tier2Fingerprint {
        let mut state = seed;
        let scenes = (0..n)
            .map(|i| SceneHash {
                timestamp_ms: i as u64 * 1000,
                phash: splitmix64(&mut state) | 1,
            })
            .collect();
        Tier2Fingerprint { scenes }
    }

    fn clean_clip(source: &Tier2Fingerprint, start: usize, len: usize) -> Tier2Fingerprint {
        let scenes = source.scenes[start..start + len]
            .iter()
            .enumerate()
            .map(|(i, s)| SceneHash {
                timestamp_ms: i as u64 * 1000,
                phash: s.phash,
            })
            .collect();
        Tier2Fingerprint { scenes }
    }

    fn set_partial(db: &Database, id: FileId, tier2: &Tier2Fingerprint) {
        let written = FingerprintsRepo::new(db.conn())
            .set_partial(id, &encode_tier2(tier2).expect("encode partial"))
            .expect("set partial");
        assert_eq!(written, 1, "partial blob must land on the existing row");
    }

    fn group_bests(db: &Database) -> Vec<(TrustLevel, Option<FileId>)> {
        DuplicateGroupsRepo::new(db.conn())
            .list_all()
            .expect("list groups")
            .into_iter()
            .map(|g| (g.trust_level, g.best_file_id))
            .collect()
    }

    #[test]
    fn full_rebuild_stamps_best_on_near_exact_and_possible_groups() {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");

        super::seed_tier1(&db, "/v/reencode_a.mp4", 0x0000_0000_0000_0F00, T0);
        super::seed_tier1(&db, "/v/reencode_b.mp4", 0x0000_0000_0000_0F07, T0);

        let src = source_seq(0x5678, 40);
        let clip = clean_clip(&src, 10, 8);
        let c = super::seed_tier1(&db, "/v/src_c.mp4", 0x0102_0304_0506_0708, T0);
        let d = super::seed_tier1(&db, "/v/clip_d.mp4", 0xF1F2_F3F4_F5F6_F7F8, T0);
        set_partial(&db, c, &src);
        set_partial(&db, d, &clip);

        let mut handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_partial_clips(true);

        handler.rebuild_matches().expect("full rebuild");

        let bests = group_bests(&handler.worker.db);
        let very_likely: Vec<_> = bests
            .iter()
            .filter(|(t, _)| *t == TrustLevel::VeryLikely)
            .collect();
        let possible: Vec<_> = bests
            .iter()
            .filter(|(t, _)| *t == TrustLevel::Possible)
            .collect();
        assert_eq!(very_likely.len(), 1, "one VERY_LIKELY group: {bests:?}");
        assert_eq!(possible.len(), 1, "one POSSIBLE group: {bests:?}");
        assert!(
            very_likely[0].1.is_some(),
            "near/exact group best stamped (no-flicker pass): {bests:?}",
        );
        assert!(
            possible[0].1.is_some(),
            "#1: POSSIBLE (partial-clip) group best must be stamped by the \
                 second assign that runs after the partial pass: {bests:?}",
        );
    }

    #[test]
    fn foreground_branch_assigns_near_exact_best_with_partial_pending() {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");
        super::seed_tier1(&db, "/v/reencode_a.mp4", 0x0000_0000_0000_0F00, T0);
        super::seed_tier1(&db, "/v/reencode_b.mp4", 0x0000_0000_0000_0F07, T0);

        TaskQueueRepo::new(db.conn())
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: PARTIAL_PRIORITY,
                payload: Some(b"partial-task".to_vec()),
                enqueued_at: T0,
                size_bytes: 0,
            })
            .expect("enqueue low-priority partial task");

        let mut handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_partial_clips(true);

        handler
            .after_burst_chunk(2, false)
            .expect("foreground drain with partial pending");

        let very_likely: Vec<_> = group_bests(&handler.worker.db)
            .into_iter()
            .filter(|(t, _)| *t == TrustLevel::VeryLikely)
            .collect();
        assert_eq!(
            very_likely.len(),
            1,
            "near/exact group surfaced on foreground"
        );
        assert!(
            very_likely[0].1.is_some(),
            "foreground pass stamps near/exact best even while partial is PENDING",
        );
    }

    #[test]
    fn high_water_skips_redundant_foreground_until_delta_grows() {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");
        super::seed_tier1(&db, "/v/reencode_a.mp4", 0x0000_0000_0000_0F00, T0);
        super::seed_tier1(&db, "/v/reencode_b.mp4", 0x0000_0000_0000_0F07, T0);
        TaskQueueRepo::new(db.conn())
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: PARTIAL_PRIORITY,
                payload: Some(b"partial-task".to_vec()),
                enqueued_at: T0,
                size_bytes: 0,
            })
            .expect("enqueue low-priority partial task");

        let mut handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_partial_clips(true);

        handler.after_burst_chunk(2, false).expect("first chunk");
        let after_first = handler.rebuild_count();
        assert!(after_first >= 1, "first foreground chunk runs a rebuild");

        handler.after_burst_chunk(0, false).expect("second chunk");
        assert_eq!(
            handler.rebuild_count(),
            after_first,
            "#6: unchanged delta must skip the foreground rebuild",
        );

        super::seed_tier1(
            &handler.worker.db,
            "/v/reencode_c.mp4",
            0x0000_0000_0000_0F03,
            T0,
        );
        handler.after_burst_chunk(1, false).expect("third chunk");
        assert!(
            handler.rebuild_count() > after_first,
            "#6: a grown delta must NOT be skipped",
        );
    }
}

#[cfg(test)]
mod partial_foreground_determinism {
    use super::super::{
        DuplicateGroupsRepo, FfmpegBinaries, FingerprintsRepo, IndexingHandler, PARTIAL_PRIORITY,
        TrustLevel, encode_tier2,
    };
    use crate::TaskHandler;
    use dupesift_core::types::FileId;
    use dupesift_db::Database;
    use dupesift_db::repo::{NewTask, TaskQueueRepo};

    use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};

    const T0: i64 = 1_700_000_000;

    fn now_t0() -> i64 {
        T0
    }

    fn trust_rank(t: TrustLevel) -> u8 {
        match t {
            TrustLevel::Exact => 0,
            TrustLevel::VeryLikely => 1,
            TrustLevel::Possible => 2,
        }
    }

    use dupesift_core::splitmix64;

    fn source_seq(seed: u64, n: usize) -> Tier2Fingerprint {
        let mut state = seed;
        let scenes = (0..n)
            .map(|i| SceneHash {
                timestamp_ms: i as u64 * 1000,
                phash: splitmix64(&mut state) | 1,
            })
            .collect();
        Tier2Fingerprint { scenes }
    }

    fn clean_clip(source: &Tier2Fingerprint, start: usize, len: usize) -> Tier2Fingerprint {
        let scenes = source.scenes[start..start + len]
            .iter()
            .enumerate()
            .map(|(i, s)| SceneHash {
                timestamp_ms: i as u64 * 1000,
                phash: s.phash,
            })
            .collect();
        Tier2Fingerprint { scenes }
    }

    fn set_partial(db: &Database, id: FileId, tier2: &Tier2Fingerprint) {
        let written = FingerprintsRepo::new(db.conn())
            .set_partial(id, &encode_tier2(tier2).expect("encode partial"))
            .expect("set partial");
        assert_eq!(written, 1, "partial blob must land on the existing row");
    }

    fn group_snapshot(db: &Database) -> Vec<(u8, Vec<i64>, bool)> {
        let repo = DuplicateGroupsRepo::new(db.conn());
        let mut out: Vec<(u8, Vec<i64>, bool)> = repo
            .list_all()
            .expect("list groups")
            .into_iter()
            .map(|g| {
                let mut members: Vec<i64> = repo
                    .list_members(g.id)
                    .expect("members")
                    .into_iter()
                    .map(|f| f.0)
                    .collect();
                members.sort_unstable();
                (trust_rank(g.trust_level), members, g.best_file_id.is_some())
            })
            .collect();
        out.sort();
        out
    }

    fn seed_fixture() -> Database {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");
        super::seed_tier1(&db, "/v/reencode_a.mp4", 0x0000_0000_0000_0F00, T0);
        super::seed_tier1(&db, "/v/reencode_b.mp4", 0x0000_0000_0000_0F07, T0);

        let src = source_seq(0x5678, 40);
        let clip = clean_clip(&src, 10, 8);
        let source_id = super::seed_tier1(&db, "/v/source.mp4", 0x0102_0304_0506_0708, T0);
        let clip_id = super::seed_tier1(&db, "/v/clip.mp4", 0xF1F2_F3F4_F5F6_F7F8, T0);
        set_partial(&db, source_id, &src);
        set_partial(&db, clip_id, &clip);

        TaskQueueRepo::new(db.conn())
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: PARTIAL_PRIORITY,
                payload: Some(b"partial-task".to_vec()),
                enqueued_at: T0,
                size_bytes: 0,
            })
            .expect("enqueue low-priority partial task");
        db
    }

    #[test]
    fn early_partial_foreground_trigger_does_not_change_final_drain_state() {
        let db_early = seed_fixture();
        let bins_early = FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into());
        let mut handler_early =
            IndexingHandler::new(db_early, bins_early, now_t0).with_partial_clips(true);
        handler_early
            .after_burst_chunk(2, false)
            .expect("early foreground-only chunk takes the new partial trigger");
        assert!(
            !group_snapshot(&handler_early.worker.db).is_empty(),
            "the early trigger must have already produced groups before the full drain",
        );
        handler_early
            .rebuild_matches()
            .expect("full drain rebuild after the early trigger");
        let final_early = group_snapshot(&handler_early.worker.db);

        let db_drain_only = seed_fixture();
        let mut handler_drain_only = IndexingHandler::new(
            db_drain_only,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_partial_clips(true);
        handler_drain_only
            .rebuild_matches()
            .expect("drain-only full rebuild, no early trigger");
        let final_drain_only = group_snapshot(&handler_drain_only.worker.db);

        assert_eq!(
            final_early, final_drain_only,
            "the early partial-foreground trigger must only change \
                 timing, never the final group set a full drain settles on",
        );
    }
}

#[cfg(test)]
mod whole_file_emit_integration {
    use super::super::{
        DuplicateGroupsRepo, FORMAT_VERSION, FfmpegBinaries, FilesRepo, Fingerprint,
        FingerprintsRepo, IndexingHandler, NewFile, RegroupQueueRepo, TrustLevel,
        encode_tier1_with_crops, encode_tier2,
    };
    use dupesift_core::types::{Codec, FileId, NormalizedPath};
    use dupesift_db::Database;
    use dupesift_db::repo::DuplicateGroup;
    use dupesift_fingerprint::tier1::{GopSignature, Tier1Fingerprint};
    use dupesift_fingerprint::tier2::{SceneHash, Tier2Fingerprint};

    const T0: i64 = 1_700_000_000;

    fn now_t0() -> i64 {
        T0
    }

    use dupesift_core::splitmix64;

    const GRID_MS: u64 = dupesift_core::SPARSE_GRID_INTERVAL_MS;

    fn reencode_pair(seed: u64, n: usize) -> (Tier2Fingerprint, Tier2Fingerprint) {
        let mut st = seed;
        let a: Vec<SceneHash> = (0..n)
            .map(|i| SceneHash {
                timestamp_ms: i as u64 * GRID_MS,
                phash: splitmix64(&mut st) | 1,
            })
            .collect();
        let b: Vec<SceneHash> = a
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let ph = if i % 4 == 0 {
                    s.phash ^ 0b110
                } else {
                    splitmix64(&mut st) | 1
                };
                SceneHash {
                    timestamp_ms: s.timestamp_ms + GRID_MS,
                    phash: ph,
                }
            })
            .collect();
        (
            Tier2Fingerprint { scenes: a },
            Tier2Fingerprint { scenes: b },
        )
    }

    fn seed_tier2(
        db: &Database,
        path: &str,
        tier1_global: u64,
        tier2: &Tier2Fingerprint,
    ) -> FileId {
        let id = FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new(path),
                ..Default::default()
            })
            .expect("insert file row");
        let t1 = Tier1Fingerprint {
            duration_ms: (tier2.scenes.len() as u64) * 1000,
            codec: Codec::H264,
            gop: GopSignature::from_durations(&[]),
            global_phash: tier1_global,
        };
        FingerprintsRepo::new(db.conn())
            .upsert(&Fingerprint {
                file_id: id,
                tier1_global: encode_tier1_with_crops(&t1, None).expect("encode tier1"),
                tier2_temporal: Some(encode_tier2(tier2).expect("encode tier2")),
                format_version: u32::from(FORMAT_VERSION),
                created_at: T0,
            })
            .expect("upsert fingerprint");
        RegroupQueueRepo::new(db.conn())
            .mark(id, T0)
            .expect("mark regroup");
        id
    }

    fn very_likely_groups(db: &Database) -> Vec<(Vec<i64>, bool)> {
        let repo = DuplicateGroupsRepo::new(db.conn());
        let mut out: Vec<(Vec<i64>, bool)> = repo
            .list_all()
            .expect("list groups")
            .into_iter()
            .filter(|g: &DuplicateGroup| g.trust_level == TrustLevel::VeryLikely)
            .map(|g| {
                let mut members: Vec<i64> = repo
                    .list_members(g.id)
                    .expect("members")
                    .into_iter()
                    .map(|f| f.0)
                    .collect();
                members.sort_unstable();
                (members, g.non_transitive)
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn reencode_pair_surfaces_as_non_transitive_very_likely_group() {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");
        let (a, b) = reencode_pair(0x1234_5678, 400);
        let fid_a = seed_tier2(&db, "/v/reencode_a.mp4", 0x0102_0304_0506_0708, &a);
        let fid_b = seed_tier2(&db, "/v/reencode_b.mp4", 0xF1F2_F3F4_F5F6_F7F8, &b);

        let mut handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_partial_clips(false);

        handler.rebuild_matches().expect("rebuild");

        let mut expected = [fid_a.0, fid_b.0];
        expected.sort_unstable();
        assert_eq!(
            very_likely_groups(&handler.worker.db),
            vec![(expected.to_vec(), true)],
            "a whole-file re-encode pair must surface as exactly one \
                 VERY_LIKELY group flagged non_transitive=true",
        );
    }

    #[test]
    fn exclusive_matching_pass_holds_the_commit_lock() {
        use crate::TaskHandler;
        use std::sync::mpsc;
        use std::time::Duration;

        let mut handler = IndexingHandler::new(
            dupesift_db::open_in_memory().expect("open in-memory db"),
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        );
        handler.set_matching_exclusive(true);
        let flight = std::sync::Arc::clone(&handler.single_flight);
        let held = flight.commit.lock().expect("hold commit lock");

        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let result = handler.after_burst_chunk(0, true);
            done_tx.send(result.is_ok()).expect("report");
        });
        assert!(
            done_rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "배타 매칭 패스는 인덱싱 결과 반영(commit 잠금)이 끝날 때까지 기다린다"
        );
        drop(held);
        assert!(
            done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("pass finishes once the lock is free"),
            "pass succeeds"
        );
        worker.join().expect("join");
    }

    #[test]
    fn exclusive_matching_pass_releases_commit_lock_before_learned_post_stage() {
        use crate::TaskHandler;
        use std::sync::atomic::{AtomicU8, Ordering};

        let mut handler = IndexingHandler::new(
            dupesift_db::open_in_memory().expect("open in-memory db"),
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        );
        handler.set_matching_exclusive(true);
        // 0 = 후단 미호출, 1 = 잠금 풀림, 2 = 잠금이 아직 잡혀 있음.
        let seen = std::sync::Arc::new(AtomicU8::new(0));
        let flight = std::sync::Arc::clone(&handler.single_flight);
        let probe_seen = std::sync::Arc::clone(&seen);
        handler.post_stage_probe = Some(Box::new(move || {
            let free = flight.commit.try_lock().is_ok();
            probe_seen.store(if free { 1 } else { 2 }, Ordering::SeqCst);
        }));

        handler.after_burst_chunk(0, true).expect("pass");

        assert_eq!(
            seen.load(Ordering::SeqCst),
            1,
            "학습 후단은 commit 잠금을 놓은 뒤 돌아 인덱싱 반영을 막지 않는다"
        );
    }

    #[test]
    fn partial_off_skips_partial_matching_and_clears_stale_possible_groups() {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");
        let (a, b) = reencode_pair(0x5555_0001, 400);
        let fid_a = seed_tier2(&db, "/v/off_a.mp4", 0x1111_2222_3333_4444, &a);
        let fid_b = seed_tier2(&db, "/v/off_b.mp4", 0x5555_6666_7777_8888, &b);
        // 옵션이 켜져 있을 때 만들어진 부분 클립 그룹이 남아 있는 상태.
        let groups = DuplicateGroupsRepo::new(db.conn());
        let stale = groups
            .create(TrustLevel::Possible, 0)
            .expect("create stale POSSIBLE group");
        groups.add_member(stale, fid_a).expect("add member a");
        groups.add_member(stale, fid_b).expect("add member b");

        let mut handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_partial_clips(false);
        handler.rebuild_matches().expect("rebuild");

        let pmih = dupesift_db::repo::PartialMihRepo::new(handler.worker.db.conn());
        assert!(
            pmih.load_all_scene_counts()
                .expect("scene counts")
                .is_empty(),
            "부분 클립이 꺼져 있으면 부분 클립 인덱스를 만들지 않는다"
        );
        let possible = DuplicateGroupsRepo::new(handler.worker.db.conn())
            .list_all()
            .expect("list groups")
            .into_iter()
            .filter(|g| g.trust_level == TrustLevel::Possible)
            .count();
        assert_eq!(possible, 0, "꺼진 상태에서 남은 부분 클립 그룹은 지운다");
    }

    #[test]
    fn near_covered_reencode_pair_is_not_duplicated_as_whole_file_card() {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");
        let (a, b) = reencode_pair(0x00C0_FFEE, 400);
        let fid_a = seed_tier2(&db, "/v/near_covered_a.mp4", 0x0102_0304_0506_0708, &a);
        let fid_b = seed_tier2(&db, "/v/near_covered_b.mp4", 0x0102_0304_0506_0708, &b);

        let mut handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_partial_clips(false);

        handler.rebuild_matches().expect("rebuild");

        let mut expected = [fid_a.0, fid_b.0];
        expected.sort_unstable();
        assert_eq!(
            very_likely_groups(&handler.worker.db),
            vec![(expected.to_vec(), false)],
            "a pair the near matcher already groups transitively must \
                 surface as exactly that one card — never plus a duplicate \
                 non_transitive whole-file twin",
        );
    }

    #[test]
    fn second_burst_adding_only_the_partner_still_discovers_the_pair() {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");
        let (a, b) = reencode_pair(0x9876_5432, 400);

        let fid_a = seed_tier2(&db, "/v/reencode_a.mp4", 0x0102_0304_0506_0708, &a);
        let mut handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_partial_clips(false);
        handler.rebuild_matches().expect("first rebuild (a only)");
        assert!(
            very_likely_groups(&handler.worker.db).is_empty(),
            "no pair to find with only one side indexed",
        );

        let fid_b = seed_tier2(
            &handler.worker.db,
            "/v/reencode_b.mp4",
            0xF1F2_F3F4_F5F6_F7F8,
            &b,
        );
        handler.rebuild_matches().expect("second rebuild (b added)");

        let mut expected = [fid_a.0, fid_b.0];
        expected.sort_unstable();
        assert_eq!(
            very_likely_groups(&handler.worker.db),
            vec![(expected.to_vec(), true)],
            "a burst that only touches the newly-added re-encoded partner must \
                 still discover its unchanged sibling and emit the pair",
        );
    }

    #[test]
    fn explicit_rematch_without_new_completion_rebuilds_once() {
        for (rematch, paused) in [(true, false), (true, true)] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("stage.db");
            let db = dupesift_db::open_file(&path).unwrap();
            let (a, b) = reencode_pair(0x9876_5432, 400);
            seed_tier2(&db, "/v/a.mp4", 0x0102_0304_0506_0708, &a);
            seed_tier2(&db, "/v/b.mp4", 0xF1F2_F3F4_F5F6_F7F8, &b);
            dupesift_db::repo::TaskQueueRepo::new(db.conn())
                .enqueue(&dupesift_db::repo::NewTask {
                    kind: "scan".into(),
                    priority: 0,
                    enqueued_at: T0 + 30,
                    payload: None,
                    size_bytes: 0,
                })
                .unwrap();
            let mut handler = IndexingHandler::new(
                db,
                FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
                now_t0,
            )
            .with_partial_clips(false);
            let count = std::sync::Arc::clone(&handler.rebuild_count);
            let shutdown = crate::ShutdownToken::new();
            let stop = shutdown.clone();
            let config = crate::DaemonConfig::default();
            let control = std::sync::Arc::clone(&config.throttle_control);
            if paused {
                control.set_indexing_enabled(false);
            }
            if rematch {
                config.throttle_control.request_rematch();
            }
            let thread = std::thread::spawn(move || {
                let mut db = dupesift_db::open_file(&path).unwrap();
                crate::Daemon::new(config)
                    .run(&mut db, &mut handler, &stop, now_t0)
                    .unwrap();
                assert_eq!(very_likely_groups(&handler.worker.db).len(), 1);
            });
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while count.load(std::sync::atomic::Ordering::Relaxed) == 0
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let before_resume = count.load(std::sync::atomic::Ordering::Relaxed);
            if paused {
                control.set_indexing_enabled(true);
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            shutdown.trigger();
            let result = thread.join();
            assert_eq!(before_resume, 1, "일시정지 중에도 명시적 재매칭을 처리한다");
            assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 1);
            result.unwrap();
        }
    }

    #[test]
    fn foreground_drain_builds_whole_groups_despite_retry_or_backfill() {
        for (priority, at) in [(0, now_t0() + 30), (-200, now_t0()), (-100, now_t0())] {
            let db = dupesift_db::open_in_memory().unwrap();
            let (a, b) = reencode_pair(0x9876_5432, 400);
            seed_tier2(&db, "/v/a.mp4", 0x0102_0304_0506_0708, &a);
            seed_tier2(&db, "/v/b.mp4", 0xF1F2_F3F4_F5F6_F7F8, &b);
            dupesift_db::repo::TaskQueueRepo::new(db.conn())
                .enqueue(&dupesift_db::repo::NewTask {
                    kind: "scan".into(),
                    priority,
                    payload: None,
                    enqueued_at: at,
                    size_bytes: 0,
                })
                .unwrap();
            let mut handler = IndexingHandler::new(
                db,
                FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
                now_t0,
            )
            .with_partial_clips(false);
            crate::TaskHandler::after_match_request(&mut handler, 2, true, false).unwrap();
            assert_eq!(
                very_likely_groups(&handler.worker.db).len(),
                1,
                "대기·backfill이 whole 패스를 막지 않는다"
            );
        }
    }

    #[test]
    fn unrelated_pair_never_surfaces_as_whole_file_group() {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");
        let mut sa = 0xC0FF_EE00_u64;
        let mut sb = 0xFACE_0FF1_u64;
        let a = Tier2Fingerprint {
            scenes: (0u64..400)
                .map(|i| SceneHash {
                    timestamp_ms: i * 1000,
                    phash: splitmix64(&mut sa) | 1,
                })
                .collect(),
        };
        let b = Tier2Fingerprint {
            scenes: (0u64..400)
                .map(|i| SceneHash {
                    timestamp_ms: i * 1000,
                    phash: splitmix64(&mut sb) | 1,
                })
                .collect(),
        };
        seed_tier2(&db, "/v/unrelated_a.mp4", 0x0102_0304_0506_0708, &a);
        seed_tier2(&db, "/v/unrelated_b.mp4", 0xF1F2_F3F4_F5F6_F7F8, &b);

        let mut handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_partial_clips(false);

        handler.rebuild_matches().expect("rebuild");

        assert!(
            very_likely_groups(&handler.worker.db).is_empty(),
            "two unrelated videos must never surface as a whole-file VERY_LIKELY group",
        );
    }

    #[test]
    fn whole_file_group_does_not_absorb_or_merge_with_a_near_dup_cluster() {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");

        seed_tier2(
            &db,
            "/v/near_a.mp4",
            0x0000_0000_0000_0F00,
            &Tier2Fingerprint {
                scenes: vec![SceneHash {
                    timestamp_ms: 0,
                    phash: 0x0000_0000_0000_0F00,
                }],
            },
        );
        seed_tier2(
            &db,
            "/v/near_b.mp4",
            0x0000_0000_0000_0F07,
            &Tier2Fingerprint {
                scenes: vec![SceneHash {
                    timestamp_ms: 0,
                    phash: 0x0000_0000_0000_0F07,
                }],
            },
        );

        let (a, b) = reencode_pair(0xAAAA_BBBB, 400);
        let whole_first = seed_tier2(&db, "/v/whole_a.mp4", 0x1111_2222_3333_4444, &a);
        let whole_second = seed_tier2(&db, "/v/whole_b.mp4", 0x5555_6666_7777_8888, &b);

        let mut handler = IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_t0,
        )
        .with_partial_clips(false);

        handler.rebuild_matches().expect("rebuild");

        let groups = very_likely_groups(&handler.worker.db);
        let mut expected_whole = [whole_first.0, whole_second.0];
        expected_whole.sort_unstable();
        assert_eq!(
            groups.len(),
            2,
            "the ordinary near-dup pair and the whole-file pair must stay two \
                 separate VERY_LIKELY groups (no cascade-merge): {groups:?}",
        );
        assert!(
            groups.contains(&(expected_whole.to_vec(), true)),
            "the whole-file pair's own group must be present and flagged \
                 non_transitive: {groups:?}",
        );
        assert!(
            groups.iter().any(|(_, nt)| !nt),
            "the ordinary near-dup pair's group must stay transitive \
                 (non_transitive=false), untouched by the whole-file emit pass: {groups:?}",
        );
    }
}

mod base_decode_gate {
    use super::super::{BASE_DECODE_CONCURRENCY, BASE_DECODE_GATE_BUSY_REASON, BaseDecodeGate};

    #[test]
    fn try_acquire_succeeds_within_capacity() {
        let gate = BaseDecodeGate::new(2);
        let g1 = gate.try_acquire();
        assert!(g1.is_some(), "first acquire must succeed (capacity=2)");
        let g2 = gate.try_acquire();
        assert!(g2.is_some(), "second acquire must succeed (capacity=2)");
        let g3 = gate.try_acquire();
        assert!(g3.is_none(), "third acquire must fail — gate at capacity");
    }

    #[test]
    fn try_acquire_when_full_does_not_corrupt_in_use_count() {
        let gate = BaseDecodeGate::new(1);
        let g = gate.try_acquire();
        assert!(g.is_some());
        assert_eq!(gate.snapshot(), (1, 1));
        assert!(gate.try_acquire().is_none());
        assert_eq!(gate.snapshot(), (1, 1));
        drop(g);
        assert_eq!(gate.snapshot(), (0, 1));
        assert!(gate.try_acquire().is_some());
    }

    #[test]
    fn drop_releases_slot() {
        let gate = BaseDecodeGate::new(1);
        {
            let g = gate.try_acquire();
            assert!(g.is_some(), "first acquire must succeed");
            assert!(gate.try_acquire().is_none(), "gate must be full while held");
        }
        assert!(
            gate.try_acquire().is_some(),
            "acquire must succeed again after guard drop"
        );
    }

    #[test]
    fn cancelled_wait_does_not_take_a_decode_slot() {
        let gate = BaseDecodeGate::new(1);
        let held = gate.try_acquire().expect("슬롯 점유");
        assert!(gate.acquire_cancellable(|| true).is_none());
        assert_eq!(gate.snapshot(), (1, 1));
        drop(held);
        assert!(gate.acquire_cancellable(|| true).is_none());
        assert_eq!(gate.snapshot(), (0, 1));
    }

    #[test]
    fn waiting_for_decode_keeps_progress_after_slot_release() {
        use std::cell::RefCell;

        let gate = BaseDecodeGate::new(1);
        let held = RefCell::new(gate.try_acquire());
        let polls = std::cell::Cell::new(0);
        let acquired = gate.acquire_cancellable(|| {
            polls.set(polls.get() + 1);
            if polls.get() == 2 {
                held.borrow_mut().take();
            }
            false
        });
        assert!(acquired.is_some());
        assert_eq!(polls.get(), 2);
        assert_eq!(gate.snapshot(), (1, 1));
        drop(acquired);
        assert_eq!(gate.snapshot(), (0, 1));
    }

    #[test]
    fn waiter_wakes_promptly_on_permit_release() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, mpsc};
        use std::time::{Duration, Instant};

        let gate = Arc::new(BaseDecodeGate::new(1));
        let (tx_start, rx_start) = mpsc::channel::<()>();
        let (tx_acquired, rx_acquired) = mpsc::channel::<()>();
        let (tx_dropped, rx_dropped) = mpsc::channel::<()>();
        let stop = Arc::new(AtomicBool::new(false));

        let gate_w = Arc::clone(&gate);
        let stop_w = Arc::clone(&stop);
        let worker = std::thread::spawn(move || {
            for _ in 0..10 {
                rx_start.recv().unwrap();
                let permit = gate_w
                    .acquire_cancellable(|| stop_w.load(Ordering::Acquire))
                    .expect("waiter must acquire released permit");
                tx_acquired.send(()).unwrap();
                drop(permit);
                tx_dropped.send(()).unwrap();
            }
        });

        let started = Instant::now();
        for _ in 0..10 {
            let held = gate.try_acquire().expect("main acquires slot");
            tx_start.send(()).unwrap();
            // Wait until the peer is parked on the condvar before dropping.
            let wait_deadline = Instant::now() + Duration::from_secs(2);
            while gate.waiters() == 0 {
                assert!(Instant::now() < wait_deadline, "worker never parked");
                std::thread::yield_now();
            }
            drop(held);
            rx_acquired
                .recv_timeout(Duration::from_secs(2))
                .expect("waiter acquires slot after drop");
            rx_dropped
                .recv_timeout(Duration::from_secs(2))
                .expect("waiter drops permit");
        }
        let elapsed = started.elapsed();
        worker.join().unwrap();

        // 10 sequential blocked handoffs would take >= 250 ms under 25 ms polling.
        assert!(
            elapsed < Duration::from_millis(180),
            "10 blocked permit handoffs must wake via condvar, not 25ms polling (took {elapsed:?})"
        );
        assert_eq!(gate.waiters(), 0);
        assert_eq!(gate.snapshot(), (0, 1));
    }

    #[test]
    fn cancel_wakes_blocked_waiter_and_preserves_accounting() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        let gate = Arc::new(BaseDecodeGate::new(1));
        let held = gate.try_acquire().expect("hold sole permit");
        let cancelled = Arc::new(AtomicBool::new(false));

        let gate_w = Arc::clone(&gate);
        let cancel_w = Arc::clone(&cancelled);
        let waiter = std::thread::spawn(move || {
            gate_w
                .acquire_cancellable(|| cancel_w.load(Ordering::Acquire))
                .is_some()
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        while gate.waiters() == 0 {
            assert!(Instant::now() < deadline, "waiter should register");
            std::thread::yield_now();
        }
        assert_eq!(gate.waiters(), 1);

        let cancel_started = Instant::now();
        cancelled.store(true, Ordering::Release);
        let acquired = waiter.join().expect("waiter thread");
        let elapsed = cancel_started.elapsed();

        assert!(!acquired, "cancelled waiter must return None");
        assert!(
            elapsed < Duration::from_millis(250),
            "cancelled waiter must exit promptly (took {elapsed:?})"
        );
        assert_eq!(gate.waiters(), 0);
        assert_eq!(gate.snapshot(), (1, 1));
        drop(held);
        assert_eq!(gate.snapshot(), (0, 1));
    }

    #[test]
    fn set_capacity_increase_wakes_blocked_waiter() {
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let gate = Arc::new(BaseDecodeGate::new(1));
        let held = gate.try_acquire().expect("hold initial permit");

        let gate_w = Arc::clone(&gate);
        let waiter = std::thread::spawn(move || {
            let permit = gate_w.acquire_cancellable(|| false);
            permit.is_some()
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        while gate.waiters() == 0 {
            assert!(Instant::now() < deadline, "waiter should park");
            std::thread::yield_now();
        }

        let started = Instant::now();
        gate.set_capacity(2);
        let acquired = waiter.join().expect("waiter thread");
        let elapsed = started.elapsed();

        assert!(acquired, "raising capacity must wake blocked waiter");
        assert!(
            elapsed < Duration::from_millis(150),
            "capacity raise wakeup should be prompt (took {elapsed:?})"
        );
        drop(held);
        assert_eq!(gate.waiters(), 0);
        assert_eq!(gate.snapshot(), (0, 2));
    }

    #[test]
    fn set_capacity_adjusts_limit() {
        let gate = BaseDecodeGate::new(1);
        let _g1 = gate.try_acquire().expect("first slot");
        assert!(gate.try_acquire().is_none(), "should be full at capacity=1");
        gate.set_capacity(2);
        assert!(
            gate.try_acquire().is_some(),
            "capacity raised to 2 — second slot must be available"
        );
    }

    #[test]
    fn snapshot_reflects_in_use_and_capacity() {
        let gate = BaseDecodeGate::new(3);
        let (in_use, cap) = gate.snapshot();
        assert_eq!(in_use, 0);
        assert_eq!(cap, 3);
        let _g = gate.try_acquire().expect("acquire");
        let (in_use2, cap2) = gate.snapshot();
        assert_eq!(in_use2, 1);
        assert_eq!(cap2, 3);
    }

    #[test]
    fn busy_reason_constant_matches_expected_prefix() {
        assert!(
            BASE_DECODE_GATE_BUSY_REASON.contains("base-index decode gate"),
            "busy reason must identify base-index gate for short-backoff routing"
        );
    }

    #[test]
    fn default_concurrency_ceiling_allows_full_worker_budget() {
        const {
            assert!(
                BASE_DECODE_CONCURRENCY >= 16 && BASE_DECODE_CONCURRENCY <= 256,
                "BASE_DECODE_CONCURRENCY ceiling must be in [16,256]"
            );
        };
    }
}

mod decode_gate_observer {
    use super::super::{BaseDecodeGate, DecodeConcurrency, DecodeGateObserver, PartialDecodeGate};
    use std::sync::Arc;

    #[test]
    fn unpublished_observer_yields_none() {
        let observer = DecodeGateObserver::default();
        assert!(
            observer.snapshot().is_none(),
            "an observer with no published handles must report None"
        );
    }

    #[test]
    fn snapshot_reflects_live_in_use_across_gates() {
        let observer = DecodeGateObserver::default();
        let decode_conc = Arc::new(DecodeConcurrency::new(8));
        let base_gate = Arc::new(BaseDecodeGate::new(8));
        let partial_gate = Arc::new(PartialDecodeGate::new(8));
        let seq_read_gate = Arc::new(BaseDecodeGate::new(4));
        observer.publish(
            Arc::clone(&decode_conc),
            Arc::clone(&base_gate),
            Arc::clone(&partial_gate),
            Arc::clone(&seq_read_gate),
        );

        let _b1 = base_gate.try_acquire().expect("base slot 1");
        let _b2 = base_gate.try_acquire().expect("base slot 2");
        let _p1 = partial_gate.try_acquire().expect("partial slot 1");

        let snap = observer
            .snapshot()
            .expect("published observer yields a snapshot");
        assert_eq!(snap.base_gate_in_use, 2, "two base-gate slots held");
        assert_eq!(snap.base_gate_cap, 8);
        assert_eq!(snap.partial_gate_in_use, 1, "one partial-gate slot held");
        assert_eq!(snap.partial_gate_cap, 8);
        assert_eq!(
            snap.active_decode_workers, 3,
            "active workers = base (2) + partial (1) gate holders"
        );
        assert_eq!(snap.decode_conc_in_use, 0);
        assert_eq!(snap.decode_conc_cap, 8);
    }

    #[test]
    fn releasing_a_slot_lowers_in_use() {
        let observer = DecodeGateObserver::default();
        let decode_conc = Arc::new(DecodeConcurrency::new(4));
        let base_gate = Arc::new(BaseDecodeGate::new(4));
        let partial_gate = Arc::new(PartialDecodeGate::new(4));
        let seq_read_gate = Arc::new(BaseDecodeGate::new(4));
        observer.publish(
            Arc::clone(&decode_conc),
            Arc::clone(&base_gate),
            Arc::clone(&partial_gate),
            Arc::clone(&seq_read_gate),
        );

        {
            let _b = base_gate.try_acquire().expect("base slot");
            assert_eq!(observer.snapshot().unwrap().base_gate_in_use, 1);
            assert_eq!(observer.snapshot().unwrap().active_decode_workers, 1);
        }
        let snap = observer.snapshot().unwrap();
        assert_eq!(snap.base_gate_in_use, 0, "release drops the in-use count");
        assert_eq!(snap.active_decode_workers, 0);
    }
}

#[allow(clippy::cast_precision_loss, clippy::cast_lossless)]
fn batch_artifacts(
    metadata: &super::VideoMetadata,
    frames: &[dupesift_parser::sparse::GrayscaleFrame],
) -> super::FingerprintArtifacts {
    use dupesift_core::types::VideoDuration;
    use dupesift_fingerprint::format::{encode_tier1_with_views, encode_tier2_with_views};
    use dupesift_fingerprint::{GrayFrame, Tier2Builder, TimedFrame, build_tier1};

    let gray: Vec<GrayFrame<'_>> = frames
        .iter()
        .map(|f| GrayFrame {
            width: f.width,
            height: f.height,
            pixels: &f.pixels,
        })
        .collect();
    let tier1 = build_tier1(
        metadata.duration.unwrap_or(VideoDuration::ZERO),
        metadata.codec.clone(),
        &[],
        &gray,
    );
    let mut secondary_builder = dupesift_fingerprint::Tier1Builder::new();
    for frame in &gray {
        secondary_builder.push(frame);
        secondary_builder.push_crops(frame);
        secondary_builder.push_mirrors(frame);
    }
    let global_crops = secondary_builder.crop_phashes();
    let global_mirrors = secondary_builder.mirror_phashes();
    let (_, edge_hash, center_crop_phash) = secondary_builder.finish_with_secondary();
    let timed: Vec<TimedFrame<'_>> = frames
        .iter()
        .map(|f| TimedFrame {
            timestamp_ms: f.timestamp_ms,
            frame: GrayFrame {
                width: f.width,
                height: f.height,
                pixels: &f.pixels,
            },
        })
        .collect();
    let mut tier2_builder = Tier2Builder::new();
    for frame in &timed {
        tier2_builder.push(frame);
    }
    let (tier2, tier2_crops, tier2_mirrors) = tier2_builder.finish_with_views();

    let mut sum_lap = 0.0_f64;
    let mut sum_dct = 0.0_f64;
    for g in &gray {
        sum_lap += dupesift_fingerprint::laplacian_variance(g);
        sum_dct += dupesift_fingerprint::dct_energy(g);
    }
    let n = gray.len();
    let (laplacian_variance, dct_energy) = if n > 0 {
        (Some(sum_lap / n as f64), Some(sum_dct / n as f64))
    } else {
        (None, None)
    };

    let bpp = if let (Some(bitrate), Some(fps_x1000), w, h) = (
        metadata.bitrate_bps,
        metadata.fps_x1000,
        metadata.resolution.width,
        metadata.resolution.height,
    ) {
        if w > 0 && h > 0 && fps_x1000 > 0 && bitrate > 0 {
            let fps = fps_x1000 as f64 / 1000.0;
            Some(bitrate as f64 / (w as f64 * h as f64 * fps))
        } else {
            None
        }
    } else {
        None
    };

    super::FingerprintArtifacts {
        partial_blob: None,
        tier1_blob: encode_tier1_with_views(&tier1, global_crops, global_mirrors).unwrap(),
        tier2_blob: encode_tier2_with_views(&tier2, &tier2_crops, &tier2_mirrors)
            .unwrap()
            .0,
        edge_hash,
        center_crop_phash,
        laplacian_variance,
        dct_energy,
        bpp,
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn streaming_fingerprint_is_byte_identical_to_batch_for_synthetic_frames() {
    use super::{Tier1Builder, Tier2Builder, finish_streaming_artifacts};
    use dupesift_core::types::{Codec, Resolution, VideoDuration};
    use dupesift_fingerprint::{GrayFrame, TimedFrame};
    use dupesift_parser::sparse::GrayscaleFrame;
    use dupesift_parser::{ContainerKind, VideoMetadata};

    let metadata = VideoMetadata {
        codec: Codec::H264,
        container: ContainerKind::Mp4,
        duration: Some(VideoDuration::from_millis(5000)),
        fps_x1000: Some(30_000),
        bitrate_bps: Some(2_000_000),
        resolution: Resolution {
            width: 64,
            height: 64,
        },
        has_b_frames: None,
        encoder_tags: None,
        display_rotation_degrees: None,
        hevc_10bit_420: false,
    };

    let mut state = 0x000C_0FFE_E141_u64;
    let next_px = |s: &mut u64| -> Vec<u8> {
        (0..64 * 64)
            .map(|_| {
                *s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut z = *s;
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                ((z ^ (z >> 31)) & 0xFF) as u8
            })
            .collect()
    };

    let pix: Vec<Vec<u8>> = (0..4).map(|_| next_px(&mut state)).collect();
    let frames: Vec<GrayscaleFrame> = vec![
        GrayscaleFrame {
            width: 64,
            height: 64,
            timestamp_ms: 0,
            pixels: pix[0].clone(),
        },
        GrayscaleFrame {
            width: 64,
            height: 64,
            timestamp_ms: 2500,
            pixels: pix[1].clone(),
        },
        GrayscaleFrame {
            width: 0,
            height: 64,
            timestamp_ms: 3000,
            pixels: vec![],
        },
        GrayscaleFrame {
            width: 64,
            height: 64,
            timestamp_ms: 5000,
            pixels: pix[2].clone(),
        },
        GrayscaleFrame {
            width: 64,
            height: 64,
            timestamp_ms: 7500,
            pixels: pix[3].clone(),
        },
    ];

    let batch = batch_artifacts(&metadata, &frames);

    let mut tier1 = Tier1Builder::new();
    let mut tier2 = Tier2Builder::new();
    let mut sum_lap = 0.0_f64;
    let mut sum_dct = 0.0_f64;
    let mut frame_count = 0usize;
    for f in &frames {
        let gray = GrayFrame {
            width: f.width,
            height: f.height,
            pixels: &f.pixels,
        };
        tier1.push(&gray);
        tier1.push_crops(&gray);
        tier1.push_mirrors(&gray);
        tier2.push(&TimedFrame {
            timestamp_ms: f.timestamp_ms,
            frame: gray,
        });
        sum_lap += dupesift_fingerprint::laplacian_variance(&gray);
        sum_dct += dupesift_fingerprint::dct_energy(&gray);
        frame_count += 1;
    }
    let streamed =
        finish_streaming_artifacts(&metadata, tier1, tier2, sum_lap, sum_dct, frame_count).unwrap();

    assert_eq!(
        batch.tier1_blob, streamed.tier1_blob,
        "§J: streaming tier1 blob must be byte-identical to batch"
    );
    assert_eq!(
        batch.tier2_blob, streamed.tier2_blob,
        "§J: streaming tier2 blob must be byte-identical to batch"
    );
    assert_eq!(
        batch.laplacian_variance, streamed.laplacian_variance,
        "§J: laplacian_variance must match"
    );
    assert_eq!(
        batch.dct_energy.map(f64::to_bits),
        streamed.dct_energy.map(f64::to_bits),
        "§J: dct_energy must be bit-identical"
    );
    assert_eq!(
        batch.bpp.map(f64::to_bits),
        streamed.bpp.map(f64::to_bits),
        "§J: bpp must be bit-identical"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn shared_ffmpeg_partial_matches_independent_probe_rotation_and_borders() {
    let Some(bins) = test_ffmpeg_binaries() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let bordered = temp.path().join("bordered.mp4");
    let rotated = temp.path().join("rotated.mp4");
    assert!(
        std::process::Command::new(bins.ffmpeg())
            .args([
                "-v",
                "error",
                "-nostdin",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=64x32:d=6:r=2",
                "-vf",
                "pad=96:64:16:16:black",
                "-c:v",
                "mpeg4",
            ])
            .arg(&bordered)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        std::process::Command::new(bins.ffmpeg())
            .args([
                "-v",
                "error",
                "-nostdin",
                "-y",
                "-display_rotation",
                "90",
                "-i",
            ])
            .arg(&bordered)
            .args(["-c", "copy"])
            .arg(&rotated)
            .status()
            .unwrap()
            .success()
    );
    let paths = [
        bordered,
        rotated,
        parser_fixture("av1_320x180_1s.mp4"),
        parser_fixture("vp9_320x180_1s.webm"),
    ];
    for path in paths {
        let conc = super::DecodeConcurrency::serial();
        let profile_log = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_writer(std::io::sink)
            .finish();
        let (metadata, count, shared, _) =
            dupesift_core::tracing_init::with_test_subscriber(profile_log, || {
                assert!(tracing::enabled!(target: "dupesift_profile", tracing::Level::INFO));
                super::probe_decode_fingerprint_streaming_once(
                    &bins,
                    &path,
                    16,
                    &conc,
                    Cancel::default(),
                    true,
                )
                .unwrap()
            });
        assert!(count > 0);
        let reference_metadata =
            super::probe_fallback_cancellable(&bins, &path, Cancel::default()).unwrap();
        assert_eq!(metadata.resolution, reference_metadata.resolution);
        assert_eq!(metadata.duration, reference_metadata.duration);
        assert_eq!(
            metadata.display_rotation_degrees,
            reference_metadata.display_rotation_degrees
        );
        let reference =
            match super::build_partial_fingerprint(&bins, &path, 16, &conc, Cancel::default())
                .unwrap()
            {
                super::PartialBuildOutcome::Built(blob) => Some(blob),
                super::PartialBuildOutcome::Skipped(_) => None,
            };
        assert_eq!(shared.partial_blob, reference, "공유·별도 분석 지문 불일치");
        let (_, _, base, _) = super::probe_decode_fingerprint_streaming_once(
            &bins,
            &path,
            16,
            &conc,
            Cancel::default(),
            false,
        )
        .unwrap();
        assert_eq!(shared.tier1_blob, base.tier1_blob);
        assert_eq!(shared.tier2_blob, base.tier2_blob);
    }
}

/// The partial fingerprint is stored and matched across scans, so the same file must give the same
/// bytes every time, whatever the decode concurrency (B-frames reorder output; parallel spans
/// decode the grid out of order).
#[test]
fn partial_fingerprint_is_byte_identical_across_runs_and_concurrency() {
    let Some(bins) = test_ffmpeg_binaries() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let bframes = temp.path().join("bframes.mp4");
    assert!(
        std::process::Command::new(bins.ffmpeg())
            .args([
                "-v",
                "error",
                "-nostdin",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=160x90:d=12:r=12",
                "-c:v",
                "mpeg4",
                "-bf",
                "2",
                "-g",
                "24",
            ])
            .arg(&bframes)
            .status()
            .unwrap()
            .success()
    );
    for path in [bframes, parser_fixture("vp9_320x180_1s.webm")] {
        let build = |conc: &super::DecodeConcurrency| match super::build_partial_fingerprint(
            &bins,
            &path,
            16,
            conc,
            Cancel::default(),
        )
        .unwrap()
        {
            super::PartialBuildOutcome::Built(blob) => blob,
            super::PartialBuildOutcome::Skipped(reason) => {
                panic!("{}: partial skipped ({reason})", path.display())
            }
        };
        let serial = super::DecodeConcurrency::serial();
        let first = build(&serial);
        assert_eq!(
            first,
            build(&serial),
            "{}: serial rerun differs",
            path.display()
        );
        assert_eq!(
            first,
            build(&super::DecodeConcurrency::new(4)),
            "{}: concurrent decode differs",
            path.display()
        );
    }
}

#[test]
fn persistence_returns_thumbnails_to_store_after_the_commit_lock() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let bins = test_ffmpeg_or_path();
    let mut worker = IndexingWorker::new(
        dupesift_db::open_in_memory().unwrap(),
        bins.clone(),
        16,
        16,
        "scan".into(),
        || 100,
        Arc::new(SingleFlight::default()),
    );
    let path = dir.path().join("thumb.mp4");
    std::fs::copy(parser_fixture("black_320x180_30fps_1s.mp4"), &path).unwrap();
    let (metadata, _, artifacts, _) = probe_decode_fingerprint_streaming_once(
        &bins,
        &path,
        16,
        &DecodeConcurrency::serial(),
        Cancel::default(),
        true,
    )
    .unwrap();
    let content_hash = Blake3Hash::from_bytes([7u8; 32]);
    let task_id = TaskQueueRepo::new(worker.db.conn())
        .enqueue(&dupesift_db::repo::NewTask {
            kind: "scan".into(),
            priority: 0,
            enqueued_at: 100,
            size_bytes: 0,
            payload: None,
        })
        .unwrap();
    let batch = vec![(
        AnalyzedIndex {
            backfill: None,
            requirements: worker.analysis_requirements,
            meta: std::fs::metadata(&path).unwrap(),
            path: NormalizedPath::new(path),
            content_hash: Some(content_hash),
            quick_hash: None,
            visual: Some(VisualAnalysis {
                metadata,
                artifacts,
            }),
            captured_thumb: Some(CapturedThumbFrame {
                timestamp_ms: 3000,
                width: 4,
                height: 4,
                pixels: vec![0; 16],
            }),
            audio_fingerprint: None,
            learned: None,
            _flight: worker.single_flight.begin((7, None), || false).unwrap(),
        },
        task_id,
    )];

    let (results, thumbs) = worker.persist_batch_locked(batch);
    assert!(results[0].is_ok(), "{:?}", results[0]);
    assert_eq!(
        thumbs.len(),
        1,
        "썸네일 인코딩·파일 쓰기는 commit 잠금 안에서 하지 않고 반영 뒤로 넘긴다"
    );
    assert!(
        worker.single_flight.commit.try_lock().is_ok(),
        "반영이 끝나면 commit 잠금은 풀려 있다"
    );
}

#[test]
fn persistence_batch_rolls_back_only_the_failed_file() {
    use super::*;
    let dir = tempfile::tempdir().unwrap();
    let db = dupesift_db::open_in_memory().unwrap();
    let bins = test_ffmpeg_or_path();
    let mut worker = IndexingWorker::new(
        db,
        bins.clone(),
        16,
        16,
        "scan".into(),
        || 100,
        Arc::new(SingleFlight::default()),
    );
    // 첫 파일의 지문 저장이 실패한 뒤 파일 행까지 되돌아가는지 확인한다.
    worker.db.conn().execute_batch("CREATE TRIGGER reject_test_file BEFORE INSERT ON fingerprint_refs WHEN (SELECT path FROM files WHERE id=NEW.file_id) LIKE '%failed.mp4' BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END;").unwrap();
    let mut batch = Vec::new();
    for (index, name) in ["failed.mp4", "valid.mp4"].into_iter().enumerate() {
        let path = dir.path().join(name);
        std::fs::copy(parser_fixture("black_320x180_30fps_1s.mp4"), &path).unwrap();
        let (metadata, _, artifacts, captured_thumb) = probe_decode_fingerprint_streaming_once(
            &bins,
            &path,
            16,
            &DecodeConcurrency::serial(),
            Cancel::default(),
            true,
        )
        .unwrap();
        let content_hash = Blake3Hash::from_bytes([u8::try_from(index).unwrap(); 32]);
        let task_id = TaskQueueRepo::new(worker.db.conn())
            .enqueue(&dupesift_db::repo::NewTask {
                kind: "scan".into(),
                priority: 0,
                enqueued_at: 100,
                size_bytes: 0,
                payload: None,
            })
            .unwrap();
        batch.push((
            AnalyzedIndex {
                backfill: None,
                requirements: worker.analysis_requirements,
                meta: std::fs::metadata(&path).unwrap(),
                path: NormalizedPath::new(path),
                content_hash: Some(content_hash),
                quick_hash: None,
                visual: Some(VisualAnalysis {
                    metadata,
                    artifacts,
                }),
                captured_thumb,
                audio_fingerprint: None,
                learned: None,
                _flight: worker
                    .single_flight
                    .begin((i64::try_from(index).unwrap(), None), || false)
                    .unwrap(),
            },
            task_id,
        ));
    }
    let results = worker.persist_batch(batch);
    assert!(results[0].is_err());
    assert!(results[1].is_ok(), "{:?}", results[1]);
    assert_eq!(
        dupesift_db::repo::ProgressRepo::new(worker.db.conn())
            .totals()
            .unwrap()
            .partial_done,
        1
    );
    let files = FilesRepo::new(worker.db.conn());
    assert!(
        files
            .find_by_path(&NormalizedPath::new(dir.path().join("failed.mp4")))
            .unwrap()
            .is_none()
    );
    let saved = files
        .find_by_path(&NormalizedPath::new(dir.path().join("valid.mp4")))
        .unwrap()
        .unwrap();
    assert!(
        FingerprintsRepo::new(worker.db.conn())
            .get(saved.id)
            .unwrap()
            .is_some()
    );
    assert_eq!(worker.db.conn().query_row("SELECT COUNT(*) FROM fingerprint_blobs WHERE id NOT IN (SELECT tier1_id FROM fingerprint_refs UNION SELECT tier2_id FROM fingerprint_refs WHERE tier2_id IS NOT NULL)", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn base_retry_reason_classifies_every_error_variant() {
    use super::base_retry_reason;
    use dupesift_parser::fallback::TIMEOUT_TOKEN;

    assert!(
        base_retry_reason(&Error::Parse("truncated stss box".into())).is_some(),
        "Parse error must be retried",
    );

    assert!(
        base_retry_reason(&Error::Unsupported("HEVC tiles unsupported".into())).is_some(),
        "untokened Unsupported must be retried",
    );

    assert!(
        base_retry_reason(&Error::Decode(
            "native stream: recoverable IDR/fetch failure after frames delivered; \
                 cannot fall back without double-folding"
                .into()
        ))
        .is_some(),
        "untokened post-delivery Decode error must be retried",
    );

    let timeout_msg = format!("ffmpeg/ffprobe {TIMEOUT_TOKEN} 90.0 s — child killed and reaped");
    assert!(
        base_retry_reason(&Error::Decode(timeout_msg.clone())).is_none(),
        "TIMEOUT_TOKEN Decode error must NOT be retried (re-timeout storm guard)",
    );

    assert!(
        base_retry_reason(&Error::Unsupported(timeout_msg)).is_none(),
        "TIMEOUT_TOKEN Unsupported error must NOT be retried",
    );

    let attempted = format!(
        "{}: pure fallback decode failed",
        dupesift_parser::fallback::FALLBACK_ATTEMPTED_TOKEN
    );
    assert!(
        base_retry_reason(&Error::Decode(attempted)).is_none(),
        "an error from an already-attempted fallback must not trigger another fallback"
    );
    let attempted_parse = format!(
        "{}: pure fallback parse failed",
        dupesift_parser::fallback::FALLBACK_ATTEMPTED_TOKEN
    );
    assert!(
        base_retry_reason(&Error::Parse(attempted_parse)).is_none(),
        "an already-attempted fallback parse must not trigger another fallback"
    );

    assert!(
        base_retry_reason(&Error::Cancelled).is_none(),
        "Cancelled must NEVER be retried",
    );

    assert!(base_retry_reason(&Error::Io(std::io::Error::other("disk"))).is_none());
    assert!(
        base_retry_reason(&Error::Busy(dupesift_core::BusyKind::Other(
            "gate at capacity".into()
        )))
        .is_none()
    );
    assert!(base_retry_reason(&Error::Database("locked".into())).is_none());
    assert!(base_retry_reason(&Error::Serialization("bad postcard".into())).is_none());
    assert!(base_retry_reason(&Error::InvalidHash("short hash".into())).is_none());
}

#[test]
fn retry_wrapper_invokes_retry_closure_on_content_failure() {
    use super::retry_native_decode_on_content_failure;
    use std::path::Path;

    let err = Error::Decode("mid-stream native failure".into());
    let mut calls = 0usize;
    let result: Option<dupesift_core::Result<u32>> =
        retry_native_decode_on_content_failure("base", &err, Path::new("/v/broken.mp4"), || {
            calls += 1;
            Ok(42)
        });
    assert_eq!(calls, 1, "retry closure must run exactly once");
    assert!(
        matches!(result, Some(Ok(42))),
        "retry success must surface: {result:?}"
    );

    // The partial decode shares the wrapper; a container parse failure is retryable too.
    let parse_err = Error::Parse("truncated stss box".into());
    let partial: Option<dupesift_core::Result<u32>> = retry_native_decode_on_content_failure(
        "partial",
        &parse_err,
        Path::new("/v/broken-stss.mp4"),
        || Ok(7),
    );
    assert!(
        matches!(partial, Some(Ok(7))),
        "partial retry success must surface: {partial:?}"
    );
}

#[test]
fn retry_wrapper_surfaces_retry_failure_without_looping() {
    use super::retry_native_decode_on_content_failure;
    use std::path::Path;

    let err = Error::Decode("mid-stream native failure".into());
    let mut calls = 0usize;
    let result: Option<dupesift_core::Result<u32>> =
        retry_native_decode_on_content_failure("base", &err, Path::new("/v/broken.mp4"), || {
            calls += 1;
            Err(Error::Decode("pure-ffmpeg redecode also failed".into()))
        });
    assert_eq!(
        calls, 1,
        "retry closure must run exactly once, never retried again"
    );
    assert!(
        matches!(result, Some(Err(Error::Decode(_)))),
        "retry failure must surface as the retry's own error: {result:?}",
    );
}

#[test]
fn retry_wrapper_never_retries_cancelled() {
    use super::retry_native_decode_on_content_failure;
    use std::path::Path;

    let mut calls = 0usize;
    let result: Option<dupesift_core::Result<u32>> = retry_native_decode_on_content_failure(
        "base",
        &Error::Cancelled,
        Path::new("/v/paused.mp4"),
        || {
            calls += 1;
            Ok(0)
        },
    );
    assert_eq!(calls, 0, "Cancelled must never invoke the retry closure");
    assert!(
        result.is_none(),
        "Cancelled must yield None so the caller re-surfaces it unchanged",
    );
}

#[test]
fn retry_wrapper_skips_non_retryable_errors() {
    use super::retry_native_decode_on_content_failure;
    use std::path::Path;

    let mut calls = 0usize;
    let result: Option<dupesift_core::Result<u32>> = retry_native_decode_on_content_failure(
        "base",
        &Error::Busy(dupesift_core::BusyKind::Other("gate at capacity".into())),
        Path::new("/v/busy.mp4"),
        || {
            calls += 1;
            Ok(0)
        },
    );
    assert_eq!(
        calls, 0,
        "a non-retryable error must not invoke the retry closure"
    );
    assert!(result.is_none());
}

#[test]
fn retry_via_pure_ffmpeg_fallback_matches_direct_fallback_decode() {
    use super::{
        DecodeConcurrency, Tier1Builder, Tier2Builder, finish_streaming_artifacts,
        retry_via_pure_ffmpeg_fallback,
    };
    use dupesift_fingerprint::{GrayFrame, TimedFrame};
    use dupesift_parser::fallback::probe_fallback_cancellable;

    let Some(bins) = test_ffmpeg_binaries() else {
        eprintln!("SKIP retry_via_pure_ffmpeg_fallback: FFmpeg unavailable");
        return;
    };
    let budget = 16usize;
    let conc = DecodeConcurrency::serial();
    let path = parser_fixture("black_320x180_30fps_1s.mp4");
    assert!(
        path.exists(),
        "retry_via_pure_ffmpeg_fallback: fixture missing"
    );

    let retried = retry_via_pure_ffmpeg_fallback(&bins, &path, budget, &conc, Cancel::default());
    let (_, _, retried_artifacts, _thumb) =
        retried.expect("pure FFmpeg retry must succeed on a committed fixture");
    let meta = probe_fallback_cancellable(&bins, &path, Cancel::default())
        .expect("ffprobe reference must succeed");
    let duration_ms = meta.duration.unwrap().as_millis();
    let mut tier1 = Tier1Builder::new();
    let mut tier2 = Tier2Builder::new();
    let mut sum_lap = 0.0_f64;
    let mut sum_dct = 0.0_f64;
    let mut frame_count = 0usize;
    dupesift_parser::fallback::decode_sparse_strided_with_streaming(
        &bins,
        &path,
        duration_ms,
        meta.resolution.width,
        meta.resolution.height,
        budget,
        &meta.codec,
        meta.fps_x1000,
        meta.has_b_frames,
        meta.display_rotation_degrees,
        &conc,
        Cancel::default(),
        false,
        |f| {
            let gray = GrayFrame {
                width: f.width,
                height: f.height,
                pixels: &f.pixels,
            };
            tier1.push(&gray);
            tier1.push_crops(&gray);
            tier1.push_mirrors(&gray);
            tier2.push(&TimedFrame {
                timestamp_ms: f.timestamp_ms,
                frame: gray,
            });
            sum_lap += dupesift_fingerprint::laplacian_variance(&gray);
            sum_dct += dupesift_fingerprint::dct_energy(&gray);
            frame_count += 1;
            Ok(())
        },
    )
    .expect("reference direct-fallback decode must succeed");
    let reference_artifacts =
        finish_streaming_artifacts(&meta, tier1, tier2, sum_lap, sum_dct, frame_count)
            .expect("reference finish_streaming_artifacts must succeed");

    assert_eq!(
        retried_artifacts.tier1_blob, reference_artifacts.tier1_blob,
        "§J: retry path tier1 blob must be byte-identical to a direct pure-fallback decode",
    );
    assert_eq!(
        retried_artifacts.tier2_blob, reference_artifacts.tier2_blob,
        "§J: retry path tier2 blob must be byte-identical to a direct pure-fallback decode",
    );
}

#[test]
fn probe_decode_fingerprint_streaming_disabled_gate_is_hard_fail_passthrough() {
    use super::{DecodeConcurrency, FfmpegBinaries, probe_decode_fingerprint_streaming};

    let bins = FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into());
    let conc = DecodeConcurrency::serial();
    let missing = Path::new("/v/does-not-exist-187.mp4");
    let result = probe_decode_fingerprint_streaming(&bins, missing, 16, &conc, Cancel::default());
    assert!(
        result.is_err(),
        "a nonexistent path must still return Err, not panic/hang"
    );
}

#[test]
#[ignore = "manual verification against a local real-world fixture"]
fn retry_recovers_real_broken_stss_file() {
    use super::{DecodeConcurrency, FfmpegBinaries, probe_decode_fingerprint_streaming};

    let Ok(raw_path) = std::env::var("DUPESIFT_TEST_REAL_FILE") else {
        eprintln!("SKIP retry_recovers_real_broken_stss_file: set DUPESIFT_TEST_REAL_FILE=<path>",);
        return;
    };
    let path = std::path::PathBuf::from(raw_path);
    assert!(
        path.exists(),
        "DUPESIFT_TEST_REAL_FILE path does not exist: {}",
        path.display()
    );

    let bins = FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into());
    let conc = DecodeConcurrency::serial();
    let (metadata, frame_count, artifacts) = probe_decode_fingerprint_streaming(
        &bins,
        &path,
        super::DEFAULT_FALLBACK_DECODE_BUDGET,
        &conc,
        Cancel::default(),
    )
    .expect(
        "base-index decode must succeed via the retry \
                 (previously hard-FAILED with no ffmpeg retry)",
    );
    eprintln!(
        "retry_recovers_real_broken_stss_file: codec={:?} frames={frame_count}",
        metadata.codec,
    );
    assert!(frame_count > 0, "must decode at least one frame");
    assert!(
        !artifacts.tier1_blob.is_empty(),
        "tier1 blob must be non-empty"
    );
}

mod partial_phase_headroom {
    use crate::TaskHandler as _;
    use crate::indexing::{IndexingHandler, PARTIAL_HEADROOM_K, PARTIAL_PRIORITY};
    use dupesift_db::repo::{NewTask, TaskQueueRepo};
    use dupesift_parser::fallback::FfmpegBinaries;

    const NOW: i64 = 1_700_000_000;

    fn now_fixed() -> i64 {
        NOW
    }

    fn handler_over_fresh_db() -> IndexingHandler {
        let db = dupesift_db::open_in_memory().expect("open in-memory db");
        IndexingHandler::new(
            db,
            FfmpegBinaries::new("ffmpeg".into(), "ffprobe".into()),
            now_fixed,
        )
    }

    fn enqueue(handler: &IndexingHandler, priority: i32) -> i64 {
        TaskQueueRepo::new(handler_db_conn(handler))
            .enqueue(&NewTask {
                kind: "scan".into(),
                priority,
                payload: None,
                enqueued_at: NOW,
                size_bytes: 0,
            })
            .expect("enqueue")
    }

    fn handler_db_conn(handler: &IndexingHandler) -> &rusqlite::Connection {
        handler.worker.db.conn()
    }

    #[test]
    fn predicate_false_while_a_foreground_task_is_pending() {
        let handler = handler_over_fresh_db();
        enqueue(&handler, 0);
        enqueue(&handler, PARTIAL_PRIORITY);
        assert!(
            !handler
                .foreground_drained_for_partial_phase()
                .expect("predicate"),
            "a fresh (priority=0) PENDING row must keep this false"
        );
    }

    #[test]
    fn predicate_false_while_only_a_densify_task_is_pending() {
        let handler = handler_over_fresh_db();
        let densify_priority = PARTIAL_PRIORITY + 50;
        enqueue(&handler, densify_priority);
        assert!(
            !handler
                .foreground_drained_for_partial_phase()
                .expect("predicate"),
            "a densify-priority PENDING row (> PARTIAL_PRIORITY) must keep this false"
        );
    }

    #[test]
    fn predicate_true_while_only_partial_priority_tasks_are_pending() {
        let handler = handler_over_fresh_db();
        enqueue(&handler, PARTIAL_PRIORITY);
        enqueue(&handler, PARTIAL_PRIORITY);
        assert!(
            handler
                .foreground_drained_for_partial_phase()
                .expect("predicate"),
            "only PARTIAL_PRIORITY rows pending must read as foreground-drained"
        );
    }

    #[test]
    fn predicate_true_on_an_empty_queue() {
        let handler = handler_over_fresh_db();
        assert!(
            handler
                .foreground_drained_for_partial_phase()
                .expect("predicate"),
            "an empty queue is vacuously foreground-drained"
        );
    }

    #[test]
    fn predicate_false_while_a_foreground_task_is_still_running() {
        let handler = handler_over_fresh_db();
        let repo = TaskQueueRepo::new(handler_db_conn(&handler));
        let id = enqueue(&handler, 0);
        repo.dequeue_next("scan", NOW).expect("claim to RUNNING");
        enqueue(&handler, PARTIAL_PRIORITY);
        assert!(
            !handler
                .foreground_drained_for_partial_phase()
                .expect("predicate"),
            "a RUNNING foreground file still decodes; reserving partial headroom now would \
                 drop the tail of a cold run to one decoder"
        );
        repo.mark_done(id, NOW).expect("finish");
        assert!(
            handler
                .foreground_drained_for_partial_phase()
                .expect("predicate"),
            "once the foreground file finishes, only partial work is left"
        );
    }

    #[test]
    fn set_decode_budget_shrinks_decode_conc_only_when_predicate_true() {
        let mut handler = handler_over_fresh_db();
        let budget = 10usize;
        let k = PARTIAL_HEADROOM_K;

        enqueue(&handler, 0);
        handler.set_decode_budget(budget);
        let (_, cap) = handler.decode_conc.snapshot();
        assert_eq!(
            cap,
            super::super::ffmpeg_decode_slots(budget),
            "foreground pending must NOT shrink decode_conc"
        );

        {
            let repo = TaskQueueRepo::new(handler_db_conn(&handler));
            let claimed = repo
                .dequeue_next("scan", NOW)
                .expect("claim")
                .expect("a row");
            repo.mark_done(claimed.id, NOW)
                .expect("resolve foreground task");
        }
        enqueue(&handler, PARTIAL_PRIORITY);
        handler.set_decode_budget(budget);
        let (_, cap) = handler.decode_conc.snapshot();
        assert_eq!(
            cap,
            super::super::ffmpeg_decode_slots(budget)
                .saturating_sub(k)
                .max(1),
            "foreground-drained (partial-only) must shrink decode_conc by the headroom k"
        );

        enqueue(&handler, 0);
        handler.set_decode_budget(budget);
        let (_, cap) = handler.decode_conc.snapshot();
        assert_eq!(
            cap,
            super::super::ffmpeg_decode_slots(budget),
            "a fresh foreground task must restore full decode_conc capacity \
                 on the very next burst"
        );
    }

    #[test]
    fn set_decode_budget_never_reduces_capacity_below_one() {
        let mut handler = handler_over_fresh_db();
        enqueue(&handler, PARTIAL_PRIORITY);
        handler.set_decode_budget(1);
        let (_, cap) = handler.decode_conc.snapshot();
        assert_eq!(
            cap, 1,
            "capacity must clamp to >= 1 even when k exceeds budget"
        );
    }

    #[test]
    fn set_decode_budget_rescales_seq_read_gate_with_budget() {
        // Regression test: seq_read_gate used to be fixed at construction
        // time (SEQ_READ_CONCURRENCY = 4) and never resized, which capped
        // concurrent file-hashing at 4 regardless of core count/budget —
        // cores sat idle during large-library indexing even though
        // base_decode_gate/partial_gate/decode_conc all scaled correctly.
        let mut handler = handler_over_fresh_db();

        handler.set_decode_budget(16);
        let (_, cap) = handler.seq_read_gate.snapshot();
        assert_eq!(
            cap, 16,
            "seq_read_gate must track a budget above the old fixed default of 4"
        );

        handler.set_decode_budget(2);
        let (_, cap) = handler.seq_read_gate.snapshot();
        assert_eq!(
            cap, 2,
            "seq_read_gate must also shrink back down with budget"
        );
    }
}

#[cfg(test)]
mod exact_group_is_not_partial_evidence {
    use super::super::{
        Database, DuplicateGroupsRepo, FileId, FilesRepo, NewFile, NormalizedPath, TrustLevel,
        is_confirmed_full_dup,
    };
    use std::collections::BTreeSet;

    fn insert_file(db: &Database, path: &str) -> FileId {
        FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new(path),
                size_bytes: 1_024,
                ..Default::default()
            })
            .expect("insert file")
    }

    #[test]
    fn exact_members_without_actual_partial_are_not_exempt() {
        let db = dupesift_db::open_in_memory().expect("open db");
        let groups = DuplicateGroupsRepo::new(db.conn());

        let exact_a = insert_file(&db, "/root1/exact_a.mp4");
        let exact_b = insert_file(&db, "/root1/exact_b.mp4");
        let exact_gid = groups
            .create(TrustLevel::Exact, 0)
            .expect("create EXACT group");
        groups.add_member(exact_gid, exact_a).expect("add a");
        groups.add_member(exact_gid, exact_b).expect("add b");

        let exact_deleted = insert_file(&db, "/root2/exact_deleted.mp4");
        groups
            .add_member(exact_gid, exact_deleted)
            .expect("add deleted member");
        FilesRepo::new(db.conn())
            .mark_deleted(exact_deleted, 1)
            .expect("soft-delete member");

        let very_likely = insert_file(&db, "/root1/very_likely.mp4");
        let vl_gid = groups
            .create(TrustLevel::VeryLikely, 0)
            .expect("create VL group");
        groups
            .add_member(vl_gid, very_likely)
            .expect("add VL member");

        let possible = insert_file(&db, "/root2/possible.mp4");
        let poss_gid = groups
            .create(TrustLevel::Possible, 0)
            .expect("create POSSIBLE group");
        groups
            .add_member(poss_gid, possible)
            .expect("add POSSIBLE member");

        let dual = insert_file(&db, "/root3/dual_member.mp4");
        groups
            .add_member(exact_gid, dual)
            .expect("add dual to exact");
        groups
            .add_member(poss_gid, dual)
            .expect("add dual to possible");

        let lone = insert_file(&db, "/root3/lone.mp4");

        let all_files = [
            exact_a,
            exact_b,
            exact_deleted,
            very_likely,
            possible,
            dual,
            lone,
        ];

        let expected: BTreeSet<FileId> = all_files
            .iter()
            .copied()
            .filter(|&f| is_confirmed_full_dup(&db, f).expect("is_confirmed_full_dup"))
            .collect();

        let actual: BTreeSet<FileId> = groups
            .list_exact_group_member_ids()
            .expect("list_exact_group_member_ids")
            .into_iter()
            .collect();

        assert_ne!(
            actual, expected,
            "묶음만으로 실제 partial 증거를 대체하지 않는다"
        );
        assert_eq!(
            expected,
            BTreeSet::new(),
            "실제 partial 사본이 없는 묶음은 면제하지 않는다"
        );
    }
}
