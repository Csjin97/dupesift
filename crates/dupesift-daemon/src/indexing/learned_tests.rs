//! P2 unified indexer learned-branch & failure-isolation tests.
//!
//! Covers:
//! - Single-pass pHash + learned embedding persistence, frozen-frame reuse, exact-copy twin reuse
//! - Bounded frame queue memory cap stalling decode
//! - Failure isolation: cancel, pause, file failure (corrupt file & learned-only error),
//!   model failure / unavailable (pre-start and mid-file) -> pHash kept, learned phase Unavailable.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::time::Duration;

use dupesift_core::Error;
use dupesift_core::types::NormalizedPath;
use dupesift_db::repo::{
    FilesRepo, FingerprintsRepo, LearnedEmbeddingsRepo, NewTask, TaskQueueRepo,
};
use dupesift_parser::fallback::FfmpegBinaries;

use crate::precise::infer_pool::{FrameQueueLimits, LearnedInferencePool};
use crate::precise::model::ModelManifest;
use crate::{ChangeKind, ChangeTask, IndexingHandler, TaskHandler, ThrottleControl};

fn generate_video(bins: &FfmpegBinaries, path: &Path, filter: &str) {
    assert!(
        Command::new(bins.ffmpeg())
            .args([
                "-nostdin", "-v", "error", "-f", "lavfi", "-i", filter, "-c:v", "mpeg4",
                "-pix_fmt", "yuv420p", "-g", "25", "-y",
            ])
            .arg(path)
            .status()
            .unwrap()
            .success(),
        "failed to generate test video"
    );
}

fn enqueue_upsert(db: &dupesift_db::Database, path: &NormalizedPath) -> dupesift_db::repo::Task {
    let repo = TaskQueueRepo::new(db.conn());
    let id = repo
        .enqueue(&NewTask {
            kind: "scan".into(),
            priority: 0,
            enqueued_at: 100,
            size_bytes: 0,
            payload: Some(
                ChangeTask {
                    path: path.clone(),
                    change: ChangeKind::Upsert,
                    size_bytes: 0,
                }
                .to_payload()
                .unwrap(),
            ),
        })
        .unwrap();
    let task = repo.dequeue_next("scan", 100).unwrap().unwrap();
    assert_eq!(task.id, id);
    task
}

fn deterministic_manifest(dims: usize) -> ModelManifest {
    let mut manifest = ModelManifest::default_contract();
    manifest.output.dims = dims;
    manifest
}

#[test]
#[ignore = "manual profile of basic indexing followed by precise extraction"]
fn profile_precise_after_basic() {
    check_precise_after_basic("testsrc2=size=1280x720:rate=25:duration=12", 3, false);
}

#[test]
fn precise_after_basic_preserves_current_fingerprints() {
    if super::find_test_ffmpeg_binaries().is_none() {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    }
    for missing_signals in [false, true] {
        check_precise_after_basic(
            "testsrc2=size=320x192:rate=25:duration=6",
            1,
            missing_signals,
        );
    }
}

fn check_precise_after_basic(filter: &str, rounds: usize, missing_signals: bool) {
    let bins = super::find_test_ffmpeg_binaries().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("transition.mp4");
    generate_video(&bins, &video, filter);
    let path = NormalizedPath::new(&video);
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter("dupesift_profile=info")
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    for _ in 0..rounds {
        let ctrl = Arc::new(ThrottleControl::default());
        let manifest = deterministic_manifest(16);
        ctrl.set_precise_model_id(manifest.model_id.clone());
        ctrl.set_precise_scan(false);
        let pool = Arc::new(LearnedInferencePool::with_test_backend(
            manifest,
            FrameQueueLimits::default(),
            Arc::new(|_, n| Ok(vec![0.5; n * 16])),
        ));
        let db_dir = tempfile::tempdir().unwrap();
        let mut handler = IndexingHandler::new(
            dupesift_db::open_file(&db_dir.path().join("transition.db")).unwrap(),
            bins.clone(),
            || 200,
        )
        .with_learned_pool(pool);
        handler.link_cancel_source(Arc::clone(&ctrl));
        let mut fingerprint = None;
        for precise in [false, true] {
            ctrl.set_precise_scan(precise);
            let task = enqueue_upsert(&handler.worker.db, &path);
            handler.handle(&task).unwrap();
            let conn = handler.worker.db.conn();
            TaskQueueRepo::new(conn).mark_done(task.id, 200).unwrap();
            let id = FilesRepo::new(conn)
                .find_by_path(&path)
                .unwrap()
                .unwrap()
                .id;
            let fp = FingerprintsRepo::new(conn).get(id).unwrap().unwrap();
            if precise {
                assert_eq!(fp.created_at == 123, !missing_signals);
                assert!(
                    dupesift_db::repo::FingerprintSignalsRepo::new(conn)
                        .get(id)
                        .unwrap()
                        .is_some()
                );
            } else {
                if missing_signals {
                    dupesift_db::repo::FingerprintSignalsRepo::new(conn)
                        .delete(id)
                        .unwrap();
                }
                conn.execute(
                    "UPDATE fingerprints SET created_at = 123 WHERE file_id = ?1",
                    [id.0],
                )
                .unwrap();
            }
            let blobs = (fp.tier1_global, fp.tier2_temporal);
            if let Some(previous) = fingerprint.replace(blobs.clone()) {
                assert_eq!(previous, blobs);
            }
            assert_eq!(
                LearnedEmbeddingsRepo::new(conn)
                    .has_done(id, &ctrl.precise_model_id())
                    .unwrap(),
                precise
            );
        }
    }
}

#[test]
fn exact_copy_uses_a_complete_twin_only() {
    check_complete_twin(false);
}

#[test]
fn exact_copy_prefers_complete_twin_during_inference_cooldown() {
    check_complete_twin(true);
}

