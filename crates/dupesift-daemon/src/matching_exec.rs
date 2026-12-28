//! 매칭 실행은 한 스레드가 소유하고 조정 루프는 배정·회수·제어를 계속 처리한다.
use crate::{
    ExecutorState, ExecutorStatus, MatchingSettings, ShutdownToken, SubmitResult, TaskHandler,
    ThrottleControl,
};
use dupesift_core::{BusyKind, Error, Result};
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

/// 인덱싱 커밋과의 세대 충돌을 낙관적으로 재시도하는 최대 횟수. 넘으면 배타 패스로 한 번 끝낸다.
const MAX_OPTIMISTIC_ATTEMPTS: usize = 3;
/// 배타 패스에서도, 또는 DB 잠금 경합으로 계속 Busy일 때 이 횟수를 넘기면 이번 패스를 접는다.
/// regroup 대기열은 DB에 남으므로 다음 패스가 이어서 처리한다. 무한 재시도로 매칭이 멈추지 않게 한다.
const MAX_BUSY_RETRIES_AFTER_ESCALATION: u32 = 5;
const DB_LOCK_BACKOFF: std::time::Duration = std::time::Duration::from_millis(250);
/// 포기한 패스를 다시 낼 때까지 기다리는 시간. 새 인덱싱이 없어도 남은 regroup을 처리한다.
const GAVE_UP_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(5);
/// 오류로 끝난 패스를 다시 낼 때까지 기다리는 시간. 원인(디스크 가득 참 등)이 풀릴 여유를 둔다.
const FAILED_PASS_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(60);
const MATCHING_PANICKED: &str = "matching worker panicked";

