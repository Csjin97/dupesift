//! 파일 단계 사이의 대기는 실행 스레드가 아닌 제한된 준비 큐가 소유한다.
use std::collections::VecDeque;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use dupesift_core::{Error, Result};
use dupesift_db::repo::{ReadyTaskCursor, Task, TaskQueueRepo};

use crate::indexing::{AnalyzedIndex, FlightKey, FlightSet, IndexingWorker, PreparedIndex};
use crate::{
    ChangeKind, ChangeTask, ExecutorState, ExecutorStatus, ParallelWorkerConfig, ThrottleControl,
};

enum Stage {
    Read(ChangeTask),
    Decode(Box<PreparedIndex>),
    Other(ChangeTask),
    Invalid(String),
}

struct Job {
    task: Task,
    stage: Stage,
    config: ParallelWorkerConfig,
}

struct Event {
    slot: usize,
    task: Task,
    /// 디코드 직렬화 키(크기, 빠른 해시). 충돌 규칙은 `indexing::flight_conflicts`다.
    hash: Option<FlightKey>,
    result: Result<StageResult>,
    completed_at: std::time::Instant,
}

enum StageResult {
    Prepared(Box<PreparedIndex>),
    Analyzed(Box<AnalyzedIndex>),
    Done,
}

struct Slot {
    sender: mpsc::SyncSender<Job>,
    thread: JoinHandle<()>,
    busy: bool,
    reusable_at: std::time::Instant,
}

type StoreJob = (
    Task,
    Option<FlightKey>,
    Box<AnalyzedIndex>,
    ParallelWorkerConfig,
);

/// 작업은 완료 확인까지 DB의 RUNNING 상태를 유지한다. 메모리 큐는 재시작 때 재계산한다.
pub(crate) struct Pipeline {
    slots: Vec<Slot>,
    events_tx: mpsc::Sender<Event>,
    events: mpsc::Receiver<Event>,
    ready: VecDeque<(Task, PreparedIndex)>,
    decoding: FlightSet,
    cursor: ReadyTaskCursor,
    selector: IndexingWorker,
    control: Arc<ThrottleControl>,
    outstanding: usize,
    claims: usize,
    buffered: Option<Event>,
    cooldown: std::time::Duration,
    writer: Option<mpsc::Sender<StoreJob>>,
    writer_thread: Option<JoinHandle<()>>,
    config: ParallelWorkerConfig,
    state: ExecutorState,
    last_error: Option<String>,
}

pub(crate) fn make_worker(
    config: &ParallelWorkerConfig,
    control: Arc<ThrottleControl>,
    role: dupesift_db::ConnectionRole,
) -> Result<IndexingWorker> {
    let mut worker = IndexingWorker::new(
        dupesift_db::open_runtime(&config.db_path, role)?,
        config.bins.clone(),
        config.budget,
        config.fallback_budget,
        config.task_kind.clone(),
        config.now,
        Arc::clone(&config.single_flight),
    );
    worker.set_decode_concurrency(Arc::clone(&config.decode_concurrency));
    worker.set_partial_gate(Arc::clone(&config.partial_gate));
    worker.set_base_decode_gate(Arc::clone(&config.base_decode_gate));
    worker.set_seq_read_gate(Arc::clone(&config.seq_read_gate));
    worker.set_volume_read_gates(Arc::clone(&config.volume_read_gates));
    worker.set_cancel_source(control);
    worker.set_index_thumbnails(config.thumbnails.clone());
    worker.set_learned_pool(Arc::clone(&config.learned_pool));
    worker.apply_config(config);
    Ok(worker)
}