fn check_complete_twin(cooldown: bool) {
    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("twin.db");
    let videos: Vec<_> = ["a.mp4", "b_copy.mp4", "c_copy.mp4"]
        .iter()
        .map(|name| dir.path().join(name))
        .collect();
    generate_video(&bins, &videos[0], "testsrc2=size=160x90:rate=25:duration=5");
    std::fs::copy(&videos[0], &videos[1]).unwrap();
    std::fs::copy(&videos[0], &videos[2]).unwrap();
    let infer_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&infer_calls);
    let manifest = deterministic_manifest(8);
    let pool = Arc::new(LearnedInferencePool::with_test_backend(
        manifest,
        FrameQueueLimits::default(),
        Arc::new(move |_, n| {
            calls_ref.fetch_add(n, Ordering::Relaxed);
            Ok(vec![0.5; n * 8])
        }),
    ));
    let control = Arc::new(ThrottleControl::default());
    control.set_precise_scan(true);
    let mut handler = IndexingHandler::new(dupesift_db::open_file(&db_path).unwrap(), bins, || 200)
        .with_learned_pool(pool);
    handler.link_cancel_source(Arc::clone(&control));
    let paths: Vec<_> = videos.iter().map(NormalizedPath::new).collect();
    for path in &paths[..2] {
        let task = enqueue_upsert(&handler.worker.db, path);
        handler.handle(&task).unwrap();
    }
    // A (the lowest id, so the twin) failed partway: its fingerprint may cover only part of the
    // file, while its copy B finished.
    let a = FilesRepo::new(handler.worker.db.conn())
        .find_by_path(&paths[0])
        .unwrap()
        .unwrap();
    handler
        .worker
        .db
        .conn()
        .execute(
            "UPDATE learned_embeddings SET status = 'FAILED', sample_count = 0, dims = 0, \
             scale = 0, blob = NULL, reused = 0, error = 'x' WHERE file_id = ?1",
            [a.id.0],
        )
        .unwrap();
    let partial = dupesift_fingerprint::tier1::Tier1Fingerprint {
        duration_ms: 1000,
        codec: dupesift_core::types::Codec::H264,
        gop: dupesift_fingerprint::tier1::GopSignature::from_durations(&[]),
        global_phash: 0,
    };
    handler
        .worker
        .db
        .conn()
        .execute(
            "UPDATE fingerprints SET tier1_global = ?1 WHERE file_id = ?2",
            (
                dupesift_fingerprint::format::encode_tier1_with_crops(&partial, None).unwrap(),
                a.id.0,
            ),
        )
        .unwrap();
    let fingerprint = |db: &dupesift_db::Database, path: &NormalizedPath| {
        let id = FilesRepo::new(db.conn())
            .find_by_path(path)
            .unwrap()
            .unwrap()
            .id;
        FingerprintsRepo::new(db.conn())
            .get(id)
            .unwrap()
            .unwrap()
            .tier1_global
    };
    let expected = fingerprint(&handler.worker.db, &paths[1]);
    assert_ne!(expected, fingerprint(&handler.worker.db, &paths[0]));
    if cooldown {
        handler.learned_pool.mark_unavailable(
            &Error::Unsupported("synthetic runtime failure".into()),
            None,
            Some(&control),
        );
        assert!(handler.learned_pool.is_unavailable());
    }
    let before = infer_calls.load(Ordering::Relaxed);
    let task = enqueue_upsert(&handler.worker.db, &paths[2]);
    handler.handle(&task).unwrap();
    assert_eq!(infer_calls.load(Ordering::Relaxed), before);
    let conn = handler.worker.db.conn();
    let copy = FilesRepo::new(conn)
        .find_by_path(&paths[2])
        .unwrap()
        .unwrap();
    assert!(
        LearnedEmbeddingsRepo::new(conn)
            .has_done(copy.id, &control.precise_model_id())
            .unwrap(),
        "the completed twin's embedding should be copied without inference"
    );
    assert_eq!(fingerprint(&handler.worker.db, &paths[2]), expected);
    // With no complete donor, retain the visual-only fallback during cooldown.
    handler
        .worker
        .db
        .conn()
        .execute("DELETE FROM learned_embeddings", [])
        .unwrap();
    let fourth = dir.path().join("d_copy.mp4");
    std::fs::copy(&videos[0], &fourth).unwrap();
    let fourth = NormalizedPath::new(&fourth);
    let task = enqueue_upsert(&handler.worker.db, &fourth);
    handler.handle(&task).unwrap();
    if cooldown {
        assert_eq!(infer_calls.load(Ordering::Relaxed), before);
        assert!(!fingerprint(&handler.worker.db, &fourth).is_empty());
    } else {
        assert!(infer_calls.load(Ordering::Relaxed) > before);
    }
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn unified_indexer_stores_phash_and_embeddings_and_reuses_exact_twin() {
    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("unified.db");
    let video_a = dir.path().join("a.mp4");
    let video_b = dir.path().join("b_copy.mp4");
    generate_video(&bins, &video_a, "testsrc2=size=160x90:rate=25:duration=5");
    std::fs::copy(&video_a, &video_b).unwrap();

    let infer_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&infer_calls);
    let dims = 16usize;
    let manifest = deterministic_manifest(dims);
    let pool = Arc::new(LearnedInferencePool::with_test_backend(
        manifest.clone(),
        FrameQueueLimits::default(),
        Arc::new(move |batch, n| {
            calls_ref.fetch_add(n, Ordering::Relaxed);
            let stride = batch.len() / n;
            Ok((0..n)
                .flat_map(|i| {
                    let base = batch[i * stride];
                    (0..dims).map(move |d| base + (d as f32) * 0.02 + 1.0)
                })
                .collect())
        }),
    ));

    let control = Arc::new(ThrottleControl::default());
    control.set_precise_scan(true);
    let mut handler = IndexingHandler::new(dupesift_db::open_file(&db_path).unwrap(), bins, || 200)
        .with_learned_pool(pool);
    handler.link_cancel_source(Arc::clone(&control));

    // Index file A: decodes once, computes pHash + learned embeddings.
    let path_a = NormalizedPath::new(&video_a);
    let task_a = enqueue_upsert(&handler.worker.db, &path_a);
    handler.handle(&task_a).unwrap();

    let calls_after_a = infer_calls.load(Ordering::Relaxed);
    assert!(
        calls_after_a >= 4,
        "expected >=4 inferred samples, got {calls_after_a}"
    );

    // Index exact copy B: reuses BOTH pHash and learned embeddings with 0 extra inference calls!
    let path_b = NormalizedPath::new(&video_b);
    let task_b = enqueue_upsert(&handler.worker.db, &path_b);
    handler.handle(&task_b).unwrap();
    assert_eq!(
        infer_calls.load(Ordering::Relaxed),
        calls_after_a,
        "exact twin copy must reuse learned embeddings without invoking inference"
    );

    let files = FilesRepo::new(handler.worker.db.conn());
    let row_a = files.find_by_path(&path_a).unwrap().expect("file A row");
    let row_b = files.find_by_path(&path_b).unwrap().expect("file B row");
    let fps = FingerprintsRepo::new(handler.worker.db.conn());
    assert!(fps.get(row_a.id).unwrap().is_some());
    assert!(fps.get(row_b.id).unwrap().is_some());

    let emb_repo = LearnedEmbeddingsRepo::new(handler.worker.db.conn());
    let emb_a = emb_repo
        .get(row_a.id, &manifest.model_id)
        .unwrap()
        .expect("file A learned embedding");
    let emb_b = emb_repo
        .get(row_b.id, &manifest.model_id)
        .unwrap()
        .expect("file B copied learned embedding");
    assert_eq!(emb_a.blob, emb_b.blob);
    assert_eq!(emb_a.phashes, emb_b.phashes);
    assert_eq!(emb_a.sample_count, emb_b.sample_count);
    assert!(
        control.is_precise_pass_due() || control.precise_last_pass_finished_at() > 0,
        "indexing learned embeddings must arm (or execute) the post-stage verification pass"
    );
}

