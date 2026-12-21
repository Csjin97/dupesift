use crate::{
    ExecutorState, ExecutorStatus, MatchingSettings, ShutdownToken, SubmitResult, TaskHandler,
    ThrottleControl,
};
use dupesift_core::{BusyKind, Error, Result};
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

const MAX_OPTIMISTIC_ATTEMPTS: usize = 3;

const MAX_BUSY_RETRIES_AFTER_ESCALATION: u32 = 5;
const DB_LOCK_BACKOFF: std::time::Duration = std::time::Duration::from_millis(250);

const GAVE_UP_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(5);

struct Job {
    processed: usize,
    foreground_drained: bool,
    drained: bool,
    settings: MatchingSettings,
    requirements: crate::AnalysisRequirements,
}

pub struct MatchingExecutor {
    sender: Option<mpsc::SyncSender<Job>>,
    results: mpsc::Receiver<(Result<()>, Option<crate::indexing::RebuildCadence>)>,
    cadence: Option<crate::indexing::RebuildCadence>,
    thread: Option<JoinHandle<()>>,
    control: Arc<ThrottleControl>,
    busy: bool,

    retry_at: Option<std::time::Instant>,
    state: ExecutorState,
    last_error: Option<String>,
}

impl MatchingExecutor {
    pub fn spawn(
        mut handler: Box<dyn TaskHandler + Send>,
        control: Arc<ThrottleControl>,
        shutdown: ShutdownToken,
    ) -> Result<Self> {
        let (sender, jobs) = mpsc::sync_channel::<Job>(1);
        let (done, results) = mpsc::channel();
        let cadence = handler.matching_cadence();
        let state = Arc::clone(&control);
        let thread = std::thread::Builder::new()
            .name("dupesift-matching".into())
            .spawn(move || {

                let mut pool: Option<(usize, rayon::ThreadPool)> = None;
                while let Ok(mut job) = jobs.recv() {
                    refresh_matching_pool(&mut pool, job.settings.threads);
                    let result = run_matching_job(
                        &mut *handler,
                        pool.as_ref().map(|(_, p)| p),
                        &mut job,
                        &state,
                        &shutdown,
                    );
                    state.matching_active.store(false, Ordering::Release);
                    if done.send((result, handler.matching_cadence())).is_err() {
                        break;
                    }
                    state.coordinator_wake.notify();
                }
            })
            .map_err(Error::Io)?;
        Ok(Self {
            sender: Some(sender),
            results,
            cadence,
            thread: Some(thread),
            control,
            busy: false,
            retry_at: None,
            state: ExecutorState::Ready,
            last_error: None,
        })
    }

    pub(crate) fn take_due_retry(&mut self) -> bool {
        if self.busy
            || self
                .retry_at
                .is_none_or(|at| std::time::Instant::now() < at)
        {
            return false;
        }
        self.retry_at = None;
        true
    }

    pub(crate) fn restore_due_retry(&mut self) {
        self.retry_at.get_or_insert_with(std::time::Instant::now);
    }

    #[must_use]
    pub fn is_busy(&self) -> bool {
        if self.status().is_failed() {
            return false;
        }
        self.busy
    }

    #[must_use]
    pub fn status(&self) -> ExecutorStatus {
        if self.state == ExecutorState::Failed {
            return ExecutorStatus::failed(
                self.last_error
                    .clone()
                    .unwrap_or_else(|| "matching executor failed".into()),
            );
        }
        if self.thread.as_ref().is_some_and(JoinHandle::is_finished) {
            return ExecutorStatus::failed(
                self.last_error
                    .clone()
                    .unwrap_or_else(|| "matching worker thread terminated unexpectedly".into()),
            );
        }
        if self.control.work_barrier.is_closing() {
            return ExecutorStatus::stopping();
        }
        ExecutorStatus::ready()
    }

    pub(crate) fn cadence(&self) -> Option<crate::indexing::RebuildCadence> {
        self.cadence
    }

    pub(crate) fn retry_wait(&self) -> Option<std::time::Duration> {
        if self.is_busy() {
            return None;
        }
        self.retry_at
            .map(|at| at.saturating_duration_since(std::time::Instant::now()))
    }

    #[cfg(test)]
    pub(crate) fn submit(
        &mut self,
        processed: usize,
        drained: bool,
        settings: MatchingSettings,
    ) -> Result<()> {
        self.submit_stage(processed, drained, drained, settings)
            .into_result()
    }

