use std::sync::{Arc, Mutex};

use dupesift_core::Error;
use dupesift_core::types::FileId;
use dupesift_db::Database;
use dupesift_db::repo::{
    DuplicateGroupsRepo, Fingerprint, FingerprintSignals, FingerprintSignalsRepo, FingerprintsRepo,
    LearnedEmbedding, LearnedEmbeddingsRepo, LearnedRelation, LearnedRelationsRepo,
    PendingEmbeddingFile, TrustLevel,
};
use dupesift_parser::fallback::FfmpegBinaries;
use rusqlite::params;

use super::infer_pool::{FrameQueueLimits, LearnedInferencePool};
use super::model::{EMBEDDING_DIMS, MODEL_ID};
use super::*;

fn now() -> i64 {
    1_700_000_000
}

fn ffmpeg_or_skip(test: &str) -> Option<FfmpegBinaries> {
    let bins = crate::indexing::find_test_ffmpeg_binaries();
    if bins.is_none() {
        assert!(
            std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none(),
            "DUPESIFT_REQUIRE_FFMPEG is set but bundled FFmpeg is unavailable"
        );
        eprintln!("SKIP {test}: bundled FFmpeg unavailable");
    }
    bins
}

/// A synthetic clip: `seconds` of moving test pattern, then `still` seconds of one frozen frame.
fn synth_video(
    bins: &FfmpegBinaries,
    dir: &std::path::Path,
    seconds: u32,
    still: u32,
) -> std::path::PathBuf {
    let path = dir.join("synthetic.mp4");
    let total = seconds + still;
    let filter = format!(
        "testsrc2=size=320x180:rate=10:duration={seconds},tpad=stop_mode=clone:stop_duration={still}"
    );
    let status = std::process::Command::new(bins.ffmpeg())
        .args(["-nostdin", "-v", "error", "-f", "lavfi", "-i", &filter])
        .args([
            "-t",
            &total.to_string(),
            "-c:v",
            "mpeg4",
            "-pix_fmt",
            "yuv420p",
            "-y",
        ])
        .arg(&path)
        .status()
        .expect("ffmpeg synthetic clip");
    assert!(status.success());
    path
}

fn db_with_file(
    path: &std::path::Path,
    duration_ms: i64,
    hash: Option<&[u8]>,
) -> (Database, PendingEmbeddingFile) {
    let db = dupesift_db::open_in_memory().unwrap();
    let path = path.to_string_lossy().into_owned();
    db.conn()
        .execute(
            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,content_hash,duration_ms) \
             VALUES(?1,?1,100,1,1,1,?2,?3)",
            params![path, hash, duration_ms],
        )
        .unwrap();
    let file_id = FileId(db.conn().last_insert_rowid());
    FingerprintsRepo::new(db.conn())
        .upsert(&Fingerprint {
            file_id,
            tier1_global: vec![1],
            tier2_temporal: None,
            format_version: 1,
            created_at: 1,
        })
        .unwrap();
    let pending = LearnedEmbeddingsRepo::new(db.conn())
        .pending(MODEL_ID, 10)
        .unwrap();
    assert_eq!(pending.len(), 1);
    (db, pending.into_iter().next().unwrap())
}

#[test]
fn session_plan_follows_the_worker_budget_and_cores() {
    let none = eval::EvalOverrides::default();
    let plenty_of_memory = Some(32 * 1024 * 1024 * 1024);
    // 2-core NAS: one session.
    assert_eq!(session_plan(1, 2, plenty_of_memory, &none), (1, 1));
    assert_eq!(session_plan(2, 2, plenty_of_memory, &none), (1, 2));
    // 12 cores: budget 8 -> 4 sessions x 2 (the measured configuration).
    assert_eq!(session_plan(8, 12, plenty_of_memory, &none), (4, 2));
    // 16+ cores scale past 4 sessions, never above cores / 2.
    assert_eq!(session_plan(24, 32, plenty_of_memory, &none), (12, 2));
    assert_eq!(session_plan(24, 8, plenty_of_memory, &none), (4, 2));
}

#[test]
fn session_plan_caps_sessions_for_available_memory_but_overrides_win() {
    let none = eval::EvalOverrides::default();
    assert_eq!(session_plan(8, 12, Some(128 * 1024 * 1024), &none), (1, 2));
    assert_eq!(session_plan(8, 12, Some(256 * 1024 * 1024), &none), (2, 2));
    assert_eq!(session_plan(8, 12, None, &none), (1, 2));

    // Evaluation overrides win.
    let o = eval::EvalOverrides::parse("sessions=3,intra_threads=4");
    assert_eq!(session_plan(2, 2, Some(128 * 1024 * 1024), &o), (3, 4));
}