#[test]
fn cancel_isolation_leaves_neither_partial_phash_nor_partial_embedding() {
    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("cancel.db");
    let root = dir.path().join("folder");
    std::fs::create_dir(&root).unwrap();
    let video = root.join("clip.mp4");
    generate_video(&bins, &video, "testsrc2=size=160x90:rate=25:duration=20");

    let control = Arc::new(ThrottleControl::default());
    control.set_precise_scan(true);
    let root_norm = NormalizedPath::new(&root);
    let cancel_ctrl = Arc::clone(&control);
    let cancel_root = root_norm.clone();
    let manifest = deterministic_manifest(16);
    let pool = Arc::new(LearnedInferencePool::with_test_backend(
        manifest.clone(),
        FrameQueueLimits {
            per_file_bytes: 2 * manifest.input.rgb_frame_bytes(),
            global_bytes: 4 * manifest.input.rgb_frame_bytes(),
        },
        Arc::new(move |_, n| {
            // Trigger folder removal cancel on the first inference batch.
            cancel_ctrl.mark_roots_removed(std::slice::from_ref(&cancel_root));
            std::thread::sleep(Duration::from_millis(50));
            Ok(vec![0.1; n * 16])
        }),
    ));

    let mut handler = IndexingHandler::new(dupesift_db::open_file(&db_path).unwrap(), bins, || 200)
        .with_learned_pool(pool);
    handler.link_cancel_source(Arc::clone(&control));
    let path = NormalizedPath::new(&video);
    let task = enqueue_upsert(&handler.worker.db, &path);
    let err = handler.handle(&task).expect_err("removed root must cancel");
    assert!(
        matches!(err, Error::Cancelled),
        "expected Cancelled, got {err:?}"
    );

    let files = FilesRepo::new(handler.worker.db.conn());
    assert!(
        files.find_by_path(&path).unwrap().is_none(),
        "cancelled file must not persist partial file/pHash/embedding"
    );
    let counts = LearnedEmbeddingsRepo::new(handler.worker.db.conn())
        .counts(&manifest.model_id)
        .unwrap();
    assert_eq!((counts.done, counts.failed), (0, 0));
}

