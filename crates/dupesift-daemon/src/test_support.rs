//! Entry points that only integration tests (this crate's `tests/` and other crates' tests) need.
//! Compiled only with the `test-support` feature, which `[dev-dependencies]` enables.

use std::path::{Path, PathBuf};

use dupesift_core::Result;
use dupesift_db::Database;
use dupesift_ipc::DaemonSettings;

use crate::ThrottleControl;

pub fn prepare_delete_stage(path: &Path, batch_id: i64) -> std::io::Result<PathBuf> {
    crate::delete::prepare_delete_stage(path, batch_id)
}

pub fn reconcile_pending_deletes(db: &mut Database, now: i64) -> Result<usize> {
    crate::bridge::reconcile_pending_deletes(db, now)
}

pub fn snapshot_raw_readonly(
    source_db_path: &Path,
    backup_dir: &Path,
    now: i64,
) -> Result<crate::update_sidecar::ArtifactRef> {
    crate::backup::snapshot_raw_readonly(source_db_path, backup_dir, now)
}

#[must_use]
pub fn take_pending_settings(control: &ThrottleControl) -> Option<(u64, DaemonSettings)> {
    control.take_pending_settings()
}
