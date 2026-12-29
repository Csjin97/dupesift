//! Post-indexing learned verification stage (Level 1 / route L / audio route A / shared-opening /
//! grading / reconcile) running inside `MatchingExecutor` right after pHash matching.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use dupesift_core::types::FileId;
use dupesift_core::{Error, Result};
use dupesift_db::Database;
use dupesift_db::repo::{FingerprintSignalsRepo, PendingAudioFile, SystemMetadataRepo};
use dupesift_matcher::learned_index::Projection;
use dupesift_parser::fallback::FfmpegBinaries;

use super::eval::EvalOverrides;
use super::infer_pool::LearnedInferencePool;
use super::level1::{self, PASS_BATCH_FILES, PassConfig, PassOutcome};
use super::model::{ModelManifest, ResolvedManifest};
use super::{format_unavailable_reason, pca, process_audio_file};
use crate::throttle::ThrottleControl;

struct VerifyingGuard<'a>(&'a ThrottleControl);

impl Drop for VerifyingGuard<'_> {
    fn drop(&mut self) {
        self.0.set_precise_verifying(false);
    }
}

const AUDIO_RETRY_BASE: Duration = Duration::from_secs(60);
const AUDIO_RETRY_MAX: Duration = Duration::from_secs(3600);

fn audio_retry_backoff(attempts: u32) -> Duration {
    let shift = attempts.saturating_sub(1).min(6);
    AUDIO_RETRY_BASE
        .saturating_mul(1u32 << shift)
        .min(AUDIO_RETRY_MAX)
}

#[derive(Debug, Clone, Copy)]
struct AudioFailureBackoff {
    size_bytes: i64,
    mtime_ns: i64,
    attempts: u32,
    retry_at: Instant,
}

/// Persistent state for incremental post-indexing learned passes on the matching thread.
#[derive(Default)]
pub struct LearnedPostStage {
    db: Option<Arc<Mutex<Database>>>,
    resolved: Option<ResolvedManifest>,
    projection: Option<Projection>,
    groups_revision_seen: Option<u64>,
    embedded_since_pass: usize,
    audio_failures: HashMap<FileId, AudioFailureBackoff>,
}

impl LearnedPostStage {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn with_db(db: Arc<Mutex<Database>>) -> Self {
        Self {
            db: Some(db),
            ..Self::default()
        }
    }

    pub fn record_processed(&mut self, count: usize) {
        self.embedded_since_pass = self.embedded_since_pass.saturating_add(count);
    }

    pub fn reset(&mut self) {
        self.groups_revision_seen = None;
        self.embedded_since_pass = 0;
        self.audio_failures.clear();
    }

