//! 폴더별 탐색 상태를 보존하여 추가·재개 때 완료된 루트를 다시 읽지 않는다.
use crate::{
    ExecutorState, ExecutorStatus, ShutdownToken, SubmitResult, watcher::enqueue_scan_until,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Pending,
    Active,
    Complete,
    Failed,
}
struct Root {
    path: PathBuf,
    rules: Vec<String>,
    cancel: Arc<AtomicBool>,
    phase: Phase,
    force: bool,
    restart: bool,
    reconcile: bool,
    completion: Option<Arc<AtomicU8>>,
    sink: Option<Arc<crate::EventSink>>,
}
/// Roots match by `NormalizedPath::compare_key`, the same key `initial_completions` uses.
fn same_root(a: &std::path::Path, b: &std::path::Path) -> bool {
    dupesift_core::NormalizedPath::new(a).compare_key()
        == dupesift_core::NormalizedPath::new(b).compare_key()
}

impl Root {
    fn retry(&mut self) {
        self.sink = None;
        if let Some(completion) = self.completion.take() {
            completion.store(2, Ordering::Release);
        }
        self.cancel.store(true, Ordering::Release);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.phase = Phase::Pending;
    }
}
struct Queue {
    roots: Vec<Root>,
    paused: bool,
    initial_completions: std::collections::BTreeMap<String, (Vec<String>, Arc<AtomicU8>)>,
    state: ExecutorState,
    last_error: Option<String>,
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            paused: false,
            initial_completions: std::collections::BTreeMap::new(),
            state: ExecutorState::Ready,
            last_error: None,
        }
    }
}

struct WorkerGuard {
    queue: Arc<Mutex<Queue>>,
    shutdown: ShutdownToken,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if self.shutdown.is_triggered() {
            queue.state = ExecutorState::Stopping;
        } else if queue.state != ExecutorState::Failed {
            queue.state = ExecutorState::Failed;
            if queue.last_error.is_none() {
                queue.last_error = Some("scan worker thread terminated unexpectedly".into());
            }
        }
    }
}
#[derive(Default)]
struct ScanProgress {
    active_jobs: AtomicUsize,
    discovered: AtomicU64,
    pass: Arc<crate::scan_pass::ScanPass>,
}

#[derive(Clone)]
pub struct ScanExecutor {
    pub(crate) work_barrier: Arc<crate::work_barrier::WorkBarrier>,
    wake_tx: SyncSender<()>,
    queue: Arc<Mutex<Queue>>,
    progress: Arc<ScanProgress>,
    /// 실행기가 DB를 열지 못하는 동안 true. 실행기는 끝나지 않고 다시 연다.
    db_unavailable: Arc<AtomicBool>,
    /// 종료 때 진행 중인 탐색·큐 기록 트랜잭션이 끝나기를 기다리려고 보관한다([`Self::join`]).
    thread: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
}

impl std::fmt::Debug for ScanExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanExecutor").finish_non_exhaustive()
    }
}

/// DB 열기 재시도 간격 상한. 짧게 나눠 기다리며 종료 요청을 확인한다.
const DB_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(30);

impl ScanExecutor {
    #[must_use]
    /// `pass`는 인덱싱 실행기(`DaemonConfig::scan_pass`)와 같은 값을 넘긴다.
    pub fn spawn(
        db_path: PathBuf,
        task_kind: String,
        shutdown: ShutdownToken,
        pass: Arc<crate::scan_pass::ScanPass>,
    ) -> Self {
        let (wake_tx, wake_rx) = mpsc::sync_channel(1);
        let work_barrier = Arc::new(crate::work_barrier::WorkBarrier::default());
        let queue = Arc::new(Mutex::new(Queue::default()));
        let progress = Arc::new(ScanProgress {
            pass,
            ..ScanProgress::default()
        });
        let db_unavailable = Arc::new(AtomicBool::new(false));
        let (jobs, counters, barrier, unavailable) = (
            Arc::clone(&queue),
            Arc::clone(&progress),
            Arc::clone(&work_barrier),
            Arc::clone(&db_unavailable),
        );
        let thread = std::thread::Builder::new()
            .name("dupesift-scan".into())
            .spawn(move || {
                let _guard = WorkerGuard {
                    queue: Arc::clone(&jobs),
                    shutdown: shutdown.clone(),
                };
                let Some(db) = Self::open_db_with_retry(&db_path, &shutdown, &unavailable, &jobs)
                else {
                    return;
                };
                Self::run_worker(
                    db, &task_kind, &shutdown, &wake_rx, &jobs, &counters, &barrier,
                );
            })
            .expect("spawn dupesift-scan executor thread");
        Self {
            work_barrier,
            wake_tx,
            queue,
            progress,
            db_unavailable,
            thread: Arc::new(Mutex::new(Some(thread))),
        }
    }

