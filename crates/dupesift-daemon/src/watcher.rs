use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use dupesift_core::types::{FileId, NormalizedPath};
use dupesift_core::{Error, Result};
use dupesift_db::Database;
#[cfg(test)]
use dupesift_db::repo::DuplicateGroupsRepo;
use dupesift_db::repo::{FilesRepo, FingerprintsRepo, NewTask, TaskQueueRepo};
use dupesift_scanner::ScanOptions;
use notify::event::{CreateKind, EventKind, ModifyKind, RenameMode};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

use crate::ShutdownToken;

const PENDING_LIMIT: usize = 4096;
const PENDING_BYTES_LIMIT: usize = 2 * 1024 * 1024;
const DRAIN_EVENT_LIMIT: usize = 256;
const DRAIN_TIME_LIMIT: Duration = Duration::from_millis(5);
pub(crate) const BACKFILL_LOW_WATERMARK: usize = 128;
pub(crate) const BACKFILL_TARGET: usize = 256;
pub(crate) const LEARNED_BACKFILL_PRIORITY: i32 = crate::indexing::LEARNED_BACKFILL_PRIORITY;

fn pending_cost(key: &str, path: &NormalizedPath) -> usize {
    key.len() + path.as_str().len() + std::mem::size_of::<(String, Pending)>() + 32
}

pub use dupesift_core::change::{ChangeKind, ChangeTask};

#[must_use]
pub(crate) fn classify_event(
    event: &Event,
    options: &ScanOptions,
) -> Vec<(NormalizedPath, ChangeKind)> {
    let mut out = Vec::new();
    match &event.kind {
        EventKind::Create(_)
        | EventKind::Modify(
            ModifyKind::Data(_)
            | ModifyKind::Any
            | ModifyKind::Name(RenameMode::To | RenameMode::Any | RenameMode::Other),
        ) => {
            push_video_paths(&mut out, &event.paths, ChangeKind::Upsert, options);
        }
        EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
            push_video_paths(&mut out, &event.paths, ChangeKind::Remove, options);
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
            if let Some(from) = event.paths.first() {
                push_video_paths(
                    &mut out,
                    std::slice::from_ref(from),
                    ChangeKind::Remove,
                    options,
                );
            }
            if let Some(to) = event.paths.get(1) {
                push_video_paths(
                    &mut out,
                    std::slice::from_ref(to),
                    ChangeKind::Upsert,
                    options,
                );
            }
        }
        _ => {}
    }
    out
}

fn push_video_paths(
    out: &mut Vec<(NormalizedPath, ChangeKind)>,
    paths: &[std::path::PathBuf],
    change: ChangeKind,
    options: &ScanOptions,
) {
    let is_remove = matches!(change, ChangeKind::Remove);
    let gate_excludes = !is_remove;
    for path in paths {
        let admit = if is_remove {
            is_video(path, options) || path.extension().is_none()
        } else {
            is_video(path, options)
        };
        if !admit {
            continue;
        }
        if gate_excludes && is_under_excluded_dir(path, options) {
            continue;
        }
        out.push((NormalizedPath::new(path), change));
    }
}

fn is_video(path: &Path, options: &ScanOptions) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| options.accepts_extension(&ext.to_ascii_lowercase()))
}