    /// Drains pending audio sidecars in ascending `file_id` order. A per-file extraction error
    /// records a backoff retry time for that `(file_id, size_bytes, mtime_ns)` and advances past
    /// it so one permanent failure never blocks later files. Returns `Ok(false)` if cancelled.
    fn drain_audio_catchup_with<F>(
        &mut self,
        db: &Mutex<Database>,
        control: &ThrottleControl,
        cancelled: &(dyn Fn() -> bool + Sync),
        now: Instant,
        mut extract: F,
    ) -> Result<bool>
    where
        F: FnMut(&PendingAudioFile) -> Result<bool>,
    {
        let profiling = tracing::enabled!(target: "dupesift_profile", tracing::Level::INFO);
        let catchup_started = profiling.then(Instant::now);
        let mut catchup_files = 0usize;
        let mut after_id = FileId(0);
        loop {
            if cancelled() {
                return Ok(false);
            }
            let next_audio = {
                let guard = db.lock().unwrap_or_else(PoisonError::into_inner);
                FingerprintSignalsRepo::new(guard.conn())
                    .pending_audio_after(after_id, 1)?
                    .into_iter()
                    .next()
            };
            let Some(file) = next_audio else {
                break;
            };
            after_id = file.file_id;
            if let Some(entry) = self.audio_failures.get(&file.file_id) {
                if entry.size_bytes == file.size_bytes && entry.mtime_ns == file.mtime_ns {
                    if now < entry.retry_at {
                        continue;
                    }
                } else {
                    self.audio_failures.remove(&file.file_id);
                }
            }
            catchup_files += 1;
            match extract(&file) {
                Ok(true) => {
                    self.audio_failures.remove(&file.file_id);
                    control.set_precise_pass_due(true);
                }
                Ok(false) => {
                    self.audio_failures.remove(&file.file_id);
                }
                Err(Error::Cancelled) => return Ok(false),
                Err(error) => {
                    let attempts = self
                        .audio_failures
                        .get(&file.file_id)
                        .filter(|e| e.size_bytes == file.size_bytes && e.mtime_ns == file.mtime_ns)
                        .map_or(1, |e| e.attempts.saturating_add(1));
                    let backoff = audio_retry_backoff(attempts);
                    self.audio_failures.insert(
                        file.file_id,
                        AudioFailureBackoff {
                            size_bytes: file.size_bytes,
                            mtime_ns: file.mtime_ns,
                            attempts,
                            retry_at: now + backoff,
                        },
                    );
                    tracing::debug!(
                        file_id = file.file_id.0,
                        attempts,
                        retry_secs = backoff.as_secs(),
                        %error,
                        "post-stage audio catch-up failed; backing off this file and moving on"
                    );
                }
            }
        }
        if let Some(started) = catchup_started {
            tracing::info!(
                target: "dupesift_profile",
                audio_catchup_files = catchup_files,
                audio_catchup_ms = started.elapsed().as_secs_f64() * 1000.0,
                "post-stage audio catchup profile",
            );
        }
        Ok(true)
    }

    fn ensure_db(&mut self, db_path: Option<&Path>) -> Result<Option<Arc<Mutex<Database>>>> {
        if let Some(db) = &self.db {
            return Ok(Some(Arc::clone(db)));
        }
        let Some(path) = db_path else {
            return Ok(None);
        };
        let opened = Arc::new(Mutex::new(dupesift_db::open_runtime(
            path,
            dupesift_db::ConnectionRole::Match,
        )?));
        self.db = Some(Arc::clone(&opened));
        Ok(Some(opened))
    }

    fn ensure_resolved(&mut self, control: &ThrottleControl) -> Result<&ResolvedManifest> {
        if self.resolved.is_none() {
            let resolved = ModelManifest::resolve()?;
            control.set_precise_model_id(resolved.manifest.model_id.clone());
            self.resolved = Some(resolved);
        }
        Ok(self.resolved.as_ref().expect("resolved above"))
    }

    /// Finish pending sidecars before the final pHash snapshot so their queue
    /// revisions are processed before learned verification reads the groups.
    pub(crate) fn catch_up_audio(
        &mut self,
        db_path: Option<&Path>,
        bins: &FfmpegBinaries,
        pool: &LearnedInferencePool,
        control: &ThrottleControl,
        shutdown_requested: &(dyn Fn() -> bool + Sync),
    ) -> Result<()> {
        let cancelled = || {
            !control.precise_scan_enabled()
                || control.is_precise_paused()
                || !control.indexing_enabled()
                || shutdown_requested()
        };
        if cancelled() || !pool.audio_available(bins, Some(control)) {
            return Ok(());
        }
        if let Some(db) = self.ensure_db(db_path)? {
            self.drain_audio_catchup_with(&db, control, &cancelled, Instant::now(), |file| {
                process_audio_file(&db, bins, file, &cancelled)
            })?;
        }
        Ok(())
    }

