use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
/**
 * @file    `run_controller.rs`
 * @brief   전역 시작·일시정지·전체정지(`RunState`) 상태 관리
 *
 * `ThrottleControl::indexing_enabled`는 워커 claim을 게이팅한다.
 * `RunController`는 전역 생명주기 상태(`Idle/Running/Paused/Stopping`)와 세대를
 * 소유하고, 상태 전이 때 기존 throttle·취소 경계에 실행 의도를 전달한다.
 */
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use dupesift_ipc::protocol::RunState;

use crate::throttle::ThrottleControl;

fn state_to_u8(state: RunState) -> u8 {
    match state {
        RunState::Idle => 0,
        RunState::Running => 1,
        RunState::Paused => 2,
        RunState::Stopping => 3,
    }
}

fn u8_to_state(value: u8) -> RunState {
    match value {
        1 => RunState::Running,
        2 => RunState::Paused,
        3 => RunState::Stopping,
        _ => RunState::Idle,
    }
}

#[derive(Debug)]
pub struct RunController {
    commands: Mutex<()>,
    transition: Mutex<()>,
    state: AtomicU8,
    generation: AtomicU64,
    throttle: Arc<ThrottleControl>,
}

impl RunController {
    /// `Idle`로 시작한다 — `throttle`의 현재 `indexing_enabled` 값(설정에서 복원된
    /// 값)과 무관하게 워커 claim을 강제로 닫는다. 실제 데몬 프로세스(`main.rs`)는
    /// 반드시 이 생성자를 쓴다.
    #[must_use]
    pub fn new_idle(throttle: Arc<ThrottleControl>) -> Self {
        throttle.set_indexing_enabled(false);
        Self {
            commands: Mutex::new(()),
            transition: Mutex::new(()),
            state: AtomicU8::new(state_to_u8(RunState::Idle)),
            generation: AtomicU64::new(0),
            throttle,
        }
    }

    /// 이 컨트롤러 없이 `run_throttled`를 직접 구동하는 기존 테스트·도구를 위한
    /// 통과형 기본값 — 항상 `Running`으로 보여 기존 동작(설정값만으로 워커 on/off)을
    /// 그대로 유지한다. `throttle`의 현재 상태는 건드리지 않는다.
    #[must_use]
    pub fn always_on(throttle: Arc<ThrottleControl>) -> Self {
        Self {
            commands: Mutex::new(()),
            transition: Mutex::new(()),
            state: AtomicU8::new(state_to_u8(RunState::Running)),
            generation: AtomicU64::new(0),
            throttle,
        }
    }

