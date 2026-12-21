use dupesift_ipc::protocol::PassOutcome;
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkEnd {
    Completed,
    Failed,
    Cancelled,
}

impl WalkEnd {
    #[must_use]
    pub fn of(ok: bool, cancelled: bool) -> Self {
        match (ok, cancelled) {
            (false, _) => Self::Failed,
            (true, true) => Self::Cancelled,
            (true, false) => Self::Completed,
        }
    }
}

#[derive(Debug, Default)]
pub struct ScanPass {
    inner: Mutex<PassState>,
}

#[derive(Debug, Default)]
struct PassState {
    open: bool,
    started_at: i64,

    last_activity_at: i64,
    processed: u64,
    failed: u64,
    failed_walks: u64,
    cancelled: bool,
    walks_busy: bool,
    last: LastPass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LastPass {
    pub finished_at: i64,
    pub processed: u64,
    pub failed: u64,
    pub outcome: PassOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PassView {
    pub done: u64,
    pub total: u64,
    pub started_at: i64,
    pub last: LastPass,
}

impl PassState {
    fn open_at(&mut self, at: i64) {
        if self.open {
            if at > 0 && at < self.started_at {
                self.started_at = at;
            }
            return;
        }
        *self = Self {
            open: true,
            started_at: at,
            walks_busy: self.walks_busy,
            last: self.last,
            ..Self::default()
        };
    }
}

impl ScanPass {
    fn state(&self) -> MutexGuard<'_, PassState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn walk_started(&self, now: i64) {
        let mut state = self.state();
        state.open_at(now);
        state.walks_busy = true;
        state.cancelled = false;
    }

    pub fn walk_finished(&self, now: i64, end: WalkEnd, more_walks: bool) {
        let mut state = self.state();
        state.walks_busy = more_walks;
        state.last_activity_at = now;
        match end {
            WalkEnd::Completed => {}
            WalkEnd::Failed => state.failed_walks += 1,
            WalkEnd::Cancelled => state.cancelled |= !more_walks,
        }
    }

    pub fn task_finished(&self, started_at: i64, now: i64, ok: bool) {
        let mut state = self.state();
        state.open_at(if started_at > 0 { started_at } else { now });
        state.processed += 1;
        state.failed += u64::from(!ok);
        state.last_activity_at = now;
    }

    pub fn settle(&self, now: i64, outstanding: impl FnOnce() -> u64) {
        let mut state = self.state();
        if !state.open || state.walks_busy || outstanding() > 0 {
            return;
        }
        let failed = state.failed + state.failed_walks;
        let outcome = if state.cancelled {
            PassOutcome::Cancelled
        } else if state.failed_walks > 0 {
            PassOutcome::Failed
        } else {
            PassOutcome::Completed
        };
        let finished_at = if state.last_activity_at > 0 {
            state.last_activity_at
        } else {
            now
        };
        state.last = LastPass {
            finished_at,
            processed: state.processed,
            failed,
            outcome,
        };
        state.open = false;
    }

    pub fn observe(&self, now: i64, outstanding: u64, scanning: bool) -> PassView {
        let state = self.state();
        let open = state.open || outstanding > 0 || scanning;
        let done = if state.open { state.processed } else { 0 };
        PassView {
            done,
            total: if open { done + outstanding } else { 0 },
            started_at: match (state.open, open) {
                (true, _) => state.started_at,
                (false, true) => now,
                (false, false) => 0,
            },
            last: state.last,
        }
    }
}

#[must_use]
pub fn outstanding_foreground(db: &dupesift_db::Database) -> u64 {
    dupesift_db::repo::ProgressRepo::new(db.conn())
        .totals()
        .map_or(1, |t| t.pending.saturating_add(t.running))
}

#[cfg(test)]
mod tests {
    use super::{PassOutcome, ScanPass, WalkEnd};

    #[test]
    fn a_pass_runs_from_the_first_start_to_the_last_finish() {
        let pass = ScanPass::default();
        pass.walk_started(100);
        pass.walk_finished(110, WalkEnd::Completed, false);
        pass.settle(111, || 2);
        let mid = pass.observe(115, 2, false);
        assert_eq!((mid.started_at, mid.done, mid.total), (100, 0, 2));
        pass.task_finished(111, 120, true);
        pass.task_finished(121, 130, false);
        pass.settle(140, || 0);
        let view = pass.observe(200, 0, false);
        assert_eq!(view.total, 0);
        assert_eq!(
            (
                view.last.finished_at,
                view.last.processed,
                view.last.failed,
                view.last.outcome
            ),
            (130, 2, 1, PassOutcome::Completed),
            "ends when the last task ended, not when the loop settled",
        );
    }