    /// Runs the post-indexing Level 1 / route L / grading stage when due.
    ///
    /// Executes directly inside the caller's `rayon` pool (`MatchingExecutor`), incremental per
    /// changed/dirty file via `learned_verified` and `learned_embeddings.created_at`. Errors in
    /// manifest/PCA loading mark the learned phase `Unavailable` without failing pHash matching.
    #[allow(clippy::too_many_lines)]
    pub fn run_if_due(
        &mut self,
        db_path: Option<&Path>,
        control: &ThrottleControl,
        shutdown_requested: &(dyn Fn() -> bool + Sync),
        now: fn() -> i64,
        fully_drained: bool,
    ) -> Result<Option<PassOutcome>> {
        if !control.precise_scan_enabled()
            || control.is_precise_paused()
            || !control.indexing_enabled()
            || shutdown_requested()
        {
            return Ok(None);
        }

        // During a long cold scan, only run mid-scan batches every PASS_BATCH_FILES files.
        if !fully_drained && self.embedded_since_pass < PASS_BATCH_FILES {
            return Ok(None);
        }

        let Some(db) = self.ensure_db(db_path)? else {
            return Ok(None);
        };

        let cancelled = || {
            !control.precise_scan_enabled()
                || control.is_precise_paused()
                || !control.indexing_enabled()
                || shutdown_requested()
        };

        let groups_now = {
            let guard = db.lock().unwrap_or_else(PoisonError::into_inner);
            match SystemMetadataRepo::new(guard.conn()).groups_revision() {
                Ok(revision) => revision,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "post-indexing learned pass failed to read groups revision; retrying later"
                    );
                    control.set_precise_pass_due(true);
                    return Err(error);
                }
            }
        };
        let groups_changed = self.groups_revision_seen != Some(groups_now);
        let due = control.take_precise_pass_due()
            || groups_changed
            || self.embedded_since_pass >= PASS_BATCH_FILES;
        if !due {
            return Ok(None);
        }

        let resolved = match self.ensure_resolved(control) {
            Ok(resolved) => resolved.clone(),
            Err(error) => {
                tracing::warn!(%error, "post-indexing learned pass skipped: invalid model manifest");
                control.set_precise_pass_due(true);
                control.set_precise_unavailable(Some(format_unavailable_reason(&error, None)));
                return Ok(None);
            }
        };
        let projection = match &self.projection {
            Some(projection) => projection.clone(),
            None => match pca::projection_for(&resolved) {
                Ok(projection) => {
                    self.projection = Some(projection.clone());
                    projection
                }
                Err(error) => {
                    tracing::warn!(%error, "post-indexing learned pass skipped: PCA matrix unavailable or invalid");
                    control.set_precise_pass_due(true);
                    control.set_precise_unavailable(Some(format_unavailable_reason(&error, None)));
                    return Ok(None);
                }
            },
        };

        control.set_precise_verifying(true);
        let _verifying_guard = VerifyingGuard(control);
        let overrides = EvalOverrides::from_env();
        if overrides.is_active() {
            tracing::info!(?overrides, "learned post-stage evaluation overrides active");
        }
        let started = Instant::now();
        let cfg = PassConfig {
            model_id: &resolved.manifest.model_id,
            embedding_dims: resolved.manifest.output.dims,
            projection: &projection,
            overrides,
            now,
        };
        match level1::run_pass_with_revision_bumps(&db, &cfg, groups_changed, &cancelled) {
            Ok((outcome, self_bumps)) => {
                self.embedded_since_pass = 0;
                self.groups_revision_seen = Some(groups_now.saturating_add(self_bumps));
                if let Some(o) = &outcome {
                    let finished_at = now();
                    control.set_precise_last_pass_finished_at(finished_at);
                    let guard = db.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Err(error) = SystemMetadataRepo::new(guard.conn())
                        .set("precise_last_pass_finished_at", &finished_at.to_string())
                    {
                        tracing::warn!(%error, "could not persist the last precise pass time");
                    }
                    tracing::info!(
                        version = %o.version,
                        cold = o.cold,
                        backend = ?o.backend,
                        threads = rayon::current_num_threads(),
                        indexed = o.indexed_files,
                        dirty = o.dirty_files,
                        candidates = o.candidates,
                        phash_pairs = o.phash_pairs,
                        verified = o.verified,
                        matched = o.matched,
                        veto_hits = o.veto_hits,
                        shared_openings = o.shared_openings,
                        learned_groups = o.reconcile.learned_groups,
                        confirmed = o.reconcile.confirmed,
                        needs_review = o.reconcile.needs_review,
                        index_build_ms = o.index_build_ms,
                        index_read_ms = o.index_read_ms,
                        index_project_ms = o.index_project_ms,
                        index_insert_ms = o.index_insert_ms,
                        candidate_search_ms = o.candidate_search_ms,
                        verify_db_read_ms = o.verify_db_read_ms,
                        verify_alignment_ms = o.verify_alignment_ms,
                        relation_write_ms = o.relation_write_ms,
                        reconcile_ms = o.reconcile_ms,
                        shared_opening_ms = o.shared_opening_ms,
                        elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                        "post-indexing learned pass done"
                    );
                }
                Ok(outcome)
            }
            Err(Error::Cancelled) => {
                control.set_precise_pass_due(true);
                tracing::debug!("post-indexing learned pass cancelled; resumes later");
                Ok(None)
            }
            Err(error) => {
                tracing::warn!(%error, "post-indexing learned pass failed");
                control.set_precise_pass_due(true);
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dupesift_core::types::{Blake3Hash, NormalizedPath, VideoDuration};
    use dupesift_db::repo::{
        FilesRepo, Fingerprint, FingerprintsRepo, LearnedEmbedding, LearnedEmbeddingsRepo, NewFile,
        SourceVersion,
    };

    fn seed_embedded_file(
        db: &Database,
        path: &str,
        model_id: &str,
        dims: usize,
        seed_val: i8,
        created_at: i64,
    ) -> dupesift_core::types::FileId {
        let id = FilesRepo::new(db.conn())
            .insert(&NewFile {
                path: NormalizedPath::new(path),
                size_bytes: 1000,
                mtime_ns: created_at,
                content_hash: Some(Blake3Hash::from_bytes([seed_val.unsigned_abs(); 32])),
                duration: Some(VideoDuration::from_millis(12_000)),
                first_seen_at: created_at,
                last_seen_at: created_at,
                ..NewFile::default()
            })
            .unwrap();
        FingerprintsRepo::new(db.conn())
            .upsert(&Fingerprint {
                file_id: id,
                tier1_global: vec![1, 2, 3],
                tier2_temporal: None,
                format_version: 1,
                created_at,
            })
            .unwrap();
        // 12 samples of identical unit-like quantized vectors so pairs match strongly.
        let samples = 12usize;
        let mut blob = Vec::with_capacity(samples * dims);
        for s in 0..samples {
            for d in 0..dims {
                let v: i8 = if d == (s % dims) {
                    seed_val
                } else if d == 0 {
                    90
                } else {
                    0
                };
                blob.push(v.to_le_bytes()[0]);
            }
        }
        let phashes: Vec<u64> = (0..samples as u64)
            .map(|i| i.wrapping_mul(17) + 1)
            .collect();
        LearnedEmbeddingsRepo::new(db.conn())
            .store_done(
                &LearnedEmbedding {
                    file_id: id,
                    model_id: model_id.to_owned(),
                    content_hash: Some(vec![seed_val.unsigned_abs(); 32]),
                    sample_count: u32::try_from(samples).unwrap(),
                    dims: u32::try_from(dims).unwrap(),
                    scale: super::super::embedding::INT8_SCALE,
                    blob,
                    reused: 0,
                    phashes: Some(phashes),
                },
                SourceVersion {
                    size_bytes: 1000,
                    mtime_ns: created_at,
                },
                created_at,
            )
            .unwrap();
        id
    }

    #[test]
    fn post_stage_runs_cold_then_incremental_per_changed_file() {
        let resolved = ModelManifest::resolve().unwrap();
        let Ok(projection) = pca::projection_for(&resolved) else {
            // PCA asset unavailable in stripped test environment; skip gracefully.
            return;
        };
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let dims = resolved.manifest.output.dims;
        let model_id = resolved.manifest.model_id.clone();
        {
            let guard = db.lock().unwrap();
            seed_embedded_file(&guard, "/synthetic/a.mp4", &model_id, dims, 80, 100);
            seed_embedded_file(&guard, "/synthetic/b.mp4", &model_id, dims, 81, 100);
        }

        let control = ThrottleControl::default();
        control.set_precise_scan(true);
        control.set_precise_pass_due(true);

        let mut stage = LearnedPostStage::with_db(Arc::clone(&db));
        stage.projection = Some(projection);
        stage.resolved = Some(resolved);

        // The indexer commits another file after the pass takes its file list.
        let inserted = std::sync::Once::new();
        let during_pass = || {
            if control.is_precise_verifying() {
                inserted.call_once(|| {
                    seed_embedded_file(
                        &db.lock().unwrap(),
                        "/synthetic/c.mp4",
                        &model_id,
                        dims,
                        82,
                        700,
                    );
                    control.set_precise_pass_due(true);
                });
            }
            false
        };
        let first = stage
            .run_if_due(None, &control, &during_pass, || 500, true)
            .unwrap()
            .expect("first cold pass must run");
        assert!(first.cold);
        assert_eq!(first.indexed_files, 2);
        assert!(
            control.is_precise_pass_due(),
            "request during a pass was lost"
        );
        assert_eq!(control.precise_last_pass_finished_at(), 500);

        assert!(
            stage
                .run_if_due(
                    None,
                    &control,
                    &|| control.is_precise_verifying(),
                    || 600,
                    true
                )
                .unwrap()
                .is_none()
        );
        assert!(
            control.is_precise_pass_due(),
            "cancelled pass must remain due"
        );
        let second = stage
            .run_if_due(None, &control, &|| false, || 800, true)
            .unwrap()
            .expect("incremental pass must run for new file");
        assert!(!second.cold, "second pass must be incremental");
        assert_eq!(second.indexed_files, 3);
        assert_eq!(second.dirty_files, 1, "only the newly added file is dirty");
        assert_eq!(control.precise_last_pass_finished_at(), 800);
        assert!(!control.is_precise_pass_due());
        assert!(
            stage
                .run_if_due(None, &control, &|| false, || 900, true)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn post_stage_skips_when_learned_off_or_paused() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let control = ThrottleControl::default();
        control.set_precise_pass_due(true);
        let mut stage = LearnedPostStage::with_db(db);

        // Learned OFF -> skipped.
        assert!(
            stage
                .run_if_due(None, &control, &|| false, || 100, true)
                .unwrap()
                .is_none()
        );
        // Learned ON but paused -> skipped.
        control.set_precise_scan(true);
        control.set_precise_paused(true);
        assert!(
            stage
                .run_if_due(None, &control, &|| false, || 100, true)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn audio_catchup_persists_unavailable_for_corrupt_file_and_processes_later_files() {
        use dupesift_matcher::audio::AudioSidecar;

        let Some(bins) = crate::indexing::find_test_ffmpeg_binaries() else {
            assert!(std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none());
            return;
        };
        let pool = LearnedInferencePool::default();
        if !pool.audio_available(&bins, None) {
            // The pinned bundle has the chromaprint muxer, so this skip only fits another FFmpeg.
            assert!(
                std::env::var_os("DUPESIFT_REQUIRE_FFMPEG").is_none(),
                "chromaprint unavailable although DUPESIFT_REQUIRE_FFMPEG is set"
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let bad_video = dir.path().join("01_corrupt.mp4");
        std::fs::write(&bad_video, b"not a valid video file for chromaprint").unwrap();
        let good_video = dir.path().join("02_good_tone.mp4");
        assert!(
            std::process::Command::new(bins.ffmpeg())
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=blue:size=64x64:rate=10:duration=4",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=4",
                    "-c:v",
                    "mpeg4",
                    "-pix_fmt",
                    "yuv420p",
                    "-c:a",
                    "aac",
                    "-shortest",
                    "-y",
                ])
                .arg(&good_video)
                .status()
                .unwrap()
                .success()
        );

        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let bad_meta = std::fs::metadata(&bad_video).unwrap();
        let good_meta = std::fs::metadata(&good_video).unwrap();
        let (bad_id, good_id) = {
            let guard = db.lock().unwrap();
            let seed_for_audio = |path: &Path, meta: &std::fs::Metadata, seed: u8| {
                let id = FilesRepo::new(guard.conn())
                    .insert(&NewFile {
                        path: NormalizedPath::new(path),
                        size_bytes: i64::try_from(meta.len()).unwrap(),
                        mtime_ns: crate::indexing::mtime_nanos(meta),
                        content_hash: Some(Blake3Hash::from_bytes([seed; 32])),
                        duration: Some(VideoDuration::from_millis(4_000)),
                        first_seen_at: 100,
                        last_seen_at: 100,
                        ..NewFile::default()
                    })
                    .unwrap();
                FingerprintsRepo::new(guard.conn())
                    .upsert(&Fingerprint {
                        file_id: id,
                        tier1_global: vec![seed; 4],
                        tier2_temporal: None,
                        format_version: 3,
                        created_at: 100,
                    })
                    .unwrap();
                FingerprintSignalsRepo::new(guard.conn())
                    .upsert(&dupesift_db::repo::FingerprintSignals {
                        file_id: id,
                        edge_hash: 0,
                        center_crop_phash: 0,
                        audio_fingerprint: None,
                    })
                    .unwrap();
                id
            };
            let b = seed_for_audio(&bad_video, &bad_meta, 1);
            let g = seed_for_audio(&good_video, &good_meta, 2);
            assert!(
                b.0 < g.0,
                "corrupt file must have lower file_id than valid file"
            );
            assert_eq!(
                FingerprintSignalsRepo::new(guard.conn())
                    .pending_audio_count()
                    .unwrap(),
                2
            );
            (b, g)
        };

        let control = ThrottleControl::default();
        control.set_precise_scan(true);
        let mut stage = LearnedPostStage::with_db(Arc::clone(&db));
        stage
            .catch_up_audio(None, &bins, &pool, &control, &|| false)
            .unwrap();

        let guard = db.lock().unwrap();
        let signals = FingerprintSignalsRepo::new(guard.conn());
        assert!(
            signals.pending_audio_for(good_id).unwrap().is_none(),
            "valid file (id={}) must have extracted audio even when earlier file (id={}) failed",
            good_id.0,
            bad_id.0
        );
        let bad = signals.get(bad_id).unwrap().unwrap();
        assert_eq!(
            bad.audio_fingerprint
                .as_deref()
                .and_then(AudioSidecar::decode),
            Some(AudioSidecar::Unavailable)
        );
        assert!(signals.pending_audio_for(bad_id).unwrap().is_none());
        assert!(!stage.audio_failures.contains_key(&bad_id));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn audio_catchup_skips_backed_off_file_until_retry_time_passes() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let (f1, f2) = {
            let guard = db.lock().unwrap();
            let mut ids = Vec::new();
            for (idx, name) in ["/synthetic/bad.mp4", "/synthetic/good.mp4"]
                .iter()
                .enumerate()
            {
                let seed = u8::try_from(idx + 1).unwrap();
                let id = FilesRepo::new(guard.conn())
                    .insert(&NewFile {
                        path: NormalizedPath::new(name),
                        size_bytes: 1000,
                        mtime_ns: 100,
                        duration: Some(VideoDuration::from_millis(5_000)),
                        first_seen_at: 100,
                        last_seen_at: 100,
                        ..NewFile::default()
                    })
                    .unwrap();
                FingerprintsRepo::new(guard.conn())
                    .upsert(&Fingerprint {
                        file_id: id,
                        tier1_global: vec![seed; 4],
                        tier2_temporal: None,
                        format_version: 3,
                        created_at: 100,
                    })
                    .unwrap();
                FingerprintSignalsRepo::new(guard.conn())
                    .upsert(&dupesift_db::repo::FingerprintSignals {
                        file_id: id,
                        edge_hash: 0,
                        center_crop_phash: 0,
                        audio_fingerprint: None,
                    })
                    .unwrap();
                ids.push(id);
            }
            (ids[0], ids[1])
        };

        let control = ThrottleControl::default();
        let mut stage = LearnedPostStage::with_db(Arc::clone(&db));
        let t0 = Instant::now();
        let mut attempts_f1 = 0usize;

        // Pass 1: f1 fails, f2 succeeds immediately in the same pass.
        stage
            .drain_audio_catchup_with(&db, &control, &|| false, t0, |file| {
                if file.file_id == f1 {
                    attempts_f1 += 1;
                    return Err(Error::Unsupported(
                        "Optional Chromaprint decode failed".into(),
                    ));
                }
                let guard = db.lock().unwrap();
                FingerprintSignalsRepo::new(guard.conn()).set_audio_if_current(
                    file.file_id,
                    &super::super::audio::unavailable(),
                    file.size_bytes,
                    file.mtime_ns,
                )
            })
            .unwrap();
        assert_eq!(attempts_f1, 1);
        assert!(
            FingerprintSignalsRepo::new(db.lock().unwrap().conn())
                .pending_audio_for(f2)
                .unwrap()
                .is_none()
        );

        // Pass 2 before backoff expires: f1 is skipped (0 extra attempts).
        stage
            .drain_audio_catchup_with(
                &db,
                &control,
                &|| false,
                t0 + Duration::from_secs(10),
                |file| {
                    if file.file_id == f1 {
                        attempts_f1 += 1;
                    }
                    Ok(false)
                },
            )
            .unwrap();
        assert_eq!(attempts_f1, 1, "backed-off file must not be retried early");

        // Pass 3 after backoff expires: f1 is retried and cleared on success.
        stage
            .drain_audio_catchup_with(
                &db,
                &control,
                &|| false,
                t0 + AUDIO_RETRY_BASE + Duration::from_secs(1),
                |file| {
                    if file.file_id == f1 {
                        attempts_f1 += 1;
                    }
                    let guard = db.lock().unwrap();
                    FingerprintSignalsRepo::new(guard.conn()).set_audio_if_current(
                        file.file_id,
                        &super::super::audio::unavailable(),
                        file.size_bytes,
                        file.mtime_ns,
                    )
                },
            )
            .unwrap();
        assert_eq!(attempts_f1, 2, "file must be retried once backoff expires");
        assert!(!stage.audio_failures.contains_key(&f1));
    }

    #[test]
    fn post_stage_detects_phash_member_change_with_same_group_count_and_max_id() {
        use dupesift_db::repo::{DuplicateGroupsRepo, LearnedRelationsRepo, TrustLevel};

        let resolved = ModelManifest::resolve().unwrap();
        let Ok(projection) = pca::projection_for(&resolved) else {
            return;
        };
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        let dims = resolved.manifest.output.dims;
        let model_id = resolved.manifest.model_id.clone();
        let (a, b, c, gid) = {
            let guard = db.lock().unwrap();
            let a = seed_embedded_file(&guard, "/synthetic/a.mp4", &model_id, dims, 80, 100);
            let b = seed_embedded_file(&guard, "/synthetic/b.mp4", &model_id, dims, 81, 100);
            // Distinct vector so route L alone does not verify (a, c) or (b, c) until c joins
            // the pHash group.
            let c = seed_embedded_file(&guard, "/synthetic/c.mp4", &model_id, dims, -90, 100);
            let groups = DuplicateGroupsRepo::new(guard.conn());
            let gid = groups.create(TrustLevel::VeryLikely, 100).unwrap();
            groups.add_member(gid, a).unwrap();
            groups.add_member(gid, b).unwrap();
            SystemMetadataRepo::new(guard.conn())
                .bump_groups_revision()
                .unwrap();
            (a, b, c, gid)
        };

        let control = ThrottleControl::default();
        control.set_precise_scan(true);
        let mut stage = LearnedPostStage::with_db(Arc::clone(&db));
        stage.projection = Some(projection);
        stage.resolved = Some(resolved);

        let first = stage
            .run_if_due(None, &control, &|| false, || 500, true)
            .unwrap()
            .expect("initial pass runs");
        assert_eq!(first.indexed_files, 3);
        let rev_after_first = SystemMetadataRepo::new(db.lock().unwrap().conn())
            .groups_revision()
            .unwrap();
        assert_eq!(
            stage.groups_revision_seen,
            Some(rev_after_first),
            "reconcile self-bump must be absorbed without re-triggering"
        );
        assert!(
            stage
                .run_if_due(None, &control, &|| false, || 510, true)
                .unwrap()
                .is_none(),
            "steady state must not re-run when nothing changed"
        );
        let graded_before = LearnedRelationsRepo::new(db.lock().unwrap().conn())
            .graded_pairs()
            .unwrap();
        assert_eq!(
            graded_before.len(),
            1,
            "only the initial pHash pair (a, b) is graded before c joins g1"
        );

        // Add c to the existing pHash group (COUNT(*) == 1 and MAX(id) == gid remain unchanged)
        // and bump groups_revision as matching/delete paths do.
        {
            let guard = db.lock().unwrap();
            DuplicateGroupsRepo::new(guard.conn())
                .add_member(gid, c)
                .unwrap();
            SystemMetadataRepo::new(guard.conn())
                .bump_groups_revision()
                .unwrap();
        }
        assert!(!control.is_precise_pass_due());

        let _ = stage
            .run_if_due(None, &control, &|| false, || 600, true)
            .unwrap();
        let rev_after_second = SystemMetadataRepo::new(db.lock().unwrap().conn())
            .groups_revision()
            .unwrap();
        assert_eq!(
            stage.groups_revision_seen,
            Some(rev_after_second),
            "reconcile self-bump on the reconcile-only path must also be absorbed"
        );
        let graded = LearnedRelationsRepo::new(db.lock().unwrap().conn())
            .graded_pairs()
            .unwrap();
        let graded_first_pair = graded
            .iter()
            .any(|&(x, y, _)| x == a.min(c) && y == a.max(c));
        let graded_second_pair = graded
            .iter()
            .any(|&(x, y, _)| x == b.min(c) && y == b.max(c));
        assert!(
            graded_first_pair && graded_second_pair,
            "adding c to existing pHash group must trigger reconcile and grade (a, c) and (b, c), got {graded:?}"
        );
    }

    #[test]
    fn post_stage_propagates_groups_revision_db_error_and_marks_due() {
        let db = Arc::new(Mutex::new(dupesift_db::open_in_memory().unwrap()));
        db.lock()
            .unwrap()
            .conn()
            .execute_batch("ALTER TABLE system_metadata RENAME TO missing_metadata")
            .unwrap();
        let control = ThrottleControl::default();
        control.set_precise_scan(true);
        let mut stage = LearnedPostStage::with_db(db);

        let err = stage
            .run_if_due(None, &control, &|| false, || 100, true)
            .expect_err(
                "DB error reading groups_revision must propagate instead of being swallowed",
            );
        assert!(matches!(err, Error::Database(_)));
        assert!(
            control.is_precise_pass_due(),
            "DB error must keep precise_pass_due set so the pass retries"
        );
    }
}
