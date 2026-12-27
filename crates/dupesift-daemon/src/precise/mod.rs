//! Learned analysis (precise scan): shared model/PCA/runtime/inference-pool infrastructure and
//! post-indexing Level-1 verification / route L / audio route A / grading ([`post_stage`],
//! [`level1::run_pass`]).
//!
//! Per-file learned visual embeddings and merged Chromaprint audio sidecars are extracted inside
//! the unified indexing pipeline (`indexing::split_decode`) from a single FFmpeg decode pass,
//! feeding bounded frame queues into [`infer_pool::LearnedInferencePool`].

pub(crate) mod audio;
pub(crate) mod embedding;
pub mod eval;
pub mod gpu_probe;
pub(crate) mod infer_pool;
pub mod level1;
pub mod model;
pub mod pca;
pub(crate) mod post_stage;
pub(crate) mod preprocess;
pub(crate) mod runtime;

use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};

use dupesift_core::{Error, Result};
use dupesift_db::Database;
use dupesift_db::repo::{
    FingerprintSignalsRepo, LearnedEmbeddingCounts, LearnedEmbeddingsRepo, LearnedRelationsRepo,
    PendingAudioFile,
};
use dupesift_parser::fallback::FfmpegBinaries;

use crate::throttle::ThrottleControl;

#[cfg(test)]
use model::MODEL_ID;
use model::ModelManifest;

/// Maximum frames per inference call. Parallel CPU sessions can use smaller batches.
pub const BATCH_SIZE: usize = 16;
/// Intra-op threads per session (S1: 2; inference scaling stalled beyond a few threads per session).
pub const INTRA_THREADS: usize = 2;
const MAX_PRECISE_UNAVAILABLE_REASON_BYTES: usize = 192;
/// 64 MiB/session is the measured 32.4 MiB marginal peak plus 97% headroom.
const SESSION_ESTIMATED_BYTES: u64 = 64 * 1024 * 1024;
const SESSION_MEMORY_FRACTION: u64 = 2;

/// Sessions and intra-op threads per session for a worker budget (total threads from the
/// performance setting) on `cores` logical cores: `budget / intra` sessions, never more than
/// `cores / 2` and at least one. Overrides come from [`eval::EvalOverrides`].
#[must_use]
pub fn session_plan(
    budget: usize,
    cores: usize,
    available_memory_bytes: Option<u64>,
    overrides: &eval::EvalOverrides,
) -> (usize, usize) {
    let intra = overrides
        .intra_threads
        .unwrap_or_else(|| INTRA_THREADS.min(budget.max(1)));
    let max_sessions = (cores / 2).max(1);
    let sessions = overrides.sessions.unwrap_or_else(|| {
        let worker_sessions = budget.max(1) / intra;
        let memory_sessions = available_memory_bytes
            .map_or(1, |bytes| {
                let budgeted = bytes / SESSION_MEMORY_FRACTION;
                usize::try_from(budgeted / SESSION_ESTIMATED_BYTES).unwrap_or(usize::MAX)
            })
            .max(1);
        worker_sessions.clamp(1, max_sessions).min(memory_sessions)
    });
    (sessions, intra)
}