    pub(crate) fn command_guard(&self) -> Option<MutexGuard<'_, ()>> {
        match self.commands.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(err)) => Some(err.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    pub fn start_all(&self) -> bool {
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let current = u8_to_state(self.state.load(Ordering::Acquire));
        if current == RunState::Stopping {
            return false;
        }
        if current == RunState::Running {
            return true;
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.state
            .store(state_to_u8(RunState::Running), Ordering::Release);
        self.throttle.set_indexing_enabled(true);
        true
    }

    pub fn pause_all(&self) -> bool {
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let current = u8_to_state(self.state.load(Ordering::Acquire));
        if matches!(current, RunState::Idle | RunState::Stopping) {
            return false;
        }
        self.state
            .store(state_to_u8(RunState::Paused), Ordering::Release);
        self.throttle.set_indexing_enabled(false);
        true
    }

    /// `Stopping`으로 전이하고 워커 claim/진행 중 디코드를 닫는다. 큐 정리(Running→
    /// Pending 재큐잉)는 실행 루프가 소유하며, scan executor 중단은 `bridge.rs`가
    /// 요청한다. 실행 루프가 작업 회수를 마치면 `finish_stop`으로 `Idle`에 도달한다.
    pub fn stop_all(&self) {
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.state
            .store(state_to_u8(RunState::Stopping), Ordering::Release);
        self.throttle.set_indexing_enabled(false);
    }

    pub fn finish_stop(&self) {
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if u8_to_state(self.state.load(Ordering::Acquire)) != RunState::Stopping {
            return;
        }
        self.state
            .store(state_to_u8(RunState::Idle), Ordering::Release);
    }

    /// Aborted reset rollback: restores the previous `RunState` and indexing gate while the
    /// stop still belongs to the reset: the controller is in `Stopping`, or the run loop has
    /// already finished that stop (`Idle`) and nothing started since (`stop_generation`, the
    /// generation read right after `stop_all`).
    pub(crate) fn restore_after_aborted_stop(
        &self,
        prev_state: RunState,
        prev_indexing_enabled: bool,
        stop_generation: u64,
    ) {
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let owned = match u8_to_state(self.state.load(Ordering::Acquire)) {
            RunState::Stopping => true,
            RunState::Idle => self.generation.load(Ordering::Acquire) == stop_generation,
            RunState::Running | RunState::Paused => false,
        };
        if !owned {
            return;
        }
        self.state.store(state_to_u8(prev_state), Ordering::Release);
        self.throttle.set_indexing_enabled(prev_indexing_enabled);
    }

    #[must_use]
    pub fn state(&self) -> RunState {
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        u8_to_state(self.state.load(Ordering::Acquire))
    }

    #[cfg(test)]
    #[must_use]
    fn generation(&self) -> u64 {
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.generation.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        self.state() == RunState::Running
    }

    pub(crate) fn snapshot(&self) -> (RunState, u64) {
        let _transition = self
            .transition
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (
            u8_to_state(self.state.load(Ordering::Acquire)),
            self.generation.load(Ordering::Acquire),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_rejects_concurrent_start_and_pause() {
        let throttle = Arc::new(ThrottleControl::default());
        let controller = Arc::new(RunController::new_idle(Arc::clone(&throttle)));
        assert!(controller.start_all());
        let generation = controller.generation();
        assert!(controller.start_all());
        assert_eq!(controller.generation(), generation);
        controller.stop_all();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    assert!(!controller.start_all());
                    assert!(!controller.pause_all());
                });
            }
        });
        assert_eq!(controller.state(), RunState::Stopping);
        assert!(!throttle.indexing_enabled());
        controller.finish_stop();
        assert!(controller.start_all());
        controller.finish_stop();
        assert_eq!(controller.state(), RunState::Running);
        assert!(throttle.indexing_enabled());
        let _command = controller.command_guard().unwrap();
        assert!(controller.command_guard().is_none());
    }

    /// A reset that times out after the run loop already finished its stop (`Idle`) used to
    /// leave indexing closed while the scan executor resumed. The stop still belongs to the
    /// reset, so the previous state comes back; a start after it owns the state instead.
    #[test]
    fn aborted_reset_restores_a_stop_the_run_loop_already_finished() {
        let throttle = Arc::new(ThrottleControl::default());
        let controller = RunController::new_idle(Arc::clone(&throttle));
        assert!(controller.start_all());
        controller.stop_all();
        let stop_generation = controller.snapshot().1;
        controller.finish_stop();
        controller.restore_after_aborted_stop(RunState::Running, true, stop_generation);
        assert_eq!(controller.state(), RunState::Running);
        assert!(throttle.indexing_enabled());

        controller.stop_all();
        let stop_generation = controller.snapshot().1;
        controller.finish_stop();
        assert!(controller.start_all());
        assert!(controller.pause_all());
        controller.stop_all();
        controller.finish_stop();
        controller.restore_after_aborted_stop(RunState::Running, true, stop_generation);
        assert_eq!(
            controller.state(),
            RunState::Idle,
            "a later start/stop is not the reset's to undo"
        );
        assert!(!throttle.indexing_enabled());
    }

    #[test]
    fn new_idle_forces_indexing_closed_regardless_of_persisted_setting() {
        let throttle = Arc::new(ThrottleControl::default());
        throttle.set_indexing_enabled(true);
        let controller = RunController::new_idle(Arc::clone(&throttle));
        assert_eq!(controller.state(), RunState::Idle);
        assert!(!controller.is_running());
        assert!(!throttle.indexing_enabled());
    }

    #[test]
    fn always_on_leaves_throttle_untouched_and_reports_running() {
        let throttle = Arc::new(ThrottleControl::default());
        let controller = RunController::always_on(Arc::clone(&throttle));
        assert!(controller.is_running());
        assert!(throttle.indexing_enabled());
    }

    #[test]
    fn start_pause_stop_cycle_updates_state_and_throttle_together() {
        let throttle = Arc::new(ThrottleControl::default());
        let controller = RunController::new_idle(Arc::clone(&throttle));

        controller.start_all();
        assert_eq!(controller.state(), RunState::Running);
        assert!(throttle.indexing_enabled());
        let gen_after_start = controller.generation();
        assert!(gen_after_start > 0);

        controller.pause_all();
        assert_eq!(controller.state(), RunState::Paused);
        assert!(!throttle.indexing_enabled());

        controller.start_all();
        assert_eq!(controller.state(), RunState::Running);
        assert!(throttle.indexing_enabled());
        assert!(controller.generation() > gen_after_start);

        controller.stop_all();
        assert_eq!(controller.state(), RunState::Stopping);
        assert!(!throttle.indexing_enabled());

        controller.finish_stop();
        assert_eq!(controller.state(), RunState::Idle);
    }
}
