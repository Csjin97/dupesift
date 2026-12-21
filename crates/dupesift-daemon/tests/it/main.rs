#[path = "../common/mod.rs"]
mod common;

mod backup_cadence;
mod cancel_removal;
mod delete_recovery;
mod executor_state;
mod hdd_io_budget_clamp;
mod indexing;
mod ipc_bridge;
mod partial_backfill_full_dup_exclusion;
mod partial_backfill_marker_invariant;
mod partial_midburst_visibility;
mod pause_removal_adjudication;
mod recovery;
mod runtime;
mod scan_executor;
mod shutdown_recovery;
mod throttle;
mod thumbnails;
mod watcher;
mod worker_no_progress;
