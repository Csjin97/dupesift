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

    db_unavailable: Arc<AtomicBool>,

    thread: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
}

impl std::fmt::Debug for ScanExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanExecutor").finish_non_exhaustive()
    }
}

const DB_RETRY_MAX: std::time::Duration = std::time::Duration::from_secs(30);

impl ScanExecutor {
    #[must_use]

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

                let removed = !queue.roots.iter().any(|r| same_root(&r.path, &path));
                let end = crate::scan_pass::WalkEnd::of(
                    result.is_ok(),
                    (shutdown.is_triggered() || cancel.load(Ordering::Acquire)) && !removed,
                );
                drop(queue);
                counters
                    .pass
                    .walk_finished(crate::unix_now(), end, more_walks);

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

        assert!(executor.status().is_stopping());
        clone.join();
    }

    #[test]
    fn unopenable_database_keeps_the_executor_alive_and_reports_unavailable() {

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
