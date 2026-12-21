//! 이 crate의 통합 테스트를 한 바이너리로 묶는다(링크 횟수를 줄여 빌드 부하를 낮춘다).
//! 테스트 이름은 `모듈::테스트`라서 단계 필터(`-- indexing::`)로 고를 수 있다.
//! 전역 상태를 바꾸거나 feature로 숨긴 무거운 테스트는 tests/ 아래 별도 파일로 남긴다.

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