    #[test]
    fn observe_never_closes_or_opens_a_pass() {
        let pass = ScanPass::default();
        pass.walk_started(10);
        pass.walk_finished(11, WalkEnd::Completed, false);

        assert!(pass.observe(12, 0, false).started_at > 0);
        pass.task_finished(11, 13, true);
        pass.settle(14, || 0);
        assert_eq!(pass.observe(15, 0, false).last.processed, 1);
    }

    #[test]
    fn settle_waits_for_tasks_a_finished_walk_enqueued() {
        let pass = ScanPass::default();
        pass.walk_started(10);
        pass.settle(11, || 0);
        assert!(
            pass.observe(11, 0, true).started_at > 0,
            "walking keeps it open"
        );
        pass.walk_finished(12, WalkEnd::Completed, false);
        pass.settle(13, || 3);
        assert_eq!(pass.observe(13, 3, false).last.outcome, PassOutcome::None);
    }

    #[test]
    fn a_no_change_rescan_completes_with_zero_processed() {
        let pass = ScanPass::default();
        pass.walk_started(10);
        pass.walk_finished(12, WalkEnd::Completed, false);
        pass.settle(13, || 0);
        let last = pass.observe(50, 0, false).last;
        assert_eq!(
            (last.finished_at, last.processed, last.outcome),
            (12, 0, PassOutcome::Completed)
        );
    }

    #[test]
    fn two_scans_stay_two_passes() {
        let pass = ScanPass::default();
        pass.walk_started(10);
        pass.walk_finished(12, WalkEnd::Completed, false);
        pass.settle(12, || 0);
        pass.walk_started(20);
        pass.walk_finished(22, WalkEnd::Completed, false);
        pass.task_finished(21, 25, true);
        pass.settle(26, || 0);
        let last = pass.observe(30, 0, false).last;
        assert_eq!(
            (last.finished_at, last.processed),
            (25, 1),
            "only the second scan's work"
        );
    }

    #[test]
    fn a_failed_or_cancelled_walk_is_not_reported_as_no_change() {
        let pass = ScanPass::default();
        pass.walk_started(10);
        pass.walk_finished(12, WalkEnd::Failed, false);
        pass.settle(13, || 0);
        assert_eq!(pass.observe(13, 0, false).last.outcome, PassOutcome::Failed);

        pass.walk_started(20);
        pass.walk_finished(21, WalkEnd::Cancelled, false);
        pass.settle(22, || 0);
        assert_eq!(
            pass.observe(22, 0, false).last.outcome,
            PassOutcome::Cancelled
        );
    }

    #[test]
    fn a_cancel_that_is_retried_keeps_the_pass_open() {
        let pass = ScanPass::default();
        pass.walk_started(10);
        pass.walk_finished(11, WalkEnd::Cancelled, true);
        pass.settle(12, || 0);
        assert!(
            pass.observe(12, 0, true).started_at > 0,
            "retry pending keeps it open"
        );
        pass.walk_started(13);
        pass.walk_finished(14, WalkEnd::Completed, false);
        pass.settle(15, || 0);
        assert_eq!(
            pass.observe(15, 0, false).last.outcome,
            PassOutcome::Completed
        );
    }

    #[test]
    fn stopping_keeps_the_pass_and_a_last_task_finished_while_paused_completes_it() {
        let pass = ScanPass::default();
        pass.task_finished(5, 10, true);
        pass.settle(11, || 4);
        assert!(
            pass.observe(11, 4, false).started_at > 0,
            "stopped with work left stays open"
        );
        pass.task_finished(12, 20, true);
        pass.settle(21, || 0);
        let view = pass.observe(22, 0, false);
        assert_eq!(
            (view.started_at, view.last.outcome, view.last.processed),
            (0, PassOutcome::Completed, 2)
        );
    }

    #[test]
    fn resuming_a_stopped_walk_clears_the_interruption() {
        let pass = ScanPass::default();
        pass.walk_started(10);
        pass.walk_finished(11, WalkEnd::Cancelled, false);
        pass.settle(12, || 3);
        pass.walk_started(20);
        pass.walk_finished(21, WalkEnd::Completed, false);
        pass.settle(22, || 0);
        assert_eq!(
            pass.observe(23, 0, false).last.outcome,
            PassOutcome::Completed
        );
    }
}
