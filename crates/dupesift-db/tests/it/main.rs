//! 이 crate의 통합 테스트를 한 바이너리로 묶는다(링크 횟수를 줄여 빌드 부하를 낮춘다).
//! 테스트 이름은 `모듈::테스트`라서 단계 필터(`-- indexing::`)로 고를 수 있다.
//! 전역 상태를 바꾸거나 feature로 숨긴 무거운 테스트는 tests/ 아래 별도 파일로 남긴다.

mod bootstrap_inspect;
mod concurrency;
mod delete_journal_durability;
mod group_membership_unique;
mod migrations;
mod near_index;
mod partial_mih;
mod regroup_queue;
mod repositories;
mod review_decisions;
mod runtime_connections;
mod whole_index;
