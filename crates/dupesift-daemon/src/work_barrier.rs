use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
struct State {
    resetting: bool,
    active: usize,
    generation: u64,
}

#[derive(Debug, Default)]
pub(crate) struct WorkBarrier {
    pub(crate) wake: Arc<crate::coordinator_wake::CoordinatorWake>,
    state: Mutex<State>,
    changed: Condvar,
}

pub(crate) struct WorkLease(Arc<WorkBarrier>);
pub(crate) struct ResetLease(Arc<WorkBarrier>);

impl WorkBarrier {
    pub(crate) fn generation(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .generation
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .resetting
    }

    pub(crate) fn enter(self: &Arc<Self>) -> Option<WorkLease> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.resetting {
            return None;
        }
        state.active += 1;
        Some(WorkLease(Arc::clone(self)))
    }

    pub(crate) fn begin_reset(self: &Arc<Self>) -> Option<ResetLease> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.resetting {
            return None;
        }
        state.resetting = true;
        Some(ResetLease(Arc::clone(self)))
    }
}

impl ResetLease {

    pub(crate) fn invalidate_caches(&self) {
        let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.generation = state.generation.wrapping_add(1);
    }

    pub(crate) fn wait_drained(&self, timeout: Duration) -> bool {
        let started = Instant::now();
        let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        while state.active > 0 {
            let Some(remaining) = timeout.checked_sub(started.elapsed()) else {
                return false;
            };
            let (next, _) = self
                .0
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
        }
        true
    }
}

impl Drop for WorkLease {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.active -= 1;

        let drained = state.resetting && state.active == 0;
        drop(state);
        self.0.changed.notify_all();
        if drained {
            self.0.wake.notify();
        }
    }
}

impl Drop for ResetLease {
    fn drop(&mut self) {
        self.0
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .resetting = false;
        self.0.changed.notify_all();
        self.0.wake.notify();
    }
}