fn is_under_excluded_dir(path: &Path, options: &ScanOptions) -> bool {
    path.parent()
        .into_iter()
        .flat_map(Path::components)
        .filter_map(|c| match c {
            std::path::Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .any(|name| options.is_excluded_dir_name(name))
}

#[derive(Debug)]
pub(crate) struct Debouncer {
    quiet_ns: i64,
    pending: HashMap<String, Pending>,
    pending_bytes: usize,
    overflowed: bool,
    overflow_all: bool,
    overflow_paths: BTreeSet<PathBuf>,
    overflow_bytes: usize,
}

#[derive(Debug)]
struct Pending {
    path: NormalizedPath,
    change: ChangeKind,
    last_event_ns: i64,
}

impl Debouncer {
    #[must_use]
    pub fn new(quiet_period: Duration) -> Self {
        Self {
            quiet_ns: i64::try_from(quiet_period.as_nanos()).unwrap_or(i64::MAX),
            pending: HashMap::new(),
            pending_bytes: 0,
            overflowed: false,
            overflow_all: false,
            overflow_paths: BTreeSet::new(),
            overflow_bytes: 0,
        }
    }

    pub fn record(&mut self, path: NormalizedPath, change: ChangeKind, now_ns: i64) {
        let key = path.compare_key();
        let previous = self.pending.get(&key);
        let old_cost = previous.map_or(0, |item| pending_cost(&key, &item.path));
        let new_bytes = (self.pending_bytes - old_cost).saturating_add(pending_cost(&key, &path));
        if (previous.is_none() && self.pending.len() >= PENDING_LIMIT)
            || new_bytes > PENDING_BYTES_LIMIT
        {
            self.overflowed = true;
            if !self.overflow_all {
                let native = path.to_native_path();
                let path_cost = native
                    .as_os_str()
                    .as_encoded_bytes()
                    .len()
                    .saturating_add(std::mem::size_of::<PathBuf>());
                if path_cost > crate::watch_inbox::EVENT_BYTES_LIMIT {
                    self.overflow_paths.clear();
                    self.overflow_bytes = 0;
                    self.overflow_all = true;
                } else if !self.overflow_paths.contains(&native) {
                    if self.overflow_paths.len() >= crate::watch_inbox::LOSS_PATH_LIMIT
                        || self.overflow_bytes.saturating_add(path_cost)
                            > crate::watch_inbox::LOSS_BYTES_LIMIT
                    {
                        self.overflow_paths.clear();
                        self.overflow_bytes = 0;
                        self.overflow_all = true;
                    } else {
                        self.overflow_bytes = self.overflow_bytes.saturating_add(path_cost);
                        self.overflow_paths.insert(native);
                    }
                }
            }
            return;
        }
        self.pending_bytes = new_bytes;
        self.pending.insert(
            key,
            Pending {
                path,
                change,
                last_event_ns: now_ns,
            },
        );
    }

    pub(crate) fn take_overflow(&mut self) -> Option<Vec<PathBuf>> {
        if !std::mem::take(&mut self.overflowed) {
            return None;
        }
        let all = std::mem::take(&mut self.overflow_all);
        let paths = std::mem::take(&mut self.overflow_paths);
        self.overflow_bytes = 0;
        if all {
            Some(Vec::new())
        } else {
            Some(paths.into_iter().collect())
        }
    }

    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn drain_ready(&mut self, now_ns: i64) -> Vec<ChangeTask> {
        let quiet_ns = self.quiet_ns;
        self.drain_filtered(|pending| now_ns.saturating_sub(pending.last_event_ns) >= quiet_ns)
    }

    pub fn drain_all(&mut self) -> Vec<ChangeTask> {
        self.drain_filtered(|_| true)
    }

    fn drain_filtered<F: Fn(&Pending) -> bool>(&mut self, ready: F) -> Vec<ChangeTask> {
        let mut released: Vec<ChangeTask> = self
            .pending
            .extract_if(|_, pending| ready(pending))
            .map(|(key, pending)| {
                self.pending_bytes -= pending_cost(&key, &pending.path);
                ChangeTask {
                    size_bytes: change_size_bytes(&pending.path, pending.change),
                    path: pending.path,
                    change: pending.change,
                }
            })
            .collect();
        released.sort_by(|a, b| a.path.cmp(&b.path));
        released
    }
}

pub(crate) fn change_size_bytes(path: &NormalizedPath, change: ChangeKind) -> i64 {
    if !matches!(change, ChangeKind::Upsert | ChangeKind::ForceUpsert) {
        return 0;
    }
    std::fs::metadata(path.to_native_path())
        .ok()
        .and_then(|m| i64::try_from(m.len()).ok())
        .unwrap_or(0)
}

enum UpsertReconcile {
    Proceed,
    Skip,
}

/// Active (PENDING/RUNNING) tasks of one `kind`, decoded once per batch and
/// indexed by path so per-change reconciliation is an in-memory lookup
/// instead of a fresh full-queue scan+decode for every changed file.
struct ActiveByPath {
    by_path: HashMap<String, Vec<(i64, ChangeKind)>>,
    high_watermark: i64,
}

impl ActiveByPath {
    fn load_for(repo: &TaskQueueRepo<'_>, kind: &str, changes: &[ChangeTask]) -> Result<Self> {
        let high_watermark = repo.max_id(kind)?;
        let paths: Vec<_> = changes.iter().map(|change| change.path.clone()).collect();
        let mut active = Self {
            by_path: HashMap::new(),
            high_watermark,
        };
        for (id, payload) in repo.list_active_payloads_for_paths(kind, &paths)? {
            if let Ok(change) = ChangeTask::from_payload(&payload) {
                active.note_inserted(&change.path, id, change.change);
            }
        }
        Ok(active)
    }

    fn refresh(&mut self, repo: &TaskQueueRepo<'_>, kind: &str) -> Result<()> {
        for (id, payload, state) in repo.list_payloads_after(kind, self.high_watermark)? {
            self.high_watermark = self.high_watermark.max(id);
            if state == "FAILED" {
                continue;
            }
            let Ok(change) = ChangeTask::from_payload(&payload) else {
                continue;
            };
            if !self.exists_exact(&change.path, change.change) {
                self.note_inserted(&change.path, id, change.change);
            }
        }
        Ok(())
    }

    fn exists_exact(&self, path: &NormalizedPath, change: ChangeKind) -> bool {
        self.by_path
            .get(&path.compare_key())
            .is_some_and(|entries| entries.iter().any(|&(_, c)| c == change))
    }

    fn note_inserted(&mut self, path: &NormalizedPath, id: i64, change: ChangeKind) {
        self.by_path
            .entry(path.compare_key())
            .or_default()
            .push((id, change));
    }

    fn note_deleted(&mut self, path: &NormalizedPath, id: i64) {
        if let Some(entries) = self.by_path.get_mut(&path.compare_key()) {
            entries.retain(|&(existing_id, _)| existing_id != id);
        }
    }
}

fn reconcile_upsert_class(
    repo: &TaskQueueRepo<'_>,
    active: &mut ActiveByPath,
    incoming: &ChangeTask,
) -> Result<UpsertReconcile> {
    let Some(entries) = active.by_path.get(&incoming.path.compare_key()) else {
        return Ok(UpsertReconcile::Proceed);
    };
    let mut to_delete: Vec<i64> = Vec::new();
    for &(id, existing_change) in entries {
        match existing_change {
            ChangeKind::Upsert => {
                if incoming.change == ChangeKind::ForceUpsert {
                    to_delete.push(id);
                } else {
                    return Ok(UpsertReconcile::Skip);
                }
            }
            ChangeKind::ForceUpsert => {
                return Ok(UpsertReconcile::Skip);
            }
            _ => {}
        }
    }
    for id in to_delete {
        repo.delete(id)?;
        active.note_deleted(&incoming.path, id);
    }
    Ok(UpsertReconcile::Proceed)
}

pub fn enqueue_changes(
    db: &mut Database,
    changes: &[ChangeTask],
    kind: &str,
    priority: i32,
    enqueued_at: i64,
) -> Result<usize> {
    if changes.is_empty() {
        return Ok(0);
    }
    db.transaction(|conn| {
        let repo = TaskQueueRepo::new(conn);
        enqueue_changes_into(&repo, changes, kind, priority, enqueued_at)
    })
}

pub fn enqueue_changes_guarded(
    db: &mut Database,
    changes: &[ChangeTask],
    kind: &str,
    priority: i32,
    enqueued_at: i64,
    control: &crate::throttle::ThrottleControl,
) -> Result<usize> {
    let Some(_work) = control.work_barrier.enter() else {
        return Ok(0);
    };
    if changes.is_empty() {
        return Ok(0);
    }
    let filtered: Vec<ChangeTask> = changes
        .iter()
        .filter(|c| {
            if matches!(c.change, ChangeKind::Upsert | ChangeKind::ForceUpsert) {
                !control.is_path_removed(&c.path)
            } else {
                true
            }
        })
        .cloned()
        .collect();
    let count = enqueue_changes(db, &filtered, kind, priority, enqueued_at)?;
    if count > 0 {
        control.coordinator_wake.notify();
    }
    Ok(count)
}

pub(crate) fn enqueue_changes_into(
    repo: &TaskQueueRepo<'_>,
    changes: &[ChangeTask],
    kind: &str,
    priority: i32,
    enqueued_at: i64,
) -> Result<usize> {
    enqueue_ordered_changes(repo, changes, kind, priority, enqueued_at, false)
}

fn enqueue_ordered_changes(
    repo: &TaskQueueRepo<'_>,
    changes: &[ChangeTask],
    kind: &str,
    priority: i32,
    enqueued_at: i64,
    cold_scan: bool,
) -> Result<usize> {
    if changes.is_empty() {
        return Ok(0);
    }
    let active = &mut ActiveByPath::load_for(repo, kind, changes)?;
    active.refresh(repo, kind)?;

    // 배치 안의 경로 순서를 안정화한다. 실제 디스크 배치와 I/O 개선은 보장하지 않는다.
    let mut sorted_buf;
    let changes_to_insert = if changes.len() > 1 {
        sorted_buf = changes.to_vec();
        sorted_buf.sort_unstable_by(|a, b| a.path.as_str().cmp(b.path.as_str()));
        if cold_scan {
            promote_scan_outlier(&mut sorted_buf);
        }
        &sorted_buf[..]
    } else {
        changes
    };

    let mut inserted = 0;
    for change in changes_to_insert {
        let payload = change.to_payload()?;
        if active.exists_exact(&change.path, change.change) {
            continue;
        }
        if matches!(change.change, ChangeKind::Upsert | ChangeKind::ForceUpsert) {
            match reconcile_upsert_class(repo, active, change)? {
                UpsertReconcile::Skip => continue,
                UpsertReconcile::Proceed => {}
            }
        }
        if change.change == ChangeKind::Upsert
            && repo.has_failed_with_size(&payload, change.size_bytes)?
        {
            continue;
        }
        let id = repo.enqueue(&NewTask {
            kind: kind.to_owned(),
            priority,
            payload: Some(payload),
            enqueued_at,
            size_bytes: change.size_bytes,
        })?;
        active.note_inserted(&change.path, id, change.change);
        inserted += 1;
    }
    Ok(inserted)
}

/// 재분석하지 않고 표식만 남길 파일과 그 partial skip 사유.
type ExemptFiles = Vec<(dupesift_db::repo::MissingAnalysis, &'static str)>;

/// 기본 분석과 partial의 합집합. 실제 partial 사본만 면제 증거로 사용한다.
#[cfg(test)]
fn analysis_backfill_plan(
    db: &Database,
    kind: &str,
    requirements: crate::AnalysisRequirements,
) -> Result<(Vec<ChangeTask>, ExemptFiles)> {
    let mut partial_hashes = BTreeSet::new();
    analysis_backfill_plan_after(
        db,
        kind,
        requirements,
        FileId(0),
        usize::MAX,
        &mut partial_hashes,
    )
    .map(|(tasks, exempt, _, _)| (tasks, exempt))
}

fn analysis_backfill_plan_after(
    db: &Database,
    kind: &str,
    requirements: crate::AnalysisRequirements,
    after_file_id: FileId,
    limit: usize,
    partial_hashes: &mut BTreeSet<Vec<u8>>,
) -> Result<(Vec<ChangeTask>, ExemptFiles, Option<FileId>, usize)> {
    let missing = dupesift_db::repo::AnalysisStateRepo::new(db.conn()).missing_analysis_after(
        requirements.visual(),
        requirements.partial,
        after_file_id,
        limit,
    )?;
    let examined = missing.len();
    let last_file_id = missing.last().map(|file| file.file_id);
    let changes: Vec<_> = missing
        .iter()
        .map(|f| ChangeTask {
            path: f.path.clone(),
            change: if f.needs_base {
                ChangeKind::Upsert
            } else {
                ChangeKind::PartialFingerprint
            },
            size_bytes: if f.needs_base { f.size_bytes } else { 0 },
        })
        .collect();
    let repo = TaskQueueRepo::new(db.conn());
    let active = ActiveByPath::load_for(&repo, kind, &changes)?;
    let mut tasks = Vec::new();
    let mut exempt = Vec::new();
    for (f, change) in missing.into_iter().zip(changes) {
        if !f.needs_base && f.has_partial_twin {
            exempt.push((f, crate::indexing::PARTIAL_SKIP_REASON_EXACT_FULL_DUP));
            continue;
        }
        // 대표가 이미 같은 바이트에서 실패했다. 다음 사본을 새 대표로 세워 다시 디코드하지 않고, 같은 실패
        // 표식을 남겨 진행률이 끝나고 다음 drain의 후보에서도 빠지게 한다.
        if !f.needs_base && f.has_failed_partial_twin {
            exempt.push((f, crate::indexing::PARTIAL_SKIP_REASON_DECODE_FAILED));
            continue;
        }
        // 활성 대표도 예약하여 같은 내용의 두 번째 디코드를 막는다.
        if !f.needs_base
            && let Some(hash) = f.content_hash
            && !partial_hashes.insert(hash)
        {
            continue;
        }
        if active
            .by_path
            .get(&change.path.compare_key())
            .is_some_and(|entries| {
                entries.iter().any(|(_, c)| {
                    matches!(
                        c,
                        ChangeKind::Upsert | ChangeKind::ForceUpsert | ChangeKind::Remove
                    ) || (!f.needs_base
                        && matches!(c, ChangeKind::Densify | ChangeKind::PartialFingerprint))
                })
            })
        {
            continue;
        }
        // 기본 분석이 이미 실패한 같은 크기 파일은 일반 스캔처럼 다시 넣지 않는다(실패 디코드 반복 방지).
        // 실제 등록(`enqueue_ordered_changes`)과 같은 검사를 써야 예상 수가 맞는다.
        if f.needs_base && repo.has_failed_with_size(&change.to_payload()?, change.size_bytes)? {
            continue;
        }
        tasks.push(change);
    }
    Ok((tasks, exempt, last_file_id, examined))
}

pub(crate) fn enqueue_analysis_backfill(
    db: &mut Database,
    kind: &str,
    enqueued_at: i64,
    requirements: crate::AnalysisRequirements,
) -> Result<usize> {
    let mut partial_hashes = BTreeSet::new();
    enqueue_analysis_backfill_after(
        db,
        kind,
        enqueued_at,
        requirements,
        FileId(0),
        BACKFILL_TARGET,
        &mut partial_hashes,
    )
    .map(|page| page.inserted)
}

#[derive(Debug, Clone, Copy)]
struct BackfillPage {
    last_file_id: FileId,
    examined: usize,
    inserted: usize,
}

fn enqueue_analysis_backfill_after(
    db: &mut Database,
    kind: &str,
    enqueued_at: i64,
    requirements: crate::AnalysisRequirements,
    after_file_id: FileId,
    limit: usize,
    partial_hashes: &mut BTreeSet<Vec<u8>>,
) -> Result<BackfillPage> {
    let (missing, exempt, last_file_id, examined) =
        analysis_backfill_plan_after(db, kind, requirements, after_file_id, limit, partial_hashes)?;
    // 표식이 이미 현재인 면제 파일은 계획에서 빠진다. 남은 표식은 한 트랜잭션으로 쓴다.
    let (base, partial): (Vec<_>, Vec<_>) = missing
        .into_iter()
        .partition(|change| change.change == ChangeKind::Upsert);
    let inserted = db.transaction(|conn| {
        if !exempt.is_empty() {
            let fingerprints = FingerprintsRepo::new(conn);
            for (file, reason) in &exempt {
                fingerprints.set_partial_skip(
                    file.file_id,
                    &dupesift_db::repo::PartialSkipMarker {
                        reason: (*reason).into(),
                        size_bytes: file.size_bytes,
                        mtime_ns: file.mtime_ns,
                    },
                )?;
            }
        }
        let repo = TaskQueueRepo::new(conn);
        let mut total = 0;
        for (changes, priority) in [
            (base, crate::indexing::BASE_BACKFILL_PRIORITY),
            (partial, crate::indexing::PARTIAL_PRIORITY),
        ] {
            if changes.is_empty() {
                continue;
            }
            total += enqueue_changes_into(&repo, &changes, kind, priority, enqueued_at)?;
        }
        Ok(total)
    })?;
    Ok(BackfillPage {
        last_file_id: last_file_id.unwrap_or(after_file_id),
        examined,
        inserted,
    })
}

/// Enqueues `ChangeKind::Upsert` tasks (at `BASE_BACKFILL_PRIORITY`) for active visually-indexed
/// files that do not yet have a `learned_embeddings` row for `model_id` (e.g. when the user turns
/// learned analysis ON for an already-indexed library).
fn enqueue_learned_backfill_after(
    db: &mut Database,
    kind: &str,
    enqueued_at: i64,
    model_id: &str,
    after_file_id: FileId,
    limit: usize,
) -> Result<BackfillPage> {
    let pending = dupesift_db::repo::LearnedEmbeddingsRepo::new(db.conn()).pending_after(
        model_id,
        after_file_id,
        limit,
    )?;
    let examined = pending.len();
    let last_file_id = pending.last().map_or(after_file_id, |file| file.file_id);
    let changes: Vec<ChangeTask> = pending
        .into_iter()
        .map(|file| ChangeTask {
            path: NormalizedPath::from_storage(file.path),
            change: ChangeKind::Upsert,
            size_bytes: file.source.size_bytes,
        })
        .collect();
    let inserted = db.transaction(|conn| {
        let repo = TaskQueueRepo::new(conn);
        enqueue_changes_into(
            &repo,
            &changes,
            kind,
            crate::indexing::LEARNED_BACKFILL_PRIORITY,
            enqueued_at,
        )
    })?;
    Ok(BackfillPage {
        last_file_id,
        examined,
        inserted,
    })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BackfillFeedOutcome {
    pub(crate) analysis_queued: usize,
    pub(crate) learned_queued: usize,
}

#[derive(Debug)]
pub(crate) struct BackfillFeeder {
    analysis_active: bool,
    analysis_after: FileId,
    analysis_partial_hashes: BTreeSet<Vec<u8>>,
    learned_active: bool,
    learned_after: FileId,
    learned_model: String,
}

impl Default for BackfillFeeder {
    fn default() -> Self {
        Self {
            analysis_active: false,
            analysis_after: FileId(0),
            analysis_partial_hashes: BTreeSet::new(),
            learned_active: false,
            learned_after: FileId(0),
            learned_model: String::new(),
        }
    }
}

impl BackfillFeeder {
    pub(crate) fn feed_due(
        &mut self,
        db: &mut Database,
        kind: &str,
        now: i64,
        control: &crate::ThrottleControl,
        requirements: crate::AnalysisRequirements,
        refill: bool,
    ) -> Result<BackfillFeedOutcome> {
        if control.take_analysis_backfill_request() {
            self.analysis_active = true;
            self.analysis_after = FileId(0);
            self.analysis_partial_hashes.clear();
        }
        if control.take_learned_backfill_request() {
            self.learned_active = true;
            self.learned_after = FileId(0);
        }
        let model = control.precise_model_id();
        if self.learned_model != model {
            self.learned_model.clone_from(&model);
            self.learned_active = control.precise_scan_enabled();
            self.learned_after = FileId(0);
        }

        if !control.precise_scan_enabled() || control.is_precise_paused() {
            // A learned-backfill Upsert may be the only queued row for a path after deduping
            // a newer watcher Upsert. Keep the bounded leftovers: the normal indexing path
            // still refreshes pHash/metadata while learned extraction is disabled or paused.
            self.learned_active = false;
        }

        let mut outcome = BackfillFeedOutcome::default();
        if refill && self.analysis_active {
            let queue = TaskQueueRepo::new(db.conn());
            let pending = queue
                .count_pending_at_priority(kind, crate::indexing::BASE_BACKFILL_PRIORITY)?
                + queue.count_pending_at_priority(kind, crate::indexing::PARTIAL_PRIORITY)?;
            if pending < BACKFILL_LOW_WATERMARK as u64 {
                let limit = BACKFILL_TARGET.saturating_sub(usize::try_from(pending).unwrap_or(0));
                let page = enqueue_analysis_backfill_after(
                    db,
                    kind,
                    now,
                    requirements,
                    self.analysis_after,
                    limit,
                    &mut self.analysis_partial_hashes,
                )?;
                self.analysis_after = page.last_file_id;
                outcome.analysis_queued = page.inserted;
                if page.examined < limit {
                    self.analysis_active = false;
                }
            }
        }

        if refill
            && self.learned_active
            && control.precise_scan_enabled()
            && !control.is_precise_paused()
        {
            let pending = TaskQueueRepo::new(db.conn())
                .count_pending_at_priority(kind, LEARNED_BACKFILL_PRIORITY)?;
            if pending < BACKFILL_LOW_WATERMARK as u64 {
                let limit = BACKFILL_TARGET.saturating_sub(usize::try_from(pending).unwrap_or(0));
                let page = enqueue_learned_backfill_after(
                    db,
                    kind,
                    now,
                    &model,
                    self.learned_after,
                    limit,
                )?;
                self.learned_after = page.last_file_id;
                outcome.learned_queued = page.inserted;
                if page.examined < limit {
                    self.learned_active = false;
                }
            }
        }
        Ok(outcome)
    }
}

/// Called after completions have been collected, so the last file's previous Upsert
/// no longer suppresses its retry in the active-task deduplication check.
pub(crate) fn retry_learned_if_due(
    now: i64,
    control: &crate::ThrottleControl,
    pool: &crate::precise::infer_pool::LearnedInferencePool,
) {
    if control.precise_scan_enabled()
        && !control.is_precise_paused()
        && control.take_due_learned_retry(now)
    {
        if pool.is_unavailable() {
            control.schedule_learned_retry(now);
        } else {
            control.request_learned_backfill();
        }
    }
}

/// 기존 v40 요청은 partial을 켰을 때 필요한 작업을 넣는다.
pub fn enqueue_partial_backfill(db: &mut Database, kind: &str, enqueued_at: i64) -> Result<usize> {
    let (generation, exact, reencoded, _) =
        dupesift_db::repo::AnalysisStateRepo::new(db.conn()).applied_requirements()?;
    enqueue_analysis_backfill(
        db,
        kind,
        enqueued_at,
        crate::AnalysisRequirements {
            generation,
            exact,
            reencoded,
            partial: true,
        },
    )
}

const SCAN_BATCH: usize = 512;

#[allow(clippy::too_many_arguments)]
pub(crate) fn enqueue_recovery_until(
    db: &mut Database,
    roots: &[PathBuf],
    kind: &str,
    enqueued_at: i64,
    exclude_rules: &[String],
    should_stop: &dyn Fn() -> bool,
    discovered: &std::sync::atomic::AtomicU64,
    sink: &crate::watch_inbox::EventSink,
) -> Result<usize> {
    enqueue_scan_with_sink(
        db,
        roots,
        kind,
        enqueued_at,
        exclude_rules,
        should_stop,
        discovered,
        false,
        Some(sink),
        &|| {},
    )
}

pub fn enqueue_initial_scan(
    db: &mut Database,
    roots: &[PathBuf],
    kind: &str,
    enqueued_at: i64,
    exclude_rules: &[String],
) -> Result<usize> {
    enqueue_initial_scan_until(
        db,
        roots,
        kind,
        enqueued_at,
        exclude_rules,
        &|| false,
        &std::sync::atomic::AtomicU64::new(0),
    )
}

pub fn enqueue_initial_scan_until(
    db: &mut Database,
    roots: &[PathBuf],
    kind: &str,
    enqueued_at: i64,
    exclude_rules: &[String],
    should_stop: &dyn Fn() -> bool,
    discovered: &std::sync::atomic::AtomicU64,
) -> Result<usize> {
    enqueue_scan_until(
        db,
        roots,
        kind,
        enqueued_at,
        exclude_rules,
        should_stop,
        discovered,
        false,
        &|| {},
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enqueue_scan_until(
    db: &mut Database,
    roots: &[PathBuf],
    kind: &str,
    enqueued_at: i64,
    exclude_rules: &[String],
    should_stop: &dyn Fn() -> bool,
    discovered: &std::sync::atomic::AtomicU64,
    force: bool,
    committed: &dyn Fn(),
) -> Result<usize> {
    enqueue_scan_with_sink(
        db,
        roots,
        kind,
        enqueued_at,
        exclude_rules,
        should_stop,
        discovered,
        force,
        None,
        committed,
    )
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn enqueue_scan_with_sink(
    db: &mut Database,
    roots: &[PathBuf],
    kind: &str,
    enqueued_at: i64,
    exclude_rules: &[String],
    should_stop: &dyn Fn() -> bool,
    discovered: &std::sync::atomic::AtomicU64,
    force: bool,
    sink: Option<&crate::watch_inbox::EventSink>,
    committed: &dyn Fn(),
) -> Result<usize> {
    let options = ScanOptions::default().with_excludes(exclude_rules);
    let rules = if force {
        dupesift_core::encode(&(exclude_rules.to_vec(), true))?
    } else {
        dupesift_core::encode(&exclude_rules.to_vec())?
    };
    let mut total = 0usize;
    for root_path in roots {
        let root_started = Instant::now();
        let mut root_enumerated = 0usize;
        let mut root_enqueued = 0usize;
        let root = NormalizedPath::new(root_path);
        db.transaction(|conn| {
            dupesift_db::repo::ScanCheckpointRepo::new(conn).begin(root.as_str(), &rules)
        })?;
        while let Some(directory) =
            dupesift_db::repo::ScanCheckpointRepo::new(db.conn()).next(root.as_str())?
        {
            if should_stop() {
                return Ok(total);
            }
            let mut batch = Vec::with_capacity(SCAN_BATCH);
            let mut children = Vec::with_capacity(SCAN_BATCH);
            let mut failed = false;
            let mut files_seen = 0i64;
            let mut bytes_seen = 0i64;
            let native = NormalizedPath::from_storage(directory.clone()).to_native_path();
            for entry in dupesift_scanner::read_directory(&native, &options)? {
                if should_stop() {
                    return Ok(total);
                }
                root_enumerated = root_enumerated.saturating_add(1);
                match entry {
                    Ok(dupesift_scanner::DirectoryEntry::Directory(path)) => {
                        children.push(NormalizedPath::new(path));
                    }
                    Ok(dupesift_scanner::DirectoryEntry::File(entry)) => {
                        files_seen = files_seen.saturating_add(1);
                        bytes_seen = bytes_seen.saturating_add(
                            i64::try_from(entry.fingerprint.size_bytes).unwrap_or(i64::MAX),
                        );
                        batch.push(entry);
                    }
                    Err(_) => failed = true,
                }
                if batch.len() + children.len() >= SCAN_BATCH {
                    let flushed = flush_scan_directory(
                        db,
                        &root,
                        &batch,
                        &children,
                        kind,
                        enqueued_at,
                        force,
                        sink,
                    )?;
                    total += flushed;
                    root_enqueued += flushed;
                    committed();
                    discovered.store(total as u64, std::sync::atomic::Ordering::Relaxed);
                    batch.clear();
                    children.clear();
                }
            }
            let flushed =
                flush_scan_directory(db, &root, &batch, &children, kind, enqueued_at, force, sink)?;
            total += flushed;
            root_enqueued += flushed;
            committed();
            discovered.store(total as u64, std::sync::atomic::Ordering::Relaxed);
            if failed {
                return Err(Error::Io(std::io::Error::other(
                    "folder scan incomplete; retry required",
                )));
            }
            db.transaction(|conn| {
                dupesift_db::repo::ScanCheckpointRepo::new(conn).finish_directory_stats(
                    root.as_str(),
                    &directory,
                    files_seen,
                    bytes_seen,
                )
            })?;
        }
        if should_stop() {
            return Ok(total);
        }
        db.transaction(|conn| {
            let checkpoint = dupesift_db::repo::ScanCheckpointRepo::new(conn);
            checkpoint.finish(root.as_str())?;
            checkpoint.publish_stats(root.as_str(), enqueued_at)
        })?;
        if sink.is_some() {
            tracing::info!(
                root = %crate::redact::redact_fs_path(root_path),
                enumerated = root_enumerated,
                enqueued = root_enqueued,
                elapsed_ms = root_started.elapsed().as_millis(),
                "watch-loss recovery scan complete"
            );
        }
    }
    Ok(total)
}

// In a cold directory a single long decode can strand all other workers.
// Move only a clear outlier, without sorting peers or delaying the scan.
fn promote_scan_outlier(changes: &mut [ChangeTask]) {
    let Some((index, largest)) = changes.iter().enumerate().max_by_key(|(_, x)| x.size_bytes)
    else {
        return;
    };
    if index > 0
        && largest.size_bytes > 0
        && changes
            .iter()
            .enumerate()
            .all(|(i, x)| i == index || x.size_bytes <= largest.size_bytes / 3)
    {
        changes[..=index].rotate_right(1);
    }
}

#[allow(clippy::too_many_arguments)]
fn flush_scan_directory(
    db: &mut Database,
    root: &NormalizedPath,
    entries: &[dupesift_scanner::ScanEntry],
    children: &[NormalizedPath],
    kind: &str,
    now: i64,
    force: bool,
    sink: Option<&crate::watch_inbox::EventSink>,
) -> Result<usize> {
    db.transaction(|conn| {
        let checkpoint = dupesift_db::repo::ScanCheckpointRepo::new(conn);
        for child in children {
            checkpoint.add(root.as_str(), child.as_str())?;
        }
        let paths: Vec<_> = entries.iter().map(|entry| entry.path.as_str()).collect();
        let previous: std::collections::HashMap<_, _> = FilesRepo::new(conn)
            .scan_fingerprints_for_paths(&paths)?
            .into_iter()
            .map(|row| (row.path.compare_key(), row))
            .collect();
        let changes: Vec<_> = entries
            .iter()
            .filter(|entry| {
                force
                    || previous.get(&entry.path.compare_key()).is_none_or(|old| {
                        // A case-only rename (Windows) keeps the key, size and mtime; queue it so
                        // the stored spelling follows the disk.
                        old.path.as_str() != entry.path.as_str()
                            || old.size_bytes
                                != i64::try_from(entry.fingerprint.size_bytes).unwrap_or(i64::MAX)
                            || i128::from(old.mtime_ns) != entry.fingerprint.mtime_ns
                            || old
                                .inode
                                .zip(entry.fingerprint.inode)
                                .is_some_and(|(old, new)| old.cast_unsigned() != new)
                    })
            })
            .map(|entry| ChangeTask {
                path: entry.path.clone(),
                change: if force {
                    ChangeKind::ForceUpsert
                } else {
                    ChangeKind::Upsert
                },
                size_bytes: i64::try_from(entry.fingerprint.size_bytes).unwrap_or(i64::MAX),
            })
            .collect();
        if force {
            crate::bridge::force_rescan_teardown_into(conn, &changes, now)?;
        }
        if let Some(sink) = sink {
            // 보정 탐색도 실제 감시와 같은 quiet·유실 복구 경계를 거친다.
            let active = ActiveByPath::load_for(&TaskQueueRepo::new(conn), kind, &changes)?;
            for change in &changes {
                if active.exists_exact(&change.path, ChangeKind::Upsert)
                    || active.exists_exact(&change.path, ChangeKind::ForceUpsert)
                {
                    continue;
                }
                sink.send(Ok(Event::new(EventKind::Modify(ModifyKind::Any))
                    .add_path(change.path.to_native_path())));
            }
            return Ok(changes.len());
        }
        let cold_scan =
            !force && previous.is_empty() && children.is_empty() && entries.len() < SCAN_BATCH;
        enqueue_ordered_changes(&TaskQueueRepo::new(conn), &changes, kind, 0, now, cold_scan)
    })
}

const RECONCILE_INTERVAL_NS: i64 = 60 * 1_000_000_000;
/// 이벤트가 없을 때 감시 루프의 안전망 대기. 파일 이벤트는 채널로 즉시 깨운다.
const WATCH_QUIESCENT_WAIT: Duration = Duration::from_secs(2);
/// 설정 세대를 볼 수 있을 때의 DB 설정 재확인 안전망 주기.
const SETTINGS_SAFETY_RELOAD_NS: i64 = 30 * 1_000_000_000;
/// FAT·exFAT처럼 항목을 지워도 디렉터리 mtime이 바뀌지 않는 파일 시스템을 위해 이 횟수마다 전체 파일을 stat한다.
const RECONCILE_FULL_SWEEP_EVERY: u32 = 10;
/// mtime 해상도가 거친 파일 시스템에서 같은 tick 안의 삭제를 놓치지 않도록, 이보다 최근에 바뀐 디렉터리는 캐시하지 않는다.
const RECONCILE_MTIME_SETTLE: Duration = Duration::from_secs(2);

/// reconcile 사이에 유지하는 디렉터리 mtime. 파일이 지워지면 부모 디렉터리 mtime이 바뀌므로,
/// mtime이 그대로인 디렉터리는 안의 파일을 하나씩 stat하지 않는다.
#[derive(Debug, Default)]
pub(crate) struct ReconcileCache {
    dir_mtimes: HashMap<PathBuf, std::time::SystemTime>,
    rounds: u32,
}

pub(crate) fn reconcile_watched_roots(
    db: &Database,
    roots: &std::collections::HashSet<PathBuf>,
    cache: &mut ReconcileCache,
    now: std::time::SystemTime,
) -> Result<Vec<ChangeTask>> {
    let full_sweep = cache.rounds.is_multiple_of(RECONCILE_FULL_SWEEP_EVERY);
    cache.rounds = cache.rounds.wrapping_add(1);
    let mut next_mtimes = HashMap::new();
    let mut removes = Vec::new();
    for root in roots {
        let mut probe = crate::reconcile::MissingProbe::new(root);
        if probe.observation == crate::reconcile::RootObservation::Unavailable {
            continue;
        }
        let root_norm = NormalizedPath::new(root);
        let files = FilesRepo::new(db.conn());
        let active = files.list_active_paths_under_root(&root_norm)?;
        let mut root_removes = Vec::new();
        let mut root_mtimes = HashMap::new();
        let mut by_dir: HashMap<PathBuf, Vec<NormalizedPath>> = HashMap::new();
        for path in active {
            let dir = path
                .to_native_path()
                .parent()
                .map_or_else(|| path.to_native_path(), Path::to_path_buf);
            by_dir.entry(dir).or_default().push(path);
        }
        for (dir, paths) in by_dir {
            let dir_mtime = match std::fs::metadata(&dir) {
                Err(_) => None,
                Ok(meta) => meta.modified().ok(),
            };
            let unchanged =
                !full_sweep && dir_mtime.is_some_and(|m| cache.dir_mtimes.get(&dir) == Some(&m));
            if !unchanged {
                for path in paths {
                    if probe.is_missing(&path.to_native_path()) {
                        root_removes.push(ChangeTask {
                            path,
                            change: ChangeKind::Remove,
                            size_bytes: 0,
                        });
                    }
                }
            }
            if let Some(m) = dir_mtime
                && now
                    .duration_since(m)
                    .is_ok_and(|age| age >= RECONCILE_MTIME_SETTLE)
            {
                root_mtimes.insert(dir, m);
            }
        }
        // 보류된 누락은 다음 회차에도 확인해야 하므로 해당 루트의 mtime 캐시를 갱신하지 않는다.
        if probe.still_online() {
            // 변경 없는 디렉터리를 건너뛴 회차는 전체 관측이 아니므로 기존 보류를 지우지 않는다.
            probe.record_holds(db.conn(), full_sweep, crate::unix_now())?;
            if probe.empty_observations.is_empty() {
                next_mtimes.extend(root_mtimes);
            }
            removes.extend(root_removes);
        }
    }
    cache.dir_mtimes = next_mtimes;
    removes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(removes)
}

#[derive(Debug, Clone)]
pub struct WatchConfig {
    pub options: ScanOptions,
    pub quiet_period: Duration,
    pub poll_interval: Duration,
    pub task_kind: String,
    pub priority: i32,
    pub throttle_control: Option<std::sync::Arc<crate::throttle::ThrottleControl>>,
    pub scan_executor: Option<crate::ScanExecutor>,
    pub watch_loss: Option<std::sync::Arc<crate::WatchLoss>>,
    pub recovery_sink: Option<std::sync::Arc<crate::EventSink>>,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            options: ScanOptions::default(),
            quiet_period: Duration::from_millis(500),
            poll_interval: Duration::from_millis(200),
            task_kind: "scan".to_owned(),
            priority: 0,
            throttle_control: None,
            scan_executor: None,
            watch_loss: None,
            recovery_sink: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WatchStats {
    pub events_seen: usize,
    pub changes_enqueued: usize,
    pub pending_peak: usize,
    pub pending_bytes_peak: usize,
    pub dirty_signals: usize,
    pub max_drain_us: u128,
}

fn in_scan_folders(path: &Path, scan_folders: &[String]) -> bool {
    let normalized = NormalizedPath::new(path);
    scan_folders
        .iter()
        .any(|folder| NormalizedPath::from_storage(folder.clone()) == normalized)
}

/// 호출자가 설정 밖에서 직접 붙인 초기 루트. 설정 폴더와 같은 초기 루트는 설정을 따른다.
fn explicit_roots(initial_roots: &[PathBuf], scan_folders: &[String]) -> Vec<PathBuf> {
    initial_roots
        .iter()
        .filter(|root| !in_scan_folders(root, scan_folders))
        .cloned()
        .collect()
}

/// 설정을 다시 읽은 뒤 감시를 풀 루트. 자동 인덱싱이 꺼졌거나 설정에서 빠진 루트는 OS 감시 핸들을
/// 놓는다(꺼진 동안의 이벤트는 어차피 버리고, 다시 켜면 보정 탐색이 변경을 잡는다).
/// 호출자가 설정 밖에서 직접 붙인 루트(`explicit_roots`)만 남긴다.
fn roots_to_unwatch(
    active_watched: &std::collections::HashSet<PathBuf>,
    settings: &dupesift_ipc::DaemonSettings,
    explicit_roots: &[PathBuf],
) -> Vec<PathBuf> {
    active_watched
        .iter()
        .filter(|path| {
            let keep = explicit_roots.contains(path)
                || (settings.auto_index && in_scan_folders(path, &settings.scan_folders));
            !keep
        })
        .cloned()
        .collect()
}

/// 아직 감시하지 않는 루트를 등록한다. 등록에 실패한 루트는 `watch_gap`에 남고, 그 뒤 등록에
/// 성공하면 돌려준다: 그 사이 생긴 파일은 이벤트가 없었으므로 호출자가 보정 탐색을 요청한다.
/// 처음부터 바로 붙은 새 루트는 초기 탐색이 다루므로 돌려주지 않는다.
fn register_dynamic_roots(
    folders: impl IntoIterator<Item = PathBuf>,
    active_watched: &mut std::collections::HashSet<PathBuf>,
    watch_gap: &mut std::collections::HashSet<PathBuf>,
    mut watch: impl FnMut(&Path) -> bool,
) -> Vec<PathBuf> {
    let mut rewatched = Vec::new();
    for path in folders {
        if active_watched.contains(&path) {
            continue;
        }
        if watch(&path) {
            if watch_gap.remove(&path) {
                rewatched.push(path.clone());
            }
            active_watched.insert(path);
        } else {
            watch_gap.insert(path);
        }
    }
    rewatched
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn run_event_loop<M, W>(
    rx: &Receiver<notify::Result<Event>>,
    config: &WatchConfig,
    db: &mut Database,
    shutdown: &ShutdownToken,
    mut watcher: Option<&mut RecommendedWatcher>,
    initial_roots: &[PathBuf],
    monotonic_ns: M,
    wall_clock: W,
) -> Result<WatchStats>
where
    M: Fn() -> i64,
    W: Fn() -> i64,
{
    const ONE_SEC_NS: i64 = 1_000_000_000;

    let mut debouncer = Debouncer::new(config.quiet_period);
    let mut stats = WatchStats::default();

    if let Some(sink) = &config.recovery_sink {
        shutdown.inner.watch_wake.register(sink);
        if let Some(control) = &config.throttle_control {
            control.watch_wake.register(sink);
        }
    }
    let mut last_settings_check = monotonic_ns();
    let settings_generation = || {
        config
            .throttle_control
            .as_ref()
            .map(|control| control.settings_generation())
    };
    let mut seen_generation = settings_generation();
    let mut current_settings = crate::settings::load(db);
    let mut current_options = config.options.clone();
    let mut active_watched: std::collections::HashSet<PathBuf> =
        initial_roots.iter().cloned().collect();
    // 호출자가 설정 밖에서 직접 붙인 루트만 설정 변경과 무관하게 유지한다. 서버는 시작 시 설정 폴더를
    // 그대로 넘기므로, 그 루트도 설정에서 빠지거나 자동 인덱싱이 꺼지면 감시를 푼다.
    let explicit_roots = explicit_roots(initial_roots, &current_settings.scan_folders);
    // 감시 등록이 실패한 루트. 시작 때 붙지 못한 설정 폴더도 포함한다(호출자는 성공한 루트만 넘긴다).
    let mut watch_gap: std::collections::HashSet<PathBuf> = if watcher.is_some() {
        current_settings
            .scan_folders
            .iter()
            .filter(|_| current_settings.auto_index)
            .map(|folder| crate::scan_root_path(folder))
            .filter(|path| !active_watched.contains(path))
            .collect()
    } else {
        std::collections::HashSet::new()
    };
    let mut rewatched: Vec<PathBuf> = Vec::new();
    let mut last_reconcile: Option<i64> = None;
    let mut reconcile_cache = ReconcileCache::default();
    let mut recovery = crate::watch_recovery::WatchRecovery::default();
    if let Some(executor) = &config.scan_executor {
        recovery.sync(&current_settings, executor);
    }

    while !shutdown.is_triggered() {
        // 설정 세대를 알 수 있으면 바뀐 때(그리고 드문 안전망 주기)에만 DB를 읽는다.
        let generation = settings_generation();
        let settings_interval = if generation.is_some() {
            SETTINGS_SAFETY_RELOAD_NS
        } else {
            ONE_SEC_NS
        };
        if generation != seen_generation
            || monotonic_ns().saturating_sub(last_settings_check) >= settings_interval
        {
            last_settings_check = monotonic_ns();
            // 읽기 실패를 기본값(폴더 없음)으로 바꾸면 감시를 모두 풀게 된다. 지금 설정을 두고 다음 주기에 다시 읽는다.
            // 실패하면 세대를 본 것으로 치지 않아 다음 주기에 다시 읽는다.
            let new_settings = match crate::settings::try_load(db) {
                Ok(settings) => {
                    seen_generation = generation;
                    settings
                }
                Err(err) => {
                    tracing::warn!(error = %err, "watcher settings reload failed; keeping current settings");
                    current_settings.clone()
                }
            };
            current_settings.auto_index = new_settings.auto_index;
            current_settings
                .exclude_rules
                .clone_from(&new_settings.exclude_rules);
            if current_settings.scan_folders != new_settings.scan_folders {
                last_reconcile = None;
            }
            current_settings
                .scan_folders
                .clone_from(&new_settings.scan_folders);
            current_options.exclude_dirs = dupesift_scanner::default_excluded_dirs();
            current_options = current_options.with_excludes(&new_settings.exclude_rules);

            if let Some(ref mut w) = watcher {
                let folders = new_settings
                    .scan_folders
                    .iter()
                    .filter(|_| new_settings.auto_index)
                    .map(|folder| crate::scan_root_path(folder));
                rewatched.extend(register_dynamic_roots(
                    folders,
                    &mut active_watched,
                    &mut watch_gap,
                    |path| {
                        if w.watch(path, RecursiveMode::Recursive).is_err() {
                            tracing::warn!(path = %crate::redact::redact_fs_path(path), "could not dynamically watch path");
                            false
                        } else {
                            tracing::info!(path = %crate::redact::redact_fs_path(path), "dynamically watching for changes");
                            true
                        }
                    },
                ));

                for path in roots_to_unwatch(&active_watched, &new_settings, &explicit_roots) {
                    if w.unwatch(&path).is_err() {
                        tracing::warn!(path = %crate::redact::redact_fs_path(&path), "could not dynamically unwatch path");
                    } else {
                        tracing::info!(path = %crate::redact::redact_fs_path(&path), "dynamically unwatched path");
                        active_watched.remove(&path);
                    }
                }
            }
        }

        if let Some(executor) = &config.scan_executor {
            recovery.sync(&current_settings, executor);
            if let Some(paths) = config
                .watch_loss
                .as_ref()
                .and_then(|loss| loss.take_paths())
            {
                recovery.lost(&paths);
                stats.dirty_signals += 1;
            }
            // 감시가 없던 동안 생긴 파일은 이벤트가 없었다. 다시 붙은 루트를 한 번 보정 탐색한다.
            if !rewatched.is_empty() {
                recovery.lost(&rewatched);
                stats.dirty_signals += 1;
            }
        }
        rewatched.clear();

        // 모아 둔 변경·복구 대기가 없으면 파일 이벤트가 올 때까지 길게 잔다.
        let busy = debouncer.pending_len() > 0 || !recovery.is_clean();
        let wait = if busy {
            config.poll_interval
        } else {
            WATCH_QUIESCENT_WAIT.max(config.poll_interval)
        };
        match rx.recv_timeout(wait) {
            Ok(Ok(event)) if event.info() == Some(crate::watch_inbox::WAKE_INFO) => continue,
            Ok(first) => {
                let now = monotonic_ns();
                let auto_index = current_settings.auto_index;
                let options = &current_options;
                record_loss(&first, auto_index, options, &mut recovery);
                record_event(first, &mut stats, &mut debouncer, auto_index, now, options);
                let drain = drain_available_with_recovery(
                    rx,
                    &mut stats,
                    &mut debouncer,
                    auto_index,
                    now,
                    options,
                    &mut recovery,
                );
                if let Err(TryRecvError::Disconnected) = drain {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if shutdown.is_triggered() {
            break;
        }
        if let Some(paths) = debouncer.take_overflow() {
            recovery.lost(&paths);
            stats.dirty_signals += 1;
        }
        let ready = debouncer.drain_ready(monotonic_ns());
        let ready = live_pending_changes(
            ready,
            &current_settings,
            &current_options,
            config.scan_executor.is_some(),
        );
        // 일시 오류(DB Busy 등)로 감시 루프를 끝내지 않는다. 반영 못 한 변경은 다시 쌓아 다음 주기에 낸다.
        match observed_event_changes(db, &ready, &current_settings.scan_folders, &active_watched)
            .and_then(|observed| enqueue_batch(db, &observed, config, &wall_clock))
        {
            Ok(n) => stats.changes_enqueued += n,
            Err(err) => {
                tracing::warn!(error = %err, pending = ready.len(), "watch enqueue failed; will retry");
                let now = monotonic_ns();
                for change in ready {
                    debouncer.record(change.path, change.change, now);
                }
            }
        }
        if let Some(executor) = &config.scan_executor {
            recovery.tick(executor, config.recovery_sink.as_ref(), config.quiet_period);
        }

        let now_mono = monotonic_ns();
        let reconcile_due =
            last_reconcile.is_none_or(|t| now_mono.saturating_sub(t) >= RECONCILE_INTERVAL_NS);
        if reconcile_due && current_settings.auto_index {
            tracing::debug!(
                ?stats,
                dropped = config.watch_loss.as_ref().map_or(0, |loss| loss.dropped()),
                channel_limit = crate::watch_inbox::CHANNEL_LIMIT,
                pending_limit = PENDING_LIMIT,
                pending_bytes_limit = PENDING_BYTES_LIMIT,
                "watcher stats summary"
            );
            last_reconcile = Some(now_mono);
            let mut reconcile_roots = active_watched.clone();
            for folder in &current_settings.scan_folders {
                reconcile_roots.insert(crate::scan_root_path(folder));
            }
            match reconcile_watched_roots(
                db,
                &reconcile_roots,
                &mut reconcile_cache,
                std::time::SystemTime::now(),
            ) {
                Ok(removes) => match enqueue_batch(db, &removes, config, &wall_clock) {
                    Ok(n) => {
                        stats.changes_enqueued += n;
                        if n > 0 {
                            tracing::info!(
                                purged = n,
                                "reconcile: files missing from disk soft-deleted"
                            );
                        }
                    }
                    Err(err) => tracing::warn!(error = %err, "reconcile enqueue failed"),
                },
                Err(err) => tracing::warn!(error = %err, "reconcile sweep failed"),
            }
        }
    }
    // 종료 시 아직 쓰는 중인 파일을 강제 등록하지 않는다. 다음 시작의 보정 탐색이 복구한다.
    let remaining = if shutdown.is_triggered() {
        Vec::new()
    } else {
        debouncer.drain_all()
    };
    let remaining = live_pending_changes(
        remaining,
        &current_settings,
        &current_options,
        config.scan_executor.is_some(),
    );
    let remaining = observed_event_changes(
        db,
        &remaining,
        &current_settings.scan_folders,
        &active_watched,
    )?;
    stats.changes_enqueued += enqueue_batch(db, &remaining, config, &wall_clock)?;
    tracing::info!(
        ?stats,
        dropped = config.watch_loss.as_ref().map_or(0, |loss| loss.dropped()),
        "watcher shutdown summary"
    );
    Ok(stats)
}

// 자동 감시의 삭제 이벤트도 보정과 같은 관측을 거친다. 수동 제거는 이 경로를 사용하지 않는다.
#[cfg(test)]
thread_local! { static EVENT_FULL_ROOT_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

fn live_pending_changes(
    mut changes: Vec<ChangeTask>,
    settings: &dupesift_ipc::DaemonSettings,
    options: &ScanOptions,
    strict_roots: bool,
) -> Vec<ChangeTask> {
    changes.retain(|change| {
        let path = change.path.to_native_path();
        settings.auto_index
            && (change.change == ChangeKind::Remove || !is_under_excluded_dir(&path, options))
            && (!strict_roots
                || settings.scan_folders.iter().any(|root| {
                    let root = NormalizedPath::from_storage(root.clone()).compare_key();
                    let key = change.path.compare_key();
                    key == root || key.starts_with(&format!("{}/", root.trim_end_matches('/')))
                }))
    });
    changes
}

fn observed_event_changes(
    db: &Database,
    changes: &[ChangeTask],
    configured: &[String],
    watched: &std::collections::HashSet<PathBuf>,
) -> Result<Vec<ChangeTask>> {
    let under = |path: &NormalizedPath, root: &NormalizedPath| {
        let path = path.compare_key();
        let root = root.compare_key();
        path == root || path.starts_with(&format!("{}/", root.trim_end_matches('/')))
    };
    let roots: BTreeSet<_> = configured
        .iter()
        .map(NormalizedPath::new)
        .chain(watched.iter().map(NormalizedPath::new))
        .collect();
    let affected: Vec<_> = roots
        .iter()
        .filter(|root| {
            changes.iter().any(|change| {
                change.change == ChangeKind::Remove
                    && (under(&change.path, root) || under(root, &change.path))
            })
        })
        .collect();
    let mut result: Vec<_> = changes
        .iter()
        .filter(|change| {
            change.change != ChangeKind::Remove
                || !affected
                    .iter()
                    .any(|root| under(&change.path, root) || under(root, &change.path))
        })
        .cloned()
        .collect();
    let mut reports = Vec::new();
    for root in affected {
        let mut removals = Vec::new();
        let mut probe = crate::reconcile::MissingProbe::new(&root.to_native_path());
        if probe.observation == crate::reconcile::RootObservation::Unavailable {
            reports.push((root, BTreeSet::new(), removals));
            continue;
        }
        for change in changes
            .iter()
            .filter(|change| change.change == ChangeKind::Remove && under(&change.path, root))
        {
            let files = FilesRepo::new(db.conn());
            if files
                .find_by_path(&change.path)?
                .is_some_and(|file| file.deleted_at.is_none())
            {
                if probe.is_removed_file(&change.path.to_native_path()) {
                    removals.push(change.clone());
                }
            } else if probe.is_missing(&change.path.to_native_path()) {
                // 디렉터리 이벤트는 사라진 하위 범위만 조회한다.
                #[cfg(test)]
                if change.path.compare_key() == root.compare_key() {
                    EVENT_FULL_ROOT_QUERIES.with(|count| count.set(count.get() + 1));
                }
                for path in files.list_active_paths_under_root(&change.path)? {
                    if probe.is_missing(&path.to_native_path()) {
                        removals.push(ChangeTask {
                            path,
                            change: ChangeKind::Remove,
                            size_bytes: 0,
                        });
                    }
                }
            }
        }
        if probe.still_online() {
            probe.record_holds(db.conn(), false, crate::unix_now())?;
        } else {
            removals.clear();
        }
        let allowed: BTreeSet<_> = removals
            .iter()
            .map(|change| change.path.compare_key())
            .collect();
        reports.push((root, allowed, removals));
    }
    let mut confirmed = BTreeSet::new();
    for (_, _, removals) in &reports {
        for change in removals {
            let key = change.path.compare_key();
            // 중첩 루트 중 하나라도 보류하면 바깥 루트의 관측으로 우회하지 않는다.
            if reports
                .iter()
                .all(|(root, allowed, _)| !under(&change.path, root) || allowed.contains(&key))
                && confirmed.insert(key)
            {
                result.push(change.clone());
            }
        }
    }
    Ok(result)
}

fn record_event(
    item: notify::Result<Event>,
    stats: &mut WatchStats,
    debouncer: &mut Debouncer,
    auto_index: bool,
    now_ns: i64,
    options: &ScanOptions,
) {
    match item {
        Ok(event) if event.info() == Some(crate::watch_inbox::WAKE_INFO) => {}
        Ok(event) => {
            stats.events_seen += 1;
            if auto_index {
                for (path, change) in classify_event(&event, options) {
                    debouncer.record(path, change, now_ns);
                }
                stats.pending_peak = stats.pending_peak.max(debouncer.pending_len());
                stats.pending_bytes_peak = stats.pending_bytes_peak.max(debouncer.pending_bytes);
            }
        }
        Err(_) => {
            tracing::warn!("filesystem watch error; continuing");
        }
    }
}

#[cfg(test)]
fn drain_available(
    rx: &Receiver<notify::Result<Event>>,
    stats: &mut WatchStats,
    debouncer: &mut Debouncer,
    auto_index: bool,
    now_ns: i64,
    options: &ScanOptions,
) -> std::result::Result<(), TryRecvError> {
    drain_available_with_recovery(
        rx,
        stats,
        debouncer,
        auto_index,
        now_ns,
        options,
        &mut crate::watch_recovery::WatchRecovery::default(),
    )
}

fn record_loss(
    item: &notify::Result<Event>,
    enabled: bool,
    options: &ScanOptions,
    recovery: &mut crate::watch_recovery::WatchRecovery,
) {
    if enabled {
        match item {
            Ok(event) if event.need_rescan() => recovery.lost(&event.paths),
            Ok(event) => recovery.arrived(&arrived_directories(event, options)),
            Err(_) => recovery.lost(&[]),
        }
    }
}

/// Non-empty directories that were moved in or created under a watched root. The OS reports only
/// the directory, not the videos already inside it, so their root needs a recovery scan.
fn arrived_directories(event: &Event, options: &ScanOptions) -> Vec<PathBuf> {
    let candidates: &[PathBuf] = match &event.kind {
        EventKind::Create(CreateKind::File) => return Vec::new(),
        EventKind::Create(_)
        | EventKind::Modify(ModifyKind::Name(
            RenameMode::To | RenameMode::Any | RenameMode::Other,
        )) => &event.paths,
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
            event.paths.get(1..2).unwrap_or_default()
        }
        _ => return Vec::new(),
    };
    candidates
        .iter()
        .filter(|path| {
            !is_video(path, options)
                && !is_under_excluded_dir(path, options)
                && !path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| options.is_excluded_dir_name(name))
                && std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_some())
        })
        .cloned()
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn drain_available_with_recovery(
    rx: &Receiver<notify::Result<Event>>,
    stats: &mut WatchStats,
    debouncer: &mut Debouncer,
    auto_index: bool,
    now_ns: i64,
    options: &ScanOptions,
    recovery: &mut crate::watch_recovery::WatchRecovery,
) -> std::result::Result<(), TryRecvError> {
    let started = Instant::now();
    for _ in 0..DRAIN_EVENT_LIMIT {
        match rx.try_recv() {
            Ok(item) => {
                record_loss(&item, auto_index, options, recovery);
                record_event(item, stats, debouncer, auto_index, now_ns, options);
                if started.elapsed() >= DRAIN_TIME_LIMIT {
                    break;
                }
            }
            Err(err) => {
                stats.max_drain_us = stats.max_drain_us.max(started.elapsed().as_micros());
                return if err == TryRecvError::Empty {
                    Ok(())
                } else {
                    Err(err)
                };
            }
        }
    }
    stats.max_drain_us = stats.max_drain_us.max(started.elapsed().as_micros());
    Ok(())
}

fn enqueue_batch<W: Fn() -> i64>(
    db: &mut Database,
    changes: &[ChangeTask],
    config: &WatchConfig,
    wall_clock: &W,
) -> Result<usize> {
    if let Some(control) = &config.throttle_control {
        return enqueue_changes_guarded(
            db,
            changes,
            &config.task_kind,
            config.priority,
            wall_clock(),
            control,
        );
    }
    enqueue_changes(
        db,
        changes,
        &config.task_kind,
        config.priority,
        wall_clock(),
    )
}

#[must_use]
pub fn monotonic_ns_since(start: Instant) -> i64 {
    i64::try_from(start.elapsed().as_nanos()).unwrap_or(i64::MAX)
}

pub struct FileWatcher {
    watcher: RecommendedWatcher,
    rx: Receiver<notify::Result<Event>>,
    config: WatchConfig,
    roots: Vec<PathBuf>,
}

impl FileWatcher {
    pub fn new(mut config: WatchConfig) -> Result<Self> {
        let (sink, rx) = crate::watch_inbox::EventSink::channel(crate::watch_inbox::CHANNEL_LIMIT);
        let sink = std::sync::Arc::new(sink);
        config.watch_loss = Some(sink.loss.clone());
        config.recovery_sink = Some(sink.clone());
        let watcher = notify::recommended_watcher(move |res| {
            sink.send(res);
        })
        .map_err(|err| notify_err(&err))?;
        Ok(Self {
            watcher,
            rx,
            config,
            roots: Vec::new(),
        })
    }

    pub fn watch(&mut self, root: &Path) -> Result<()> {
        self.watcher
            .watch(root, RecursiveMode::Recursive)
            .map_err(|err| notify_err(&err))?;
        self.roots.push(root.to_path_buf());
        Ok(())
    }

    pub fn run(&mut self, db: &mut Database, shutdown: &ShutdownToken) -> Result<WatchStats> {
        let start = Instant::now();
        run_event_loop(
            &self.rx,
            &self.config,
            db,
            shutdown,
            Some(&mut self.watcher),
            &self.roots,
            move || monotonic_ns_since(start),
            crate::unix_now,
        )
    }
}

#[test]
fn quiescent_watcher_wakes_for_settings_and_shutdown() {
    let control = std::sync::Arc::new(crate::ThrottleControl::default());
    let shutdown = ShutdownToken::new();
    let token = shutdown.clone();
    let (sink, rx) = crate::EventSink::channel(4);
    let config = WatchConfig {
        recovery_sink: Some(std::sync::Arc::new(sink)),
        throttle_control: Some(control.clone()),
        ..WatchConfig::default()
    };
    let (tx, ticks) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut db = dupesift_db::open_in_memory().unwrap();
        run_event_loop(
            &rx,
            &config,
            &mut db,
            &token,
            None,
            &[],
            || {
                tx.send(()).unwrap();
                0
            },
            crate::unix_now,
        )
        .unwrap()
    });
    // Initial timestamp and first generation check, immediately before recv_timeout.
    ticks.recv().unwrap();
    ticks.recv().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let start = Instant::now();
    control.queue_settings(dupesift_ipc::DaemonSettings::default());
    ticks.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(start.elapsed() < Duration::from_secs(1), "settings wake");
    std::thread::sleep(Duration::from_millis(20));
    let start = Instant::now();
    shutdown.trigger();
    assert_eq!(worker.join().unwrap().events_seen, 0);
    assert!(start.elapsed() < Duration::from_secs(1), "shutdown wake");
}

fn notify_err(err: &notify::Error) -> Error {
    // notify의 Display에는 원본 경로가 붙으므로 종류만 외부 로그로 전달한다.
    let message = match &err.kind {
        notify::ErrorKind::Io(error) => format!("filesystem watch error: {:?}", error.kind()),
        _ => "filesystem watch error".to_owned(),
    };
    Error::Io(std::io::Error::other(message))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use dupesift_db::repo::{TaskQueueRepo, TaskState};

    /// A root that could not be watched is reported once when its watch finally attaches, so
    /// the loop reconciles the files created meanwhile; a root that attaches at once is not.
    #[test]
    fn a_root_that_attaches_after_a_failed_watch_is_reported_once() {
        use std::collections::HashSet;
        use std::path::PathBuf;

        let fresh = PathBuf::from("/synthetic/fresh");
        let flaky = PathBuf::from("/synthetic/flaky");
        let mut watched = HashSet::new();
        let mut gap = HashSet::from([PathBuf::from("/synthetic/startup-miss")]);
        let roots = || {
            vec![
                fresh.clone(),
                flaky.clone(),
                PathBuf::from("/synthetic/startup-miss"),
            ]
        };

        let up = super::register_dynamic_roots(roots(), &mut watched, &mut gap, |p| p == fresh);
        assert!(
            up.is_empty(),
            "fresh attached at once: initial scan covers it"
        );
        assert_eq!(gap.len(), 2, "flaky and the startup miss wait: {gap:?}");

        let up = super::register_dynamic_roots(roots(), &mut watched, &mut gap, |_| true);
        let up: HashSet<_> = up.into_iter().collect();
        assert_eq!(
            up,
            HashSet::from([flaky.clone(), PathBuf::from("/synthetic/startup-miss")])
        );
        assert!(gap.is_empty());

        let up = super::register_dynamic_roots(roots(), &mut watched, &mut gap, |_| true);
        assert!(up.is_empty(), "reported once");
    }

    fn indexed_pending_files(db: &mut dupesift_db::Database, count: i64) {
        db.transaction(|conn| {
            conn.execute(
                "INSERT INTO fingerprint_blobs(id,hash,data) VALUES(1,x'01',x'00')",
                [],
            )
            .unwrap();
            let mut file_stmt = conn
                .prepare(
                    "INSERT INTO files(id,path,path_key,size_bytes,mtime_ns,duration_ms,first_seen_at,last_seen_at) \
                     VALUES(?1,?2,?2,1,1,1000,1,1)",
                )
                .unwrap();
            let mut ref_stmt = conn
                .prepare(
                    "INSERT INTO fingerprint_refs(file_id,tier1_id,format_version,created_at) \
                     VALUES(?1,1,3,1)",
                )
                .unwrap();
            for id in 1..=count {
                file_stmt
                    .execute(rusqlite::params![
                        id,
                        format!("/synthetic/feeder/{id:05}.mp4")
                    ])
                    .unwrap();
                ref_stmt.execute([id]).unwrap();
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn learned_backfill_feeder_honors_target_and_preserves_pending_on_pause() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        indexed_pending_files(&mut db, 300);
        let control = Arc::new(crate::ThrottleControl::default());
        control.set_precise_scan(true);
        control.request_learned_backfill();
        let mut feeder = super::BackfillFeeder::default();

        let fed = feeder
            .feed_due(
                &mut db,
                "scan",
                1,
                &control,
                crate::AnalysisRequirements::default(),
                true,
            )
            .unwrap();
        assert_eq!(fed.learned_queued, super::BACKFILL_TARGET);
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_at_priority("scan", super::LEARNED_BACKFILL_PRIORITY)
                .unwrap(),
            super::BACKFILL_TARGET as u64
        );
        assert_eq!(
            feeder
                .feed_due(
                    &mut db,
                    "scan",
                    2,
                    &control,
                    crate::AnalysisRequirements::default(),
                    true,
                )
                .unwrap()
                .learned_queued,
            0,
            "a queue above the low watermark must not be refilled"
        );

        TaskQueueRepo::new(db.conn())
            .dequeue_next_at_priority("scan", super::LEARNED_BACKFILL_PRIORITY, 2)
            .unwrap()
            .expect("one learned task must be running before pause");
        control.set_precise_paused(true);
        feeder
            .feed_due(
                &mut db,
                "scan",
                3,
                &control,
                crate::AnalysisRequirements::default(),
                true,
            )
            .unwrap();
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_at_priority("scan", super::LEARNED_BACKFILL_PRIORITY)
                .unwrap(),
            255,
            "pause stops refill but preserves deduplicated watcher work until the normal drain"
        );
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_by_state(TaskState::Running)
                .unwrap(),
            1
        );

        control.set_precise_paused(false);
        control.request_learned_backfill();
        feeder
            .feed_due(
                &mut db,
                "scan",
                4,
                &control,
                crate::AnalysisRequirements::default(),
                true,
            )
            .unwrap();
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_at_priority("scan", super::LEARNED_BACKFILL_PRIORITY)
                .unwrap(),
            255,
            "resume does not duplicate the surviving pending or running work"
        );

        control.set_precise_scan(false);
        feeder
            .feed_due(
                &mut db,
                "scan",
                5,
                &control,
                crate::AnalysisRequirements::default(),
                true,
            )
            .unwrap();
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_at_priority("scan", super::LEARNED_BACKFILL_PRIORITY)
                .unwrap(),
            255,
            "turning learned OFF preserves bounded pending Upserts for pHash indexing"
        );
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_by_state(TaskState::Running)
                .unwrap(),
            1
        );
    }

    #[test]
    fn paused_run_does_not_refill_learned_rows() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        indexed_pending_files(&mut db, 300);
        let control = crate::ThrottleControl::default();
        control.set_precise_scan(true);
        control.request_learned_backfill();
        let mut feeder = super::BackfillFeeder::default();
        feeder
            .feed_due(
                &mut db,
                "scan",
                1,
                &control,
                crate::AnalysisRequirements::default(),
                true,
            )
            .unwrap();
        control.set_precise_scan(false);
        control.request_analysis_backfill();
        feeder
            .feed_due(
                &mut db,
                "scan",
                2,
                &control,
                crate::AnalysisRequirements::default(),
                false,
            )
            .unwrap();
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_at_priority("scan", super::LEARNED_BACKFILL_PRIORITY)
                .unwrap(),
            super::BACKFILL_TARGET as u64
        );
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_at_priority("scan", crate::indexing::BASE_BACKFILL_PRIORITY)
                .unwrap(),
            0
        );
    }

    #[test]
    fn learned_backfill_cursor_survives_restart_and_new_files_without_duplicates() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        indexed_pending_files(&mut db, 300);
        let control = Arc::new(crate::ThrottleControl::default());
        control.set_precise_scan(true);
        control.request_learned_backfill();
        let mut first = super::BackfillFeeder::default();
        first
            .feed_due(
                &mut db,
                "scan",
                1,
                &control,
                crate::AnalysisRequirements::default(),
                true,
            )
            .unwrap();
        {
            let repo = TaskQueueRepo::new(db.conn());
            let queued = repo
                .list_active_payloads_for_paths(
                    "scan",
                    &(1..=300)
                        .map(|id| NormalizedPath::new(format!("/synthetic/feeder/{id:05}.mp4")))
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            assert_eq!(queued.len(), super::BACKFILL_TARGET);
            for (task_id, _) in queued {
                repo.mark_done(task_id, 2).unwrap();
            }
        }
        db.transaction(|conn| {
            conn.execute(
                "INSERT INTO learned_embeddings\
                 (file_id,model_id,status,content_hash,sample_count,dims,scale,blob,reused,attempts,error,created_at)\
                 SELECT id,?1,'DONE',NULL,0,0,0,x'',0,0,NULL,2 \
                 FROM files WHERE id <= 256",
                [crate::precise::model::MODEL_ID],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO files(id,path,path_key,size_bytes,mtime_ns,duration_ms,first_seen_at,last_seen_at) \
                 VALUES(301,'/synthetic/feeder/00301.mp4','/synthetic/feeder/00301.mp4',1,1,1000,1,1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO fingerprint_refs(file_id,tier1_id,format_version,created_at) \
                 VALUES(301,1,3,1)",
                [],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();

        control.request_learned_backfill();
        let mut restarted = super::BackfillFeeder::default();
        let fed = restarted
            .feed_due(
                &mut db,
                "scan",
                3,
                &control,
                crate::AnalysisRequirements::default(),
                true,
            )
            .unwrap();
        assert_eq!(
            fed.learned_queued, 45,
            "restart fills the remainder plus a new file"
        );
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .list_by_state(TaskState::Pending)
                .unwrap()
                .len(),
            45
        );
    }

    #[test]
    fn learned_model_change_resets_the_feeder_cursor() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        indexed_pending_files(&mut db, 300);
        let control = Arc::new(Mutex::new(crate::ThrottleControl::default()));
        {
            let control = control.lock().unwrap();
            control.set_precise_scan(true);
            control.request_learned_backfill();
        }
        let control = Arc::try_unwrap(control).ok().unwrap().into_inner().unwrap();
        let mut feeder = super::BackfillFeeder::default();
        feeder
            .feed_due(
                &mut db,
                "scan",
                1,
                &control,
                crate::AnalysisRequirements::default(),
                true,
            )
            .unwrap();
        control.set_precise_model_id("model-b".into());
        let queued = feeder
            .feed_due(
                &mut db,
                "scan",
                2,
                &control,
                crate::AnalysisRequirements::default(),
                true,
            )
            .unwrap();
        assert_eq!(
            queued.learned_queued, 0,
            "the active first page is still deduplicated"
        );
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_at_priority("scan", super::LEARNED_BACKFILL_PRIORITY)
                .unwrap(),
            256
        );
    }

    #[test]
    fn analysis_backfill_feeder_restarts_after_cursor_and_catches_new_files() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        indexed_pending_files(&mut db, 300);
        db.conn()
            .execute("DELETE FROM fingerprint_refs WHERE file_id <= 300", [])
            .unwrap();
        let control = crate::ThrottleControl::default();
        control.request_analysis_backfill();
        let mut feeder = super::BackfillFeeder::default();
        assert_eq!(
            feeder
                .feed_due(
                    &mut db,
                    "scan",
                    1,
                    &control,
                    crate::AnalysisRequirements::default(),
                    true,
                )
                .unwrap()
                .analysis_queued,
            super::BACKFILL_TARGET
        );

        db.transaction(|conn| {
            conn.execute(
                "UPDATE task_queue SET state='DONE',finished_at=2 \
                 WHERE priority=?1",
                [crate::indexing::BASE_BACKFILL_PRIORITY],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO fingerprint_blobs(id,hash,data) \
                 SELECT 1,x'02',x'00' WHERE NOT EXISTS(SELECT 1 FROM fingerprint_blobs WHERE id=1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO fingerprint_refs(file_id,tier1_id,format_version,created_at) \
                 SELECT id,1,3,2 FROM files WHERE id<=256",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO files(id,path,path_key,size_bytes,mtime_ns,duration_ms,first_seen_at,last_seen_at) \
                 VALUES(301,'/synthetic/feeder/00301.mp4','/synthetic/feeder/00301.mp4',1,1,1000,1,1)",
                [],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();

        control.request_analysis_backfill();
        let mut restarted = super::BackfillFeeder::default();
        let fed = restarted
            .feed_due(
                &mut db,
                "scan",
                3,
                &control,
                crate::AnalysisRequirements::default(),
                true,
            )
            .unwrap();
        assert_eq!(fed.analysis_queued, 45);
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_at_priority("scan", crate::indexing::BASE_BACKFILL_PRIORITY)
                .unwrap(),
            45
        );
    }

    #[test]
    #[ignore = "manual 30k-file cursor-vs-demand measurement"]
    fn learned_cursor_batches_30k_measurement() {
        use std::time::Instant;

        let mut db = dupesift_db::open_in_memory().unwrap();
        indexed_pending_files(&mut db, 30_000);
        let started = Instant::now();
        let mut after = FileId(0);
        let mut transactions = 0;
        loop {
            let page = super::enqueue_learned_backfill_after(
                &mut db,
                "scan",
                1,
                crate::precise::model::MODEL_ID,
                after,
                super::BACKFILL_TARGET,
            )
            .unwrap();
            if page.examined == 0 {
                break;
            }
            transactions += 1;
            after = page.last_file_id;
        }
        let pending = TaskQueueRepo::new(db.conn())
            .count_pending_at_priority("scan", super::LEARNED_BACKFILL_PRIORITY)
            .unwrap();
        eprintln!(
            "CURSOR_30K wall_ms={} pending_peak={} write_transactions={transactions}",
            started.elapsed().as_millis(),
            pending
        );
    }

    #[test]
    #[ignore = "manual 30k-file cursor-vs-demand measurement"]
    fn learned_demand_feeder_30k_measurement() {
        use std::time::Instant;

        let mut db = dupesift_db::open_in_memory().unwrap();
        indexed_pending_files(&mut db, 30_000);
        let control = crate::ThrottleControl::default();
        control.set_precise_scan(true);
        control.request_learned_backfill();
        let mut feeder = super::BackfillFeeder::default();
        let mut page_transactions = 0;
        let mut pending_peak = 0_u64;
        let started = Instant::now();
        loop {
            let fed = feeder
                .feed_due(
                    &mut db,
                    "scan",
                    1,
                    &control,
                    crate::AnalysisRequirements::default(),
                    true,
                )
                .unwrap();
            page_transactions += usize::from(fed.learned_queued > 0);
            let pending = TaskQueueRepo::new(db.conn())
                .list_by_state(TaskState::Pending)
                .unwrap();
            pending_peak = pending_peak.max(pending.len() as u64);
            if !feeder.learned_active {
                break;
            }
            let consume = pending
                .len()
                .saturating_sub(super::BACKFILL_LOW_WATERMARK - 1)
                .max(1)
                .min(pending.len());
            let ids: Vec<i64> = pending
                .into_iter()
                .take(consume)
                .map(|task| task.id)
                .collect();
            TaskQueueRepo::new(db.conn()).delete_batch(&ids).unwrap();
        }
        eprintln!(
            "DEMAND_30K wall_ms={} pending_peak={} feeder_write_transactions={}",
            started.elapsed().as_millis(),
            pending_peak,
            page_transactions
        );
    }

    #[test]
    fn cancelled_last_rewalk_commit_does_not_complete_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = NormalizedPath::new(dir.path());
        let mut db = dupesift_db::open_in_memory().unwrap();
        let checkpoint = dupesift_db::repo::ScanCheckpointRepo::new(db.conn());
        checkpoint
            .begin(
                root.as_str(),
                &dupesift_core::encode(&Vec::<String>::new()).unwrap(),
            )
            .unwrap();
        checkpoint
            .finish_directory(root.as_str(), root.as_str())
            .unwrap();
        let cancelled = std::cell::Cell::new(false);
        assert_eq!(
            super::enqueue_scan_until(
                &mut db,
                &[dir.path().to_path_buf()],
                "scan",
                1,
                &[],
                &|| cancelled.get(),
                &std::sync::atomic::AtomicU64::new(0),
                false,
                &|| cancelled.set(true),
            )
            .unwrap(),
            0
        );
        assert!(cancelled.get());
        let completed: i64 = db
            .conn()
            .query_row("SELECT completed FROM scan_runs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            completed, 0,
            "cancellation at the final commit leaves the run resumable"
        );
    }

    #[test]
    fn cold_scan_starts_outlier_before_lexically_earlier_paths() {
        let root = tempfile::tempdir().unwrap();
        for (name, len) in [("a.mp4", 2), ("b.mp4", 1), ("z.mp4", 10)] {
            std::fs::write(root.path().join(name), vec![1_u8; len]).unwrap();
        }
        let mut db = dupesift_db::open_in_memory().unwrap();
        super::enqueue_scan_until(
            &mut db,
            &[root.path().to_path_buf()],
            "scan",
            1,
            &[],
            &|| false,
            &std::sync::atomic::AtomicU64::new(0),
            false,
            &|| {},
        )
        .unwrap();
        let repo = dupesift_db::repo::TaskQueueRepo::new(db.conn());
        for expected in ["z.mp4", "a.mp4", "b.mp4"] {
            let task = repo.dequeue_next("scan", 1).unwrap().unwrap();
            let change = super::ChangeTask::from_payload(&task.payload.unwrap()).unwrap();
            assert!(change.path.as_str().ends_with(expected));
        }
    }

    #[test]
    fn scan_outlier_promotion_preserves_other_arrivals() {
        let mut batch = [1, 2, 3, 12, 4].map(|size_bytes| super::ChangeTask {
            path: dupesift_core::NormalizedPath::new(format!("/synthetic/{size_bytes}.mp4")),
            change: super::ChangeKind::Upsert,
            size_bytes,
        });
        super::promote_scan_outlier(&mut batch);
        assert_eq!(batch.each_ref().map(|x| x.size_bytes), [12, 1, 2, 3, 4]);
        batch[0].size_bytes = 1;
        super::promote_scan_outlier(&mut batch);
        assert_eq!(batch.each_ref().map(|x| x.size_bytes), [1, 1, 2, 3, 4]);
    }

    #[test]
    fn scan_batch_commit_wakes_with_visible_rows_before_scan_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("synthetic");
        std::fs::create_dir(&root).unwrap();
        for n in 0..513 {
            std::fs::write(root.join(format!("scene-{n}.mp4")), b"x").unwrap();
        }
        let path = dir.path().join("scan.db");
        let mut db = dupesift_db::open_file(&path).unwrap();
        let observer = dupesift_db::open_file(&path).unwrap();
        let visible = std::sync::Mutex::new(Vec::new());
        super::enqueue_scan_until(
            &mut db,
            &[root],
            "scan",
            1,
            &[],
            &|| false,
            &std::sync::atomic::AtomicU64::new(0),
            false,
            &|| {
                visible.lock().unwrap().push(
                    dupesift_db::repo::TaskQueueRepo::new(observer.conn())
                        .count_pending_by_kind("scan")
                        .unwrap(),
                );
            },
        )
        .unwrap();
        assert_eq!(*visible.lock().unwrap(), vec![512, 513]);
    }
    #[test]
    fn committed_queue_changes_wake_the_coordinator() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let control = crate::ThrottleControl::default();
        let count = super::enqueue_changes_guarded(
            &mut db,
            &[super::ChangeTask {
                path: dupesift_core::NormalizedPath::new("/synthetic/wake.mp4"),
                change: super::ChangeKind::Upsert,
                size_bytes: 1,
            }],
            "scan",
            0,
            1,
            &control,
        )
        .unwrap();
        assert_eq!(count, 1);
        let control = std::sync::Arc::new(control);
        let wake_control = std::sync::Arc::clone(&control);
        let (done, completed) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            wake_control
                .coordinator_wake
                .wait(std::time::Duration::from_secs(60));
            done.send(()).unwrap();
        });
        let signalled = completed.recv_timeout(std::time::Duration::from_secs(5));
        control.coordinator_wake.notify();
        waiter.join().unwrap();
        signalled.expect("커밋된 큐 변경 이벤트가 coordinator 대기를 끝내야 한다");
    }
    use super::*;
    use notify::event::{CreateKind, DataChange, MetadataKind, RemoveKind};
    use std::path::PathBuf;

    const SEC_NS: i64 = 1_000_000_000;

    #[test]
    fn watch_errors_do_not_expose_original_paths() {
        let path = PathBuf::from("/synthetic/private-library/secret.mp4");
        let error = notify::Error::generic("watch failed").add_path(path);
        assert!(!notify_err(&error).to_string().contains("private-library"));
    }

    #[test]
    fn event_storm_bounds_memory() {
        let mut pending = Debouncer::new(Duration::from_secs(10));
        for i in 0..20_000 {
            pending.record(
                NormalizedPath::new(format!("/lib/{i}.mp4")),
                ChangeKind::Upsert,
                0,
            );
        }
        assert!(pending.pending_len() <= 4096);
        assert!(pending.overflowed);
        let mut pending = Debouncer::new(Duration::from_secs(10));
        for i in 0..1000 {
            pending.record(
                NormalizedPath::new(format!("/lib/{i}/{}.mp4", "a".repeat(8000))),
                ChangeKind::Upsert,
                0,
            );
        }
        assert!(pending.pending_bytes <= PENDING_BYTES_LIMIT);
        assert!(pending.overflowed);
        pending.drain_all();
        assert_eq!(pending.pending_bytes, 0);
    }

    #[test]
    fn recovery_defers_files_that_are_still_being_written() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("writing.mp4"), b"in progress").unwrap();
        let mut db = dupesift_db::open_in_memory().unwrap();
        let (sink, rx) = crate::watch_inbox::EventSink::channel(4);
        let result = enqueue_recovery_until(
            &mut db,
            &[dir.path().to_path_buf()],
            "scan",
            1,
            &[],
            &|| false,
            &std::sync::atomic::AtomicU64::new(0),
            &sink,
        );
        assert_eq!(result.unwrap(), 1);
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_by_kind("scan")
                .unwrap(),
            0
        );
        let mut pending = Debouncer::new(Duration::from_nanos(100));
        let mut stats = WatchStats::default();
        record_event(
            rx.try_recv().unwrap(),
            &mut stats,
            &mut pending,
            true,
            0,
            &ScanOptions::default(),
        );
        for now in [50, 100, 150] {
            record_event(
                Ok(create_event(
                    dir.path().join("writing.mp4").to_str().unwrap(),
                )),
                &mut stats,
                &mut pending,
                true,
                now,
                &ScanOptions::default(),
            );
            assert!(pending.drain_ready(now + 99).is_empty());
        }
        assert_eq!(pending.drain_ready(250).len(), 1);
    }

    #[test]
    fn continuous_events_allow_shutdown_and_enqueue() {
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..5000 {
            tx.send(Ok(create_event("/lib/a.mp4"))).unwrap();
        }
        let mut pending = Debouncer::new(Duration::ZERO);
        let mut stats = WatchStats::default();
        drain_available(
            &rx,
            &mut stats,
            &mut pending,
            true,
            0,
            &ScanOptions::default(),
        )
        .unwrap();
        assert!(
            stats.events_seen <= 256,
            "제어 확인 전에 전체 입력을 소비하지 않는다"
        );
        assert_eq!(pending.drain_ready(0).len(), 1);
        assert!(rx.try_recv().is_ok());

        // 송신이 계속되는 실제 루프에서도 조용해진 파일 등록과 종료가 진행돼야 한다.
        let (sink, rx) = crate::watch_inbox::EventSink::channel(512);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let shutdown = ShutdownToken::new();
        let token = shutdown.clone();
        let finish = stop.clone();
        let producer = std::thread::spawn(move || {
            sink.send(Ok(create_event("/lib/quiet.mp4")));
            while !finish.load(std::sync::atomic::Ordering::Relaxed) {
                sink.send(Ok(create_event("/lib/busy.mp4")));
                std::thread::yield_now();
            }
        });
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        // A file DB so this thread can see the enqueue: a fixed wait before shutdown was too short on a
        // busy CI runner (Linux CI, run 42571563964, enqueued nothing in 200 ms).
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("watch.db");
        let probe = dupesift_db::open_file(&db_path).unwrap();
        crate::settings::save(
            &probe,
            &dupesift_ipc::DaemonSettings {
                auto_index: true,
                ..Default::default()
            },
        )
        .unwrap();
        let consumer_path = db_path.clone();
        let consumer = std::thread::spawn(move || {
            let mut db = dupesift_db::open_file(&consumer_path).unwrap();
            let config = WatchConfig {
                quiet_period: Duration::from_millis(10),
                ..Default::default()
            };
            let start = Instant::now();
            let stats = run_event_loop(
                &rx,
                &config,
                &mut db,
                &token,
                None,
                &[],
                || monotonic_ns_since(start),
                || 1,
            )
            .unwrap();
            done_tx.send(stats).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let queued: i64 = probe
                .conn()
                .query_row("SELECT COUNT(1) FROM task_queue", [], |row| row.get(0))
                .unwrap();
            if queued > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        shutdown.trigger();
        let result = done_rx.recv_timeout(Duration::from_secs(2));
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        producer.join().unwrap();
        consumer.join().unwrap();
        let stats = result.expect("폭주 중에도 종료를 관측한다");
        assert!(stats.changes_enqueued >= 1, "조용해진 파일을 등록한다");
    }

    #[test]
    fn transient_enqueue_failure_keeps_the_loop_and_retries_the_change() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("watch.db");
        let probe = dupesift_db::open_file(&db_path).unwrap();
        crate::settings::save(
            &probe,
            &dupesift_ipc::DaemonSettings {
                auto_index: true,
                ..Default::default()
            },
        )
        .unwrap();
        // Another writer holds the database, so the watcher's enqueue fails with a busy error.
        probe.conn().execute_batch("BEGIN EXCLUSIVE").unwrap();
        let (sink, rx) = crate::watch_inbox::EventSink::channel(16);
        sink.send(Ok(create_event("/lib/held.mp4")));
        let shutdown = ShutdownToken::new();
        let token = shutdown.clone();
        let consumer_path = db_path.clone();
        let consumer = std::thread::spawn(move || {
            let mut db = dupesift_db::open_file(&consumer_path).unwrap();
            db.conn().busy_timeout(Duration::ZERO).unwrap();
            let config = WatchConfig {
                quiet_period: Duration::from_millis(10),
                poll_interval: Duration::from_millis(5),
                ..Default::default()
            };
            let start = Instant::now();
            run_event_loop(
                &rx,
                &config,
                &mut db,
                &token,
                None,
                &[],
                || monotonic_ns_since(start),
                || 1,
            )
        });
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !consumer.is_finished(),
            "a busy enqueue must not end the watch loop"
        );
        probe.conn().execute_batch("COMMIT").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut queued = 0i64;
        while Instant::now() < deadline {
            queued = probe
                .conn()
                .query_row("SELECT COUNT(1) FROM task_queue", [], |row| row.get(0))
                .unwrap();
            if queued > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        shutdown.trigger();
        drop(sink);
        let stats = consumer.join().unwrap().expect("loop ends cleanly");
        assert_eq!(queued, 1, "the change is enqueued once the writer releases");
        assert!(stats.changes_enqueued >= 1);
    }

    #[test]
    fn recovery_after_overflow_eventually_enqueues_each_file_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir(&root).unwrap();
        for i in 0..8 {
            std::fs::write(root.join(format!("{i}.mp4")), b"video").unwrap();
        }
        let db_path = dir.path().join("index.db");
        let mut db = dupesift_db::open_file(&db_path).unwrap();
        crate::settings::save(
            &db,
            &dupesift_ipc::DaemonSettings {
                auto_index: true,
                scan_folders: vec![root.to_string_lossy().into_owned()],
                ..Default::default()
            },
        )
        .unwrap();
        let shutdown = ShutdownToken::new();
        let executor = crate::ScanExecutor::spawn(
            db_path,
            "scan".into(),
            shutdown.clone(),
            std::sync::Arc::default(),
        );
        let (sink, rx) = crate::EventSink::channel(1);
        // Overflow before the loop starts: on a fast runner the loop drained every event in time and
        // nothing dropped (Linux CI run 42580531848). The path is outside the scan folder, so the watcher
        // ignores the queued event and only the overflow (recovery scan) adds tasks.
        let outside = dir.path().join("outside.mp4");
        for _ in 0..2 {
            sink.send(Ok(create_event(outside.to_str().unwrap())));
        }
        assert!(sink.loss.dropped() > 0, "the one-slot channel overflowed");
        let sink = std::sync::Arc::new(sink);
        let config = WatchConfig {
            quiet_period: Duration::from_millis(5),
            poll_interval: Duration::from_millis(1),
            watch_loss: Some(sink.loss.clone()),
            recovery_sink: Some(sink),
            scan_executor: Some(executor),
            ..Default::default()
        };
        let end = shutdown.clone();
        let timer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            end.trigger();
        });
        let start = Instant::now();
        run_event_loop(
            &rx,
            &config,
            &mut db,
            &shutdown,
            None,
            &[],
            || monotonic_ns_since(start),
            || 1,
        )
        .unwrap();
        timer.join().unwrap();
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_by_kind("scan")
                .unwrap(),
            8
        );
        assert!(config.watch_loss.as_ref().unwrap().dropped() > 0);
    }

    #[test]
    fn overflow_in_root_a_recovers_only_root_a() {
        let dir = tempfile::tempdir().unwrap();
        let root_a = dir.path().join("root_a");
        let root_b = dir.path().join("root_b");
        std::fs::create_dir(&root_a).unwrap();
        std::fs::create_dir(&root_b).unwrap();
        let db_path = dir.path().join("index.db");
        let db = dupesift_db::open_file(&db_path).unwrap();
        let shutdown = ShutdownToken::new();
        let executor = crate::ScanExecutor::spawn(
            db_path,
            "scan".into(),
            shutdown.clone(),
            std::sync::Arc::default(),
        );
        let settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: vec![
                root_a.to_string_lossy().into_owned(),
                root_b.to_string_lossy().into_owned(),
            ],
            ..Default::default()
        };
        let mut recovery = crate::watch_recovery::WatchRecovery::default();
        recovery.sync(&settings, &executor);
        let wait = |recovery: &mut crate::watch_recovery::WatchRecovery| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                recovery.tick(&executor, None, Duration::ZERO);
                if recovery.is_clean() {
                    break;
                }
                assert!(Instant::now() < deadline, "recovery timed out");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&mut recovery);

        // 두 루트에 모두 새 파일을 만들되, 채널 넘침은 root_a 경로에서만 발생시킨다.
        std::fs::write(root_a.join("a_missed.mp4"), b"a").unwrap();
        std::fs::write(root_b.join("b_untouched.mp4"), b"b").unwrap();

        let (sink, _rx) = crate::EventSink::channel(1);
        sink.send(Ok(create_event(root_a.join("a1.mp4").to_str().unwrap())));
        sink.send(Ok(create_event(
            root_a.join("a_missed.mp4").to_str().unwrap(),
        )));

        if let Some(paths) = sink.loss.take_paths() {
            recovery.lost(&paths);
        }
        wait(&mut recovery);

        let payloads = TaskQueueRepo::new(db.conn())
            .list_active_payloads_for_paths(
                "scan",
                &[
                    NormalizedPath::new(root_a.join("a_missed.mp4")),
                    NormalizedPath::new(root_b.join("b_untouched.mp4")),
                ],
            )
            .unwrap();
        assert_eq!(payloads.len(), 1, "유실이 난 root_a만 보정 탐색되어야 한다");
        let change = ChangeTask::from_payload(&payloads[0].1).unwrap();
        assert_eq!(
            change.path,
            NormalizedPath::new(root_a.join("a_missed.mp4"))
        );

        // 디바운서 상한 초과도 넘친 경로의 루트만 보정 탐색해야 한다.
        std::fs::write(root_a.join("a_debouncer.mp4"), b"a2").unwrap();
        let mut debouncer = Debouncer::new(Duration::from_secs(10));
        for i in 0..=PENDING_LIMIT {
            debouncer.record(
                NormalizedPath::new(root_a.join(format!("storm_{i}.mp4"))),
                ChangeKind::Upsert,
                0,
            );
        }
        if let Some(paths) = debouncer.take_overflow() {
            recovery.lost(&paths);
        }
        wait(&mut recovery);

        let b_payloads = TaskQueueRepo::new(db.conn())
            .list_active_payloads_for_paths(
                "scan",
                &[NormalizedPath::new(root_b.join("b_untouched.mp4"))],
            )
            .unwrap();
        assert!(
            b_payloads.is_empty(),
            "디바운서 넘침이 없던 root_b는 보정 탐색되지 않아야 한다"
        );
        let a_payloads = TaskQueueRepo::new(db.conn())
            .list_active_payloads_for_paths(
                "scan",
                &[NormalizedPath::new(root_a.join("a_debouncer.mp4"))],
            )
            .unwrap();
        assert_eq!(a_payloads.len(), 1);
        shutdown.trigger();
    }

    #[test]
    fn pathless_or_exceeded_loss_set_falls_back_to_all_roots() {
        let dir = tempfile::tempdir().unwrap();
        let root_a = dir.path().join("root_a");
        let root_b = dir.path().join("root_b");
        std::fs::create_dir(&root_a).unwrap();
        std::fs::create_dir(&root_b).unwrap();
        let db_path = dir.path().join("index.db");
        let db = dupesift_db::open_file(&db_path).unwrap();
        let shutdown = ShutdownToken::new();
        let executor = crate::ScanExecutor::spawn(
            db_path,
            "scan".into(),
            shutdown.clone(),
            std::sync::Arc::default(),
        );
        let settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: vec![
                root_a.to_string_lossy().into_owned(),
                root_b.to_string_lossy().into_owned(),
            ],
            ..Default::default()
        };
        let mut recovery = crate::watch_recovery::WatchRecovery::default();
        recovery.sync(&settings, &executor);
        let wait = |recovery: &mut crate::watch_recovery::WatchRecovery| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                recovery.tick(&executor, None, Duration::ZERO);
                if recovery.is_clean() {
                    break;
                }
                assert!(Instant::now() < deadline, "recovery timed out");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&mut recovery);

        // 1) 유실 경로 집합 상한(64개) 초과 → 전체 루트 보정
        std::fs::write(root_a.join("a1.mp4"), b"a").unwrap();
        std::fs::write(root_b.join("b1.mp4"), b"b").unwrap();
        let (sink, _rx) = crate::EventSink::channel(1);
        for i in 0..=100 {
            sink.send(Ok(create_event(
                root_a.join(format!("drop_{i}.mp4")).to_str().unwrap(),
            )));
        }
        let paths = sink.loss.take_paths().expect("dirty");
        assert!(
            paths.is_empty(),
            "집합 상한 초과 시 전역 dirty(빈 슬라이스)로 축약해야 한다"
        );
        recovery.lost(&paths);
        wait(&mut recovery);

        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_by_kind("scan")
                .unwrap(),
            2
        );

        // 2) 경로 없는 유실 신호 → 전체 루트 보정
        std::fs::write(root_a.join("a2.mp4"), b"a2").unwrap();
        std::fs::write(root_b.join("b2.mp4"), b"b2").unwrap();
        sink.send(Err(notify::Error::generic("watch error without path")));
        let paths = sink.loss.take_paths().expect("dirty");
        assert!(paths.is_empty());
        recovery.lost(&paths);
        wait(&mut recovery);

        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_by_kind("scan")
                .unwrap(),
            4
        );
        shutdown.trigger();
    }

    #[test]
    fn recovery_scan_logs_cost_with_redacted_root() {
        use tracing_subscriber::prelude::*;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("secret-recovery-root");
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(root.join("a.mp4"), b"a").unwrap();
        std::fs::write(sub.join("b.mp4"), b"b").unwrap();

        let mut db = dupesift_db::open_in_memory().unwrap();
        let (sink, _rx) = crate::watch_inbox::EventSink::channel(16);
        let log = crate::LogBuffer::new(32);

        dupesift_core::tracing_init::with_test_subscriber(
            tracing_subscriber::registry().with(log.layer()),
            || {
                let enqueued = enqueue_recovery_until(
                    &mut db,
                    std::slice::from_ref(&root),
                    "scan",
                    1,
                    &[],
                    &|| false,
                    &std::sync::atomic::AtomicU64::new(0),
                    &sink,
                )
                .unwrap();
                assert_eq!(enqueued, 2);
            },
        );

        let lines = log.snapshot(32);
        let joined = lines
            .iter()
            .map(|e| e.message.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !joined.contains("secret-recovery-root"),
            "원본 루트 경로가 노출되면 안 된다: {joined}"
        );
        let entry = lines
            .iter()
            .find(|e| e.message.contains("watch-loss recovery scan complete"))
            .unwrap_or_else(|| panic!("보정 탐색 비용 INFO 로그가 없다: {joined}"));
        assert_eq!(entry.level, dupesift_ipc::LogLevel::Info);
        assert!(
            entry.message.contains("enumerated=3"),
            "열거한 항목 수(하위 디렉터리 1 + 파일 2 = 3)가 기록되어야 한다: {}",
            entry.message
        );
        assert!(
            entry.message.contains("enqueued=2"),
            "큐에 넣은 변경 수가 기록되어야 한다: {}",
            entry.message
        );
        assert!(
            entry.message.contains("elapsed_ms="),
            "소요 ms가 기록되어야 한다: {}",
            entry.message
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn analysis_backfill_estimate_covers_skips_versions_deletions_and_active_paths() {
        use dupesift_db::repo::{Fingerprint, NewFile, PartialSkipMarker};
        let mut db = dupesift_db::open_in_memory().unwrap();
        for name in [
            "base", "old", "skipped", "stale", "deleted", "partial", "queued",
        ] {
            let path = NormalizedPath::new(format!("C:/synthetic/{name}.mp4"));
            let id = FilesRepo::new(db.conn())
                .insert(&NewFile {
                    path: path.clone(),
                    size_bytes: 42,
                    mtime_ns: 1,
                    ..Default::default()
                })
                .unwrap();
            if name != "base" {
                FingerprintsRepo::new(db.conn())
                    .upsert(&Fingerprint {
                        file_id: id,
                        tier1_global: vec![1],
                        tier2_temporal: Some(vec![2]),
                        format_version: 1,
                        created_at: 0,
                    })
                    .unwrap();
            }
            if matches!(name, "skipped" | "stale") {
                FingerprintsRepo::new(db.conn())
                    .set_partial_skip(
                        id,
                        &PartialSkipMarker {
                            reason: "decode-failed".into(),
                            size_bytes: 42,
                            mtime_ns: i64::from(name != "stale"),
                        },
                    )
                    .unwrap();
            }
            if name == "deleted" {
                FilesRepo::new(db.conn()).mark_deleted(id, 1).unwrap();
            }
            if name == "partial" {
                FingerprintsRepo::new(db.conn())
                    .set_partial(
                        id,
                        &dupesift_fingerprint::format::encode_tier2(
                            &dupesift_fingerprint::Tier2Fingerprint::default(),
                        )
                        .unwrap(),
                    )
                    .unwrap();
            }
            if name == "queued" {
                let path = if cfg!(windows) {
                    NormalizedPath::new(path.as_str().to_lowercase())
                } else {
                    path
                };
                enqueue_changes(
                    &mut db,
                    &[ChangeTask {
                        path,
                        change: ChangeKind::Upsert,
                        size_bytes: 42,
                    }],
                    "scan",
                    0,
                    1,
                )
                .unwrap();
            }
        }
        let visual = crate::AnalysisRequirements::default();
        assert_eq!(
            analysis_backfill_plan(&db, "scan", visual).unwrap().0.len(),
            1
        );
        let partial = crate::AnalysisRequirements {
            partial: true,
            ..visual
        };
        assert_eq!(
            analysis_backfill_plan(&db, "scan", partial)
                .unwrap()
                .0
                .len(),
            3
        );
        assert_eq!(
            enqueue_analysis_backfill(&mut db, "scan", 1, partial).unwrap(),
            3
        );
        assert_eq!(
            analysis_backfill_plan(&db, "scan", partial)
                .unwrap()
                .0
                .len(),
            0
        );
        assert_eq!(
            enqueue_analysis_backfill(&mut db, "scan", 2, partial).unwrap(),
            0
        );
    }

    #[test]
    fn analysis_backfill_estimate_matches_unique_queued_candidates() {
        use dupesift_db::repo::{Fingerprint, NewFile, TrustLevel};
        let mut db = dupesift_db::open_in_memory().unwrap();
        let group = DuplicateGroupsRepo::new(db.conn())
            .create(TrustLevel::Exact, 0)
            .unwrap();
        for name in ["a", "b"] {
            let id = FilesRepo::new(db.conn())
                .insert(&NewFile {
                    path: NormalizedPath::new(format!("/synthetic/{name}.mp4")),
                    content_hash: Some(dupesift_core::types::Blake3Hash::from_bytes([9; 32])),
                    codec: Some(dupesift_core::types::Codec::H264),
                    ..Default::default()
                })
                .unwrap();
            FingerprintsRepo::new(db.conn())
                .upsert(&Fingerprint {
                    file_id: id,
                    tier1_global: vec![1],
                    tier2_temporal: Some(vec![2]),
                    format_version: 1,
                    created_at: 0,
                })
                .unwrap();
            DuplicateGroupsRepo::new(db.conn())
                .add_member(group, id)
                .unwrap();
        }
        assert_eq!(enqueue_partial_backfill(&mut db, "scan", 1).unwrap(), 1);
        assert_eq!(enqueue_partial_backfill(&mut db, "scan", 2).unwrap(), 0);
    }

    #[test]
    fn enable_partial_after_hash_only_runs_base_before_partial() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let id = FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: NormalizedPath::new("/synthetic/hash-only.mp4"),
                size_bytes: 42,
                mtime_ns: 1,
                ..Default::default()
            })
            .unwrap();
        dupesift_db::repo::AnalysisStateRepo::new(db.conn())
            .mark_hash_checked(id, 42, 1)
            .unwrap();
        assert_eq!(enqueue_partial_backfill(&mut db, "scan", 10).unwrap(), 1);
        let tasks = TaskQueueRepo::new(db.conn())
            .list_by_state(dupesift_db::repo::TaskState::Pending)
            .unwrap();
        let change = ChangeTask::from_payload(tasks[0].payload.as_ref().unwrap()).unwrap();
        assert_eq!(change.change, ChangeKind::Upsert);
        // partial gate가 찬 동안에도 배정되고, 끝나면 DONE 행이 정리되는 우선순위다.
        assert_eq!(tasks[0].priority, crate::indexing::BASE_BACKFILL_PRIORITY);
        let repo = TaskQueueRepo::new(db.conn());
        let task = repo.dequeue_next("scan", 10).unwrap().unwrap();
        repo.mark_done(task.id, 11).unwrap();
        assert_eq!(
            repo.purge_done_except_priority(crate::indexing::PARTIAL_PRIORITY)
                .unwrap(),
            1
        );
    }

    fn same_content_with_fingerprint(
        db: &dupesift_db::Database,
        name: &str,
    ) -> dupesift_core::types::FileId {
        let id = FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: NormalizedPath::new(format!("/synthetic/{name}.mp4")),
                size_bytes: 42,
                mtime_ns: 1,
                content_hash: Some(dupesift_core::types::Blake3Hash::from_bytes([7; 32])),
                ..Default::default()
            })
            .unwrap();
        FingerprintsRepo::new(db.conn())
            .upsert(&dupesift_db::repo::Fingerprint {
                file_id: id,
                tier1_global: vec![1],
                tier2_temporal: Some(vec![2]),
                format_version: 1,
                created_at: 0,
            })
            .unwrap();
        id
    }

    #[test]
    fn current_exact_dup_marker_is_not_rewritten_on_every_drain() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let source = same_content_with_fingerprint(&db, "source");
        FingerprintsRepo::new(db.conn())
            .set_partial(
                source,
                &dupesift_fingerprint::format::encode_tier2(
                    &dupesift_fingerprint::Tier2Fingerprint::default(),
                )
                .unwrap(),
            )
            .unwrap();
        let copy = same_content_with_fingerprint(&db, "copy");
        let partial = crate::AnalysisRequirements {
            partial: true,
            ..crate::AnalysisRequirements::default()
        };
        assert_eq!(
            enqueue_analysis_backfill(&mut db, "scan", 1, partial).unwrap(),
            0
        );
        let missing = dupesift_db::repo::AnalysisStateRepo::new(db.conn())
            .missing_analysis(true, true)
            .unwrap();
        assert!(
            missing.iter().all(|f| f.file_id != copy),
            "현재 표식이 있는 면제 사본은 다음 drain의 후보·쓰기 대상이 아니다"
        );
    }

    #[test]
    fn failed_partial_representative_does_not_promote_next_copy() {
        let mut db = dupesift_db::open_in_memory().unwrap();
        let first = same_content_with_fingerprint(&db, "first");
        let second = same_content_with_fingerprint(&db, "second");
        FingerprintsRepo::new(db.conn())
            .set_partial_skip(
                first,
                &dupesift_db::repo::PartialSkipMarker {
                    reason: crate::indexing::PARTIAL_SKIP_REASON_DECODE_FAILED.into(),
                    size_bytes: 42,
                    mtime_ns: 1,
                },
            )
            .unwrap();
        let partial = crate::AnalysisRequirements {
            partial: true,
            ..crate::AnalysisRequirements::default()
        };
        assert_eq!(
            enqueue_analysis_backfill(&mut db, "scan", 1, partial).unwrap(),
            0
        );
        // 나머지 사본도 같은 실패 표식을 받아 다음 drain의 후보와 미완료 진행률에서 빠진다.
        let missing = dupesift_db::repo::AnalysisStateRepo::new(db.conn())
            .missing_analysis(true, true)
            .unwrap();
        assert!(missing.iter().all(|f| f.file_id != second));
    }

    #[test]
    fn active_index_refreshes_only_new_rows_and_advances_past_failures() {
        let db = dupesift_db::open_in_memory().expect("db");
        let repo = TaskQueueRepo::new(db.conn());
        let mut active = ActiveByPath::load_for(&repo, "scan", &[]).expect("load");

        let done = ChangeTask {
            path: NormalizedPath::new("/videos/done.mp4"),
            change: ChangeKind::Upsert,
            size_bytes: 10,
        };
        let done_id = repo
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: 0,
                payload: Some(done.to_payload().expect("payload")),
                enqueued_at: 1,
                size_bytes: 10,
            })
            .expect("enqueue done");
        repo.mark_done(done_id, 2).expect("mark done");

        let failed = ChangeTask {
            path: NormalizedPath::new("/videos/failed.mp4"),
            change: ChangeKind::Upsert,
            size_bytes: 20,
        };
        let failed_id = repo
            .enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: 0,
                payload: Some(failed.to_payload().expect("payload")),
                enqueued_at: 1,
                size_bytes: 20,
            })
            .expect("enqueue failed");
        repo.mark_failed(failed_id, 2, "decode failed")
            .expect("mark failed");

        let pending = ChangeTask {
            path: NormalizedPath::new("/videos/pending.mp4"),
            change: ChangeKind::Upsert,
            size_bytes: 30,
        };
        repo.enqueue(&NewTask {
            kind: "scan".to_owned(),
            priority: 0,
            payload: Some(pending.to_payload().expect("payload")),
            enqueued_at: 1,
            size_bytes: 30,
        })
        .expect("enqueue pending");

        active.refresh(&repo, "scan").expect("refresh");
        assert!(active.exists_exact(&done.path, done.change));
        assert!(active.exists_exact(&pending.path, pending.change));
        assert!(!active.exists_exact(&failed.path, failed.change));
        assert_eq!(active.high_watermark, repo.max_id("scan").expect("max id"));
    }

    fn create_event(path: &str) -> Event {
        Event::new(EventKind::Create(CreateKind::File)).add_path(PathBuf::from(path))
    }

    fn modify_event(path: &str) -> Event {
        Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Content)))
            .add_path(PathBuf::from(path))
    }

    fn remove_event(path: &str) -> Event {
        Event::new(EventKind::Remove(RemoveKind::File)).add_path(PathBuf::from(path))
    }

    #[test]
    fn classify_create_of_video_is_upsert() {
        let out = classify_event(&create_event("/a/b/clip.mp4"), &ScanOptions::default());
        assert_eq!(
            out,
            vec![(NormalizedPath::new("/a/b/clip.mp4"), ChangeKind::Upsert)]
        );
    }

    #[test]
    fn classify_ignores_non_video_extensions() {
        let opts = ScanOptions::default();
        assert!(classify_event(&create_event("/a/readme.txt"), &opts).is_empty());
        assert!(classify_event(&create_event("/a/subdir"), &opts).is_empty());
    }

    #[test]
    fn classify_data_modify_is_upsert() {
        let out = classify_event(&modify_event("/a/clip.mp4"), &ScanOptions::default());
        assert_eq!(
            out,
            vec![(NormalizedPath::new("/a/clip.mp4"), ChangeKind::Upsert)]
        );
    }

    #[test]
    fn classify_remove_is_remove() {
        let out = classify_event(&remove_event("/a/clip.mkv"), &ScanOptions::default());
        assert_eq!(
            out,
            vec![(NormalizedPath::new("/a/clip.mkv"), ChangeKind::Remove)]
        );
    }

    #[test]
    fn classify_rename_both_emits_remove_then_upsert() {
        let event = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path(PathBuf::from("/a/old.mp4"))
            .add_path(PathBuf::from("/a/new.mp4"));
        let out = classify_event(&event, &ScanOptions::default());
        assert_eq!(
            out,
            vec![
                (NormalizedPath::new("/a/old.mp4"), ChangeKind::Remove),
                (NormalizedPath::new("/a/new.mp4"), ChangeKind::Upsert),
            ]
        );
    }

    #[test]
    fn classify_rename_from_is_remove_to_is_upsert() {
        let opts = ScanOptions::default();
        let from = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::From)))
            .add_path(PathBuf::from("/a/gone.mp4"));
        let to = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
            .add_path(PathBuf::from("/a/here.mp4"));
        assert_eq!(classify_event(&from, &opts)[0].1, ChangeKind::Remove);
        assert_eq!(classify_event(&to, &opts)[0].1, ChangeKind::Upsert);
    }

    #[test]
    fn classify_skips_a_video_under_an_excluded_directory() {
        let opts = ScanOptions::default().with_excludes([".trash"]);
        assert!(classify_event(&create_event("/lib/.trash/clip.mp4"), &opts).is_empty());
        assert_eq!(
            classify_event(&create_event("/lib/keep/clip.mp4"), &opts),
            vec![(
                NormalizedPath::new("/lib/keep/clip.mp4"),
                ChangeKind::Upsert
            )]
        );
        assert!(
            classify_event(
                &create_event("/lib/node_modules/x.mp4"),
                &ScanOptions::default()
            )
            .is_empty()
        );
    }

    #[test]
    fn classify_skips_video_events_inside_delete_staging_directories() {
        let opts = ScanOptions::default();
        assert!(
            classify_event(&create_event("/lib/.dupesift-delete-42/clip.mp4"), &opts).is_empty()
        );
        assert!(
            classify_event(&modify_event("/lib/.DUPESIFT-DELETE-crash/clip.mp4"), &opts).is_empty()
        );
    }

    #[test]
    fn classify_passes_remove_under_excluded_directory() {
        let opts = ScanOptions::default().with_excludes([".trash"]);
        let remove = Event::new(EventKind::Remove(notify::event::RemoveKind::File))
            .add_path(PathBuf::from("/lib/.trash/clip.mp4"));
        assert_eq!(
            classify_event(&remove, &opts),
            vec![(
                NormalizedPath::new("/lib/.trash/clip.mp4"),
                ChangeKind::Remove
            )]
        );
        assert!(classify_event(&create_event("/lib/.trash/clip.mp4"), &opts).is_empty());
    }

    #[test]
    fn classify_metadata_only_modify_is_ignored() {
        let event = Event::new(EventKind::Modify(ModifyKind::Metadata(MetadataKind::Any)))
            .add_path(PathBuf::from("/a/clip.mp4"));
        assert!(classify_event(&event, &ScanOptions::default()).is_empty());
    }

    #[test]
    fn classify_directory_remove_admits_extensionless_path() {
        let opts = ScanOptions::default();
        let remove_dir = Event::new(EventKind::Remove(RemoveKind::Folder))
            .add_path(PathBuf::from("/lib/MyClips"));
        assert_eq!(
            classify_event(&remove_dir, &opts),
            vec![(NormalizedPath::new("/lib/MyClips"), ChangeKind::Remove)]
        );
        let remove_txt = Event::new(EventKind::Remove(RemoveKind::File))
            .add_path(PathBuf::from("/lib/notes.txt"));
        assert!(classify_event(&remove_txt, &opts).is_empty());
        assert!(classify_event(&create_event("/lib/MyClips"), &opts).is_empty());
    }

    #[test]
    fn change_task_payload_round_trips() {
        let task = ChangeTask {
            path: NormalizedPath::new(r"C:\lib\a.mp4"),
            change: ChangeKind::Remove,
            size_bytes: 0,
        };
        let bytes = task.to_payload().expect("encode");
        assert_eq!(ChangeTask::from_payload(&bytes).expect("decode"), task);
    }

    #[test]
    fn debouncer_holds_change_until_quiet_period_elapses() {
        let mut d = Debouncer::new(Duration::from_nanos(SEC_NS as u64));
        d.record(NormalizedPath::new("/a.mp4"), ChangeKind::Upsert, 0);
        assert!(d.drain_ready(SEC_NS - 1).is_empty());
        assert_eq!(d.pending_len(), 1);
        let ready = d.drain_ready(SEC_NS);
        assert_eq!(ready.len(), 1);
        assert_eq!(d.pending_len(), 0);
    }

    #[test]
    fn debouncer_resets_quiet_timer_on_repeat_event() {
        let mut d = Debouncer::new(Duration::from_nanos(SEC_NS as u64));
        d.record(NormalizedPath::new("/a.mp4"), ChangeKind::Upsert, 0);
        d.record(
            NormalizedPath::new("/a.mp4"),
            ChangeKind::Upsert,
            SEC_NS / 2,
        );
        assert!(d.drain_ready(SEC_NS).is_empty(), "timer should have reset");
        assert_eq!(d.drain_ready(SEC_NS + SEC_NS / 2).len(), 1);
    }

    #[test]
    #[cfg(windows)]
    fn debouncer_keeps_latest_spelling_for_case_only_rename() {
        let mut d = Debouncer::new(Duration::ZERO);
        let renamed = NormalizedPath::new("/synthetic/VIDEO.mp4");
        d.record(
            NormalizedPath::new("/synthetic/video.mp4"),
            ChangeKind::Remove,
            0,
        );
        d.record(renamed.clone(), ChangeKind::Upsert, 1);
        let ready = d.drain_ready(1);
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].path, renamed);
        assert_eq!(ready[0].change, ChangeKind::Upsert);
        assert_eq!(d.pending_bytes, 0);
    }

    #[test]
    fn debouncer_coalesces_per_path_and_last_kind_wins() {
        let mut d = Debouncer::new(Duration::ZERO);
        let p = NormalizedPath::new("/a.mp4");
        d.record(p.clone(), ChangeKind::Upsert, 0);
        d.record(p.clone(), ChangeKind::Remove, 0);
        assert_eq!(d.pending_len(), 1, "same path coalesces to one entry");
        let ready = d.drain_ready(0);
        assert_eq!(
            ready,
            vec![ChangeTask {
                path: p,
                change: ChangeKind::Remove,
                size_bytes: 0
            }]
        );
    }

    #[test]
    fn burst_of_a_thousand_events_collapses_per_path() {
        let mut d = Debouncer::new(Duration::ZERO);
        let paths = ["/a.mp4", "/b.mkv", "/c.mov", "/d.webm"];
        for i in 0..1000_i64 {
            let idx = usize::try_from(i).expect("fits") % paths.len();
            d.record(NormalizedPath::new(paths[idx]), ChangeKind::Upsert, i);
        }
        assert_eq!(d.pending_len(), paths.len());
        let ready = d.drain_ready(i64::MAX);
        assert_eq!(ready.len(), paths.len());
    }

    #[test]
    fn drain_available_yields_between_bursts_and_coalesces() {
        use std::sync::mpsc::channel;

        const BURST: usize = 5000;
        let (tx, rx) = channel::<notify::Result<Event>>();
        let paths = ["/lib/a.mp4", "/lib/b.mkv", "/lib/c.mov"];
        for i in 0..BURST {
            tx.send(Ok(create_event(paths[i % paths.len()])))
                .expect("send");
        }

        let mut debouncer = Debouncer::new(Duration::from_secs(3_600));
        let mut stats = WatchStats::default();
        let opts = ScanOptions::default();

        let result = drain_available(&rx, &mut stats, &mut debouncer, true, 0, &opts);
        assert!(
            result.is_ok(),
            "channel still connected → Ok(()), got {result:?}"
        );
        assert_eq!(
            stats.events_seen.min(DRAIN_EVENT_LIMIT),
            stats.events_seen,
            "회차당 처리 상한을 지킨다",
        );

        assert!(rx.try_recv().is_ok(), "나머지 입력은 다음 회차로 남긴다",);

        assert_eq!(
            debouncer.pending_len(),
            paths.len(),
            "debouncer map must be bounded by distinct paths, not total events",
        );

        let ready = debouncer.drain_ready(i64::MAX);
        assert_eq!(ready.len(), paths.len());
    }

    #[test]
    fn drain_available_reports_disconnect_so_the_loop_stops() {
        use std::sync::mpsc::channel;

        let (tx, rx) = channel::<notify::Result<Event>>();
        tx.send(Ok(create_event("/lib/a.mp4"))).expect("send");
        drop(tx);

        let mut debouncer = Debouncer::new(Duration::ZERO);
        let mut stats = WatchStats::default();
        let opts = ScanOptions::default();

        let result = drain_available(&rx, &mut stats, &mut debouncer, true, 0, &opts);
        assert_eq!(result, Err(TryRecvError::Disconnected));
        assert_eq!(stats.events_seen, 1, "the buffered event is still recorded");
        assert_eq!(debouncer.pending_len(), 1);
    }

    #[test]
    fn drain_ready_is_sorted_by_path() {
        let mut d = Debouncer::new(Duration::ZERO);
        d.record(NormalizedPath::new("/z.mp4"), ChangeKind::Upsert, 0);
        d.record(NormalizedPath::new("/a.mp4"), ChangeKind::Upsert, 0);
        d.record(NormalizedPath::new("/m.mp4"), ChangeKind::Upsert, 0);
        let ready = d.drain_ready(0);
        let paths: Vec<_> = ready.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(paths, ["/a.mp4", "/m.mp4", "/z.mp4"]);
    }

    #[test]
    fn drain_all_flushes_regardless_of_timer() {
        let mut d = Debouncer::new(Duration::from_nanos(SEC_NS as u64));
        d.record(NormalizedPath::new("/a.mp4"), ChangeKind::Upsert, 0);
        assert!(d.drain_ready(1).is_empty());
        assert_eq!(d.drain_all().len(), 1);
        assert_eq!(d.pending_len(), 0);
    }

    #[test]
    fn unavailable_root_preserves_index() {
        use dupesift_db::repo::NewFile;
        use std::collections::HashSet;

        let dir = tempfile::tempdir().expect("tempdir");
        let moved_root = dir.path().join("iuueas");
        let db = dupesift_db::open_in_memory().expect("open db");
        {
            let files = FilesRepo::new(db.conn());
            for name in ["a.mp4", "b.mp4", "sub/c.mp4"] {
                files
                    .insert(&NewFile {
                        path: NormalizedPath::new(moved_root.join(name)),
                        size_bytes: 1,
                        ..Default::default()
                    })
                    .expect("seed file under moved root");
            }
        }

        let ids: Vec<_> = FilesRepo::new(db.conn())
            .list_active()
            .unwrap()
            .iter()
            .map(|f| f.id)
            .collect();
        let fingerprints = FingerprintsRepo::new(db.conn());
        for &id in &ids {
            fingerprints
                .upsert(&dupesift_db::repo::Fingerprint {
                    file_id: id,
                    tier1_global: vec![1, 2, 3],
                    tier2_temporal: None,
                    format_version: 3,
                    created_at: 1,
                })
                .unwrap();
        }
        let groups = DuplicateGroupsRepo::new(db.conn());
        let group = groups
            .create(dupesift_db::repo::TrustLevel::Exact, 1)
            .unwrap();
        dupesift_db::repo::SimilarityEdgesRepo::new(db.conn())
            .insert(&dupesift_db::repo::SimilarityEdge {
                group_id: group,
                file_a: ids[0],
                file_b: ids[1],
                score_x1000: 1000,
                partial_span: None,
                intro_outro: false,
            })
            .unwrap();
        for &id in &ids {
            groups.add_member(group, id).unwrap();
        }
        let reviews = dupesift_db::repo::ReviewDecisionsRepo::new(db.conn());
        reviews
            .set_for_files(&ids[..2], dupesift_db::repo::ReviewDecision::KeepBoth, 1)
            .unwrap();
        let prior_reviews = reviews.list_valid().unwrap();

        let mut roots = HashSet::new();
        roots.insert(moved_root.clone());
        let removes = reconcile_watched_roots(
            &db,
            &roots,
            &mut ReconcileCache::default(),
            std::time::SystemTime::now(),
        )
        .expect("reconcile");
        let removed_paths: HashSet<String> =
            removes.iter().map(|r| r.path.as_str().to_owned()).collect();
        assert_eq!(
            removes.len(),
            0,
            "접근 불가 루트의 분석은 부모가 남아 있어도 보존한다"
        );
        assert!(removed_paths.is_empty());
        assert_eq!(groups.list_members(group).unwrap(), ids);
        assert_eq!(reviews.list_valid().unwrap(), prior_reviews);
        assert_eq!(
            db.conn()
                .query_row(
                    "SELECT COUNT(*) FROM similarity_edges WHERE group_id=?1",
                    [group],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        for id in ids {
            assert_eq!(
                fingerprints.get(id).unwrap().unwrap().tier1_global,
                vec![1, 2, 3]
            );
        }
        assert_eq!(
            FilesRepo::new(db.conn())
                .list_active_paths_under_root(&NormalizedPath::new(&moved_root))
                .unwrap()
                .len(),
            3
        );
    }

    #[test]
    fn missing_child_in_online_root_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep.mp4");
        let gone = dir.path().join("removed").join("gone.mp4");
        std::fs::write(&keep, b"k").unwrap();
        let db = dupesift_db::open_in_memory().unwrap();
        seed_paths(&db, &[keep, gone.clone()]);
        let roots = std::collections::HashSet::from([dir.path().to_path_buf()]);
        let removes = reconcile_watched_roots(
            &db,
            &roots,
            &mut ReconcileCache::default(),
            std::time::SystemTime::now(),
        )
        .unwrap();
        assert_eq!(removes.len(), 1);
        assert_eq!(removes[0].path, NormalizedPath::new(gone));
    }

    #[test]
    fn root_recovers_without_reindexing_unchanged_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("media");
        let path = root.join("keep.mp4");
        let db = dupesift_db::open_in_memory().unwrap();
        seed_paths(&db, std::slice::from_ref(&path));
        let before = FilesRepo::new(db.conn())
            .find_by_path(&NormalizedPath::new(&path))
            .unwrap()
            .unwrap();
        let roots = std::collections::HashSet::from([root.clone()]);
        let mut cache = ReconcileCache::default();
        assert!(
            reconcile_watched_roots(&db, &roots, &mut cache, std::time::SystemTime::now())
                .unwrap()
                .is_empty()
        );
        std::fs::create_dir(&root).unwrap();
        std::fs::write(&path, b"k").unwrap();
        assert!(
            reconcile_watched_roots(&db, &roots, &mut cache, std::time::SystemTime::now())
                .unwrap()
                .is_empty()
        );
        let after = FilesRepo::new(db.conn())
            .find_by_path(&NormalizedPath::new(&path))
            .unwrap()
            .unwrap();
        assert_eq!(before.id, after.id);
        assert_eq!(before.mtime_ns, after.mtime_ns);
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_by_kind("scan")
                .unwrap(),
            0
        );
    }

    #[test]
    fn sibling_files_allow_removal_regardless_of_count() {
        let dir = tempfile::tempdir().unwrap();
        let db = dupesift_db::open_in_memory().unwrap();
        let paths: Vec<_> = (0..100)
            .map(|n| dir.path().join(format!("clip-{n}.mp4")))
            .collect();
        seed_paths(&db, &paths);
        for path in paths.iter().skip(10) {
            std::fs::write(path, b"keep").unwrap();
        }
        let roots = std::collections::HashSet::from([dir.path().to_path_buf()]);
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        let mut cache = ReconcileCache::default();
        for expected in [10, 0] {
            assert!(
                reconcile_watched_roots(&db, &roots, &mut cache, later)
                    .unwrap()
                    .len()
                    == expected
            );
        }
        assert!(
            reconcile_watched_roots(&db, &roots, &mut ReconcileCache::default(), later)
                .unwrap()
                .len()
                == 10
        );
        assert!(
            crate::bridge::reconcile_deleted_under_root(
                &db,
                &NormalizedPath::new(dir.path()),
                &std::collections::HashSet::new()
            )
            .unwrap()
            .len()
                == 10
        );
        assert_eq!(FilesRepo::new(db.conn()).list_active().unwrap().len(), 100);
    }

    #[test]
    fn watcher_remove_event_preserves_unavailable_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("offline");
        let path = root.join("keep.mp4");
        let mut db = dupesift_db::open_in_memory().unwrap();
        seed_paths(&db, std::slice::from_ref(&path));
        crate::settings::save(
            &db,
            &dupesift_ipc::DaemonSettings {
                auto_index: true,
                scan_folders: vec![root.to_string_lossy().into_owned()],
                ..Default::default()
            },
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Ok(remove_event(path.to_str().unwrap()))).unwrap();
        drop(tx);
        run_event_loop(
            &rx,
            &WatchConfig::default(),
            &mut db,
            &ShutdownToken::new(),
            None,
            &[],
            || 0,
            || 1,
        )
        .unwrap();
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_by_kind("scan")
                .unwrap(),
            0
        );
    }

    #[test]
    fn removed_season_with_150_files_is_reconciled() {
        let dir = tempfile::tempdir().unwrap();
        let db = dupesift_db::open_in_memory().unwrap();
        let keep = dir.path().join("keep.mp4");
        std::fs::write(&keep, b"keep").unwrap();
        let mut paths = vec![keep];
        paths.extend((0..150).map(|n| dir.path().join("season").join(format!("episode-{n}.mp4"))));
        seed_paths(&db, &paths);
        let roots = std::collections::HashSet::from([dir.path().to_path_buf()]);
        let changes = reconcile_watched_roots(
            &db,
            &roots,
            &mut ReconcileCache::default(),
            std::time::SystemTime::now(),
        )
        .unwrap();
        assert_eq!(changes.len(), 150);
    }

    #[test]
    fn empty_child_directory_is_deferred() {
        let dir = tempfile::tempdir().unwrap();
        let db = dupesift_db::open_in_memory().unwrap();
        let keep = dir.path().join("keep.mp4");
        std::fs::write(&keep, b"keep").unwrap();
        let child = dir.path().join("unavailable-share");
        std::fs::create_dir(&child).unwrap();
        seed_paths(&db, &[keep, child.join("missing.mp4")]);
        let roots = std::collections::HashSet::from([dir.path().to_path_buf()]);
        assert!(
            reconcile_watched_roots(
                &db,
                &roots,
                &mut ReconcileCache::default(),
                std::time::SystemTime::now()
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn empty_root_is_deferred() {
        let dir = tempfile::tempdir().unwrap();
        let db = dupesift_db::open_in_memory().unwrap();
        seed_paths(&db, &[dir.path().join("missing.mp4")]);
        let roots = std::collections::HashSet::from([dir.path().to_path_buf()]);
        assert!(
            reconcile_watched_roots(
                &db,
                &roots,
                &mut ReconcileCache::default(),
                std::time::SystemTime::now()
            )
            .unwrap()
            .is_empty()
        );
    }

    fn assert_loss_recovers(event: &notify::Result<Event>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        std::fs::create_dir(&root).unwrap();
        let db_path = dir.path().join("index.db");
        let db = dupesift_db::open_file(&db_path).unwrap();
        let shutdown = ShutdownToken::new();
        let executor = crate::ScanExecutor::spawn(
            db_path,
            "scan".into(),
            shutdown.clone(),
            std::sync::Arc::default(),
        );
        let settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: vec![root.to_string_lossy().into_owned()],
            ..Default::default()
        };
        let mut recovery = crate::watch_recovery::WatchRecovery::default();
        recovery.sync(&settings, &executor);
        let wait = |recovery: &mut crate::watch_recovery::WatchRecovery| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                recovery.tick(&executor, None, Duration::ZERO);
                if recovery.is_clean() {
                    break;
                }
                assert!(Instant::now() < deadline, "recovery timed out");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&mut recovery);
        std::fs::write(root.join("new.mp4"), b"new").unwrap();
        let changed = root.join("changed.mp4");
        std::fs::write(&changed, b"changed content").unwrap();
        seed_paths(&db, &[changed]);
        let keep = root.join("unchanged.mp4");
        std::fs::write(&keep, b"keep").unwrap();
        let metadata = std::fs::metadata(&keep).unwrap();
        FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: NormalizedPath::new(keep),
                size_bytes: 4,
                mtime_ns: i64::try_from(
                    metadata
                        .modified()
                        .unwrap()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos(),
                )
                .unwrap(),
                ..Default::default()
            })
            .unwrap();
        record_loss(event, true, &ScanOptions::default(), &mut recovery);
        wait(&mut recovery);
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_by_kind("scan")
                .unwrap(),
            2
        );
        record_loss(event, true, &ScanOptions::default(), &mut recovery);
        wait(&mut recovery);
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_by_kind("scan")
                .unwrap(),
            2
        );
        shutdown.trigger();
    }

    /// Moving a folder that already holds videos into a root reports only the folder, so the
    /// root gets a recovery scan. Empty and excluded folders do not.
    #[test]
    fn moved_in_folder_with_videos_schedules_a_recovery_scan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("library");
        let moved = root.join("Season 1");
        let empty = root.join("empty");
        let excluded = root.join("@eaDir");
        for folder in [&empty, &excluded] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(excluded.join("c.mp4"), b"c").unwrap();
        let db_path = dir.path().join("index.db");
        let db = dupesift_db::open_file(&db_path).unwrap();
        let shutdown = ShutdownToken::new();
        let executor = crate::ScanExecutor::spawn(
            db_path,
            "scan".into(),
            shutdown.clone(),
            std::sync::Arc::default(),
        );
        let settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: vec![root.to_string_lossy().into_owned()],
            exclude_rules: vec!["@eaDir".to_owned()],
            ..Default::default()
        };
        let options = ScanOptions::default().with_excludes(&settings.exclude_rules);
        let mut recovery = crate::watch_recovery::WatchRecovery::default();
        recovery.sync(&settings, &executor);
        let wait = |recovery: &mut crate::watch_recovery::WatchRecovery| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                recovery.tick(&executor, None, Duration::ZERO);
                if recovery.is_clean() {
                    break;
                }
                assert!(Instant::now() < deadline, "recovery timed out");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&mut recovery);

        for quiet in [&empty, &excluded] {
            let event = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To)))
                .add_path(quiet.clone());
            record_loss(&Ok(event), true, &options, &mut recovery);
            assert!(recovery.is_clean(), "{}", quiet.display());
        }

        std::fs::create_dir(&moved).unwrap();
        std::fs::write(moved.join("a.mp4"), b"a").unwrap();
        std::fs::write(moved.join("b.mkv"), b"b").unwrap();
        let before = TaskQueueRepo::new(db.conn())
            .count_pending_by_kind("scan")
            .unwrap();
        let event =
            Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::To))).add_path(moved.clone());
        record_loss(&Ok(event), true, &options, &mut recovery);
        assert!(!recovery.is_clean(), "arrival must dirty the root");
        wait(&mut recovery);
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_pending_by_kind("scan")
                .unwrap(),
            before + 2,
            "both moved-in videos are queued"
        );
        shutdown.trigger();
    }

    #[test]
    fn rescan_flag_recovers_create_and_modify() {
        assert_loss_recovers(&Ok(
            Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan)
        ));
    }

    #[test]
    fn watch_error_schedules_reconciliation() {
        assert_loss_recovers(&Err(notify::Error::generic("synthetic event loss")));
    }

    #[test]
    fn pending_changes_respect_updated_rules_auto_index_and_roots() {
        let changes = vec![ChangeTask {
            path: NormalizedPath::new("/library/skip/a.mp4"),
            change: ChangeKind::Upsert,
            size_bytes: 1,
        }];
        let mut settings = dupesift_ipc::DaemonSettings {
            auto_index: true,
            scan_folders: vec!["/library".into()],
            exclude_rules: vec!["skip".into()],
            ..Default::default()
        };
        let options = ScanOptions::default().with_excludes(&settings.exclude_rules);
        assert!(live_pending_changes(changes.clone(), &settings, &options, true).is_empty());
        settings.auto_index = false;
        assert!(
            live_pending_changes(changes.clone(), &settings, &ScanOptions::default(), true)
                .is_empty()
        );
        settings.auto_index = true;
        settings.scan_folders.clear();
        assert!(live_pending_changes(changes, &settings, &ScanOptions::default(), true).is_empty());
    }

    /// 서버는 시작 시 설정 폴더를 그대로 초기 루트로 넘긴다. 그 폴더를 설정에서 빼거나 자동 인덱싱을
    /// 끄면 OS 감시 핸들을 놓아야 한다. 예전에는 초기 루트라는 이유로, 또는 자동 인덱싱이 꺼져
    /// 감시 정리 블록을 건너뛰어 서버 재시작 전까지 감시가 남았다. 설정 밖에서 직접 붙인 루트는 유지한다.
    /// 모든 OS에서 해제 판단을 확인한다(아래 OS 감시 통합 테스트는 Windows에서 판별할 수 없다).
    #[test]
    fn startup_root_unwatch_decision_follows_settings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("media");
        let explicit = dir.path().join("explicit");
        let folder = root.to_string_lossy().into_owned();
        let startup_folders = vec![folder.clone()];
        let initial = vec![root.clone(), explicit.clone()];
        let kept = explicit_roots(&initial, &startup_folders);
        assert_eq!(kept, vec![explicit.clone()]);
        let active: std::collections::HashSet<PathBuf> = initial.iter().cloned().collect();
        for (case, auto_index, scan_folders, expected) in [
            ("unchanged", true, vec![folder.clone()], vec![]),
            ("removed", true, vec![], vec![root.clone()]),
            (
                "auto_index_off",
                false,
                vec![folder.clone()],
                vec![root.clone()],
            ),
        ] {
            let settings = dupesift_ipc::DaemonSettings {
                auto_index,
                scan_folders,
                ..Default::default()
            };
            assert_eq!(
                roots_to_unwatch(&active, &settings, &kept),
                expected,
                "{case}"
            );
        }
    }

    /// 실제 OS 감시로 확인한다. Windows의 `notify`(`ReadDirectoryChangesWatcher::unwatch`)는 감시하지 않는
    /// 경로에도 `Ok`를 돌려주므로(8.2.1 `windows.rs` `unwatch_inner`) 해제 여부를 판별할 수 없어 제외한다.
    #[cfg(not(windows))]
    #[test]
    fn startup_root_is_unwatched_when_removed_or_auto_index_is_off() {
        use std::sync::atomic::{AtomicI64, Ordering};
        for (case, remove_folder, auto_index, explicit) in [
            ("removed", true, true, false),
            ("auto_index_off", false, false, false),
            ("explicit_root_kept", true, true, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("media");
            std::fs::create_dir(&root).unwrap();
            let db_path = dir.path().join("watch.db");
            let mut db = dupesift_db::open_file(&db_path).unwrap();
            let other = dupesift_db::open_file(&db_path).unwrap();
            let folder = root.to_string_lossy().into_owned();
            let startup = dupesift_ipc::DaemonSettings {
                auto_index: true,
                scan_folders: if explicit { Vec::new() } else { vec![folder] },
                ..Default::default()
            };
            crate::settings::save(&db, &startup).unwrap();
            let changed = dupesift_ipc::DaemonSettings {
                auto_index,
                scan_folders: if remove_folder {
                    Vec::new()
                } else {
                    startup.scan_folders.clone()
                },
                ..startup.clone()
            };
            let mut os_watcher = notify::recommended_watcher(|_| {}).unwrap();
            os_watcher.watch(&root, RecursiveMode::Recursive).unwrap();
            // 보낸 쪽을 닫아 두면 설정을 한 번 다시 읽은 뒤 수신 대기에서 바로 끝난다.
            let (_, rx) = std::sync::mpsc::channel();
            let ticks = AtomicI64::new(0);
            run_event_loop(
                &rx,
                &WatchConfig::default(),
                &mut db,
                &ShutdownToken::new(),
                Some(&mut os_watcher),
                std::slice::from_ref(&root),
                || {
                    let n = ticks.fetch_add(1, Ordering::Relaxed);
                    if n == 1 {
                        crate::settings::save(&other, &changed).unwrap();
                    }
                    n * 2_000_000_000
                },
                || 0,
            )
            .unwrap();
            let still_watched = os_watcher.unwatch(&root).is_ok();
            assert_eq!(still_watched, explicit, "{case}");
        }
    }

    #[test]
    fn single_file_remove_event_is_applied() {
        let dir = tempfile::tempdir().unwrap();
        let db = dupesift_db::open_in_memory().unwrap();
        let path = dir.path().join("one.mp4");
        seed_paths(&db, std::slice::from_ref(&path));
        let changes = [ChangeTask {
            path: NormalizedPath::new(path),
            change: ChangeKind::Remove,
            size_bytes: 0,
        }];
        assert_eq!(
            observed_event_changes(
                &db,
                &changes,
                &[dir.path().to_string_lossy().into_owned()],
                &std::collections::HashSet::new()
            )
            .unwrap(),
            changes
        );
        // 파일 단위 삭제 이벤트는 OS의 직접 증거라 빈 폴더여도 보류를 만들지 않는다.
        assert_eq!(
            dupesift_db::repo::MissingHoldsRepo::new(db.conn())
                .visible_count()
                .unwrap(),
            0
        );
    }

    fn hold_count(db: &Database) -> u32 {
        dupesift_db::repo::MissingHoldsRepo::new(db.conn())
            .visible_count()
            .unwrap()
    }

    /// Root with an existing empty `season/` and one active file recorded under it.
    fn empty_season(dir: &Path) -> (Database, PathBuf) {
        let season = dir.join("season");
        std::fs::create_dir(&season).unwrap();
        std::fs::write(dir.join("other.mp4"), b"k").unwrap();
        let db = dupesift_db::open_in_memory().unwrap();
        let gone = season.join("sub").join("gone.mp4");
        seed_paths(&db, std::slice::from_ref(&gone));
        (db, season)
    }

    #[test]
    fn full_scan_reconcile_holds_empty_directory_and_clears_when_refilled() {
        let dir = tempfile::tempdir().unwrap();
        let (db, season) = empty_season(dir.path());
        let root = NormalizedPath::new(dir.path());
        let none = std::collections::HashSet::new();
        assert!(
            crate::bridge::reconcile_deleted_under_root(&db, &root, &none)
                .unwrap()
                .is_empty()
        );
        assert_eq!(hold_count(&db), 1);
        std::fs::write(season.join("back.mp4"), b"k").unwrap();
        crate::bridge::reconcile_deleted_under_root(&db, &root, &none).unwrap();
        assert_eq!(hold_count(&db), 0);
    }

    #[test]
    fn watcher_reconcile_holds_empty_directory_and_full_sweep_clears_it() {
        let dir = tempfile::tempdir().unwrap();
        let (db, season) = empty_season(dir.path());
        let roots = std::collections::HashSet::from([dir.path().to_path_buf()]);
        let sweep = |db: &Database| {
            reconcile_watched_roots(
                db,
                &roots,
                &mut ReconcileCache::default(),
                std::time::SystemTime::now(),
            )
            .unwrap()
        };
        assert!(sweep(&db).is_empty());
        assert_eq!(hold_count(&db), 1);
        std::fs::write(season.join("back.mp4"), b"k").unwrap();
        sweep(&db);
        assert_eq!(hold_count(&db), 0);
    }

    #[test]
    fn directory_event_holds_empty_parent_without_removing() {
        let dir = tempfile::tempdir().unwrap();
        let (db, season) = empty_season(dir.path());
        let changes = [ChangeTask {
            path: NormalizedPath::new(season.join("sub")),
            change: ChangeKind::Remove,
            size_bytes: 0,
        }];
        let applied = observed_event_changes(
            &db,
            &changes,
            &[dir.path().to_string_lossy().into_owned()],
            &std::collections::HashSet::new(),
        )
        .unwrap();
        assert!(applied.is_empty(), "{applied:?}");
        assert_eq!(hold_count(&db), 1);
    }

    #[test]
    fn thirty_one_removes_do_not_query_the_whole_root() {
        let dir = tempfile::tempdir().unwrap();
        let db = dupesift_db::open_in_memory().unwrap();
        let paths: Vec<_> = (0..32)
            .map(|n| dir.path().join("season").join(format!("clip-{n}.mp4")))
            .collect();
        std::fs::create_dir(dir.path().join("season")).unwrap();
        std::fs::write(&paths[31], b"keep").unwrap();
        seed_paths(&db, &paths);
        let configured = [dir.path().to_string_lossy().into_owned()];
        EVENT_FULL_ROOT_QUERIES.with(|count| count.set(0));
        for path in paths.iter().take(31) {
            let changes = [ChangeTask {
                path: NormalizedPath::new(path),
                change: ChangeKind::Remove,
                size_bytes: 0,
            }];
            let _ = observed_event_changes(
                &db,
                &changes,
                &configured,
                &std::collections::HashSet::new(),
            )
            .unwrap();
        }
        assert_eq!(EVENT_FULL_ROOT_QUERIES.with(std::cell::Cell::get), 0);
    }

    #[test]
    fn reconcile_watched_roots_purges_vanished_files_and_guards_offline_root() {
        use dupesift_db::repo::NewFile;
        use std::collections::HashSet;

        let dir = tempfile::tempdir().expect("tempdir");
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).expect("mkdir sub");
        let keep = dir.path().join("keep.mp4");
        let gone = sub.join("gone.mp4");
        std::fs::write(&keep, b"k").expect("write keep");
        std::fs::write(&gone, b"g").expect("write gone");

        let db = dupesift_db::open_in_memory().expect("open db");
        {
            let files = FilesRepo::new(db.conn());
            for p in [&keep, &gone] {
                files
                    .insert(&NewFile {
                        path: NormalizedPath::new(p),
                        size_bytes: 1,
                        ..Default::default()
                    })
                    .expect("seed file");
            }
        }

        std::fs::remove_dir_all(&sub).expect("rm sub");

        let mut roots = HashSet::new();
        roots.insert(dir.path().to_path_buf());
        let removes = reconcile_watched_roots(
            &db,
            &roots,
            &mut ReconcileCache::default(),
            std::time::SystemTime::now(),
        )
        .expect("reconcile");
        assert_eq!(removes.len(), 1, "only the vanished file is reconciled");
        assert_eq!(removes[0].path, NormalizedPath::new(&gone));
        assert_eq!(removes[0].change, ChangeKind::Remove);
        assert!(removes.iter().all(|r| r.path != NormalizedPath::new(&keep)));

        let offline_parent = dir.path().join("offline-vol");
        let offline_root = offline_parent.join("subroot");
        {
            let files = FilesRepo::new(db.conn());
            for name in ["a.mp4", "b.mp4"] {
                files
                    .insert(&NewFile {
                        path: NormalizedPath::new(offline_root.join(name)),
                        size_bytes: 1,
                        ..Default::default()
                    })
                    .expect("seed offline file");
            }
        }
        let mut offline = HashSet::new();
        offline.insert(offline_root);
        assert!(
            reconcile_watched_roots(
                &db,
                &offline,
                &mut ReconcileCache::default(),
                std::time::SystemTime::now()
            )
            .expect("guard")
            .is_empty(),
            "an inaccessible root must never purge its (ENOENT) files",
        );
    }

    fn seed_paths(db: &Database, paths: &[PathBuf]) {
        let files = FilesRepo::new(db.conn());
        for p in paths {
            files
                .insert(&dupesift_db::repo::NewFile {
                    path: NormalizedPath::new(p),
                    size_bytes: 1,
                    ..Default::default()
                })
                .expect("seed file");
        }
    }

    #[test]
    fn reconcile_skips_unchanged_dirs_but_sees_deletes_and_full_sweeps() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keep = dir.path().join("keep.mp4");
        let gone = dir.path().join("gone.mp4");
        std::fs::write(&keep, b"k").expect("write keep");
        std::fs::write(&gone, b"g").expect("write gone");
        let db = dupesift_db::open_in_memory().expect("open db");
        seed_paths(&db, &[keep.clone(), gone.clone()]);
        let roots = std::collections::HashSet::from([dir.path().to_path_buf()]);
        // 방금 만든 디렉터리도 캐시되도록 충분히 뒤의 시각으로 돌린다.
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        let mut cache = ReconcileCache::default();
        let mut round = |db: &Database| {
            reconcile_watched_roots(db, &roots, &mut cache, later).expect("reconcile")
        };
        assert!(
            round(&db).is_empty(),
            "round 1: full sweep, nothing missing"
        );

        // 디렉터리를 건드리지 않은 채 DB에만 없는 파일 행을 넣으면, mtime이 그대로라 stat하지 않는다.
        let phantom = dir.path().join("phantom.mp4");
        seed_paths(&db, std::slice::from_ref(&phantom));
        assert!(round(&db).is_empty(), "unchanged dir must not be re-stat'd");

        // 실제 삭제는 디렉터리 mtime을 바꾸므로 다음 round에서 잡힌다(phantom도 함께 드러난다).
        // Avoid deleting within the same Windows directory timestamp tick as fixture creation.
        std::thread::sleep(Duration::from_millis(50));
        std::fs::remove_file(&gone).expect("rm gone");
        let removed: std::collections::HashSet<_> =
            round(&db).into_iter().map(|t| t.path).collect();
        assert_eq!(
            removed,
            std::collections::HashSet::from([
                NormalizedPath::new(&gone),
                NormalizedPath::new(&phantom)
            ])
        );

        // mtime이 안 바뀌는 파일 시스템 대비: RECONCILE_FULL_SWEEP_EVERY마다 전체를 다시 본다.
        let phantom2 = dir.path().join("phantom2.mp4");
        seed_paths(&db, std::slice::from_ref(&phantom2));
        let mut found_at = None;
        for n in 4..=RECONCILE_FULL_SWEEP_EVERY + 1 {
            if round(&db)
                .iter()
                .any(|t| t.path == NormalizedPath::new(&phantom2))
            {
                found_at = Some(n);
                break;
            }
        }
        assert_eq!(found_at, Some(RECONCILE_FULL_SWEEP_EVERY + 1));
    }

    /// 측정용: `cargo test -p dupesift-daemon --lib reconcile_cost_probe -- --ignored --nocapture`
    /// (`DUPESIFT_RECONCILE_PROBE_DIR`로 측정할 볼륨을 고른다. 기본은 임시 폴더.)
    #[test]
    #[ignore = "측정용"]
    fn reconcile_cost_probe() {
        let base = std::env::var_os("DUPESIFT_RECONCILE_PROBE_DIR").map(PathBuf::from);
        let dir = match &base {
            Some(b) => tempfile::tempdir_in(b),
            None => tempfile::tempdir(),
        }
        .expect("tempdir");
        let (dirs, per_dir) = (200, 100);
        let mut paths = Vec::with_capacity(dirs * per_dir);
        for d in 0..dirs {
            let sub = dir.path().join(format!("d{d:03}"));
            std::fs::create_dir_all(&sub).expect("mkdir");
            for f in 0..per_dir {
                let p = sub.join(format!("f{f:03}.mp4"));
                std::fs::write(&p, b"").expect("write");
                paths.push(p);
            }
        }
        let db = dupesift_db::open_in_memory().expect("open db");
        seed_paths(&db, &paths);
        let roots = std::collections::HashSet::from([dir.path().to_path_buf()]);
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        let mut cache = ReconcileCache::default();
        for round in 1..=3 {
            let start = Instant::now();
            let removes =
                reconcile_watched_roots(&db, &roots, &mut cache, later).expect("reconcile");
            println!(
                "round {round}: {} files / {dirs} dirs, {:?}, removes {}",
                paths.len(),
                start.elapsed(),
                removes.len()
            );
        }
    }
}