#[test]
fn precise_progress_waits_for_audio_sidecars() {
    let (db, pending) = db_with_file(
        std::path::Path::new("/synthetic/with-audio.mp4"),
        5_000,
        None,
    );
    FingerprintSignalsRepo::new(db.conn())
        .upsert(&FingerprintSignals {
            file_id: pending.file_id,
            edge_hash: 1,
            center_crop_phash: 2,
            audio_fingerprint: None,
        })
        .unwrap();
    // 1 eligible file missing BOTH embedding and audio counts as pending=1 (1-per-file
    // denominator, never double-counted as 2).
    let both_missing = progress_counts(db.conn(), true, true).unwrap();
    assert_eq!(
        (both_missing.pending, both_missing.done, both_missing.failed),
        (1, 0, 0)
    );
    assert_eq!(progress_counts(db.conn(), false, true).unwrap().pending, 0);
    // Without Chromaprint in the FFmpeg in use, missing audio is not work anyone can finish.
    assert_eq!(progress_counts(db.conn(), true, false).unwrap().pending, 1);

    // Once the learned embedding is DONE while audio is still missing, audio_available=true keeps
    // the file in pending (done=0, pending=1, total still 1), while audio_available=false marks it
    // done (done=1, pending=0).
    let done_emb = dupesift_db::repo::LearnedEmbedding {
        file_id: pending.file_id,
        model_id: model::MODEL_ID.to_owned(),
        content_hash: None,
        sample_count: 1,
        dims: 4,
        scale: embedding::INT8_SCALE,
        blob: vec![1, 2, 3, 4],
        reused: 0,
        phashes: Some(vec![7]),
    };
    assert!(
        LearnedEmbeddingsRepo::new(db.conn())
            .store_done(&done_emb, pending.source, 200)
            .unwrap()
    );
    let waiting_audio = progress_counts(db.conn(), true, true).unwrap();
    assert_eq!(
        (
            waiting_audio.pending,
            waiting_audio.done,
            waiting_audio.failed
        ),
        (1, 0, 0)
    );
    let no_audio_tool = progress_counts(db.conn(), true, false).unwrap();
    assert_eq!(
        (
            no_audio_tool.pending,
            no_audio_tool.done,
            no_audio_tool.failed
        ),
        (0, 1, 0)
    );

    // Once audio completes, the file moves from pending=1 to done=1 (denominator stays 1).
    assert!(
        FingerprintSignalsRepo::new(db.conn())
            .set_audio_if_current(pending.file_id, &audio::unavailable(), 100, 1)
            .unwrap()
    );
    let all_done = progress_counts(db.conn(), true, true).unwrap();
    assert_eq!(
        (all_done.pending, all_done.done, all_done.failed),
        (0, 1, 0)
    );
}

#[test]
fn precise_audio_missing_stream_completes_when_ffmpeg_is_available() {
    let Some(bins) = ffmpeg_or_skip("precise audio") else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = synth_video(&bins, dir.path(), 3, 0);
    let (db, pending) = db_with_file(&path, 3_000, None);
    FingerprintSignalsRepo::new(db.conn())
        .upsert(&FingerprintSignals {
            file_id: pending.file_id,
            edge_hash: 1,
            center_crop_phash: 2,
            audio_fingerprint: None,
        })
        .unwrap();
    let audio = FingerprintSignalsRepo::new(db.conn())
        .pending_audio(1)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let db = Mutex::new(db);
    assert!(process_audio_file(&db, &bins, &audio, &|| false).unwrap());
    let guard = db.lock().unwrap();
    let signals = FingerprintSignalsRepo::new(guard.conn())
        .get(audio.file_id)
        .unwrap()
        .unwrap();
    assert_eq!(signals.audio_fingerprint, Some(audio::unavailable()));
}

#[test]
fn unavailable_reason_is_redacted_and_bounded_by_inference_pool() {
    let dir = tempfile::tempdir().unwrap();
    let private_model = dir.path().join("private-user-model.onnx");
    let throttle = Arc::new(ThrottleControl::default());
    let pool = LearnedInferencePool::new(FrameQueueLimits::default());

    let failure = Error::Unsupported(format!(
        "loading precise scan model {} failed",
        private_model.display()
    ));
    pool.mark_unavailable(&failure, Some(&private_model), Some(&throttle));
    let reason = throttle
        .precise_unavailable_reason()
        .expect("unavailable reason");
    assert!(!reason.contains("private-user-model.onnx"));
    assert!(reason.contains("<redacted-path>"));
    assert!(reason.len() <= MAX_PRECISE_UNAVAILABLE_REASON_BYTES);
    assert!(pool.is_unavailable());
}

