//! 이 crate의 통합 테스트를 한 바이너리로 묶는다(링크 횟수를 줄여 빌드 부하를 낮춘다).
//! 테스트 이름은 `모듈::테스트`라서 단계 필터(`-- indexing::`)로 고를 수 있다.
//! 전역 상태를 바꾸거나 feature로 숨긴 무거운 테스트는 tests/ 아래 별도 파일로 남긴다.

#[path = "../common/mod.rs"]
mod common;

mod cluster_groups;
mod concurrency;
mod exact_groups;
mod intro_outro_tag;
mod lsh_query;
mod mirror;
mod near_groups;
mod near_incremental;
mod near_partial_boundary;
mod partial_clips;
mod partial_durable;
mod partial_durable_persist;
mod partial_history;
mod partial_incremental;
mod partial_incremental_partial_on;
mod partial_overlap_roundtrip;
mod ranking_best_copy;
mod regroup_crash_safety;
mod whole_rebuild_coverage;