/// Formats and redacts a model/runtime unavailability error for UI display (`precise_unavailable_reason`).
pub(crate) fn format_unavailable_reason(error: &Error, model_path: Option<&Path>) -> String {
    let mut reason = error.to_string();
    let mut private_paths = model_path
        .map(|path| path.to_string_lossy().into_owned())
        .into_iter()
        .collect::<Vec<_>>();
    private_paths.extend(
        ["DUPESIFT_MODEL_DIR", "DUPESIFT_ONNXRUNTIME_DIR"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(|path| path.to_string_lossy().into_owned()),
    );
    for path in private_paths {
        reason = reason.replace(&path, "<redacted-path>");
    }
    if reason.len() > MAX_PRECISE_UNAVAILABLE_REASON_BYTES {
        let end = reason
            .char_indices()
            .map(|(offset, _)| offset)
            .take_while(|offset| *offset <= MAX_PRECISE_UNAVAILABLE_REASON_BYTES)
            .last()
            .unwrap_or(0);
        reason.truncate(end);
    }
    reason
}

/// Removes embeddings belonging to other models and, when any are removed, immediately clears
/// stale `learned_relations`, `learned_verified`, and learned-only groups so old model output does
/// not stay published until full re-extraction completes.
pub(crate) fn invalidate_other_models(
    db: &mut Database,
    model_id: &str,
    now: i64,
) -> Result<(usize, usize)> {
    db.transaction(|conn| {
        let removed_embeddings = LearnedEmbeddingsRepo::new(conn).delete_other_models(model_id)?;
        if removed_embeddings == 0 {
            return Ok((0, 0));
        }
        let repo = LearnedRelationsRepo::new(conn);
        let removed_relations = repo.delete_other_versions(model_id)?;
        let _ = repo.reconcile(now)?;
        Ok((removed_embeddings, removed_relations))
    })
}

/// Progress for `ProgressSnapshot` for a specific `model_id`; zero while learned analysis is off.
/// Denominator is strictly one unit per eligible file (`done + pending + failed == eligible`):
/// when `audio_available` is true, files with DONE embeddings still missing their audio sidecar
/// remain in `pending` until audio completes, without double-counting files missing both.
pub fn progress_counts_for_model(
    conn: &rusqlite::Connection,
    model_id: &str,
    enabled: bool,
    audio_available: bool,
) -> Result<LearnedEmbeddingCounts> {
    if !enabled {
        return Ok(LearnedEmbeddingCounts::default());
    }
    LearnedEmbeddingsRepo::new(conn).counts_with_audio(model_id, audio_available)
}

/// Progress for `ProgressSnapshot` using the default [`MODEL_ID`].
#[cfg(test)]
pub(crate) fn progress_counts(
    conn: &rusqlite::Connection,
    enabled: bool,
    audio_available: bool,
) -> Result<LearnedEmbeddingCounts> {
    progress_counts_for_model(conn, MODEL_ID, enabled, audio_available)
}

/// Private per-file scratch directory for merged Chromaprint outputs, removed automatically on
/// normal exit, cancellation, FFmpeg failure, or panic unwind.
pub(crate) struct SessionAudioDir(tempfile::TempDir);

impl SessionAudioDir {
    pub(crate) fn new_in(parent: &Path) -> std::io::Result<Self> {
        tempfile::Builder::new()
            .prefix("dupesift-aud2-")
            .tempdir_in(parent)
            .map(Self)
    }

    pub(crate) fn path(&self) -> &Path {
        self.0.path()
    }
}

/// Extracts and stores one file's audio sidecar. Only called when the FFmpeg in use has the
/// Chromaprint muxer: an FFmpeg without it stores nothing, so the files stay pending and are
/// extracted once a capable FFmpeg runs (an "unavailable" marker written then would have stuck).
pub fn process_audio_file(
    db: &Mutex<Database>,
    bins: &FfmpegBinaries,
    file: &PendingAudioFile,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<bool> {
    let native_path =
        dupesift_core::NormalizedPath::from_storage(file.path.clone()).to_native_path();
    let blob = audio::build(bins, &native_path, file.duration_ms, cancelled)?;
    if cancelled() {
        return Err(Error::Cancelled);
    }
    let guard = db.lock().unwrap_or_else(PoisonError::into_inner);
    FingerprintSignalsRepo::new(guard.conn()).set_audio_if_current(
        file.file_id,
        &blob,
        file.size_bytes,
        file.mtime_ns,
    )
}

/// What startup learns about the learned-analysis runtime: blocking (an FFmpeg muxer probe and
/// a manifest read), so the server runs it beside the database open and applies it afterwards.
#[derive(Debug, Clone)]
pub struct RuntimeMetadata {
    audio_available: bool,
    model_id: Option<String>,
}

impl RuntimeMetadata {
    /// Publishes the probe result to the throttle control.
    pub fn apply(self, throttle: &ThrottleControl) {
        throttle.set_precise_audio_available(self.audio_available);
        if let Some(model_id) = self.model_id {
            throttle.set_precise_model_id(model_id);
        }
    }
}

/// Probes FFmpeg Chromaprint support and resolves the model manifest (blocking).
#[must_use]
pub fn probe_runtime_metadata(bins: &FfmpegBinaries) -> RuntimeMetadata {
    let audio_available = match audio::chromaprint_available(bins) {
        Ok(true) => {
            tracing::info!("learned analysis audio route available (FFmpeg Chromaprint)");
            true
        }
        Ok(false) => {
            tracing::warn!(
                "learned analysis audio route unavailable: FFmpeg lacks the Chromaprint muxer"
            );
            false
        }
        Err(error) => {
            tracing::warn!(%error, "learned analysis audio route availability check failed");
            false
        }
    };
    let model_id = match ModelManifest::resolve() {
        Ok(resolved) => Some(resolved.manifest.model_id),
        Err(error) => {
            tracing::warn!(%error, "learned analysis model manifest invalid at startup");
            None
        }
    };
    RuntimeMetadata {
        audio_available,
        model_id,
    }
}

/// Fallible, serialized lazy initialization backed by stable `std::sync::{OnceLock, Mutex}`.
///
/// Replaces `once_cell::sync::OnceCell::get_or_try_init` while `OnceLock::get_or_try_init`
/// remains unstable: failed or panicked initializations leave the cell empty so later calls retry,
/// and once initialized the fast path is a lock-free `OnceLock::get`.
pub(super) struct TryOnce<T> {
    cell: OnceLock<T>,
    init: Mutex<()>,
}

impl<T> TryOnce<T> {
    pub(super) const fn new() -> Self {
        Self {
            cell: OnceLock::new(),
            init: Mutex::new(()),
        }
    }

    pub(super) fn get_or_try_init<E>(
        &self,
        f: impl FnOnce() -> std::result::Result<T, E>,
    ) -> std::result::Result<&T, E> {
        if let Some(value) = self.cell.get() {
            return Ok(value);
        }
        let _guard = self.init.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(value) = self.cell.get() {
            return Ok(value);
        }
        let value = f()?;
        Ok(self.cell.get_or_init(|| value))
    }
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss)]
mod tests;