#[test]
fn session_audio_dir_removes_temp_directory_on_drop_and_panic() {
    let parent = tempfile::tempdir().unwrap();
    {
        let dir = SessionAudioDir::new_in(parent.path()).unwrap();
        std::fs::write(dir.path().join("chromaprint.raw"), b"probe").unwrap();
    }
    assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 0);

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let dir = SessionAudioDir::new_in(parent.path()).unwrap();
        std::fs::write(dir.path().join("chromaprint.raw"), b"probe").unwrap();
        panic!("injected unwind");
    }));
    assert!(panicked.is_err());
    assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 0);
}

/// End to end with the real model and ONNX Runtime when they are staged
/// (scripts/fetch-precise-assets.ps1); skipped with a message otherwise.
#[test]
fn real_model_extracts_normalized_embeddings_when_available() {
    let Some(bins) = ffmpeg_or_skip("precise real model") else {
        return;
    };
    // DUPESIFT_REQUIRE_PRECISE (the runner sets it when the model and runtime are staged) turns a
    // missing asset into a failure, so a broken lookup cannot pass as "not staged".
    let require = std::env::var_os("DUPESIFT_REQUIRE_PRECISE").is_some();
    let Some(model) = model::model_path() else {
        assert!(
            !require,
            "DUPESIFT_REQUIRE_PRECISE is set but the model was not found"
        );
        eprintln!(
            "SKIP precise real model: {} not staged (run scripts/fetch-precise-assets.ps1 or set DUPESIFT_MODEL_DIR)",
            model::MODEL_FILE
        );
        return;
    };
    if runtime::library_path().is_none() {
        assert!(
            !require,
            "DUPESIFT_REQUIRE_PRECISE is set but ONNX Runtime was not found"
        );
        eprintln!(
            "SKIP precise real model: ONNX Runtime not staged (scripts/fetch-precise-assets.ps1 or DUPESIFT_ONNXRUNTIME_DIR)"
        );
        return;
    }
    model::verify_model(&model).expect("pinned model");
    let manifest = ModelManifest::default_contract();
    let session = Arc::new(Mutex::new(
        runtime::ModelSession::new_with_contract(&model, &manifest, 2, false).expect("CPU session"),
    ));
    assert_eq!(session.lock().unwrap().provider, runtime::Provider::Cpu);

    let dir = tempfile::tempdir().unwrap();
    let video = synth_video(&bins, dir.path(), 3, 2);
    let session_ref = Arc::clone(&session);
    let pool = Arc::new(LearnedInferencePool::with_test_backend(
        manifest.clone(),
        FrameQueueLimits::default(),
        Arc::new(move |b, n| session_ref.lock().unwrap().infer(b, n)),
    ));
    let control = Arc::new(ThrottleControl::default());
    control.set_precise_scan(true);
    let cancel = dupesift_parser::cancel::Cancel::default();
    let out = crate::indexing::split_decode::decode_split_noref_streaming(
        &bins,
        &video,
        5_000,
        320,
        180,
        24,
        cancel,
        false,
        false,
        &manifest,
        &pool,
        Some(&control),
        None,
        &mut |_| Ok(()),
    )
    .expect("real unified extraction");

    let crate::indexing::split_decode::LearnedBranchOutcome::Done {
        sample_count,
        reused,
        blob,
        ..
    } = out.learned
    else {
        panic!("expected LearnedBranchOutcome::Done, got {:?}", out.learned);
    };
    assert_eq!(sample_count, 5);
    assert!(reused >= 1);
    let rows: Vec<Vec<f32>> = blob
        .chunks_exact(EMBEDDING_DIMS)
        .map(|row| embedding::dequantize(row, embedding::INT8_SCALE))
        .collect();
    for row in &rows {
        let norm = row.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 0.02, "int8 row norm {norm}");
    }
    let cosine = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
    assert!(cosine(&rows[3], &rows[4]) > 0.99);
}

