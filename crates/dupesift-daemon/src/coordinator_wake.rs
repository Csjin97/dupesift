use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

#[derive(Debug, Default)]
pub(crate) struct CoordinatorWake {
    pending: Mutex<bool>,
    ready: Condvar,
    /// 같은 사건(커밋·매칭 완료·설정·브리지 쓰기)에 함께 깨울 스레드. 화면 발행 스레드가 등록한다.
    follower: Mutex<Option<std::thread::Thread>>,
}

impl CoordinatorWake {
    pub(crate) fn notify(&self) {
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.ready.notify_one();
        if let Some(follower) = &*self.follower.lock().unwrap_or_else(PoisonError::into_inner) {
            follower.unpark();
        }
    }

    pub(crate) fn set_follower(&self, thread: std::thread::Thread) {
        *self.follower.lock().unwrap_or_else(PoisonError::into_inner) = Some(thread);
    }

    pub(crate) fn wait(&self, timeout: Duration) {
        let pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut pending, _) = self
            .ready
            .wait_timeout_while(pending, timeout, |pending| !*pending)
            .unwrap_or_else(PoisonError::into_inner);
        *pending = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barrier_wakes_on_drain_and_reopen_without_idle_self_wake() {
        let control = crate::ThrottleControl::default();
        let barrier = &control.work_barrier;
        let wake = &control.coordinator_wake;
        drop(barrier.enter().unwrap());
        assert!(!*wake.pending.lock().unwrap());
        let work = barrier.enter().unwrap();
        let reset = barrier.begin_reset().unwrap();
        assert!(barrier.enter().is_none());
        drop(work);
        assert!(*wake.pending.lock().unwrap());
        wake.wait(Duration::ZERO);
        drop(reset);
        assert!(*wake.pending.lock().unwrap());
        wake.wait(Duration::from_millis(75));
        assert!(barrier.enter().is_some());
    }

    #[test]
    fn coordinator_wake_retains_early_signal_and_coalesces_a_storm() {
        let wake = CoordinatorWake::default();
        for _ in 0..10_000 {
            wake.notify();
        }
        assert!(*wake.pending.lock().unwrap());
        wake.wait(Duration::ZERO);
        assert!(!*wake.pending.lock().unwrap());
        wake.wait(Duration::ZERO);
        assert!(!*wake.pending.lock().unwrap());
    }

    #[test]
    fn notify_also_unparks_the_registered_follower() {
        let wake = std::sync::Arc::new(CoordinatorWake::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let follower = std::thread::spawn(move || {
            std::thread::park_timeout(Duration::from_secs(30));
            tx.send(()).unwrap();
        });
        wake.set_follower(follower.thread().clone());
        wake.notify();
        rx.recv_timeout(Duration::from_secs(5))
            .expect("follower should wake on notify, not on its long timeout");
        follower.join().unwrap();
    }
}