    /// 종료 신호 뒤 실행기 스레드가 끝날 때까지 기다린다(진행 중인 큐 기록 트랜잭션 포함).
    /// 쉬고 있는 실행기는 깨워 종료 신호를 보게 한다. 종료 신호 전에 부르면 돌아오지 않는다.
    /// 복제본 중 처음 부른 쪽만 기다리고 이후 호출은 바로 돌아온다.
    pub fn join(&self) {
        let _ = self.wake_tx.try_send(());
        let thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread
            && thread.join().is_err()
        {
            tracing::warn!("scan executor thread panicked");
        }
    }

    /// 스캔 전용 DB 연결을 연다. 실패해도 실행기를 끝내지 않고 간격을 늘리며 다시 시도한다.
    /// 끝내 버리면 이후 추가·재스캔 요청이 아무 일도 하지 않으면서 성공처럼 보인다.
    fn open_db_with_retry(
        db_path: &std::path::Path,
        shutdown: &ShutdownToken,
        unavailable: &AtomicBool,
        jobs: &Mutex<Queue>,
    ) -> Option<dupesift_db::Database> {
        let mut delay = std::time::Duration::from_secs(1);
        loop {
            match dupesift_db::open_runtime(db_path, dupesift_db::ConnectionRole::Index) {
                Ok(db) => {
                    unavailable.store(false, Ordering::Release);
                    let mut q = jobs.lock().unwrap_or_else(PoisonError::into_inner);
                    if q.state != ExecutorState::Stopping {
                        q.state = ExecutorState::Ready;
                    }
                    return Some(db);
                }
                Err(error) => {
                    unavailable.store(true, Ordering::Release);
                    let mut q = jobs.lock().unwrap_or_else(PoisonError::into_inner);
                    q.last_error = Some(format!("scan database unavailable: {error}"));
                    tracing::warn!(%error, retry_in_secs = delay.as_secs(), "scan executor database unavailable");
                }
            }
            shutdown.wait_timeout(delay);
            if shutdown.is_triggered() {
                return None;
            }
            delay = (delay * 2).min(DB_RETRY_MAX);
        }
    }