#[test]
#[allow(clippy::too_many_lines)]
fn model_id_change_invalidates_embeddings_triggers_reextract_and_regrades() {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("clip.mp4");
    let (raw_db, file) = db_with_file(&video, 3_000, None);
    let other_path = dir.path().join("other.mp4").to_string_lossy().into_owned();
    raw_db
        .conn()
        .execute(
            "INSERT INTO files(path,path_key,size_bytes,mtime_ns,first_seen_at,last_seen_at,content_hash,duration_ms) \
             VALUES(?1,?1,100,1,1,1,NULL,3000)",
            [&other_path],
        )
        .unwrap();
    let other_id = FileId(raw_db.conn().last_insert_rowid());
    let db = Mutex::new(raw_db);

    // 1) Seed an embedding, verified relation, and learned-only group under the legacy SSCD model.
    let legacy_model_id = "sscd_disc_mixup_fp32_onnx_v1";
    {
        let guard = db.lock().unwrap();
        let row = LearnedEmbedding {
            file_id: file.file_id,
            model_id: legacy_model_id.into(),
            content_hash: None,
            sample_count: 3,
            dims: u32::try_from(EMBEDDING_DIMS).unwrap(),
            scale: embedding::INT8_SCALE,
            blob: vec![10u8; 3 * EMBEDDING_DIMS],
            phashes: Some(vec![1, 2, 3]),
            reused: 0,
        };
        assert!(
            LearnedEmbeddingsRepo::new(guard.conn())
                .store_done(&row, file.source, now())
                .unwrap()
        );
        let old_ver = level1::relation_version(
            legacy_model_id,
            &dupesift_matcher::learned_index::Projection::Identity,
            dupesift_matcher::learned::LEVEL1_THRESHOLD,
        );
        LearnedRelationsRepo::new(guard.conn())
            .upsert(
                &LearnedRelation {
                    file_a: file.file_id,
                    file_b: other_id,
                    version: old_ver,
                    matched: true,
                    veto_hit: false,
                    clip_file: Some(other_id),
                    score_x1000: 900,
                    explained_x1000: 900,
                    span: None,
                },
                now(),
            )
            .unwrap();
        let groups = DuplicateGroupsRepo::new(guard.conn());
        let learned_group = groups.create(TrustLevel::Possible, now()).unwrap();
        groups.add_member(learned_group, file.file_id).unwrap();
        groups.add_member(learned_group, other_id).unwrap();
        guard
            .conn()
            .execute(
                "UPDATE duplicate_groups SET origin = 'learned' WHERE id = ?1",
                [learned_group],
            )
            .unwrap();
    }

    // 2) Swap to the shipped product student manifest and invalidate other models.
    let student = ModelManifest::default_contract();
    assert_eq!(student.model_id, MODEL_ID);
    assert_eq!(student.input.size, 256);
    assert_eq!(student.output.dims, 512);
    student.validate().unwrap();
    {
        let mut guard = db.lock().unwrap();
        let (removed_emb, _removed_rel) =
            invalidate_other_models(&mut guard, &student.model_id, now()).unwrap();
        assert_eq!(removed_emb, 1, "old SSCD row must be removed on model swap");
        let stale_relations: i64 = guard
            .conn()
            .query_row("SELECT COUNT(*) FROM learned_relations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stale_relations, 0);
        let stale_learned_groups: i64 = guard
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM duplicate_groups WHERE origin = 'learned'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stale_learned_groups, 0);

        let repo = LearnedEmbeddingsRepo::new(guard.conn());
        assert!(repo.get(file.file_id, legacy_model_id).unwrap().is_none());
        assert!(
            repo.pending(&student.model_id, 10)
                .unwrap()
                .iter()
                .any(|p| p.file_id == file.file_id)
        );
        let counts =
            progress_counts_for_model(guard.conn(), &student.model_id, true, false).unwrap();
        assert!(counts.pending >= 1);

        // 3) Store a fresh student embedding and run a cold regrade pass.
        let mut unit = vec![0i8; EMBEDDING_DIMS];
        unit[0] = 127;
        let blob: Vec<u8> = (0..3)
            .flat_map(|_| unit.iter().map(|&v| v.cast_unsigned()))
            .collect();
        let new_row = LearnedEmbedding {
            file_id: file.file_id,
            model_id: student.model_id.clone(),
            content_hash: None,
            sample_count: 3,
            dims: u32::try_from(EMBEDDING_DIMS).unwrap(),
            scale: embedding::INT8_SCALE,
            blob,
            phashes: Some(vec![1, 2, 3]),
            reused: 0,
        };
        assert!(repo.store_done(&new_row, file.source, now()).unwrap());
    }

    let db_arc = Arc::new(db);
    let proj = dupesift_matcher::learned_index::Projection::Identity;
    let cfg = level1::PassConfig {
        model_id: &student.model_id,
        embedding_dims: student.output.dims,
        projection: &proj,
        overrides: eval::EvalOverrides::default(),
        now,
    };
    let pass = level1::run_pass(&db_arc, &cfg, false, &|| false)
        .unwrap()
        .expect("model swap must trigger a cold regrade pass");
    assert!(pass.cold, "new model_id must run a cold pass");
    assert!(pass.version.starts_with(&student.model_id));
}

#[test]
fn try_once_retries_after_error_and_panic_then_caches_success() {
    let cell: TryOnce<u32> = TryOnce::new();

    assert_eq!(cell.get_or_try_init(|| Err("transient")), Err("transient"));

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = cell.get_or_try_init::<&str>(|| panic!("boom"));
    }));
    assert!(panicked.is_err());

    assert_eq!(cell.get_or_try_init::<&str>(|| Ok(42)), Ok(&42));
    assert_eq!(
        cell.get_or_try_init::<&str>(|| panic!("must reuse cached value")),
        Ok(&42)
    );
}
