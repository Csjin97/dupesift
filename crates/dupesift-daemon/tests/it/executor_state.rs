use dupesift_daemon::{ExecutorState, ScanExecutor, ShutdownToken, TaskHandler, ThrottleControl};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn scan_executor_reports_failed_and_last_error_on_db_open_failure() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let shutdown = ShutdownToken::new();

    let executor = ScanExecutor::spawn(
        tmp.path().to_path_buf(),
        "scan".to_owned(),
        shutdown.clone(),
        Arc::default(),
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !executor.status().is_failed() {
        assert!(
            std::time::Instant::now() < deadline,
            "scan executor must transition to failed state"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    let status = executor.status();
    assert_eq!(status.state, ExecutorState::Failed);
    assert!(
        status.last_error.is_some(),
        "failed scan executor must provide last_error"
    );
    assert!(
        status
            .last_error
            .as_ref()
            .unwrap()
            .contains("scan database unavailable"),
        "last_error must detail the failure reason: {:?}",
        status.last_error
    );

    assert!(
        !executor.is_scanning(),
        "failed scan executor must not report scanning=true"
    );
    let submit_result = executor.submit(vec![tmp.path().to_path_buf()], Vec::new());
    assert!(
        submit_result.is_failed(),
        "submit on failed executor must return SubmitResult::Failed"
    );

    shutdown.trigger();
}

struct BoomMatcher;
impl TaskHandler for BoomMatcher {
    fn handle(&mut self, _: &dupesift_db::repo::Task) -> dupesift_core::Result<()> {
        unreachable!()
    }
    fn after_burst_chunk(&mut self, _: usize, _: bool) -> dupesift_core::Result<()> {
        panic!("simulated panic in matching worker");
    }
}

#[test]
fn matching_executor_reports_failed_and_last_error_on_worker_panic() {
    let control = Arc::new(ThrottleControl::default());
    let mut matcher = dupesift_daemon::MatchingExecutor::spawn(
        Box::new(BoomMatcher),
        Arc::clone(&control),
        ShutdownToken::new(),
    )
    .expect("spawn matching executor");

    let submit_res = matcher.submit_stage(1, true, true, control.matching_settings());
    assert!(
        submit_res.is_accepted(),
        "initial submission should succeed"
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let _ = matcher.collect();
    while matcher.is_busy() {
        assert!(
            std::time::Instant::now() < deadline,
            "matcher must finish or report error within deadline"
        );
        let _ = matcher.collect();
        std::thread::sleep(Duration::from_millis(15));
    }

    let status = matcher.status();
    assert_eq!(status.state, ExecutorState::Failed);
    assert!(
        status.last_error.is_some(),
        "failed matcher must provide last_error"
    );
    assert!(
        status
            .last_error
            .as_ref()
            .unwrap()
            .contains("matching worker panicked")
            || status
                .last_error
                .as_ref()
                .unwrap()
                .contains("matching worker thread terminated"),
        "last_error must detail panic or termination: {:?}",
        status.last_error
    );

    assert!(
        !matcher.is_busy(),
        "failed matching executor must not report busy=true"
    );
    assert!(
        !control.is_matching_active(),
        "matching_active must be cleared upon failure"
    );

    let submit_again = matcher.submit_stage(1, true, true, control.matching_settings());
    assert!(
        submit_again.is_failed(),
        "submit on failed matching executor must return SubmitResult::Failed"
    );
}