    /// 실행기의 현재 생존·실패 상태와 마지막 오류를 돌려준다.
    #[must_use]
    pub fn status(&self) -> ExecutorStatus {
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if self.db_unavailable.load(Ordering::Acquire) {
            return ExecutorStatus::failed(
                queue
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "scan database unavailable".into()),
            );
        }
        if queue.state == ExecutorState::Failed {
            return ExecutorStatus::failed(
                queue
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "scan executor failed".into()),
            );
        }
        if queue.state == ExecutorState::Stopping {
            return ExecutorStatus::stopping();
        }
        ExecutorStatus::ready()
    }

    /// 실행기가 스캔 DB를 쓸 수 있는지. 쓸 수 없으면 재스캔 요청을 접수하지 않는다.
    #[must_use]
    pub fn is_available(&self) -> bool {
        !self.db_unavailable.load(Ordering::Acquire) && !self.status().is_failed()
    }

    #[allow(clippy::too_many_lines)]
    fn run_worker(
        mut db: dupesift_db::Database,
        task_kind: &str,
        shutdown: &ShutdownToken,
        wake_rx: &mpsc::Receiver<()>,
        jobs: &Mutex<Queue>,
        counters: &ScanProgress,
        barrier: &Arc<crate::work_barrier::WorkBarrier>,
    ) {
        while wake_rx.recv().is_ok() {
            loop {
                if shutdown.is_triggered() {
                    return;
                }
                let Some(_work) = barrier.enter() else {
                    break;
                };
                let job = {
                    let mut queue = jobs.lock().unwrap_or_else(PoisonError::into_inner);
                    if queue.paused {
                        None
                    } else {
                        queue
                            .roots
                            .iter_mut()
                            .find(|root| root.phase == Phase::Pending)
                            .map(|root| {
                                // is_scanning은 잠금 안에서 phase와 active_jobs를 함께 본다. 둘을 같은
                                // 잠금 안에서 바꿔야 Pending → Active 사이에 "스캔 없음"으로 보이지 않는다.
                                root.phase = Phase::Active;
                                counters.active_jobs.fetch_add(1, Ordering::Relaxed);
                                (
                                    root.path.clone(),
                                    root.rules.clone(),
                                    Arc::clone(&root.cancel),
                                    root.force,
                                    std::mem::take(&mut root.restart),
                                    root.reconcile,
                                    root.completion.clone(),
                                    root.sink.clone(),
                                )
                            })
                    }
                };
                let Some((path, rules, cancel, force, restart, reconcile, completion, sink)) = job
                else {
                    break;
                };
                counters.discovered.store(0, Ordering::Relaxed);
                counters.pass.walk_started(crate::unix_now());
                let result = (|| {
                    if restart {
                        dupesift_db::repo::ScanCheckpointRepo::new(db.conn())
                            .restart(dupesift_core::NormalizedPath::new(&path).as_str())?;
                    }
                    let count = if let Some(sink) = &sink {
                        crate::watcher::enqueue_recovery_until(
                            &mut db,
                            std::slice::from_ref(&path),
                            task_kind,
                            crate::unix_now(),
                            &rules,
                            &|| shutdown.is_triggered() || cancel.load(Ordering::Acquire),
                            &counters.discovered,
                            sink,
                        )?
                    } else {
                        enqueue_scan_until(
                            &mut db,
                            std::slice::from_ref(&path),
                            task_kind,
                            crate::unix_now(),
                            &rules,
                            &|| shutdown.is_triggered() || cancel.load(Ordering::Acquire),
                            &counters.discovered,
                            force,
                            &|| shutdown.wake_coordinator(),
                        )?
                    };
                    if reconcile && !shutdown.is_triggered() && !cancel.load(Ordering::Acquire) {
                        let removes = crate::bridge::reconcile_deleted_under_root(
                            &db,
                            &dupesift_core::NormalizedPath::new(&path),
                            &std::collections::HashSet::new(),
                        )?;
                        crate::watcher::enqueue_changes(
                            &mut db,
                            &removes,
                            task_kind,
                            0,
                            crate::unix_now(),
                        )?;
                        shutdown.wake_coordinator();
                    }
                    Ok::<_, dupesift_core::Error>(count)
                })();
                let mut queue = jobs.lock().unwrap_or_else(PoisonError::into_inner);
                counters.active_jobs.fetch_sub(1, Ordering::Relaxed);
                if let Some(completion) = completion {
                    completion.store(
                        if result.is_ok()
                            && !cancel.load(Ordering::Acquire)
                            && !shutdown.is_triggered()
                        {
                            1
                        } else {
                            2
                        },
                        Ordering::Release,
                    );
                }
                if let Some(root) = queue
                    .roots
                    .iter_mut()
                    .find(|root| Arc::ptr_eq(&root.cancel, &cancel))
                {
                    root.phase = if result.is_ok() {
                        Phase::Complete
                    } else {
                        Phase::Failed
                    };
                }
                if let Err(ref error) = result {
                    queue.last_error = Some(error.to_string());
                }
                let more_walks =
                    !queue.paused && queue.roots.iter().any(|r| r.phase == Phase::Pending);
                // 폴더를 제거해 멈춘 걷기는 사용자가 원한 결과라 중단으로 치지 않는다.
                let removed = !queue.roots.iter().any(|r| same_root(&r.path, &path));
                let end = crate::scan_pass::WalkEnd::of(
                    result.is_ok(),
                    (shutdown.is_triggered() || cancel.load(Ordering::Acquire)) && !removed,
                );
                drop(queue);
                counters
                    .pass
                    .walk_finished(crate::unix_now(), end, more_walks);
                // 걷기 종료로 회차 마감이 가능해졌으니 조정기를 바로 깨운다(유휴 대기는 길다).
                shutdown.wake_coordinator();
                if let Err(error) = result {
                    tracing::warn!(%error, "background folder scan failed");
                }
            }
        }
    }

    fn wake(&self) {
        match self.wake_tx.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) => {}
            Err(TrySendError::Disconnected(())) => {
                let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
                queue.state = ExecutorState::Failed;
                if queue.last_error.is_none() {
                    queue.last_error = Some("scan worker thread disconnected".into());
                }
                tracing::warn!("scan executor unavailable");
            }
        }
    }

    /// 루트를 병합한다. 같은 규칙으로 완료된 루트와 진행 중인 탐색은 보존한다.
    // 기존 공개 호출자의 소유권 전달 계약을 유지한다.
    #[allow(clippy::needless_pass_by_value)]
    pub fn submit(&self, roots: Vec<PathBuf>, rules: Vec<String>) -> SubmitResult<()> {
        let status = self.status();
        if status.is_failed() {
            return SubmitResult::Failed(
                status
                    .last_error
                    .unwrap_or_else(|| "scan executor failed".into()),
            );
        }
        if status.is_stopping() {
            return SubmitResult::Stopping;
        }
        let Some(_work) = self.work_barrier.enter() else {
            return SubmitResult::Stopping;
        };
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        for path in roots {
            let key = dupesift_core::NormalizedPath::new(&path).compare_key();
            if let Some(root) = queue
                .roots
                .iter_mut()
                .find(|root| same_root(&root.path, &path))
            {
                if root.rules != rules {
                    root.rules.clone_from(&rules);
                    root.retry();
                    let completion = Arc::new(AtomicU8::new(0));
                    root.completion = Some(Arc::clone(&completion));
                    queue
                        .initial_completions
                        .insert(key, (rules.clone(), completion));
                }
            } else {
                let completion = Arc::new(AtomicU8::new(0));
                queue
                    .initial_completions
                    .insert(key, (rules.clone(), Arc::clone(&completion)));
                queue.roots.push(Root {
                    path,
                    rules: rules.clone(),
                    cancel: Arc::new(AtomicBool::new(false)),
                    phase: Phase::Pending,
                    force: false,
                    restart: false,
                    reconcile: false,
                    completion: Some(completion),
                    sink: None,
                });
            }
        }
        drop(queue);
        self.wake();
        SubmitResult::Accepted(())
    }

    pub(crate) fn take_initial_completion(
        &self,
        compare_key: &str,
        rules: &[String],
    ) -> Option<Arc<AtomicU8>> {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if queue
            .initial_completions
            .get(compare_key)
            .is_some_and(|(stored_rules, _)| stored_rules == rules)
        {
            queue
                .initial_completions
                .remove(compare_key)
                .map(|(_, c)| c)
        } else {
            None
        }
    }

    #[must_use]
    pub fn rescan(&self, path: PathBuf, rules: Vec<String>, force: bool) -> SubmitResult<()> {
        self.rescan_with_completion(path, rules, force, None, None)
    }

    pub(crate) fn recover(
        &self,
        path: PathBuf,
        rules: Vec<String>,
        sink: Option<Arc<crate::EventSink>>,
    ) -> Arc<AtomicU8> {
        let completion = Arc::new(AtomicU8::new(0));
        let _ =
            self.rescan_with_completion(path, rules, false, Some(Arc::clone(&completion)), sink);
        completion
    }

    pub(crate) fn cancel_recovery(&self, ticket: &Arc<AtomicU8>) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        for root in &mut queue.roots {
            if root
                .completion
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, ticket))
            {
                root.cancel.store(true, Ordering::Release);
                root.phase = Phase::Failed;
                ticket.store(2, Ordering::Release);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn recovery_is_active(&self) -> bool {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .roots
            .iter()
            .any(|r| r.phase == Phase::Active && r.completion.is_some())
    }

    fn rescan_with_completion(
        &self,
        path: PathBuf,
        rules: Vec<String>,
        force: bool,
        completion: Option<Arc<AtomicU8>>,
        sink: Option<Arc<crate::EventSink>>,
    ) -> SubmitResult<()> {
        let status = self.status();
        if status.is_failed() {
            if let Some(ticket) = completion {
                ticket.store(2, Ordering::Release);
            }
            return SubmitResult::Failed(
                status
                    .last_error
                    .unwrap_or_else(|| "scan executor failed".into()),
            );
        }
        if status.is_stopping() {
            if let Some(ticket) = completion {
                ticket.store(2, Ordering::Release);
            }
            return SubmitResult::Stopping;
        }
        let Some(_work) = self.work_barrier.enter() else {
            if let Some(completion) = completion {
                completion.store(2, Ordering::Release);
            }
            return SubmitResult::Stopping;
        };
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(ticket) = &completion
            && queue.roots.iter().any(|root| {
                same_root(&root.path, &path) && matches!(root.phase, Phase::Pending | Phase::Active)
            })
        {
            // 유실 보정은 사용자가 접수한 탐색을 취소하거나 force 의미를 덮어쓰지 않는다.
            ticket.store(2, Ordering::Release);
            return SubmitResult::Accepted(());
        }
        if let Some(root) = queue
            .roots
            .iter_mut()
            .find(|root| same_root(&root.path, &path))
        {
            root.retry();
            root.rules = rules;
            root.force = force;
            root.restart = true;
            root.reconcile = true;
            root.completion = completion;
            root.sink = sink;
        } else {
            queue.roots.push(Root {
                path,
                rules,
                cancel: Arc::new(AtomicBool::new(false)),
                phase: Phase::Pending,
                force,
                restart: true,
                reconcile: true,
                completion,
                sink,
            });
        }
        drop(queue);
        self.wake();
        SubmitResult::Accepted(())
    }

    pub fn stop(&self) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue.paused = true;
        for root in &mut queue.roots {
            if root.phase == Phase::Active {
                root.retry();
            }
        }
    }

    pub fn resume(&self) {
        let Some(_work) = self.work_barrier.enter() else {
            return;
        };
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue.paused = false;
        if queue.state == ExecutorState::Stopping {
            queue.state = ExecutorState::Ready;
        }
        for root in &mut queue.roots {
            if root.phase == Phase::Failed {
                root.retry();
            }
        }
        drop(queue);
        self.wake();
    }

    pub fn remove(&self, paths: &[PathBuf]) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        for path in paths {
            let key = dupesift_core::NormalizedPath::new(path).compare_key();
            if let Some((_, ticket)) = queue.initial_completions.remove(&key) {
                ticket.store(2, Ordering::Release);
            }
        }
        queue.roots.retain(|root| {
            if paths.iter().any(|p| same_root(p, &root.path)) {
                if let Some(completion) = &root.completion {
                    completion.store(2, Ordering::Release);
                }
                root.cancel.store(true, Ordering::Release);
                false
            } else {
                true
            }
        });
    }

    pub fn update_rules(&self, rules: &[String]) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let rules_vec = rules.to_vec();
        let mut updated = Vec::new();
        for root in &mut queue.roots {
            if root.rules != rules {
                root.rules.clone_from(&rules_vec);
                root.retry();
                let completion = Arc::new(AtomicU8::new(0));
                root.completion = Some(Arc::clone(&completion));
                updated.push((
                    dupesift_core::NormalizedPath::new(&root.path).compare_key(),
                    (rules_vec.clone(), completion),
                ));
            }
        }
        queue.initial_completions.extend(updated);
        drop(queue);
        self.wake();
    }

    pub(crate) fn clear(&self) {
        self.stop();
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        for (_, ticket) in std::mem::take(&mut queue.initial_completions).into_values() {
            ticket.store(2, Ordering::Release);
        }
        for root in &queue.roots {
            if let Some(completion) = &root.completion {
                completion.store(2, Ordering::Release);
            }
        }
        queue.roots.clear();
        drop(queue);
        self.progress.discovered.store(0, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn is_paused(&self) -> bool {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .paused
    }

    #[must_use]
    pub fn is_scanning(&self) -> bool {
        let status = self.status();
        if !status.is_ready() {
            return false;
        }
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        self.progress.active_jobs.load(Ordering::Relaxed) > 0
            || (!queue.paused && queue.roots.iter().any(|r| r.phase == Phase::Pending))
    }

    #[must_use]
    pub fn scan_pass(&self) -> &crate::scan_pass::ScanPass {
        &self.progress.pass
    }

    #[must_use]
    pub fn discovered(&self) -> u64 {
        self.progress.discovered.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn recovery_does_not_replace_manual_scan() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        let _db = dupesift_db::open_file(&path).unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor = super::ScanExecutor::spawn(
            path,
            "scan".into(),
            shutdown.clone(),
            std::sync::Arc::default(),
        );
        executor.stop();
        let _ = executor.rescan(dir.path().to_path_buf(), vec![], true);
        let ticket = executor.recover(dir.path().to_path_buf(), vec![], None);
        assert_eq!(ticket.load(super::Ordering::Acquire), 2);
        assert!(executor.queue.lock().unwrap().roots[0].force);
        shutdown.trigger();
    }

    #[cfg(windows)]
    #[test]
    fn roots_match_by_compare_key_not_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        let _db = dupesift_db::open_file(&path).unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor = super::ScanExecutor::spawn(
            path,
            "scan".into(),
            shutdown.clone(),
            std::sync::Arc::default(),
        );
        executor.stop();
        let root = dir.path().join("Library");
        let _ = executor.rescan(root.clone(), vec![], true);
        let other_case = std::path::PathBuf::from(root.to_string_lossy().to_uppercase());
        let ticket = executor.recover(other_case.clone(), vec![], None);
        assert_eq!(ticket.load(super::Ordering::Acquire), 2);
        assert_eq!(executor.queue.lock().unwrap().roots.len(), 1);
        executor.remove(&[other_case]);
        assert!(executor.queue.lock().unwrap().roots.is_empty());
        shutdown.trigger();
    }

    /// 서버 종료가 기다릴 수 있도록 실행기 스레드를 join한다. 예전에는 핸들을 버려, 진행 중인 탐색·큐
    /// 기록을 기다리지 않고 프로세스가 끝날 수 있었다.
    #[test]
    fn join_waits_for_the_worker_after_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.db");
        let _db = dupesift_db::open_file(&path).unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor = super::ScanExecutor::spawn(
            path,
            "scan".into(),
            shutdown.clone(),
            std::sync::Arc::default(),
        );
        let clone = executor.clone();
        shutdown.trigger();
        executor.join();
        // WorkerGuard marks Stopping when the worker exits after a shutdown.
        assert!(executor.status().is_stopping());
        clone.join();
    }

    #[test]
    fn unopenable_database_keeps_the_executor_alive_and_reports_unavailable() {
        // 디렉터리는 SQLite 파일로 열 수 없다.
        let dir = tempfile::tempdir().unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor = super::ScanExecutor::spawn(
            dir.path().to_path_buf(),
            "scan".into(),
            shutdown.clone(),
            std::sync::Arc::default(),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while executor.is_available() {
            assert!(
                std::time::Instant::now() < deadline,
                "열기 실패를 알려야 한다"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        shutdown.trigger();
    }

    use super::*;

    #[test]
    fn completed_root_can_rescan_after_pause_and_resume() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("library");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("one.mp4"), b"one").unwrap();
        let db_path = tmp.path().join("index.db");
        let db = dupesift_db::open_file(&db_path).unwrap();
        let shutdown = ShutdownToken::new();
        let executor = ScanExecutor::spawn(
            db_path,
            "scan".into(),
            shutdown.clone(),
            std::sync::Arc::default(),
        );
        let wait = || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while executor.is_scanning() {
                assert!(std::time::Instant::now() < deadline, "scan timeout");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        executor.submit(vec![root.clone()], vec![]);
        wait();
        executor.stop();
        std::fs::write(root.join("two.mp4"), b"two").unwrap();
        let _ = executor.rescan(root.clone(), vec![], true);
        assert!(!executor.is_scanning());
        executor.resume();
        wait();
        let stats = dupesift_db::repo::ScanStateRepo::new(db.conn())
            .get(&dupesift_core::NormalizedPath::new(&root))
            .unwrap()
            .unwrap();
        assert_eq!(stats.files_seen, 2);
        let tasks = dupesift_db::repo::TaskQueueRepo::new(db.conn())
            .list_by_state(dupesift_db::repo::TaskState::Pending)
            .unwrap();
        assert_eq!(tasks.len(), 2);
        for task in tasks {
            let change =
                crate::watcher::ChangeTask::from_payload(task.payload.as_ref().unwrap()).unwrap();
            assert_eq!(change.change, crate::watcher::ChangeKind::ForceUpsert);
        }
        shutdown.trigger();
        drop(executor);
    }

    #[test]
    fn additions_and_resume_preserve_completed_roots_and_retry_interrupted_root() {
        let (wake_tx, _rx) = mpsc::sync_channel(1);
        let executor = ScanExecutor {
            work_barrier: Arc::default(),
            wake_tx,
            queue: Arc::default(),
            progress: Arc::default(),
            db_unavailable: Arc::default(),
            thread: Arc::default(),
        };
        executor.submit(vec!["done".into(), "active".into()], vec![]);
        let token = {
            let mut queue = executor.queue.lock().unwrap();
            queue.roots[0].phase = Phase::Complete;
            queue.roots[1].phase = Phase::Active;
            Arc::clone(&queue.roots[1].cancel)
        };
        executor.submit(vec!["new".into()], vec![]);
        assert!(!token.load(Ordering::Acquire));
        executor.stop();
        assert!(token.load(Ordering::Acquire));
        executor.resume();
        {
            let queue = executor.queue.lock().unwrap();
            assert!(queue.roots[0].phase == Phase::Complete);
            assert!(queue.roots[1].phase == Phase::Pending);
            assert!(queue.roots[2].phase == Phase::Pending);
            assert!(!queue.paused);
        }
        executor.remove(&["active".into()]);
        executor.update_rules(&["*.tmp".into()]);
        let queue = executor.queue.lock().unwrap();
        assert_eq!(queue.roots.len(), 2);
        assert!(
            queue
                .roots
                .iter()
                .all(|root| root.phase == Phase::Pending && root.rules == ["*.tmp"])
        );
    }

    #[test]
    fn failed_scan_executor_reports_failed_status_and_not_scanning() {
        let dir = tempfile::tempdir().unwrap();
        let shutdown = crate::ShutdownToken::new();
        let executor = super::ScanExecutor::spawn(
            dir.path().to_path_buf(),
            "scan".into(),
            shutdown.clone(),
            std::sync::Arc::default(),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !executor.status().is_failed() {
            assert!(
                std::time::Instant::now() < deadline,
                "failed 상태로 전이되어야 한다"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let st = executor.status();
        assert_eq!(st.state, crate::ExecutorState::Failed);
        assert!(st.last_error.is_some(), "last_error가 보고되어야 한다");
        assert!(
            st.last_error
                .as_ref()
                .unwrap()
                .contains("scan database unavailable"),
            "원인 메시지가 포함되어야 한다: {:?}",
            st.last_error
        );
        assert!(!executor.is_scanning());
        let submit_res = executor.submit(vec![dir.path().to_path_buf()], vec![]);
        assert!(submit_res.is_failed());

        shutdown.trigger();
    }
}
