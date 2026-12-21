use crate::common;

use std::sync::Arc;

use common::{FAKE_NOW, KIND, config_with_control, pending_count, running_count};
use dupesift_core::types::NormalizedPath;
use dupesift_core::{Error, Result};
use dupesift_daemon::{
    Activity, ChangeKind, ChangeTask, Daemon, ShutdownToken, TaskHandler, ThrottleControl,
    enqueue_changes,
};
use dupesift_db::repo::Task;
use tempfile::tempdir;

struct CancellingHandler {
    token: ShutdownToken,
    seen: usize,
}

impl CancellingHandler {
    fn new(token: ShutdownToken) -> Self {
        Self { token, seen: 0 }
    }
}

impl TaskHandler for CancellingHandler {
    fn handle(&mut self, _task: &Task) -> Result<()> {
        self.seen += 1;
        self.token.trigger();
        Err(Error::Cancelled)
    }
}

fn enqueue_change_under(db: &mut dupesift_db::Database, path: &str) {
    let changes = [ChangeTask {
        path: NormalizedPath::new(path),
        change: ChangeKind::Upsert,
        size_bytes: 0,
    }];
    let n = enqueue_changes(db, &changes, KIND, 0, FAKE_NOW).expect("enqueue change");
    assert_eq!(n, 1, "one change enqueued");
}

#[test]
fn folder_removal_skips_decode_and_drops_the_task() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("av.db")).expect("open");
    enqueue_change_under(&mut db, "C:/videos/clip.mp4");

    let control = Arc::new(ThrottleControl::default());
    control.mark_roots_removed(&[NormalizedPath::new("C:/videos")]);

    let token = ShutdownToken::new();
    let mut handler = CancellingHandler::new(token.clone());
    let daemon = Daemon::new(config_with_control(Arc::clone(&control)));

    // 지운 폴더의 작업이 큐에서 빠지면 멈춘다(경과 시간이 아니라 상태로 맞춘다).
    let probe = dupesift_db::open_file(&dir.path().join("av.db")).expect("probe db");
    let stop = token.clone();
    let stopper = std::thread::spawn(move || {
        let drained = common::wait_until(common::CONDITION_DEADLINE, || pending_count(&probe) == 0);
        stop.trigger();
        drained
    });

    let stats = daemon
        .run_throttled(
            &mut db,
            &mut handler,
            &token,
            || FAKE_NOW,
            || Activity::Idle,
        )
        .expect("run_throttled");
    assert!(
        stopper.join().expect("stopper"),
        "the removed-folder task left the queue"
    );

    assert_eq!(
        handler.seen, 0,
        "a removed-folder task is dropped before the handler decodes it"
    );
    assert_eq!(
        pending_count(&db),
        0,
        "the removed-folder task is dropped, not left pending (no churn)"
    );
    assert_eq!(running_count(&db), 0, "no task left RUNNING");
    assert_eq!(stats.processed, 0);
    assert_eq!(stats.failed, 0);
}

#[test]
fn pause_cancel_requeues_the_task_for_resume() {
    let dir = tempdir().expect("tempdir");
    let mut db = dupesift_db::open_file(&dir.path().join("av.db")).expect("open");
    enqueue_change_under(&mut db, "C:/videos/clip.mp4");

    let control = Arc::new(ThrottleControl::default());

    let token = ShutdownToken::new();
    let mut handler = CancellingHandler::new(token.clone());
    let daemon = Daemon::new(config_with_control(Arc::clone(&control)));

    daemon
        .run_throttled(
            &mut db,
            &mut handler,
            &token,
            || FAKE_NOW,
            || Activity::Idle,
        )
        .expect("run_throttled");

    assert_eq!(handler.seen, 1, "the task was claimed exactly once");
    assert_eq!(
        pending_count(&db),
        1,
        "a pause cancel must requeue the task so it re-decodes on resume"
    );
    assert_eq!(running_count(&db), 0, "no task left RUNNING");
}