/// 다시 내도 풀리지 않는 패스 오류: panic(코드 결함)과 DB 손상·다른 제품의 DB. 이때만 실행기를
/// 실패로 둔다. 그 밖의 오류는 매칭 한 패스의 실패일 뿐 인덱싱까지 멈출 이유가 아니다.
fn is_fatal_matching_error(err: &Error) -> bool {
    match err {
        Error::ForeignDatabase => true,
        Error::Database(message) => {
            message.contains(MATCHING_PANICKED)
                || message.contains("malformed")
                || message.contains("not a database")
        }
        _ => false,
    }
}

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
    /// 포기한 패스를 다시 낼 시각. 새 인덱싱 완료가 없으면 매칭 제출 계기가 없으므로 따로 기억한다.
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
                // 매칭의 병렬 계산(near·whole·partial의 rayon)은 전역 풀이면 성능 모드와 무관하게 모든 코어를 쓴다.
                // 성능 모드 예산 크기의 풀을 두고 그 안에서 실행한다. 크기가 바뀌면 다음 작업에서 다시 만든다.
                let mut pool: Option<(usize, rayon::ThreadPool)> = None;
                let mut next = jobs.recv().ok();
                let mut startup = true;
                while let Some(mut job) = next {
                    refresh_matching_pool(&mut pool, job.settings.threads);
                    let result = run_matching_job(
                        &mut *handler,
                        pool.as_ref().map(|(_, p)| p),
                        &mut job,
                        &state,
                        &shutdown,
                    );
                    state.matching_active.store(false, Ordering::Release);
                    let idle = startup && result.is_ok() && job.drained && job.processed == 0;
                    startup = false;
                    if done.send((result, handler.matching_cadence())).is_err() {
                        break;
                    }
                    state.coordinator_wake.notify();
                    next = if idle {
                        wait_with_preload(
                            &jobs,
                            &mut *handler,
                            pool.as_ref().map(|(_, p)| p),
                            &state,
                            &shutdown,
                        )
                    } else {
                        jobs.recv().ok()
                    };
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

    /// 포기한 패스를 다시 낼 때가 됐으면 한 번 true를 돌려주고 표시를 지운다.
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

    /// `take_due_retry`로 꺼낸 재시도를 접수하지 못했을 때(배리어 닫힘) 바로 다시 낼 수 있게 되돌린다.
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

    /// 실행기의 현재 생존·실패 상태와 마지막 오류를 돌려준다.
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
                // 재시도 상한 뒤 포기한 패스. 실패로 올리지 않고 잠시 뒤 다시 낸다.
                if let Err(Error::Busy(_)) = result {
                    self.retry_at = Some(std::time::Instant::now() + GAVE_UP_RETRY_DELAY);
                    return Ok(());
                }
                // 작업 오류(디스크 가득 참·I/O 등)는 실행 루프와 엔진을 멈추지 않고 잠시 뒤 다시 낸다.
                if let Err(ref err) = result
                    && !is_fatal_matching_error(err)
                {
                    tracing::warn!(error = %err, "matching pass failed; retrying later");
                    self.retry_at = Some(std::time::Instant::now() + FAILED_PASS_RETRY_DELAY);
                    self.control.matching_active.store(false, Ordering::Release);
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

fn wait_with_preload(
    jobs: &mpsc::Receiver<Job>,
    handler: &mut (dyn TaskHandler + Send),
    pool: Option<&rayon::ThreadPool>,
    control: &ThrottleControl,
    shutdown: &ShutdownToken,
) -> Option<Job> {
    match jobs.recv_timeout(std::time::Duration::from_millis(750)) {
        Ok(job) => return Some(job),
        Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        Err(mpsc::RecvTimeoutError::Timeout) => {}
    }
    let start = std::time::Instant::now();
    let mut pages = 0;
    // Not gated on the run state: always-on servers and a user who presses Start right away must
    // warm too. The handler stops at its own gate (foreground queue drained, regroup queue empty),
    // and a submitted job is taken between pages.
    while !shutdown.is_triggered() {
        match jobs.try_recv() {
            Ok(job) => return Some(job),
            Err(mpsc::TryRecvError::Disconnected) => return None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        let Some(_lease) = control.work_barrier.enter() else {
            break;
        };
        let Some(pool) = pool else {
            break;
        };
        match pool.install(|| handler.preload_partial_page()) {
            Ok(true) => pages += 1,
            Ok(false) => break,
            Err(error) => {
                tracing::warn!(%error, "partial preload stopped");
                break;
            }
        }
    }
    if pages > 0 {
        tracing::info!(
            pages,
            elapsed_ms = start.elapsed().as_millis(),
            "partial preload finished"
        );
    }
    jobs.recv().ok()
}

/// 매칭 한 작업을 실행하고 세대 충돌·DB 잠금 경합을 유한 횟수까지 재시도한다.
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
        .unwrap_or_else(|_| Err(Error::Database(MATCHING_PANICKED.into())));
        if let Err(Error::Busy(reason)) = &result {
            generation_conflicts += u32::from(matches!(reason, BusyKind::MatchingSnapshotChanged));
            if shutdown.is_triggered() {
                break Ok(());
            }
            // 일시정지 중에는 재시도를 멈추되 Busy를 그대로 돌려 `collect`가 재시도 시각을 남기게 한다.
            if !state.indexing_enabled() {
                break result;
            }
            // 세대가 바뀐 계산은 버리고 최신 입력으로 재시도한다.
            job.processed = 0;
            job.foreground_drained = true;
            retries += 1;
            // DB 잠금 경합은 배타 모드로 풀리지 않는다(외부 writer일 수 있다). 물러났다 재시도한다.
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
                // 계속 충돌하면 인덱싱 반영을 잠시 막고 한 번에 끝낸다. 무한 재시도를 막는다.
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
    // 인덱싱 커밋과 세대가 충돌해 다시 계산한 횟수. 지속 유입 환경의 매칭 완료 지연 측정용.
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

/// 매칭 rayon 풀을 성능 모드 스레드 수에 맞춘다. 만들지 못하면 전역 풀로 돌린다(None).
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
    fn preload_yields_to_submitted_change_and_shutdown_between_pages() {
        struct Probe(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl TaskHandler for Probe {
            fn handle(&mut self, _: &dupesift_db::repo::Task) -> Result<()> {
                Ok(())
            }
            fn preload_partial_page(&mut self) -> Result<bool> {
                self.0.send(()).unwrap();
                self.1.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(true)
            }
        }
        for cancel in [false, true] {
            let (tx, started) = mpsc::channel();
            let (resume, rx) = mpsc::channel();
            let control = Arc::new(ThrottleControl::default());
            control.set_indexing_enabled(false);
            let stop = ShutdownToken::new();
            let mut executor =
                MatchingExecutor::spawn(Box::new(Probe(tx, rx)), control.clone(), stop.clone())
                    .unwrap();
            executor
                .submit(0, true, control.matching_settings())
                .unwrap();
            run_until_idle(&mut executor, Duration::from_secs(5));
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(!control.is_matching_active());
            if cancel {
                stop.trigger();
            } else {
                executor
                    .submit(1, true, control.matching_settings())
                    .unwrap();
            }
            resume.send(()).unwrap();
            run_until_idle(&mut executor, Duration::from_secs(5));
            drop(executor);
            assert!(started.try_recv().is_err());
        }
    }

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
    /// 인덱싱 커밋이 계속 들어오는 상황: 배타 모드가 아니면 매번 세대 충돌로 실패한다.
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

    /// 매칭 계산이 실행되는 rayon 풀의 스레드 수를 기록한다.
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

    /// 항상 같은 Busy를 돌려주는 매처(배타 모드여도 풀리지 않는 경합).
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

    /// 처음 패스만 주어진 오류로 끝나는 매처.
    struct FailFirstPassMatcher {
        error: std::sync::Mutex<Option<Error>>,
        attempts: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl TaskHandler for FailFirstPassMatcher {
        fn handle(&mut self, _: &dupesift_db::repo::Task) -> Result<()> {
            unreachable!()
        }
        fn after_burst_chunk(&mut self, _: usize, _: bool) -> Result<()> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            self.error.lock().unwrap().take().map_or(Ok(()), Err)
        }
    }

    fn spawn_failing_first(
        error: Error,
    ) -> (MatchingExecutor, Arc<std::sync::atomic::AtomicUsize>) {
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let matcher = MatchingExecutor::spawn(
            Box::new(FailFirstPassMatcher {
                error: std::sync::Mutex::new(Some(error)),
                attempts: Arc::clone(&attempts),
            }),
            Arc::new(ThrottleControl::default()),
            ShutdownToken::new(),
        )
        .unwrap();
        (matcher, attempts)
    }

    /// 매칭 패스의 일반 오류(예: 디스크 가득 참)가 실행기를 영구 실패로 만들어 실행 루프와 엔진까지
    /// 멈추던 문제. 실패로 두지 않고 재시도 시각을 남겨 다음 패스로 이어간다.
    #[test]
    fn a_failed_pass_is_retried_instead_of_failing_the_executor() {
        let (mut matcher, attempts) =
            spawn_failing_first(Error::Database("database or disk is full".into()));
        let settings = crate::ThrottleControl::default().matching_settings();
        matcher.submit(1, false, settings).unwrap();
        run_until_idle(&mut matcher, Duration::from_secs(10));
        assert!(!matcher.status().is_failed());
        assert!(
            matcher.retry_at.is_some(),
            "the failed pass is retried later"
        );

        matcher.retry_at = Some(std::time::Instant::now());
        assert!(matcher.take_due_retry());
        matcher.submit(1, false, settings).unwrap();
        run_until_idle(&mut matcher, Duration::from_secs(10));
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert!(!matcher.status().is_failed());
        assert!(matcher.retry_at.is_none());
    }

    #[test]
    fn a_corrupt_database_still_fails_the_executor() {
        let (mut matcher, _) =
            spawn_failing_first(Error::Database("database disk image is malformed".into()));
        matcher
            .submit(
                1,
                false,
                crate::ThrottleControl::default().matching_settings(),
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while matcher.is_busy() {
            let _ = matcher.collect();
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matcher.status().is_failed());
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

        // Hang guard only: cold-PDB backtrace symbolization of the panic can exceed 5 s on Windows.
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
        // Let worker enter shutdown.wait_timeout(250ms).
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