#[test]
fn pause_isolation_aborts_cleanly_and_resume_completes_phash_and_learned() {
    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("pause.db");
    let video = dir.path().join("pause_clip.mp4");
    generate_video(&bins, &video, "testsrc2=size=160x90:rate=25:duration=20");

    let control = Arc::new(ThrottleControl::default());
    control.set_precise_scan(true);
    let pause_once = Arc::new(AtomicBool::new(true));
    let pause_ctrl = Arc::clone(&control);
    let pause_flag = Arc::clone(&pause_once);
    let manifest = deterministic_manifest(16);
    let entered = Arc::new(Barrier::new(1));
    let _ = entered;

    let pool = Arc::new(LearnedInferencePool::with_test_backend(
        manifest.clone(),
        FrameQueueLimits {
            per_file_bytes: 2 * manifest.input.rgb_frame_bytes(),
            global_bytes: 4 * manifest.input.rgb_frame_bytes(),
        },
        Arc::new(move |_, n| {
            if pause_flag.swap(false, Ordering::AcqRel) {
                pause_ctrl.set_indexing_enabled(false);
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(vec![0.25; n * 16])
        }),
    ));

    let mut handler = IndexingHandler::new(dupesift_db::open_file(&db_path).unwrap(), bins, || 200)
        .with_learned_pool(pool);
    handler.link_cancel_source(Arc::clone(&control));
    let path = NormalizedPath::new(&video);
    let task1 = enqueue_upsert(&handler.worker.db, &path);
    let err = handler
        .handle(&task1)
        .expect_err("pause must cancel in-flight");
    assert!(
        matches!(err, Error::Cancelled),
        "expected Cancelled, got {err:?}"
    );
    assert!(
        FilesRepo::new(handler.worker.db.conn())
            .find_by_path(&path)
            .unwrap()
            .is_none(),
        "paused file must not persist partial state"
    );

    // Resume and re-run the task -> both pHash and learned embeddings persist cleanly.
    control.set_indexing_enabled(true);
    let task2 = enqueue_upsert(&handler.worker.db, &path);
    handler.handle(&task2).unwrap();

    let row = FilesRepo::new(handler.worker.db.conn())
        .find_by_path(&path)
        .unwrap()
        .expect("resumed file persisted");
    assert!(
        FingerprintsRepo::new(handler.worker.db.conn())
            .get(row.id)
            .unwrap()
            .is_some()
    );
    assert!(
        LearnedEmbeddingsRepo::new(handler.worker.db.conn())
            .get(row.id, &manifest.model_id)
            .unwrap()
            .is_some()
    );
}

#[test]
fn file_failure_isolation_keeps_phash_on_learned_error_and_survives_corrupt_file() {
    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("file_fail.db");
    let corrupt = dir.path().join("corrupt.mp4");
    std::fs::write(&corrupt, b"not a valid video container").unwrap();
    let valid = dir.path().join("valid.mp4");
    generate_video(&bins, &valid, "testsrc2=size=160x90:rate=25:duration=5");

    let control = Arc::new(ThrottleControl::default());
    control.set_precise_scan(true);
    let manifest = deterministic_manifest(16);
    // Simulate a per-file learned inference failure (wrong output shape -> Error::Decode, not
    // model unavailability).
    let pool = Arc::new(LearnedInferencePool::with_test_backend(
        manifest.clone(),
        FrameQueueLimits::default(),
        Arc::new(|_, _| Ok(vec![0.0; 3])),
    ));

    let mut handler = IndexingHandler::new(dupesift_db::open_file(&db_path).unwrap(), bins, || 200)
        .with_learned_pool(pool);
    handler.link_cancel_source(Arc::clone(&control));

    // 1. Corrupt file fails cleanly without crashing or poisoning the worker.
    let corrupt_path = NormalizedPath::new(&corrupt);
    let task_corrupt = enqueue_upsert(&handler.worker.db, &corrupt_path);
    assert!(handler.handle(&task_corrupt).is_err());

    // 2. Valid file whose learned branch returns a per-file decode error STILL persists pHash and
    //    records FAILED in learned_embeddings (without marking the whole model Unavailable).
    let valid_path = NormalizedPath::new(&valid);
    let task_valid = enqueue_upsert(&handler.worker.db, &valid_path);
    handler.handle(&task_valid).unwrap();

    let row = FilesRepo::new(handler.worker.db.conn())
        .find_by_path(&valid_path)
        .unwrap()
        .expect("valid file row must be persisted");
    assert!(
        FingerprintsRepo::new(handler.worker.db.conn())
            .get(row.id)
            .unwrap()
            .is_some(),
        "pHash must be kept when only the learned branch fails for a file"
    );
    let emb_repo = LearnedEmbeddingsRepo::new(handler.worker.db.conn());
    assert!(emb_repo.get(row.id, &manifest.model_id).unwrap().is_none());
    assert!(
        emb_repo
            .failure(row.id, &manifest.model_id)
            .unwrap()
            .is_some(),
        "per-file learned failure should be recorded as FAILED"
    );
    assert!(
        control.precise_unavailable_reason().is_none(),
        "per-file failure must not mark the model globally Unavailable"
    );
}

#[test]
fn model_unavailable_before_and_during_file_keeps_phash_and_marks_learned_unavailable() {
    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("clip.mp4");
    generate_video(&bins, &video, "testsrc2=size=160x90:rate=25:duration=5");

    // Case A: model unavailable before decode starts.
    {
        let db_path = dir.path().join("unavail_pre.db");
        let control = Arc::new(ThrottleControl::default());
        control.set_precise_scan(true);
        let pool = Arc::new(LearnedInferencePool::with_unavailable_backend(
            "model file missing",
        ));
        let mut handler = IndexingHandler::new(
            dupesift_db::open_file(&db_path).unwrap(),
            bins.clone(),
            || 200,
        )
        .with_learned_pool(pool);
        handler.link_cancel_source(Arc::clone(&control));

        let path = NormalizedPath::new(&video);
        let task = enqueue_upsert(&handler.worker.db, &path);
        handler.handle(&task).unwrap();

        let row = FilesRepo::new(handler.worker.db.conn())
            .find_by_path(&path)
            .unwrap()
            .expect("pHash file persisted");
        assert!(
            FingerprintsRepo::new(handler.worker.db.conn())
                .get(row.id)
                .unwrap()
                .is_some()
        );
        let counts = LearnedEmbeddingsRepo::new(handler.worker.db.conn())
            .counts(crate::precise::model::MODEL_ID)
            .unwrap();
        assert_eq!((counts.done, counts.failed), (0, 0));
        assert_eq!(
            counts.pending, 1,
            "file stays pending while model is unavailable"
        );
        assert!(
            control
                .precise_unavailable_reason()
                .is_some_and(|r| r.contains("model file missing")),
            "learned phase must report Unavailable"
        );
    }

    // Case B: model/runtime fails mid-file with Error::Unsupported.
    {
        let db_path = dir.path().join("unavail_mid.db");
        let control = Arc::new(ThrottleControl::default());
        control.set_precise_scan(true);
        let manifest = deterministic_manifest(16);
        let pool = Arc::new(LearnedInferencePool::with_test_backend(
            manifest.clone(),
            FrameQueueLimits::default(),
            Arc::new(|_, _| Err(Error::Unsupported("ORT execution provider failed".into()))),
        ));
        let mut handler =
            IndexingHandler::new(dupesift_db::open_file(&db_path).unwrap(), bins, || 200)
                .with_learned_pool(pool);
        handler.link_cancel_source(Arc::clone(&control));

        let path = NormalizedPath::new(&video);
        let task = enqueue_upsert(&handler.worker.db, &path);
        handler.handle(&task).unwrap();

        let row = FilesRepo::new(handler.worker.db.conn())
            .find_by_path(&path)
            .unwrap()
            .expect("pHash file persisted even after mid-file model failure");
        assert!(
            FingerprintsRepo::new(handler.worker.db.conn())
                .get(row.id)
                .unwrap()
                .is_some()
        );
        let counts = LearnedEmbeddingsRepo::new(handler.worker.db.conn())
            .counts(&manifest.model_id)
            .unwrap();
        assert_eq!((counts.done, counts.failed), (0, 0));
        assert_eq!(counts.pending, 1);
        assert!(
            control
                .precise_unavailable_reason()
                .is_some_and(|r| r.contains("ORT execution provider failed")),
            "mid-file runtime failure must mark learned phase Unavailable"
        );
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn learned_stall_leaves_no_failed_row_and_backfill_retries_to_done() {
    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("stall_retry.db");
    let video = dir.path().join("stall_clip.mp4");
    generate_video(&bins, &video, "testsrc2=size=64x64:rate=10:duration=6");

    let control = Arc::new(ThrottleControl::default());
    control.set_precise_scan(true);
    let manifest = deterministic_manifest(16);
    let stall_once = Arc::new(AtomicBool::new(true));
    let stall_ref = Arc::clone(&stall_once);
    let pool = Arc::new(
        LearnedInferencePool::with_cancellable_test_backend(
            manifest.clone(),
            FrameQueueLimits::default(),
            Arc::new(move |_, n, cancel_handle| {
                if stall_ref.swap(false, Ordering::AcqRel) {
                    // Exceed the 150 ms test stall timeout so the post-EOF inference watchdog
                    // fires `RunOptions::terminate()` and gives up learned for this attempt
                    // cleanly (without detaching an unkillable hung thread) while preserving pHash.
                    let deadline = std::time::Instant::now() + Duration::from_millis(450);
                    while std::time::Instant::now() < deadline {
                        if cancel_handle.is_cancelled() {
                            return Err(dupesift_core::Error::Cancelled);
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                Ok(vec![0.5f32; n * 16])
            }),
        )
        .with_test_stall_timeout(Duration::from_millis(150)),
    );

    let mut handler = IndexingHandler::new(dupesift_db::open_file(&db_path).unwrap(), bins, || 200)
        .with_learned_pool(pool);
    handler.link_cancel_source(Arc::clone(&control));
    let mut feeder = crate::watcher::BackfillFeeder::default();
    feeder
        .feed_due(
            &mut handler.worker.db,
            "scan",
            199,
            &control,
            control.analysis_requirements(),
            true,
        )
        .unwrap();

    let path = NormalizedPath::new(&video);
    let task1 = enqueue_upsert(&handler.worker.db, &path);
    handler.handle(&task1).unwrap();
    TaskQueueRepo::new(handler.worker.db.conn())
        .mark_done(task1.id, 250)
        .unwrap();

    let row = FilesRepo::new(handler.worker.db.conn())
        .find_by_path(&path)
        .unwrap()
        .expect("file row persisted");
    assert!(
        FingerprintsRepo::new(handler.worker.db.conn())
            .get(row.id)
            .unwrap()
            .is_some(),
        "pHash must be preserved when learned inference stalls"
    );
    let emb_repo = LearnedEmbeddingsRepo::new(handler.worker.db.conn());
    assert!(
        emb_repo
            .failure(row.id, &manifest.model_id)
            .unwrap()
            .is_none(),
        "transient learned stall must not write a permanent FAILED row"
    );
    let counts = emb_repo.counts(&manifest.model_id).unwrap();
    assert_eq!(
        (counts.pending, counts.done, counts.failed),
        (1, 0, 0),
        "stalled file must remain pending for backfill retry"
    );
    assert!(
        control.precise_unavailable_reason().is_none(),
        "per-file stall must not mark the model globally Unavailable"
    );

    // Even the last file retries after a delay, without an explicit backfill.
    assert_eq!(
        control.learned_retry_wait(200),
        Some(Duration::from_secs(60))
    );
    let mut next_task = |now| {
        let db = &mut handler.worker.db;
        crate::watcher::retry_learned_if_due(now, &control, &handler.learned_pool);
        feeder
            .feed_due(
                db,
                "scan",
                now,
                &control,
                control.analysis_requirements(),
                true,
            )
            .unwrap();
        TaskQueueRepo::new(db.conn())
            .dequeue_next("scan", now)
            .unwrap()
    };
    assert!(next_task(259).is_none());
    let retry_task = next_task(260).expect("backfill task dequeued");
    assert!(control.learned_retry_wait(260).is_none());
    handler.handle(&retry_task).unwrap();

    let counts_after = LearnedEmbeddingsRepo::new(handler.worker.db.conn())
        .counts(&manifest.model_id)
        .unwrap();
    assert_eq!(
        (counts_after.pending, counts_after.done, counts_after.failed),
        (0, 1, 0),
        "backfill retry must store DONE embedding"
    );
}

#[test]
fn hung_inference_never_returning_still_commits_phash_and_completes_shutdown() {
    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("hung_infer.db");
    let video = dir.path().join("hung_clip.mp4");
    generate_video(&bins, &video, "testsrc2=size=64x64:rate=10:duration=6");

    let control = Arc::new(ThrottleControl::default());
    control.set_precise_scan(true);
    let manifest = deterministic_manifest(16);

    // Block forever until `unblock_tx` is explicitly sent AFTER all assertions and shutdown finish.
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (unblock_tx, unblock_rx) = std::sync::mpsc::channel::<()>();
    let entered_tx = std::sync::Mutex::new(Some(entered_tx));
    let unblock_rx = std::sync::Mutex::new(unblock_rx);
    let pool = Arc::new(
        LearnedInferencePool::with_test_backend(
            manifest.clone(),
            FrameQueueLimits::default(),
            Arc::new(move |_, n| {
                if let Some(tx) = entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let _ = unblock_rx.lock().unwrap().recv();
                Ok(vec![0.5f32; n * 16])
            }),
        )
        .with_test_stall_timeout(Duration::from_millis(150)),
    );

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let db_path_w = db_path.clone();
    let video_w = video.clone();
    let control_w = Arc::clone(&control);
    let pool_w = Arc::clone(&pool);
    let bins_w = bins.clone();
    let worker = std::thread::spawn(move || {
        let mut handler =
            IndexingHandler::new(dupesift_db::open_file(&db_path_w).unwrap(), bins_w, || 200)
                .with_learned_pool(pool_w);
        handler.link_cancel_source(control_w);
        let path = NormalizedPath::new(&video_w);
        let task = enqueue_upsert(&handler.worker.db, &path);
        let res = handler.handle(&task);
        let _ = done_tx.send(res);
    });

    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("hung infer closure was entered");
    // Do NOT send `unblock_tx`: handle() must still commit pHash and finish promptly!
    let handle_res = done_rx
        .recv_timeout(Duration::from_secs(4))
        .expect("hung inference blocked handle() and prevented pHash commit / shutdown");
    handle_res.expect("pHash indexing must succeed even when learned inference hangs forever");
    worker.join().unwrap();

    // Verify pHash is committed and no FAILED row was written (remains pending).
    let db = dupesift_db::open_file(&db_path).unwrap();
    let path = NormalizedPath::new(&video);
    let row = FilesRepo::new(db.conn())
        .find_by_path(&path)
        .unwrap()
        .expect("file row must be committed");
    assert!(
        FingerprintsRepo::new(db.conn())
            .get(row.id)
            .unwrap()
            .is_some(),
        "pHash fingerprint must be committed while hung inference is detached"
    );
    let counts = LearnedEmbeddingsRepo::new(db.conn())
        .counts(&manifest.model_id)
        .unwrap();
    assert_eq!((counts.pending, counts.done, counts.failed), (1, 0, 0));

    // Release the detached thread only now that all assertions and worker shutdown completed.
    let _ = unblock_tx.send(());
}

#[test]
fn inference_blocking_until_terminated_stops_promptly_and_preserves_phash_retryable() {
    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("term_infer.db");
    let video = dir.path().join("term_clip.mp4");
    generate_video(&bins, &video, "testsrc2=size=64x64:rate=10:duration=6");

    let control = Arc::new(ThrottleControl::default());
    control.set_precise_scan(true);
    let manifest = deterministic_manifest(16);
    let terminated_seen = Arc::new(AtomicBool::new(false));
    let terminated_ref = Arc::clone(&terminated_seen);
    let block_first = Arc::new(AtomicBool::new(true));
    let block_ref = Arc::clone(&block_first);
    let pool = Arc::new(
        LearnedInferencePool::with_cancellable_test_backend(
            manifest.clone(),
            FrameQueueLimits::default(),
            Arc::new(move |_, n, cancel_handle| {
                if block_ref.swap(false, Ordering::AcqRel) {
                    // Simulate ORT Session::run blocking until RunOptions::terminate() fires.
                    let deadline = std::time::Instant::now() + Duration::from_secs(5);
                    while !cancel_handle.is_cancelled() && std::time::Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    assert!(
                        cancel_handle.is_cancelled(),
                        "watchdog must trigger terminate on stall timeout"
                    );
                    terminated_ref.store(true, Ordering::Release);
                    return Err(Error::Cancelled);
                }
                Ok(vec![0.5f32; n * 16])
            }),
        )
        .with_test_stall_timeout(Duration::from_millis(150)),
    );

    let mut handler = IndexingHandler::new(dupesift_db::open_file(&db_path).unwrap(), bins, || 200)
        .with_learned_pool(pool);
    handler.link_cancel_source(Arc::clone(&control));

    let path = NormalizedPath::new(&video);
    let task1 = enqueue_upsert(&handler.worker.db, &path);
    handler.handle(&task1).unwrap();
    TaskQueueRepo::new(handler.worker.db.conn())
        .mark_done(task1.id, 250)
        .unwrap();

    assert!(
        terminated_seen.load(Ordering::Acquire),
        "fake infer must have been unblocked by terminate signal"
    );
    let row = FilesRepo::new(handler.worker.db.conn())
        .find_by_path(&path)
        .unwrap()
        .expect("file row committed");
    assert!(
        FingerprintsRepo::new(handler.worker.db.conn())
            .get(row.id)
            .unwrap()
            .is_some()
    );
    let counts = LearnedEmbeddingsRepo::new(handler.worker.db.conn())
        .counts(&manifest.model_id)
        .unwrap();
    assert_eq!(
        (counts.pending, counts.done, counts.failed),
        (1, 0, 0),
        "terminated inference must leave no FAILED row so retry succeeds"
    );

    // Next attempt succeeds immediately on the same pool.
    let task2 = enqueue_upsert(&handler.worker.db, &path);
    handler.handle(&task2).unwrap();
    let counts_after = LearnedEmbeddingsRepo::new(handler.worker.db.conn())
        .counts(&manifest.model_id)
        .unwrap();
    assert_eq!(
        (counts_after.pending, counts_after.done, counts_after.failed),
        (0, 1, 0)
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn precise_pause_action_skips_and_stops_learned_keeps_phash_and_resume_backfills() {
    use dupesift_ipc::RequestHandler;
    use dupesift_ipc::protocol::{Action, Request, Response};

    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("pause_learned.db");
    let video_a = dir.path().join("a_paused.mp4");
    let video_b = dir.path().join("b_mid_pause.mp4");
    generate_video(&bins, &video_a, "testsrc2=size=64x64:rate=10:duration=5");
    generate_video(&bins, &video_b, "testsrc2=size=64x64:rate=10:duration=18");

    let control = Arc::new(ThrottleControl::default());
    control.set_precise_scan(true);
    let bridge_db = Arc::new(std::sync::Mutex::new(
        dupesift_db::open_file(&db_path).unwrap(),
    ));
    let bridge = Arc::new(
        crate::bridge::DaemonRequestHandler::new(
            Arc::clone(&bridge_db),
            crate::ShutdownToken::new(),
            "scan".to_owned(),
            Arc::new(crate::delete::OsFileRemover),
        )
        .with_throttle_control(Arc::clone(&control)),
    );

    let manifest = deterministic_manifest(16);
    control.set_precise_model_id(manifest.model_id.clone());
    let infer_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&infer_calls);
    let pause_mid_file = Arc::new(AtomicBool::new(false));
    let pause_mid_ref = Arc::clone(&pause_mid_file);
    let bridge_mid = Arc::clone(&bridge);
    let pool = Arc::new(LearnedInferencePool::with_test_backend(
        manifest.clone(),
        FrameQueueLimits::default(),
        Arc::new(move |_, n| {
            calls_ref.fetch_add(n, Ordering::AcqRel);
            if pause_mid_ref.swap(false, Ordering::AcqRel) {
                let reply =
                    bridge_mid.handle(Request::Action(Action::SetPrecisePaused { paused: true }));
                assert!(matches!(reply.0, Response::PrecisePaused(true)));
            }
            Ok(vec![0.4f32; n * 16])
        }),
    ));

    let mut handler = IndexingHandler::new(dupesift_db::open_file(&db_path).unwrap(), bins, || 200)
        .with_learned_pool(pool);
    handler.link_cancel_source(Arc::clone(&control));

    // Part A: Pause via real SetPrecisePaused action BEFORE indexing video_a.
    let reply = bridge.handle(Request::Action(Action::SetPrecisePaused { paused: true }));
    assert!(matches!(reply.0, Response::PrecisePaused(true)));

    let path_a = NormalizedPath::new(&video_a);
    let task_a = enqueue_upsert(&handler.worker.db, &path_a);
    handler.handle(&task_a).unwrap();
    TaskQueueRepo::new(handler.worker.db.conn())
        .mark_done(task_a.id, 210)
        .unwrap();

    assert_eq!(
        infer_calls.load(Ordering::Acquire),
        0,
        "learned inference must NOT run while precise analysis is paused"
    );
    let row_a = FilesRepo::new(handler.worker.db.conn())
        .find_by_path(&path_a)
        .unwrap()
        .expect("video_a row persisted");
    assert!(
        FingerprintsRepo::new(handler.worker.db.conn())
            .get(row_a.id)
            .unwrap()
            .is_some(),
        "pHash must continue while learned analysis is paused"
    );
    let counts_a = LearnedEmbeddingsRepo::new(handler.worker.db.conn())
        .counts(&manifest.model_id)
        .unwrap();
    assert_eq!(
        (counts_a.pending, counts_a.done, counts_a.failed),
        (1, 0, 0),
        "video_a must stay pending with no FAILED row while paused"
    );

    // Part B: Resume, then pause MID-FILE during video_b's first batch.
    control.set_precise_paused(false);
    pause_mid_file.store(true, Ordering::Release);
    let path_b = NormalizedPath::new(&video_b);
    let task_b = enqueue_upsert(&handler.worker.db, &path_b);
    handler.handle(&task_b).unwrap();
    TaskQueueRepo::new(handler.worker.db.conn())
        .mark_done(task_b.id, 220)
        .unwrap();

    let row_b = FilesRepo::new(handler.worker.db.conn())
        .find_by_path(&path_b)
        .unwrap()
        .expect("video_b row persisted");
    assert!(
        FingerprintsRepo::new(handler.worker.db.conn())
            .get(row_b.id)
            .unwrap()
            .is_some(),
        "pHash must complete when learned analysis is paused mid-file"
    );
    let counts_b = LearnedEmbeddingsRepo::new(handler.worker.db.conn())
        .counts(&manifest.model_id)
        .unwrap();
    assert_eq!(
        (counts_b.pending, counts_b.done, counts_b.failed),
        (2, 0, 0),
        "mid-file pause must leave both files pending with no FAILED row"
    );

    // Part C: Resume via real SetPrecisePaused { paused: false } action -> must enqueue backfill!
    let reply = bridge.handle(Request::Action(Action::SetPrecisePaused { paused: false }));
    assert!(matches!(reply.0, Response::PrecisePaused(false)));
    crate::watcher::BackfillFeeder::default()
        .feed_due(
            &mut handler.worker.db,
            "scan",
            crate::unix_now(),
            &control,
            control.analysis_requirements(),
            true,
        )
        .unwrap();

    let dequeue_now = crate::unix_now() + 10;
    let mut completed = 0usize;
    while let Some(task) = TaskQueueRepo::new(handler.worker.db.conn())
        .dequeue_next("scan", dequeue_now)
        .unwrap()
    {
        handler.handle(&task).unwrap();
        TaskQueueRepo::new(handler.worker.db.conn())
            .mark_done(task.id, dequeue_now)
            .unwrap();
        completed += 1;
    }
    assert_eq!(
        completed, 2,
        "resuming learned analysis must backfill both pending files"
    );
    let counts_done = LearnedEmbeddingsRepo::new(handler.worker.db.conn())
        .counts(&manifest.model_id)
        .unwrap();
    assert_eq!(
        (counts_done.pending, counts_done.done, counts_done.failed),
        (0, 2, 0),
        "both files must have DONE embeddings after resume backfill"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn watcher_upsert_merged_into_paused_learned_backfill_still_reindexes_file() {
    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("changed-during-backfill.mp4");
    generate_video(&bins, &video, "testsrc2=size=64x64:rate=10:duration=2");

    let control = Arc::new(ThrottleControl::default());
    let manifest = deterministic_manifest(16);
    control.set_precise_model_id(manifest.model_id.clone());
    control.set_precise_scan(true);
    control.set_precise_paused(true);
    let pool = Arc::new(LearnedInferencePool::with_test_backend(
        manifest,
        FrameQueueLimits::default(),
        Arc::new(|_, n| Ok(vec![0.5; n * 16])),
    ));
    let mut handler = IndexingHandler::new(
        dupesift_db::open_file(&dir.path().join("merged-backfill.db")).unwrap(),
        bins.clone(),
        || 200,
    )
    .with_learned_pool(pool);
    handler.link_cancel_source(Arc::clone(&control));
    let path = NormalizedPath::new(&video);

    let initial = enqueue_upsert(&handler.worker.db, &path);
    handler.handle(&initial).unwrap();
    TaskQueueRepo::new(handler.worker.db.conn())
        .mark_done(initial.id, 200)
        .unwrap();
    let initial_row = FilesRepo::new(handler.worker.db.conn())
        .find_by_path(&path)
        .unwrap()
        .expect("initial pHash row");
    assert!(
        FingerprintsRepo::new(handler.worker.db.conn())
            .get(initial_row.id)
            .unwrap()
            .is_some()
    );

    control.set_precise_paused(false);
    control.request_learned_backfill();
    let mut feeder = crate::watcher::BackfillFeeder::default();
    feeder
        .feed_due(
            &mut handler.worker.db,
            "scan",
            210,
            &control,
            control.analysis_requirements(),
            true,
        )
        .unwrap();
    assert_eq!(
        TaskQueueRepo::new(handler.worker.db.conn())
            .count_pending_at_priority("scan", crate::indexing::LEARNED_BACKFILL_PRIORITY)
            .unwrap(),
        1
    );

    generate_video(&bins, &video, "testsrc2=size=64x64:rate=10:duration=4");
    let changed_size = i64::try_from(std::fs::metadata(&video).unwrap().len()).unwrap();
    assert_eq!(
        crate::watcher::enqueue_changes(
            &mut handler.worker.db,
            &[ChangeTask {
                path: path.clone(),
                change: ChangeKind::Upsert,
                size_bytes: changed_size,
            }],
            "scan",
            crate::indexing::BASE_BACKFILL_PRIORITY,
            220,
        )
        .unwrap(),
        0,
        "watcher Upsert is merged into the existing learned-priority row"
    );

    control.set_precise_paused(true);
    feeder
        .feed_due(
            &mut handler.worker.db,
            "scan",
            230,
            &control,
            control.analysis_requirements(),
            true,
        )
        .unwrap();
    let task = TaskQueueRepo::new(handler.worker.db.conn())
        .dequeue_next("scan", 230)
        .unwrap()
        .expect("pause must leave the merged Upsert queued");
    assert_eq!(task.priority, crate::indexing::LEARNED_BACKFILL_PRIORITY);
    handler.handle(&task).unwrap();
    TaskQueueRepo::new(handler.worker.db.conn())
        .mark_done(task.id, 240)
        .unwrap();

    let reindexed = FilesRepo::new(handler.worker.db.conn())
        .find_by_path(&path)
        .unwrap()
        .expect("changed path remains indexed");
    assert_eq!(reindexed.size_bytes, changed_size);
    assert!(
        FingerprintsRepo::new(handler.worker.db.conn())
            .get(reindexed.id)
            .unwrap()
            .is_some(),
        "surviving Upsert refreshes the pHash while learned analysis is paused"
    );
    assert_eq!(
        LearnedEmbeddingsRepo::new(handler.worker.db.conn())
            .counts(&control.precise_model_id())
            .unwrap()
            .pending,
        1
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn detached_hung_inference_ignoring_terminate_latches_beyond_cap_and_clears_on_exit() {
    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("hung_cap.db");
    let video_a = dir.path().join("hung_a.mp4");
    let video_b = dir.path().join("hung_b.mp4");
    let video_c = dir.path().join("skipped_c.mp4");
    let video_d = dir.path().join("recovered_d.mp4");
    generate_video(&bins, &video_a, "testsrc2=size=64x64:rate=10:duration=6");
    generate_video(&bins, &video_b, "testsrc2=size=64x64:rate=10:duration=6");
    generate_video(&bins, &video_c, "testsrc2=size=64x64:rate=10:duration=6");
    generate_video(&bins, &video_d, "testsrc2=size=64x64:rate=10:duration=6");

    let control = Arc::new(ThrottleControl::default());
    control.set_precise_scan(true);
    let manifest = deterministic_manifest(16);

    let infer_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&infer_calls);
    let (entered1_tx, entered1_rx) = std::sync::mpsc::channel::<()>();
    let (unblock1_tx, unblock1_rx) = std::sync::mpsc::channel::<()>();
    let (entered2_tx, entered2_rx) = std::sync::mpsc::channel::<()>();
    let (unblock2_tx, unblock2_rx) = std::sync::mpsc::channel::<()>();
    let entered1_tx = std::sync::Mutex::new(Some(entered1_tx));
    let unblock1_rx = std::sync::Mutex::new(unblock1_rx);
    let entered2_tx = std::sync::Mutex::new(Some(entered2_tx));
    let unblock2_rx = std::sync::Mutex::new(unblock2_rx);

    // First 2 calls explicitly ignore `cancel_handle` (terminate) to exceed production cap (1);
    // subsequent calls succeed once the detached threads exit and release the latch.
    let pool = Arc::new(
        LearnedInferencePool::with_cancellable_test_backend(
            manifest.clone(),
            FrameQueueLimits::default(),
            Arc::new(move |_, n, _cancel_handle| {
                let call = calls_ref.fetch_add(1, Ordering::AcqRel) + 1;
                if call == 1 {
                    if let Some(tx) = entered1_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let _ = unblock1_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10));
                } else if call == 2 {
                    if let Some(tx) = entered2_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let _ = unblock2_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10));
                }
                Ok(vec![0.5f32; n * 16])
            }),
        )
        .with_test_stall_timeout(Duration::from_millis(150)),
    );

    let mut handler = IndexingHandler::new(dupesift_db::open_file(&db_path).unwrap(), bins, || 200)
        .with_learned_pool(Arc::clone(&pool));
    handler.link_cancel_source(Arc::clone(&control));

    // File 1 hangs in inference and detaches (1 <= cap=1): must NOT disable learned analysis.
    let path_a = NormalizedPath::new(&video_a);
    let task_a = enqueue_upsert(&handler.worker.db, &path_a);
    handler
        .handle(&task_a)
        .expect("file 1 must commit pHash after hung inference detaches");
    TaskQueueRepo::new(handler.worker.db.conn())
        .mark_done(task_a.id, 210)
        .unwrap();
    entered1_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("fake infer entered on file 1");
    assert_eq!(pool.detached_hung_thread_count(), 1);
    assert!(
        !pool.is_unavailable(),
        "single detached hung thread must stay within cap and keep learned available"
    );
    assert!(control.precise_unavailable_reason().is_none());

    // File 2 also hangs while File 1 is still detached (2 > cap=1): exceeds cap and latches.
    let path_b = NormalizedPath::new(&video_b);
    let task_b = enqueue_upsert(&handler.worker.db, &path_b);
    handler
        .handle(&task_b)
        .expect("file 2 must still commit pHash after hung cap is exceeded");
    TaskQueueRepo::new(handler.worker.db.conn())
        .mark_done(task_b.id, 220)
        .unwrap();
    entered2_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("fake infer entered on file 2");
    assert_eq!(pool.detached_hung_thread_count(), 2);
    assert!(
        pool.is_unavailable(),
        "pool must latch unavailable once live detached hung threads exceed cap"
    );
    let reason = control
        .precise_unavailable_reason()
        .expect("throttle must expose hung-cap unavailable reason");
    assert!(
        reason.contains("detached hung"),
        "unexpected reason: {reason}"
    );
    assert!(matches!(
        pool.prepare(Some(control.as_ref())),
        crate::precise::infer_pool::LearnedPrep::Unavailable
    ));

    // File 3 while latched must bypass learned inference entirely and still commit pHash.
    let path_c = NormalizedPath::new(&video_c);
    let task_c = enqueue_upsert(&handler.worker.db, &path_c);
    handler
        .handle(&task_c)
        .expect("file 3 must succeed on standard pHash fallback");
    TaskQueueRepo::new(handler.worker.db.conn())
        .mark_done(task_c.id, 230)
        .unwrap();
    assert_eq!(
        infer_calls.load(Ordering::Acquire),
        2,
        "third file must NOT invoke learned inference while detached hung cap is exceeded"
    );

    // Unblock detached thread #1: live detached count drops 2 -> 1 (<= cap), clearing the latch
    // automatically without needing enable_sessions().
    let _ = unblock1_tx.send(());
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while pool.is_unavailable() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !pool.is_unavailable(),
        "latch must clear automatically once detached thread exits back within cap"
    );
    assert!(
        control.precise_unavailable_reason().is_none(),
        "throttle unavailable reason must clear when detached thread exits"
    );

    // File 4 runs learned analysis again and completes DONE.
    let path_d = NormalizedPath::new(&video_d);
    let task_d = enqueue_upsert(&handler.worker.db, &path_d);
    handler
        .handle(&task_d)
        .expect("file 4 must recover learned analysis after latch clears");
    TaskQueueRepo::new(handler.worker.db.conn())
        .mark_done(task_d.id, 240)
        .unwrap();

    for path in [&path_a, &path_b, &path_c, &path_d] {
        let row = FilesRepo::new(handler.worker.db.conn())
            .find_by_path(path)
            .unwrap()
            .expect("file row committed");
        assert!(
            FingerprintsRepo::new(handler.worker.db.conn())
                .get(row.id)
                .unwrap()
                .is_some(),
            "pHash fingerprint must be committed for {}",
            path.as_str()
        );
    }
    let counts = LearnedEmbeddingsRepo::new(handler.worker.db.conn())
        .counts(&manifest.model_id)
        .unwrap();
    assert_eq!(
        (counts.pending, counts.done, counts.failed),
        (3, 1, 0),
        "first three files stay pending (no FAILED row) and recovered file 4 finishes DONE"
    );

    let _ = unblock2_tx.send(());
}

#[test]
fn slow_but_finishing_terminate_does_not_disable_learned_for_later_files() {
    let Some(bins) = super::find_test_ffmpeg_binaries() else {
        assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("slow_terminate.db");
    let video_a = dir.path().join("slow_term_a.mp4");
    let video_b = dir.path().join("slow_term_b.mp4");
    generate_video(&bins, &video_a, "testsrc2=size=64x64:rate=10:duration=6");
    generate_video(&bins, &video_b, "testsrc2=size=64x64:rate=10:duration=6");

    let control = Arc::new(ThrottleControl::default());
    control.set_precise_scan(true);
    let manifest = deterministic_manifest(16);

    let pause_once = Arc::new(AtomicBool::new(true));
    let pause_ref = Arc::clone(&pause_once);
    let ctrl_ref = Arc::clone(&control);
    // Simulate an ORT batch taking 500 ms to answer RunOptions::terminate() under CPU contention
    // after a mid-file learned pause (well above the old 50 ms grace, well below stall_timeout).
    let pool = Arc::new(LearnedInferencePool::with_cancellable_test_backend(
        manifest.clone(),
        FrameQueueLimits::default(),
        Arc::new(move |_, n, cancel_handle| {
            if pause_ref.swap(false, Ordering::AcqRel) {
                ctrl_ref.set_precise_paused(true);
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while !cancel_handle.is_cancelled() && std::time::Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::thread::sleep(Duration::from_millis(500));
                return Err(Error::Cancelled);
            }
            Ok(vec![0.5f32; n * 16])
        }),
    ));

    let mut handler = IndexingHandler::new(dupesift_db::open_file(&db_path).unwrap(), bins, || 200)
        .with_learned_pool(Arc::clone(&pool));
    handler.link_cancel_source(Arc::clone(&control));

    // File A pauses learned mid-file and takes 500 ms to answer terminate.
    let path_a = NormalizedPath::new(&video_a);
    let task_a = enqueue_upsert(&handler.worker.db, &path_a);
    handler
        .handle(&task_a)
        .expect("file A must commit pHash when learned pauses mid-file");
    TaskQueueRepo::new(handler.worker.db.conn())
        .mark_done(task_a.id, 210)
        .unwrap();

    assert_eq!(
        pool.detached_hung_thread_count(),
        0,
        "slow-but-finishing 500 ms terminate must NOT detach or count as hung"
    );
    assert!(
        !pool.is_unavailable(),
        "slow-but-finishing 500 ms terminate must NOT mark learned pool unavailable"
    );
    assert!(
        control.precise_unavailable_reason().is_none(),
        "slow-but-finishing terminate must NOT set precise_unavailable_reason: {:?}",
        control.precise_unavailable_reason()
    );

    // Resume learned and index File B: learned analysis must still work normally.
    control.set_precise_paused(false);
    let path_b = NormalizedPath::new(&video_b);
    let task_b = enqueue_upsert(&handler.worker.db, &path_b);
    handler
        .handle(&task_b)
        .expect("file B must index normally after slow terminate");
    TaskQueueRepo::new(handler.worker.db.conn())
        .mark_done(task_b.id, 220)
        .unwrap();

    let counts = LearnedEmbeddingsRepo::new(handler.worker.db.conn())
        .counts(&manifest.model_id)
        .unwrap();
    assert_eq!(
        (counts.pending, counts.done, counts.failed),
        (1, 1, 0),
        "file A should stay pending and file B must finish DONE"
    );
}