    pub fn submit_stage(
        &mut self,
        processed: usize,
        foreground_drained: bool,
        drained: bool,
        settings: MatchingSettings,
    ) -> SubmitResult<()> {
        let status = self.status();
        if status.is_failed() {
            return SubmitResult::Failed(
                status
                    .last_error
                    .unwrap_or_else(|| "matching executor failed".into()),
            );
        }
        if status.is_stopping() {
            return SubmitResult::Stopping;
        }
        self.control.matching_active.store(true, Ordering::Release);
        let Some(sender) = &self.sender else {
            self.state = ExecutorState::Failed;
            self.last_error = Some("matching worker disconnected".into());
            self.control.matching_active.store(false, Ordering::Release);
            return SubmitResult::Failed("matching worker disconnected".into());
        };
        let sent = sender.send(Job {
            processed,
            foreground_drained,
            drained,
            settings,
            requirements: self.control.analysis_requirements(),
        });
        if sent.is_err() {
            self.state = ExecutorState::Failed;
            self.last_error = Some("matching worker disconnected".into());
            self.control.matching_active.store(false, Ordering::Release);
            self.busy = false;
            return SubmitResult::Failed("matching worker disconnected".into());
        }
        self.busy = true;
        self.retry_at = None;
        SubmitResult::Accepted(())
    }

    pub fn collect(&mut self) -> Result<()> {
        if !self.busy {
            return Ok(());
        }
        match self.results.try_recv() {
            Ok((result, cadence)) => {
                self.cadence = cadence;
                self.busy = false;

                if let Err(Error::Busy(_)) = result {
                    self.retry_at = Some(std::time::Instant::now() + GAVE_UP_RETRY_DELAY);
                    return Ok(());
                }
                if let Err(ref err) = result {
                    self.state = ExecutorState::Failed;
                    self.last_error = Some(err.to_string());
                    self.control.matching_active.store(false, Ordering::Release);
                }
                result
            }
            Err(mpsc::TryRecvError::Empty) => {
                if self.thread.as_ref().is_some_and(JoinHandle::is_finished) {
                    self.state = ExecutorState::Failed;
                    self.last_error = Some("matching worker thread terminated unexpectedly".into());
                    self.busy = false;
                    self.control.matching_active.store(false, Ordering::Release);
                    return Err(Error::Database("matching worker thread terminated".into()));
                }
                Ok(())
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.state = ExecutorState::Failed;
                self.last_error = Some("matching worker disconnected".into());
                self.busy = false;
                self.control.matching_active.store(false, Ordering::Release);
                Err(Error::Database("matching worker disconnected".into()))
            }
        }
    }
}

fn run_matching_job(
    handler: &mut (dyn TaskHandler + Send),
    pool: Option<&rayon::ThreadPool>,
    job: &mut Job,
    state: &ThrottleControl,
    shutdown: &ShutdownToken,
) -> Result<()> {
    let started = std::time::Instant::now();
    let mut retries = 0u32;
    let mut generation_conflicts = 0u32;
    let mut reruns = 0u32;
    let mut stuck_retries = 0u32;
    let mut exclusive = false;
    let result = loop {
        reruns += u32::from(retries > 0);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut run = || {
                handler.apply_matching_settings(job.settings);
                handler.set_analysis_requirements(job.requirements);
                handler.after_match_request(job.processed, job.foreground_drained, job.drained)
            };
            match pool {
                Some(pool) => pool.install(run),
                None => run(),
            }
        }))
        .unwrap_or_else(|_| Err(Error::Database("matching worker panicked".into())));
        if let Err(Error::Busy(reason)) = &result {
            generation_conflicts += u32::from(matches!(reason, BusyKind::MatchingSnapshotChanged));
            if shutdown.is_triggered() {
                break Ok(());
            }

            if !state.indexing_enabled() {
                break result;
            }

            job.processed = 0;
            job.foreground_drained = true;
            retries += 1;

            let db_lock = matches!(reason, BusyKind::DatabaseLocked);
            if db_lock || exclusive {
                stuck_retries += 1;
                if stuck_retries > MAX_BUSY_RETRIES_AFTER_ESCALATION {
                    tracing::warn!(
                        retries,
                        reason = %reason,
                        "matching pass deferred after repeated busy; will retry",
                    );
                    break result;
                }
                shutdown.wait_timeout(if db_lock {
                    DB_LOCK_BACKOFF * stuck_retries
                } else {
                    std::time::Duration::from_millis(75)
                });
                if shutdown.is_triggered() {
                    break Ok(());
                }
                if !state.indexing_enabled() {
                    break result;
                }
            } else if usize::try_from(retries).unwrap_or(usize::MAX) >= MAX_OPTIMISTIC_ATTEMPTS {

                exclusive = true;
                handler.set_matching_exclusive(true);
            } else {
                shutdown.wait_timeout(std::time::Duration::from_millis(75));
                if shutdown.is_triggered() {
                    break Ok(());
                }
                if !state.indexing_enabled() {
                    break result;
                }
            }
            continue;
        }
        break result;
    };
    if exclusive {
        handler.set_matching_exclusive(false);
    }

    if retries > 0 || generation_conflicts > 0 {
        tracing::info!(
            retries,
            generation_conflicts,
            reruns,
            exclusive,
            elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "matching job retried after generation conflicts",
        );
    }
    result
}