impl Pipeline {
    pub(crate) fn new(
        config: &ParallelWorkerConfig,
        control: Arc<ThrottleControl>,
    ) -> Result<Self> {
        let (events_tx, events) = mpsc::channel();
        let (writer, commits) = mpsc::channel::<StoreJob>();
        let mut store = make_worker(
            config,
            Arc::clone(&control),
            dupesift_db::ConnectionRole::Index,
        )?;
        let completed = events_tx.clone();
        let writer_wake = Arc::clone(&control.coordinator_wake);
        let writer_thread = std::thread::Builder::new()
            .name("index-store".into())
            .spawn(move || {
                while let Ok(first) = commits.recv() {
                    let mut batch = vec![first];
                    batch.extend(commits.try_iter().take(15));
                    store.apply_config(&batch[0].3);
                    let (tasks, analyzed): (Vec<_>, Vec<_>) = batch
                        .into_iter()
                        .map(|(task, hash, analyzed, _)| {
                            let task_id = task.id;
                            ((task, hash), (*analyzed, task_id))
                        })
                        .unzip();
                    let results = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        store.persist_batch(analyzed)
                    }))
                    .unwrap_or_else(|_| {
                        tasks
                            .iter()
                            .map(|_| Err(Error::Unsupported("indexing commit panicked".into())))
                            .collect()
                    });
                    let completed_at = std::time::Instant::now();
                    for ((task, hash), result) in tasks.into_iter().zip(results) {
                        if completed
                            .send(Event {
                                slot: usize::MAX,
                                task,
                                hash,
                                result: result.map(|()| StageResult::Done),
                                completed_at,
                            })
                            .is_err()
                        {
                            return;
                        }
                        writer_wake.notify();
                    }
                }
            })
            .map_err(Error::Io)?;
        Ok(Self {
            slots: Vec::new(),
            events_tx,
            events,
            ready: VecDeque::new(),
            decoding: FlightSet::default(),
            cursor: ReadyTaskCursor::default(),
            selector: make_worker(
                config,
                Arc::clone(&control),
                dupesift_db::ConnectionRole::Index,
            )?,
            control,
            outstanding: 0,
            claims: 0,
            buffered: None,
            cooldown: std::time::Duration::ZERO,
            writer: Some(writer),
            writer_thread: Some(writer_thread),
            config: config.clone(),
            state: ExecutorState::Ready,
            last_error: None,
        })
    }

    /// 파이프라인 실행기의 현재 생존·실패 상태와 마지막 오류를 돌려준다.
    pub(crate) fn status(&self) -> ExecutorStatus {
        if self.state == ExecutorState::Failed {
            return ExecutorStatus::failed(
                self.last_error
                    .clone()
                    .unwrap_or_else(|| "pipeline worker failed".into()),
            );
        }
        if self
            .writer_thread
            .as_ref()
            .is_some_and(JoinHandle::is_finished)
        {
            return ExecutorStatus::failed(
                self.last_error
                    .clone()
                    .unwrap_or_else(|| "index store writer thread terminated unexpectedly".into()),
            );
        }
        if self.slots.iter().any(|s| s.thread.is_finished()) {
            return ExecutorStatus::failed(
                self.last_error.clone().unwrap_or_else(|| {
                    "pipeline worker slot thread terminated unexpectedly".into()
                }),
            );
        }
        if self.control.work_barrier.is_closing() || !self.control.indexing_enabled() {
            return ExecutorStatus::stopping();
        }
        ExecutorStatus::ready()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.outstanding == 0
    }

    pub(crate) fn set_cooldown(&mut self, cooldown: std::time::Duration) {
        self.cooldown = cooldown;
    }

    pub(crate) fn collect(&mut self) -> Vec<(Task, Result<()>, std::time::Instant)> {
        let mut completed = Vec::new();
        while let Some(event) = self.buffered.take().or_else(|| self.events.try_recv().ok()) {
            if event.slot != usize::MAX {
                self.slots[event.slot].busy = false;
                if !matches!(&event.result, Ok(StageResult::Prepared(_))) {
                    self.slots[event.slot].reusable_at = std::time::Instant::now() + self.cooldown;
                }
            }
            if let Some(hash) = event.hash
                && !matches!(&event.result, Ok(StageResult::Analyzed(_)))
            {
                self.decoding.remove(hash);
            }
            match event.result {
                Ok(StageResult::Prepared(prepared)) => {
                    self.ready.push_back((event.task, *prepared));
                }
                Ok(StageResult::Analyzed(analyzed)) => {
                    if let Err(error) = self.writer.as_ref().expect("live writer").send((
                        event.task,
                        event.hash,
                        analyzed,
                        self.config.clone(),
                    )) {
                        let (task, hash, _, _) = error.0;
                        if let Some(hash) = hash {
                            self.decoding.remove(hash);
                        }
                        self.outstanding -= 1;
                        self.state = ExecutorState::Failed;
                        self.last_error = Some("index writer disconnected".into());
                        completed.push((
                            task,
                            Err(Error::Database("index writer disconnected".into())),
                            std::time::Instant::now(),
                        ));
                    }
                }
                result => {
                    self.outstanding -= 1;
                    completed.push((event.task, result.map(|_| ()), event.completed_at));
                }
            }
        }
        completed
    }

    pub(crate) fn wait(&mut self, timeout: std::time::Duration) {
        if self.buffered.is_none() {
            self.buffered = self.events.try_recv().ok();
            if self.buffered.is_none() {
                self.control.coordinator_wake.wait(timeout);
                self.buffered = self.events.try_recv().ok();
            }
        }
    }

    pub(crate) fn cancel_ready(&mut self) -> Vec<Task> {
        let tasks: Vec<_> = self.ready.drain(..).map(|(task, _)| task).collect();
        self.outstanding -= tasks.len();
        tasks
    }

    pub(crate) fn slot_retry_wait(&self) -> Option<std::time::Duration> {
        let now = std::time::Instant::now();
        self.slots
            .iter()
            .filter(|slot| !slot.busy && slot.reusable_at > now)
            .map(|slot| slot.reusable_at.saturating_duration_since(now))
            .min()
    }

    fn add_slot(&mut self, config: &ParallelWorkerConfig) -> Result<usize> {
        let mut worker = make_worker(
            config,
            Arc::clone(&self.control),
            dupesift_db::ConnectionRole::Index,
        )?;
        let slot = self.slots.len();
        let (sender, receiver) = mpsc::sync_channel::<Job>(1);
        let events = self.events_tx.clone();
        let control = Arc::clone(&self.control);
        let thread = std::thread::Builder::new()
            .name(format!("index-{slot}"))
            .spawn(move || {
                tracing::debug!(
                    stage = "worker_lifecycle",
                    slot,
                    "indexing pipeline worker started"
                );
                while let Ok(job) = receiver.recv() {
                    worker.apply_config(&job.config);
                    let hash = match &job.stage {
                        Stage::Decode(p) => Some(p.flight_key()),
                        _ => None,
                    };
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let path = match &job.stage {
                            Stage::Read(change) => Some(&change.path),
                            Stage::Decode(prepared) => Some(&prepared.path),
                            Stage::Other(change) if change.change != ChangeKind::Remove => {
                                Some(&change.path)
                            }
                            _ => None,
                        };
                        if path.is_some_and(|path| control.is_path_removed(path)) {
                            return Err(Error::Cancelled);
                        }
                        match job.stage {
                            Stage::Read(change) => worker
                                .prepare_index(
                                    &change.path,
                                    change.change == ChangeKind::ForceUpsert,
                                )
                                .map(|prepared| {
                                    prepared.map_or(StageResult::Done, |p| {
                                        StageResult::Prepared(Box::new(p))
                                    })
                                }),
                            Stage::Decode(prepared) => worker
                                .analyze_index(*prepared, job.task.id)
                                .map(|analyzed| {
                                    analyzed.map_or(StageResult::Done, |a| {
                                        StageResult::Analyzed(Box::new(a))
                                    })
                                }),
                            Stage::Other(change) => worker
                                .handle_change(&change, job.task.id)
                                .map(|()| StageResult::Done),
                            Stage::Invalid(message) => Err(Error::Unsupported(message)),
                        }
                    }))
                    .unwrap_or_else(|_| Err(Error::Unsupported("indexing stage panicked".into())));
                    if events
                        .send(Event {
                            slot,
                            task: job.task,
                            hash,
                            result,
                            completed_at: std::time::Instant::now(),
                        })
                        .is_err()
                    {
                        break;
                    }
                    control.coordinator_wake.notify();
                }
            })
            .map_err(Error::Io)?;
        self.slots.push(Slot {
            sender,
            thread,
            busy: false,
            reusable_at: std::time::Instant::now(),
        });
        Ok(slot)
    }

    /// 슬롯이 없는 작업을 실행기에 넣지 않는다. 동일 해시의 후속 파일도 여기서 기다린다.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn dispatch(
        &mut self,
        repo: &TaskQueueRepo<'_>,
        config: &ParallelWorkerConfig,
        budget: usize,
        now: i64,
        claim_new: bool,
    ) -> Result<()> {
        let status = self.status();
        if status.is_failed() {
            return Err(Error::Database(
                status
                    .last_error
                    .unwrap_or_else(|| "pipeline worker failed".into()),
            ));
        }
        if status.is_stopping() {
            return Ok(());
        }
        self.selector.apply_config(config);
        self.config = config.clone();
        while self.slots.iter().filter(|slot| slot.busy).count() < budget {
            let available = self
                .slots
                .iter()
                .position(|slot| !slot.busy && slot.reusable_at <= std::time::Instant::now());
            if available.is_none() && self.slots.len() >= budget {
                break;
            }
            let next = if !config.analysis_requirements.visual()
                || (self.selector.decode_ready()
                    && self.decoding.len() < config.base_decode_gate.snapshot().1)
            {
                self.ready
                    .iter()
                    .position(|(_, p)| !self.decoding.conflicts(p.flight_key()))
            } else {
                None
            };
            if next.is_none() && (!claim_new || self.outstanding >= budget.saturating_mul(2)) {
                break;
            }
            // DB 연결 생성이 경합해도 이미 가져온 작업이나 ready를 잃지 않게 먼저 슬롯을 만든다.
            let slot = match available {
                Some(slot) => slot,
                None => self.add_slot(config)?,
            };
            let job = if let Some(index) = next {
                let (task, prepared) = self
                    .ready
                    .remove(index)
                    .ok_or_else(|| Error::Database("missing prepared task".into()))?;
                self.decoding.insert(prepared.flight_key());
                Job {
                    task,
                    stage: Stage::Decode(Box::new(prepared)),
                    config: config.clone(),
                }
            } else if claim_new && self.outstanding < budget.saturating_mul(2) {
                let partial_open = config.partial_gate.has_capacity();
                let preferred = if partial_open
                    && self.claims.is_multiple_of(crate::indexing::PARTIAL_CADENCE)
                {
                    repo.dequeue_next_at_priority(
                        &config.task_kind,
                        crate::indexing::PARTIAL_PRIORITY,
                        now,
                    )?
                } else {
                    None
                };
                let task = match preferred {
                    Some(task) => Some(task),
                    None => repo.dequeue_next_ready(
                        &config.task_kind,
                        now,
                        (!partial_open).then_some(crate::indexing::PARTIAL_PRIORITY),
                        &mut self.cursor,
                        |task| self.selector.can_start_task(task),
                    )?,
                };
                let Some(task) = task else { break };
                self.claims = self.claims.wrapping_add(1);
                let change = task
                    .payload
                    .as_deref()
                    .ok_or_else(|| Error::Unsupported("missing change payload".into()))
                    .and_then(ChangeTask::from_payload);
                let stage = match change {
                    Ok(change)
                        if matches!(
                            change.change,
                            ChangeKind::Upsert | ChangeKind::ForceUpsert
                        ) =>
                    {
                        Stage::Read(change)
                    }
                    Ok(change) => Stage::Other(change),
                    Err(error) => Stage::Invalid(error.to_string()),
                };
                self.outstanding += 1;
                Job {
                    task,
                    stage,
                    config: config.clone(),
                }
            } else {
                break;
            };
            self.slots[slot]
                .sender
                .send(job)
                .map_err(|_| Error::Database("indexing worker disconnected".into()))?;
            self.slots[slot].busy = true;
        }
        Ok(())
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        // 결과 채널은 비차단이므로 종료 중 완료 통지가 join을 막지 않는다.
        for Slot { sender, thread, .. } in self.slots.drain(..) {
            drop(sender);
            let _ = thread.join();
        }
        self.writer.take();
        if let Some(thread) = self.writer_thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IndexingHandler, TaskHandler};
    use dupesift_core::types::NormalizedPath;
    use dupesift_db::repo::NewTask;
    use dupesift_parser::fallback::FfmpegBinaries;
    use std::time::{Duration, Instant};

    fn setup() -> (
        tempfile::TempDir,
        dupesift_db::Database,
        ParallelWorkerConfig,
        Pipeline,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pipeline.db");
        let db = dupesift_db::open_file(&path).unwrap();
        let handler = IndexingHandler::new(
            dupesift_db::open_file(&path).unwrap(),
            FfmpegBinaries::new("missing-ffmpeg".into(), "missing-ffprobe".into()),
            || 100,
        );
        let config = handler.as_parallel_worker().unwrap();
        let pool = Pipeline::new(&config, Arc::new(ThrottleControl::default())).unwrap();
        (dir, db, config, pool)
    }

    fn enqueue(repo: &TaskQueueRepo<'_>, path: NormalizedPath, change: ChangeKind) -> i64 {
        repo.enqueue(&NewTask {
            kind: "scan".into(),
            priority: 0,
            enqueued_at: 100,
            size_bytes: 0,
            payload: Some(
                ChangeTask {
                    path,
                    change,
                    size_bytes: 0,
                }
                .to_payload()
                .unwrap(),
            ),
        })
        .unwrap()
    }

    fn wait_completion(pool: &mut Pipeline) -> Vec<(Task, Result<()>, Instant)> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let completed = pool.collect();
            if !completed.is_empty() {
                return completed;
            }
            assert!(Instant::now() < deadline, "작업 결과가 도착하지 않음");
            pool.wait(Duration::from_millis(10));
        }
    }

    #[test]
    fn exact_only_pipeline_bypasses_decode_gate_during_matching() {
        let (dir, db, mut config, mut pool) = setup();
        config.analysis_requirements =
            crate::AnalysisRequirements::new(true, false, false).unwrap();
        dupesift_db::repo::AnalysisStateRepo::new(db.conn())
            .apply_requirements(0, true, false, false)
            .unwrap();
        pool.selector.apply_config(&config);
        config.base_decode_gate.set_capacity(1);
        let _held = config.base_decode_gate.try_acquire().unwrap();
        pool.control
            .matching_active
            .store(true, std::sync::atomic::Ordering::Release);
        let path = NormalizedPath::new(dir.path().join("synthetic.mp4"));
        std::fs::write(path.to_native_path(), b"synthetic bytes").unwrap();
        let repo = TaskQueueRepo::new(db.conn());
        enqueue(&repo, path.clone(), ChangeKind::Upsert);
        let task = repo.dequeue_next("scan", 100).unwrap().unwrap();
        let prepared = pool.selector.prepare_index(&path, false).unwrap().unwrap();
        pool.ready.push_back((task, prepared));
        pool.outstanding += 1;
        pool.dispatch(&repo, &config, 1, 100, false).unwrap();
        let completed = wait_completion(&mut pool);
        assert!(completed[0].1.is_ok(), "{:?}", completed[0].1);
        assert!(pool.is_empty());
        assert_eq!(
            dupesift_db::repo::ProgressRepo::new(db.conn())
                .totals()
                .unwrap()
                .done,
            0
        );
        repo.mark_done(completed[0].0.id, 100).unwrap();
        assert_eq!(
            dupesift_db::repo::ProgressRepo::new(db.conn())
                .totals()
                .unwrap()
                .done,
            1
        );
    }

    #[test]
    fn pipeline_wait_accepts_control_events_without_extra_database_polls() {
        let (_dir, db, config, mut pool) = setup();
        let repo = TaskQueueRepo::new(db.conn());
        pool.dispatch(&repo, &config, 1, 100, true).unwrap();
        assert!(pool.collect().is_empty());
        assert_eq!(repo.count_pending_by_kind("scan").unwrap(), 0);
        let control = Arc::clone(&pool.control);
        let (done, completed) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            pool.wait(Duration::from_secs(60));
            done.send(()).unwrap();
            pool
        });
        control.coordinator_wake.notify();
        let signalled = completed.recv_timeout(Duration::from_secs(5));
        control.coordinator_wake.notify();
        let mut pool = waiter.join().unwrap();
        signalled.expect("제어 이벤트가 DB polling 없이 대기를 끝내야 한다");
        assert!(pool.collect().is_empty());
    }

    #[test]
    fn pipeline_slot_retry_deadline_does_not_wait_for_the_poll_tick() {
        let (_dir, db, config, mut pool) = setup();
        let repo = TaskQueueRepo::new(db.conn());
        repo.enqueue(&NewTask {
            kind: "scan".into(),
            priority: 0,
            enqueued_at: 100,
            payload: None,
            size_bytes: 0,
        })
        .unwrap();
        pool.dispatch(&repo, &config, 1, 100, true).unwrap();
        let _ = wait_completion(&mut pool);
        pool.slots[0].reusable_at = Instant::now() + Duration::from_millis(20);
        let wait = pool.slot_retry_wait().unwrap();
        assert!(wait <= Duration::from_millis(20));
        assert!(wait < Duration::from_millis(75));
        pool.slots[0].reusable_at = Instant::now();
        assert_eq!(pool.slot_retry_wait(), None);
    }

    #[test]
    fn full_pass_wait_includes_the_producer_to_coordinator_delay() {
        use tracing_subscriber::prelude::*;
        let (_dir, db, config, mut pool) = setup();
        TaskQueueRepo::new(db.conn())
            .enqueue(&NewTask {
                kind: "scan".into(),
                priority: 0,
                enqueued_at: 100,
                payload: None,
                size_bytes: 0,
            })
            .unwrap();
        pool.dispatch(&TaskQueueRepo::new(db.conn()), &config, 1, 100, true)
            .unwrap();
        pool.buffered = Some(pool.events.recv_timeout(Duration::from_secs(2)).unwrap());
        std::thread::sleep(Duration::from_millis(100));
        let (_, _, completed_at) = pool.collect().pop().unwrap();
        let mut handler = IndexingHandler::new(
            dupesift_db::open_file(&config.db_path).unwrap(),
            config.bins,
            || 100,
        );
        handler.record_indexed_completion(completed_at);
        let log = crate::LogBuffer::new(100);
        dupesift_core::tracing_init::with_test_subscriber(
            tracing_subscriber::registry().with(log.layer()),
            || {
                handler.after_match_request(1, true, false).unwrap();
            },
        );
        let records = log.snapshot(100);
        let wait = records
            .iter()
            .find_map(|record| {
                record
                    .message
                    .split("last_file_to_match_start_ms=")
                    .nth(1)
                    .and_then(|value| value.split_whitespace().next())
                    .and_then(|value| value.parse::<u64>().ok())
            })
            .unwrap();
        assert!(
            wait >= 100,
            "이벤트 회수까지의 대기를 포함해야 한다: {wait}"
        );
    }

    #[test]
    fn worker_survives_task_failure_and_is_reused() {
        let (_dir, db, config, mut pool) = setup();
        let repo = TaskQueueRepo::new(db.conn());
        let invalid = repo
            .enqueue(&NewTask {
                kind: "scan".into(),
                priority: 0,
                enqueued_at: 100,
                size_bytes: 0,
                payload: None,
            })
            .unwrap();
        pool.dispatch(&repo, &config, 1, 100, true).unwrap();
        let thread = pool.slots[0].thread.thread().id();
        let results = wait_completion(&mut pool);
        assert_eq!(results[0].0.id, invalid);
        assert!(results[0].1.is_err());
        assert!(pool.is_empty());
        let remove = enqueue(
            &repo,
            NormalizedPath::new("/synthetic/gone.mp4"),
            ChangeKind::Remove,
        );
        pool.dispatch(&repo, &config, 1, 100, true).unwrap();
        let results = wait_completion(&mut pool);
        assert_eq!(results[0].0.id, remove);
        assert!(results[0].1.is_ok());
        assert_eq!(pool.slots.len(), 1);
        assert_eq!(pool.slots[0].thread.thread().id(), thread);
    }

    #[test]
    fn same_content_waits_in_queue_and_changed_preparation_is_rejected() {
        let (dir, db, config, mut pool) = setup();
        let repo = TaskQueueRepo::new(db.conn());
        let mut paths = Vec::new();
        for i in 0..2 {
            let file = dir.path().join(format!("sample-{i}.avi"));
            std::fs::write(&file, b"synthetic identical data").unwrap();
            let path = NormalizedPath::new(file.to_string_lossy().as_ref());
            enqueue(&repo, path.clone(), ChangeKind::Upsert);
            let task = repo.dequeue_next("scan", 100).unwrap().unwrap();
            let prepared = pool.selector.prepare_index(&path, false).unwrap().unwrap();
            pool.ready.push_back((task, prepared));
            pool.outstanding += 1;
            paths.push(file);
        }
        // FFmpeg를 실행하지 않고 단계 사이의 파일 교체와 동일 해시 배정을 검증한다.
        std::fs::write(&paths[0], b"changed").unwrap();
        pool.control
            .matching_active
            .store(true, std::sync::atomic::Ordering::Release);
        pool.dispatch(&repo, &config, 2, 100, false).unwrap();
        assert_eq!(pool.slots.len(), 1);
        assert_eq!(pool.ready.len(), 1);
        let results = wait_completion(&mut pool);
        assert!(matches!(
            &results[0].1,
            Err(Error::Busy(dupesift_core::BusyKind::FileChanged))
        ));
        assert!(pool.decoding.is_empty());
        let cancelled = pool.cancel_ready();
        assert_eq!(cancelled.len(), 1);
        assert!(pool.is_empty());
        repo.requeue_busy_task(cancelled[0].id, 100, cancelled[0].attempts - 1)
            .unwrap();
        assert_eq!(repo.count_pending_by_kind("scan").unwrap(), 1);
    }
}