fn refresh_matching_pool(pool: &mut Option<(usize, rayon::ThreadPool)>, threads: usize) {
    let threads = threads.max(1);
    if pool.as_ref().map(|(size, _)| *size) == Some(threads) {
        return;
    }
    *pool = match rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|i| format!("dupesift-match-{i}"))
        .build()
    {
        Ok(built) => Some((threads, built)),
        Err(error) => {
            tracing::warn!(%error, threads, "matching thread pool unavailable; using the global pool");
            None
        }
    };
}

impl Drop for MatchingExecutor {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.control.matching_active.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn matching_completion_wakes_the_coordinator() {
        let control = Arc::new(ThrottleControl::default());
        let (entered, started) = mpsc::channel();
        let (finish, until) = mpsc::channel();
        let mut matcher = MatchingExecutor::spawn(
            Box::new(HeldMatcher(entered, until)),
            Arc::clone(&control),
            ShutdownToken::new(),
        )
        .unwrap();
        matcher
            .submit(0, true, control.matching_settings())
            .unwrap();
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        let wake_control = Arc::clone(&control);
        let (done, completed) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            wake_control.coordinator_wake.wait(Duration::from_secs(60));
            done.send(()).unwrap();
        });
        finish.send(()).unwrap();
        let signalled = completed.recv_timeout(Duration::from_secs(5));
        control.coordinator_wake.notify();
        waiter.join().unwrap();
        signalled.expect("매칭 완료 이벤트가 coordinator 대기를 끝내야 한다");
        matcher.collect().unwrap();
        assert!(!matcher.is_busy());
    }
    struct HeldMatcher(mpsc::Sender<()>, mpsc::Receiver<()>);
    impl TaskHandler for HeldMatcher {
        fn handle(&mut self, _: &dupesift_db::repo::Task) -> Result<()> {
            unreachable!()
        }
        fn after_burst_chunk(&mut self, _: usize, _: bool) -> Result<()> {
            self.0.send(()).unwrap();
            self.1.recv_timeout(Duration::from_secs(3)).unwrap();
            Ok(())
        }
    }

    struct ConflictingMatcher {
        exclusive: Arc<std::sync::atomic::AtomicBool>,
        attempts: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl TaskHandler for ConflictingMatcher {
        fn handle(&mut self, _: &dupesift_db::repo::Task) -> Result<()> {
            unreachable!()
        }
        fn set_matching_exclusive(&mut self, exclusive: bool) {
            self.exclusive.store(exclusive, Ordering::SeqCst);
        }
        fn after_burst_chunk(&mut self, _: usize, _: bool) -> Result<()> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            if self.exclusive.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(Error::Busy(
                    dupesift_core::BusyKind::MatchingSnapshotChanged,
                ))
            }
        }
    }

    struct PoolSizeRecorder(mpsc::Sender<usize>);
    impl TaskHandler for PoolSizeRecorder {
        fn handle(&mut self, _: &dupesift_db::repo::Task) -> Result<()> {
            unreachable!()
        }
        fn after_burst_chunk(&mut self, _: usize, _: bool) -> Result<()> {
            self.0.send(rayon::current_num_threads()).unwrap();
            Ok(())
        }
    }

    #[test]
    fn matching_runs_in_a_pool_sized_by_the_performance_mode() {
        let control = Arc::new(ThrottleControl::default());
        let (seen, received) = mpsc::channel();
        let mut matcher = MatchingExecutor::spawn(
            Box::new(PoolSizeRecorder(seen)),
            Arc::clone(&control),
            ShutdownToken::new(),
        )
        .unwrap();
        for threads in [1, 3] {
            let settings = MatchingSettings {
                threads,
                ..control.matching_settings()
            };
            matcher.submit(0, true, settings).unwrap();
            assert_eq!(
                received.recv_timeout(Duration::from_secs(3)).unwrap(),
                threads
            );
            while matcher.is_busy() {
                matcher.collect().unwrap();
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn persistent_conflicts_fall_back_to_one_exclusive_pass() {
        let control = Arc::new(ThrottleControl::default());
        let exclusive = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut matcher = MatchingExecutor::spawn(
            Box::new(ConflictingMatcher {
                exclusive: Arc::clone(&exclusive),
                attempts: Arc::clone(&attempts),
            }),
            Arc::clone(&control),
            ShutdownToken::new(),
        )
        .unwrap();
        matcher
            .submit(
                1,
                false,
                crate::ThrottleControl::default().matching_settings(),
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while matcher.is_busy() {
            matcher.collect().unwrap();
            assert!(
                std::time::Instant::now() < deadline,
                "matching must finish under continuous conflicts"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            MAX_OPTIMISTIC_ATTEMPTS + 1,
            "bounded optimistic attempts, then exactly one exclusive pass"
        );
        assert!(
            !exclusive.load(Ordering::SeqCst),
            "exclusive mode is released after the pass"
        );
    }

    struct AlwaysBusyMatcher {
        reason: BusyKind,
        attempts: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl TaskHandler for AlwaysBusyMatcher {
        fn handle(&mut self, _: &dupesift_db::repo::Task) -> Result<()> {
            unreachable!()
        }
        fn after_burst_chunk(&mut self, _: usize, _: bool) -> Result<()> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            Err(Error::Busy(self.reason.clone()))
        }
    }

    fn run_until_idle(matcher: &mut MatchingExecutor, limit: Duration) {
        let deadline = std::time::Instant::now() + limit;
        while matcher.is_busy() {
            matcher.collect().expect("busy pass ends without an error");
            assert!(
                std::time::Instant::now() < deadline,
                "matching must end in bounded time"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn endless_db_lock_busy_ends_the_pass_in_bounded_retries() {
        let control = Arc::new(ThrottleControl::default());
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut matcher = MatchingExecutor::spawn(
            Box::new(AlwaysBusyMatcher {
                reason: BusyKind::DatabaseLocked,
                attempts: Arc::clone(&attempts),
            }),
            Arc::clone(&control),
            ShutdownToken::new(),
        )
        .unwrap();
        matcher
            .submit(
                1,
                false,
                crate::ThrottleControl::default().matching_settings(),
            )
            .unwrap();
        run_until_idle(&mut matcher, Duration::from_secs(10));
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            usize::try_from(MAX_BUSY_RETRIES_AFTER_ESCALATION).unwrap() + 1,
            "DB 잠금 경합은 배타 모드로 가지 않고 유한한 backoff 뒤 접는다"
        );
        assert!(
            matcher.retry_at.is_some(),
            "포기한 패스는 새 인덱싱이 없어도 다시 낼 수 있게 재시도 시각을 남긴다"
        );
        matcher.retry_at = Some(std::time::Instant::now());
        assert!(matcher.take_due_retry(), "때가 되면 한 번 재시도한다");
        assert!(!matcher.take_due_retry(), "재시도 표시는 한 번만 쓴다");
    }

    #[test]
    fn busy_pass_while_paused_keeps_a_retry() {
        let control = Arc::new(ThrottleControl::default());
        control.set_indexing_enabled(false);
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut matcher = MatchingExecutor::spawn(
            Box::new(AlwaysBusyMatcher {
                reason: BusyKind::DatabaseLocked,
                attempts: Arc::clone(&attempts),
            }),
            Arc::clone(&control),
            ShutdownToken::new(),
        )
        .unwrap();
        matcher
            .submit(
                1,
                false,
                crate::ThrottleControl::default().matching_settings(),
            )
            .unwrap();
        run_until_idle(&mut matcher, Duration::from_secs(10));
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            1,
            "paused: no busy retries inside the pass"
        );
        assert!(
            matcher.retry_at.is_some(),
            "a pass abandoned while paused must not be lost"
        );
    }

    #[test]
    fn endless_conflicts_even_when_exclusive_end_the_pass() {
        let control = Arc::new(ThrottleControl::default());
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut matcher = MatchingExecutor::spawn(
            Box::new(AlwaysBusyMatcher {
                reason: BusyKind::MatchingSnapshotChanged,
                attempts: Arc::clone(&attempts),
            }),
            Arc::clone(&control),
            ShutdownToken::new(),
        )
        .unwrap();
        matcher
            .submit(
                1,
                false,
                crate::ThrottleControl::default().matching_settings(),
            )
            .unwrap();
        run_until_idle(&mut matcher, Duration::from_secs(10));
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            MAX_OPTIMISTIC_ATTEMPTS
                + usize::try_from(MAX_BUSY_RETRIES_AFTER_ESCALATION).unwrap()
                + 1,
            "낙관적 시도 뒤 배타 패스에서도 Busy면 유한하게 접는다"
        );
    }

    #[test]
    fn matching_runs_independently_and_reports_completion() {
        let control = Arc::new(ThrottleControl::default());
        let (entered, entry) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let mut matcher = MatchingExecutor::spawn(
            Box::new(HeldMatcher(entered, released)),
            Arc::clone(&control),
            ShutdownToken::new(),
        )
        .unwrap();
        matcher
            .submit(
                1,
                true,
                crate::ThrottleControl::default().matching_settings(),
            )
            .unwrap();
        entry.recv_timeout(Duration::from_secs(2)).unwrap();
        matcher.collect().unwrap();
        assert!(matcher.is_busy());
        assert!(control.matching_active.load(Ordering::Acquire));
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while matcher.is_busy() {
            matcher.collect().unwrap();
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(!control.matching_active.load(Ordering::Acquire));
    }

    struct PanickingMatcher;
    impl TaskHandler for PanickingMatcher {
        fn handle(&mut self, _: &dupesift_db::repo::Task) -> Result<()> {
            unreachable!()
        }
        fn after_burst_chunk(&mut self, _: usize, _: bool) -> Result<()> {
            panic!("boom in matcher");
        }
    }

    #[test]
    fn failed_matcher_reports_failed_status_and_not_busy() {
        let control = Arc::new(ThrottleControl::default());
        let mut matcher = MatchingExecutor::spawn(
            Box::new(PanickingMatcher),
            Arc::clone(&control),
            ShutdownToken::new(),
        )
        .unwrap();
        matcher
            .submit(
                1,
                true,
                crate::ThrottleControl::default().matching_settings(),
            )
            .unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let _ = matcher.collect();
        while matcher.is_busy() {
            assert!(std::time::Instant::now() < deadline);
            let _ = matcher.collect();
            std::thread::sleep(Duration::from_millis(10));
        }

        let st = matcher.status();
        assert_eq!(st.state, crate::ExecutorState::Failed);
        assert!(st.last_error.is_some());
        assert!(
            st.last_error
                .as_ref()
                .unwrap()
                .contains("matching worker panicked")
                || st
                    .last_error
                    .as_ref()
                    .unwrap()
                    .contains("matching worker thread terminated"),
            "원인 메시지가 포함되어야 한다: {:?}",
            st.last_error
        );
        assert!(!matcher.is_busy());
        assert!(!control.matching_active.load(Ordering::Acquire));
        let submit_res = matcher.submit_stage(
            1,
            true,
            true,
            crate::ThrottleControl::default().matching_settings(),
        );
        assert!(submit_res.is_failed());
    }

    #[test]
    fn shutdown_interrupts_matching_retry_wait() {
        struct SignallingBusyMatcher {
            attempts: Arc<std::sync::atomic::AtomicUsize>,
            first_attempt: Mutex<Option<mpsc::Sender<()>>>,
        }
        impl TaskHandler for SignallingBusyMatcher {
            fn handle(&mut self, _: &dupesift_db::repo::Task) -> Result<()> {
                unreachable!()
            }
            fn after_burst_chunk(&mut self, _: usize, _: bool) -> Result<()> {
                self.attempts.fetch_add(1, Ordering::SeqCst);
                if let Some(tx) = self.first_attempt.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                Err(Error::Busy(BusyKind::DatabaseLocked))
            }
        }

        use std::sync::Mutex;
        let control = Arc::new(ThrottleControl::default());
        let shutdown = ShutdownToken::new();
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let mut matcher = MatchingExecutor::spawn(
            Box::new(SignallingBusyMatcher {
                attempts: Arc::clone(&attempts),
                first_attempt: Mutex::new(Some(tx)),
            }),
            Arc::clone(&control),
            shutdown.clone(),
        )
        .unwrap();
        matcher
            .submit(1, false, control.matching_settings())
            .unwrap();
        rx.recv_timeout(Duration::from_secs(2))
            .expect("first busy attempt should run");

        std::thread::sleep(Duration::from_millis(20));

        let started = std::time::Instant::now();
        shutdown.trigger();
        run_until_idle(&mut matcher, Duration::from_secs(2));
        drop(matcher);
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_millis(180),
            "shutdown must interrupt matching retry backoff promptly (took {elapsed:?}, full first backoff is 250ms)"
        );
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            1,
            "worker must stop after shutdown interrupts the first retry backoff"
        );
    }
}
