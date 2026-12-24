use dupesift_core::{Error, Result};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::connection::map_err;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskState {
    Pending,
    Running,
    Done,
    Failed,
}

impl TaskState {
    pub(super) fn as_text(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Running => "RUNNING",
            Self::Done => "DONE",
            Self::Failed => "FAILED",
        }
    }

    pub(super) fn from_text(s: &str) -> Result<Self> {
        match s {
            "PENDING" => Ok(Self::Pending),
            "RUNNING" => Ok(Self::Running),
            "DONE" => Ok(Self::Done),
            "FAILED" => Ok(Self::Failed),
            other => Err(Error::Database(format!(
                "unknown task state `{other}`; expected PENDING/RUNNING/DONE/FAILED",
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTask {
    pub kind: String,
    pub priority: i32,
    pub payload: Option<Vec<u8>>,
    pub enqueued_at: i64,
    pub size_bytes: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub id: i64,
    pub kind: String,
    pub state: TaskState,
    pub priority: i32,
    pub payload: Option<Vec<u8>>,
    pub attempts: i32,
    pub enqueued_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub last_error: Option<String>,
}

pub type UnfinishedTaskRow = (i64, TaskState, Option<Vec<u8>>);

pub struct TaskQueueRepo<'a> {
    conn: &'a Connection,
}

fn active_payloads_sql(path_count: usize) -> String {
    let placeholders = crate::placeholders(path_count);
    // Before ANALYZE, SQLite prefers the dequeue index and rereads the active backlog per batch.
    format!(
        "SELECT id,payload FROM task_queue INDEXED BY idx_task_path_state \
         WHERE kind=? AND state IN ('PENDING','RUNNING') AND path IN ({placeholders})"
    )
}

/// 하나의 워커가 대기 중인 후보 구간을 건너뛸 때 사용하는 메모리 전용 위치다.
#[derive(Debug, Default)]
pub struct ReadyTaskCursor {
    after: Option<(i32, i64, i64)>,
    min_priority_exclusive: Option<i32>,
}

impl<'a> TaskQueueRepo<'a> {
    #[must_use]
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn enqueue(&self, task: &NewTask) -> Result<i64> {
        self.conn
            .prepare_cached(
                "INSERT INTO task_queue (kind, state, priority, payload, enqueued_at, size_bytes, path) \
                 VALUES (?1, 'PENDING', ?2, ?3, ?4, ?5, ?6)",
            )
            .map_err(map_err)?
            .execute(params![
                task.kind,
                task.priority,
                task.payload,
                task.enqueued_at,
                task.size_bytes,
                task.payload.as_deref().and_then(|bytes| dupesift_core::change::ChangeTask::from_payload(bytes).ok()).map(|change| change.path.compare_key())
            ])
            .map_err(map_err)?;
        Ok(self.conn.last_insert_rowid())
    }

    /// 대량 태스크를 일괄 삽입(Bulk Enqueue)합니다.
    /// `SQLite`의 prepared statement를 단일 트랜잭션 내에서 재사용하여
    /// 1개씩 쿼리할 때 발생하는 statement 컴파일 및 오버헤드를 극적으로 줄입니다.
    pub fn enqueue_batch(&self, tasks: &[NewTask]) -> Result<Vec<i64>> {
        if tasks.is_empty() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::with_capacity(tasks.len());
        let mut stmt = self
            .conn
            .prepare_cached(
                "INSERT INTO task_queue (kind, state, priority, payload, enqueued_at, size_bytes, path) \
                 VALUES (?1, 'PENDING', ?2, ?3, ?4, ?5, ?6)",
            )
            .map_err(map_err)?;
        for task in tasks {
            stmt.execute(params![
                task.kind,
                task.priority,
                task.payload,
                task.enqueued_at,
                task.size_bytes,
                task.payload
                    .as_deref()
                    .and_then(|bytes| dupesift_core::change::ChangeTask::from_payload(bytes).ok())
                    .map(|change| change.path.compare_key())
            ])
            .map_err(map_err)?;
            ids.push(self.conn.last_insert_rowid());
        }
        Ok(ids)
    }

    pub fn has_failed_with_size(&self, payload: &[u8], size_bytes: i64) -> Result<bool> {
        let count: i64 = self
            .conn
            .prepare_cached(
                "SELECT COUNT(1) FROM task_queue \
                 WHERE payload = ?1 AND state = 'FAILED' AND size_bytes = ?2",
            )
            .map_err(map_err)?
            .query_row(params![payload, size_bytes], |row| row.get(0))
            .map_err(map_err)?;
        Ok(count > 0)
    }

    pub fn count_failed_by_payload(&self, kind: &str, payload: &[u8]) -> Result<i64> {
        self.conn
            .prepare_cached(
                "SELECT COUNT(1) FROM task_queue \
                 WHERE state = 'FAILED' AND kind = ?1 AND payload = ?2",
            )
            .map_err(map_err)?
            .query_row(params![kind, payload], |row| row.get(0))
            .map_err(map_err)
    }

    pub fn list_active_payloads_for_paths(
        &self,
        kind: &str,
        paths: &[dupesift_core::NormalizedPath],
    ) -> Result<Vec<(i64, Vec<u8>)>> {
        let mut out = Vec::new();
        let mut unique = paths.to_vec();
        unique.sort_unstable();
        unique.dedup();
        for chunk in unique.chunks(200) {
            let sql = active_payloads_sql(chunk.len());
            let keys: Vec<String> = chunk
                .iter()
                .map(dupesift_core::NormalizedPath::compare_key)
                .collect();
            let values = std::iter::once(kind).chain(keys.iter().map(String::as_str));
            let mut stmt = self.conn.prepare_cached(&sql).map_err(map_err)?;
            out.extend(
                stmt.query_map(rusqlite::params_from_iter(values), |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .map_err(map_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(map_err)?,
            );
        }
        Ok(out)
    }

    pub fn max_id(&self, kind: &str) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT COALESCE(MAX(id), 0) FROM task_queue WHERE kind = ?1",
                params![kind],
                |row| row.get(0),
            )
            .map_err(map_err)
    }

    pub fn list_payloads_after(
        &self,
        kind: &str,
        after_id: i64,
    ) -> Result<Vec<(i64, Vec<u8>, String)>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, payload, state FROM task_queue \
                 WHERE kind = ?1 AND id > ?2 AND payload IS NOT NULL ORDER BY id ASC",
            )
            .map_err(map_err)?;
        stmt.query_map(params![kind, after_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(map_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(map_err)
    }

    /// `root` 아래(`path` 비교 키 접두어 일치)의 `PENDING`/`RUNNING`/`FAILED` 작업만
    /// `idx_task_path_state` 범위 스캔으로 조회한다.
    pub fn list_unfinished_under_root(
        &self,
        root: &dupesift_core::NormalizedPath,
    ) -> Result<Vec<UnfinishedTaskRow>> {
        let (trimmed, lower, upper) = super::files::subtree_bounds(root);
        // Before ANALYZE, SQLite prefers idx_task_queue_state and scans the whole backlog.
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, state, payload FROM task_queue INDEXED BY idx_task_path_state \
                 WHERE (path = ?1 OR (path >= ?2 AND path < ?3)) \
                   AND state IN ('PENDING', 'RUNNING', 'FAILED') \
                 ORDER BY id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![trimmed, lower, upper], |row| {
                let id: i64 = row.get(0)?;
                let state_str: String = row.get(1)?;
                let payload: Option<Vec<u8>> = row.get(2)?;
                Ok((id, state_str, payload))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(map_err)?;
        rows.into_iter()
            .map(|(id, state_str, payload)| Ok((id, TaskState::from_text(&state_str)?, payload)))
            .collect()
    }

    pub fn exists(&self, id: i64) -> Result<bool> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM task_queue WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_err)?;
        Ok(found.is_some())
    }

    pub fn get(&self, id: i64) -> Result<Option<Task>> {
        self.conn
            .query_row(SELECT_ALL_BY_ID, params![id], row_to_task)
            .optional()
            .map_err(map_err)
            .and_then(Option::transpose)
    }

    pub fn dequeue_next(&self, kind: &str, now_unix: i64) -> Result<Option<Task>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "UPDATE task_queue SET \
                    state = 'RUNNING', \
                    started_at = ?1, \
                    attempts = attempts + 1 \
                 WHERE id = (\
                    SELECT id FROM task_queue \
                    WHERE state = 'PENDING' AND kind = ?2 AND enqueued_at <= ?1 \
                    ORDER BY priority DESC, enqueued_at ASC, id ASC \
                    LIMIT 1\
                 ) \
                 RETURNING id, kind, state, priority, payload, attempts, \
                           enqueued_at, started_at, finished_at, last_error",
            )
            .map_err(map_err)?;
        let result = stmt
            .query_row(params![now_unix, kind], row_to_task)
            .optional()
            .map_err(map_err)?;
        result.transpose()
    }

    /// 우선순위 순으로 제한된 수의 후보를 읽고 실행 가능한 작업만 원자적으로 점유한다.
    /// 판별 중에는 SELECT를 닫아 두어 장치 확인이 DB 쓰기 락을 붙잡지 않는다.
    pub fn dequeue_next_ready(
        &self,
        kind: &str,
        now_unix: i64,
        min_priority_exclusive: Option<i32>,
        cursor: &mut ReadyTaskCursor,
        mut ready: impl FnMut(&Task) -> bool,
    ) -> Result<Option<Task>> {
        const LOOKAHEAD: i64 = 64;
        if cursor.min_priority_exclusive != min_priority_exclusive {
            cursor.after = None;
            cursor.min_priority_exclusive = min_priority_exclusive;
        }
        let candidates = {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT id, kind, state, priority, payload, attempts, \
                            enqueued_at, started_at, finished_at, last_error \
                     FROM task_queue \
                     WHERE state = 'PENDING' AND kind = ?1 AND enqueued_at <= ?2 \
                       AND (?3 IS NULL OR priority > ?3) \
                       AND (?5 IS NULL OR priority < ?5 \
                            OR (priority = ?5 AND enqueued_at > ?6) \
                            OR (priority = ?5 AND enqueued_at = ?6 AND id > ?7)) \
                     ORDER BY priority DESC, enqueued_at ASC, id ASC LIMIT ?4",
                )
                .map_err(map_err)?;
            let rows = stmt
                .query_map(
                    params![
                        kind,
                        now_unix,
                        min_priority_exclusive,
                        LOOKAHEAD,
                        cursor.after.map(|position| position.0),
                        cursor.after.map(|position| position.1),
                        cursor.after.map(|position| position.2),
                    ],
                    row_to_task,
                )
                .map_err(map_err)?;
            let mut candidates = Vec::new();
            for row in rows {
                candidates.push(row.map_err(map_err)??);
            }
            candidates
        };
        // 앞의 64건이 모두 막혀도 다음 호출은 뒤쪽 장치의 작업을 확인한다.
        // 끝에 도달하면 처음으로 돌아가 해제된 작업을 다시 확인한다.
        cursor.after = candidates
            .last()
            .map(|task| (task.priority, task.enqueued_at, task.id));
        for candidate in candidates {
            if !ready(&candidate) {
                continue;
            }
            let claimed = self
                .conn
                .prepare_cached(
                    "UPDATE task_queue SET state = 'RUNNING', started_at = ?1, \
                            attempts = attempts + 1 \
                     WHERE id = ?2 AND state = 'PENDING' AND kind = ?3 \
                       AND enqueued_at <= ?1 AND attempts = ?4 \
                       AND enqueued_at = ?5 AND priority = ?6 AND payload IS ?7 \
                     RETURNING id, kind, state, priority, payload, attempts, \
                               enqueued_at, started_at, finished_at, last_error",
                )
                .map_err(map_err)?
                .query_row(
                    params![
                        now_unix,
                        candidate.id,
                        kind,
                        candidate.attempts,
                        candidate.enqueued_at,
                        candidate.priority,
                        candidate.payload,
                    ],
                    row_to_task,
                )
                .optional()
                .map_err(map_err)?
                .transpose()?;
            if claimed.is_some() {
                cursor.after = None;
                return Ok(claimed);
            }
        }
        Ok(None)
    }

    pub fn dequeue_next_at_priority(
        &self,
        kind: &str,
        priority: i32,
        now_unix: i64,
    ) -> Result<Option<Task>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "UPDATE task_queue SET \
                    state = 'RUNNING', \
                    started_at = ?1, \
                    attempts = attempts + 1 \
                 WHERE id = (\
                    SELECT id FROM task_queue \
                    WHERE state = 'PENDING' AND kind = ?2 AND priority = ?3 \
                      AND enqueued_at <= ?1 \
                    ORDER BY enqueued_at ASC, id ASC \
                    LIMIT 1\
                 ) \
                 RETURNING id, kind, state, priority, payload, attempts, \
                           enqueued_at, started_at, finished_at, last_error",
            )
            .map_err(map_err)?;
        let result = stmt
            .query_row(params![now_unix, kind, priority], row_to_task)
            .optional()
            .map_err(map_err)?;
        result.transpose()
    }

    #[cfg(test)]
    pub fn dequeue_next_above_priority(
        &self,
        kind: &str,
        min_priority_exclusive: i32,
        now_unix: i64,
    ) -> Result<Option<Task>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "UPDATE task_queue SET \
                    state = 'RUNNING', \
                    started_at = ?1, \
                    attempts = attempts + 1 \
                 WHERE id = (\
                    SELECT id FROM task_queue \
                    WHERE state = 'PENDING' AND kind = ?2 AND priority > ?3 \
                      AND enqueued_at <= ?1 \
                    ORDER BY priority DESC, enqueued_at ASC, id ASC \
                    LIMIT 1\
                 ) \
                 RETURNING id, kind, state, priority, payload, attempts, \
                           enqueued_at, started_at, finished_at, last_error",
            )
            .map_err(map_err)?;
        let result = stmt
            .query_row(params![now_unix, kind, min_priority_exclusive], row_to_task)
            .optional()
            .map_err(map_err)?;
        result.transpose()
    }

    /// 이미 종료(DONE/FAILED) 상태인 행은 다시 건드리지 않는다. `stop_all`의
    /// `requeue_running`이 취소를 아직 관측하지 못한 워커의 태스크를 이미
    /// PENDING으로 되돌리고(RUNNING이 아니게 됨) 다른 워커가 그걸 다시 끝냈을
    /// 수 있으므로, 그 뒤에 늦게 도착하는 stale 완료가 새 워커의 결과를 조용히
    /// 덮어쓰지 않도록 막는다. RUNNING만 허용하면 안 되는 이유는, "enqueue 후
    /// dequeue 없이 바로 `mark_done`"으로 상태를 세팅하는(테스트 픽스처 등) 기존
    /// 호출 패턴이 PENDING에서도 정상 동작해야 하기 때문 — 막아야 하는 건
    /// "이미 DONE/FAILED인 걸 되돌리는 것"뿐이다.
    /// 상태를 바꿨으면 true, 이미 종료 상태라 무시했으면 false.
    pub fn mark_done(&self, id: i64, finished_at: i64) -> Result<bool> {
        let changed = self
            .conn
            .prepare_cached(
                "UPDATE task_queue SET state = 'DONE', finished_at = ?1 \
                 WHERE id = ?2 AND state != 'DONE' AND state != 'FAILED'",
            )
            .map_err(map_err)?
            .execute(params![finished_at, id])
            .map_err(map_err)?;
        if changed == 0 {
            tracing::debug!(task_id = id, "mark_done ignored: task already terminal");
        }
        Ok(changed > 0)
    }

    /// 대량 태스크 ID 목록을 일괄 완료 처리(Bulk Mark Done)합니다.
    /// 개별 UPDATE 대신 재사용 prepared statement를 통해 수천 건 완료 시의
    /// 트랜잭션 오버헤드를 극적으로 줄입니다.
    #[cfg(test)]
    pub fn mark_done_batch(&self, ids: &[i64], finished_at: i64) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut stmt = self
            .conn
            .prepare_cached(
                "UPDATE task_queue SET state = 'DONE', finished_at = ?1 \
                 WHERE id = ?2 AND state != 'DONE' AND state != 'FAILED'",
            )
            .map_err(map_err)?;
        let mut total_changed = 0;
        for &id in ids {
            let changed = stmt.execute(params![finished_at, id]).map_err(map_err)?;
            total_changed += changed;
        }
        Ok(total_changed)
    }

    /// `mark_done`과 같은 이유로 "이미 종료 상태" 가드를 둔다.
    pub fn mark_failed(&self, id: i64, finished_at: i64, message: &str) -> Result<bool> {
        let changed = self
            .conn
            .prepare_cached(
                "UPDATE task_queue SET state = 'FAILED', finished_at = ?1, last_error = ?2 \
                 WHERE id = ?3 AND state != 'DONE' AND state != 'FAILED'",
            )
            .map_err(map_err)?
            .execute(params![finished_at, message, id])
            .map_err(map_err)?;
        if changed == 0 {
            tracing::debug!(task_id = id, "mark_failed ignored: task already terminal");
        }
        Ok(changed > 0)
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM task_queue WHERE id = ?1", params![id])
            .map_err(map_err)?;
        Ok(())
    }

    pub fn delete_pending_at_priority(&self, priority: i32) -> Result<usize> {
        self.conn
            .execute(
                "DELETE FROM task_queue WHERE state='PENDING' AND priority=?1",
                [priority],
            )
            .map_err(map_err)
    }

    /// 여러 태스크 ID를 `SQLite` 변수 상한 안의 청크(`IN (...)`)로 나눠 일괄 삭제한다.
    pub fn delete_batch(&self, ids: &[i64]) -> Result<usize> {
        crate::execute_in_chunks(
            self.conn,
            ids,
            |ph| format!("DELETE FROM task_queue WHERE id IN ({ph})"),
            |&id| id,
        )
    }

    pub fn delete_if_pending(&self, id: i64) -> Result<bool> {
        let affected = self
            .conn
            .execute(
                "DELETE FROM task_queue WHERE id = ?1 AND state = ?2",
                params![id, TaskState::Pending.as_text()],
            )
            .map_err(map_err)?;
        Ok(affected > 0)
    }

    /// 여러 태스크 ID 중 아직 `PENDING` 상태인 행만 청크(`IN (...)`)로 일괄 삭제한다.
    pub fn delete_if_pending_batch(&self, ids: &[i64]) -> Result<usize> {
        crate::execute_in_chunks(
            self.conn,
            ids,
            |ph| format!("DELETE FROM task_queue WHERE state = 'PENDING' AND id IN ({ph})"),
            |&id| id,
        )
    }

    pub fn requeue_running(&self) -> Result<usize> {
        let recovered = self
            .conn
            .execute(
                "UPDATE task_queue SET state = 'PENDING', started_at = NULL \
                 WHERE state = 'RUNNING'",
                [],
            )
            .map_err(map_err)?;
        Ok(recovered)
    }

    pub fn future_enqueued_pending(&self, now: i64) -> Result<Vec<(i64, i32)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT enqueued_at, attempts FROM task_queue \
                 WHERE state = 'PENDING' AND enqueued_at > ?1 \
                 ORDER BY enqueued_at ASC, id ASC",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![now], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i32>(1)?))
            })
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<(i64, i32)>>>()
            .map_err(map_err)?;
        Ok(rows)
    }

    pub fn reset_future_enqueued_pending(&self, now: i64) -> Result<usize> {
        let reset = self
            .conn
            .execute(
                "UPDATE task_queue SET enqueued_at = ?1 \
                 WHERE state = 'PENDING' AND enqueued_at > ?1",
                params![now],
            )
            .map_err(map_err)?;
        Ok(reset)
    }

    /// 끝난(DONE) 작업 행을 지운다. `keep_priority` 작업은 남긴다(부분 클립 진행 집계가 DONE 행을 센다).
    /// 지운 행 수를 돌려준다.
    pub fn purge_done_except_priority(&self, keep_priority: i32) -> Result<usize> {
        self.conn
            .prepare_cached("DELETE FROM task_queue WHERE state = 'DONE' AND priority <> ?1")
            .map_err(map_err)?
            .execute(params![keep_priority])
            .map_err(map_err)
    }

    pub fn count_by_state(&self, state: TaskState) -> Result<u64> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM task_queue WHERE state = ?1",
                params![state.as_text()],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn count_distinct_files_by_state(&self, state: TaskState) -> Result<u64> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT \
                   (SELECT COUNT(DISTINCT payload) FROM task_queue \
                      WHERE state = ?1 AND priority >= 0 AND payload IS NOT NULL) \
                 + (SELECT COUNT(*) FROM task_queue \
                      WHERE state = ?1 AND priority >= 0 AND payload IS NULL)",
                params![state.as_text()],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn count_pending_min_priority(&self, min_priority: i32) -> Result<u64> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM task_queue \
                 WHERE state = ?1 AND priority >= ?2",
                params![TaskState::Pending.as_text(), min_priority],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// Pending or running tasks at `min_priority` or above: work that is queued or still in flight.
    pub fn count_unfinished_min_priority(&self, min_priority: i32) -> Result<u64> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM task_queue \
                 WHERE state IN (?1, ?2) AND priority >= ?3",
                params![
                    TaskState::Pending.as_text(),
                    TaskState::Running.as_text(),
                    min_priority
                ],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    pub fn count_pending_by_kind(&self, kind: &str) -> Result<u64> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM task_queue WHERE state = ?1 AND kind = ?2",
                params![TaskState::Pending.as_text(), kind],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    pub fn count_pending_at_priority(&self, kind: &str, priority: i32) -> Result<u64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM task_queue \
                 WHERE kind = ?1 AND priority = ?2 AND state = 'PENDING'",
                params![kind, priority],
                |row| row.get::<_, i64>(0),
            )
            .map_err(map_err)
            .map(|count| u64::try_from(count).unwrap_or(0))
    }

    pub fn count_ready_foreground_by_kind(&self, kind: &str, now: i64) -> Result<u64> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM task_queue WHERE state = ?1 AND kind = ?2
             AND priority >= 0 AND enqueued_at <= ?3",
                params![TaskState::Pending.as_text(), kind, now],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    #[cfg(test)]
    pub fn min_pending_enqueued_at(&self, kind: &str) -> Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT MIN(enqueued_at) FROM task_queue WHERE state = ?1 AND kind = ?2",
                params![TaskState::Pending.as_text(), kind],
                |row| row.get(0),
            )
            .map_err(map_err)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn sum_outstanding_size_bytes(&self) -> Result<u64> {
        let total: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(size_bytes), 0) FROM task_queue \
                 WHERE state IN ('PENDING', 'RUNNING')",
                [],
                |row| row.get(0),
            )
            .map_err(map_err)?;
        Ok(u64::try_from(total).unwrap_or(0))
    }

    pub fn list_by_state(&self, state: TaskState) -> Result<Vec<Task>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, kind, state, priority, payload, attempts, \
                        enqueued_at, started_at, finished_at, last_error \
                 FROM task_queue WHERE state = ?1 ORDER BY id ASC",
            )
            .map_err(map_err)?;
        let raw = stmt
            .query_map(params![state.as_text()], row_to_task)
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<Result<Task>>>>()
            .map_err(map_err)?;
        raw.into_iter().collect()
    }

    pub fn visit_by_state(
        &self,
        state: TaskState,
        mut visit: impl FnMut(&Task) -> Result<()>,
    ) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, kind, state, priority, payload, attempts, \
                        enqueued_at, started_at, finished_at, last_error \
                 FROM task_queue WHERE state = ?1 ORDER BY id ASC",
            )
            .map_err(map_err)?;
        let mut rows = stmt.query(params![state.as_text()]).map_err(map_err)?;
        while let Some(row) = rows.next().map_err(map_err)? {
            let task = row_to_task(row).map_err(map_err)??;
            visit(&task)?;
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn list_by_priority_state(&self, priority: i32, state: TaskState) -> Result<Vec<Task>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, kind, state, priority, payload, attempts, \
                        enqueued_at, started_at, finished_at, last_error \
                 FROM task_queue WHERE state = ?1 AND priority = ?2 ORDER BY id ASC",
            )
            .map_err(map_err)?;
        let raw = stmt
            .query_map(params![state.as_text(), priority], row_to_task)
            .map_err(map_err)?
            .collect::<rusqlite::Result<Vec<Result<Task>>>>()
            .map_err(map_err)?;
        raw.into_iter().collect()
    }

    #[cfg(test)]
    pub fn visit_payload_by_priority_state(
        &self,
        priority: i32,
        state: TaskState,
        mut visit: impl FnMut(Option<&[u8]>) -> Result<()>,
    ) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT payload FROM task_queue \
                 WHERE state = ?1 AND priority = ?2",
            )
            .map_err(map_err)?;
        let mut rows = stmt
            .query(params![state.as_text(), priority])
            .map_err(map_err)?;
        while let Some(row) = rows.next().map_err(map_err)? {
            let payload: Option<Vec<u8>> = row.get(0).map_err(map_err)?;
            visit(payload.as_deref())?;
        }
        Ok(())
    }

    pub fn visit_priority_payload_by_state(
        &self,
        state: TaskState,
        mut visit: impl FnMut(i32, Option<&[u8]>) -> Result<()>,
    ) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT priority, payload FROM task_queue WHERE state = ?1")
            .map_err(map_err)?;
        let mut rows = stmt.query(params![state.as_text()]).map_err(map_err)?;
        while let Some(row) = rows.next().map_err(map_err)? {
            let priority: i32 = row.get(0).map_err(map_err)?;
            let payload: Option<Vec<u8>> = row.get(1).map_err(map_err)?;
            visit(priority, payload.as_deref())?;
        }
        Ok(())
    }

    /// `mark_done`/`mark_failed`와 같은 이유로 "이미 종료 상태" 가드를 둔다.
    /// `stop_all`의 `requeue_running`이 취소를 아직 관측하지 못한 워커의
    /// 태스크를 먼저 PENDING으로 되돌리면, 다른 워커가 그 사이에 같은
    /// 태스크를 다시 claim해 끝낼 수 있다(`mark_done`으로 DONE 확정). 이
    /// 가드가 없으면 뒤늦게 취소를 감지한 원래 워커가 이미 DONE인 행을
    /// 다시 PENDING으로 되돌리고 attempts도 자신이 들고 있던 오래된
    /// 값으로 덮어써, 완료된 태스크가 유령처럼 재실행된다.
    pub fn requeue_busy_task(&self, id: i64, enqueued_at: i64, attempts: i32) -> Result<()> {
        let changed = self
            .conn
            .prepare_cached(
                "UPDATE task_queue SET \
                    state = 'PENDING', \
                    started_at = NULL, \
                    enqueued_at = ?1, \
                    attempts = ?2 \
                 WHERE id = ?3 AND state != 'DONE' AND state != 'FAILED'",
            )
            .map_err(map_err)?
            .execute(params![enqueued_at, attempts, id])
            .map_err(map_err)?;
        if changed == 0 {
            tracing::debug!(
                task_id = id,
                "requeue_busy_task ignored: task already terminal"
            );
        }
        Ok(())
    }
}

const SELECT_ALL_BY_ID: &str = "SELECT id, kind, state, priority, payload, attempts, \
                                       enqueued_at, started_at, finished_at, last_error \
                                FROM task_queue WHERE id = ?1";

fn row_to_task(row: &Row<'_>) -> rusqlite::Result<Result<Task>> {
    let id: i64 = row.get("id")?;
    let kind: String = row.get("kind")?;
    let state_text: String = row.get("state")?;
    let priority: i32 = row.get("priority")?;
    let payload: Option<Vec<u8>> = row.get("payload")?;
    let attempts: i32 = row.get("attempts")?;
    let enqueued_at: i64 = row.get("enqueued_at")?;
    let started_at: Option<i64> = row.get("started_at")?;
    let finished_at: Option<i64> = row.get("finished_at")?;
    let last_error: Option<String> = row.get("last_error")?;

    Ok(TaskState::from_text(&state_text).map(|state| Task {
        id,
        kind,
        state,
        priority,
        payload,
        attempts,
        enqueued_at,
        started_at,
        finished_at,
        last_error,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_payload_lookup_searches_by_path_before_queue_statistics_exist() {
        let db = crate::open_in_memory().expect("open queue");
        let sql = format!("EXPLAIN QUERY PLAN {}", active_payloads_sql(200));
        let mut stmt = db.conn().prepare(&sql).unwrap();
        let plan: Vec<String> = stmt
            .query_map(
                rusqlite::params_from_iter(std::iter::repeat_n("scan", 201)),
                |row| row.get(3),
            )
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(plan.iter().any(|line| line.contains("(path=?")), "{plan:?}");
    }

    #[test]
    fn task_state_text_round_trip() {
        for state in &[
            TaskState::Pending,
            TaskState::Running,
            TaskState::Done,
            TaskState::Failed,
        ] {
            let text = state.as_text();
            let parsed = TaskState::from_text(text).unwrap();
            assert_eq!(*state, parsed);
        }
        assert!(TaskState::from_text("UNKNOWN").is_err());
    }

    const NOW: i64 = 1_700_000_000;

    fn pending_at(repo: &TaskQueueRepo<'_>, enqueued_at: i64) -> i64 {
        repo.enqueue(&NewTask {
            kind: "scan".into(),
            priority: 0,
            payload: None,
            enqueued_at,
            size_bytes: 0,
        })
        .expect("enqueue")
    }

    #[test]
    fn purge_done_keeps_pending_failed_and_the_kept_priority() {
        let db = crate::open_in_memory().expect("DB 열기");
        let repo = TaskQueueRepo::new(db.conn());
        let task = |priority| {
            repo.enqueue(&NewTask {
                kind: "scan".into(),
                priority,
                payload: None,
                enqueued_at: NOW,
                size_bytes: 0,
            })
            .expect("enqueue")
        };
        let done = task(0);
        let done_partial = task(-200);
        let failed = task(0);
        let pending = task(0);
        repo.mark_done(done, NOW).unwrap();
        repo.mark_done(done_partial, NOW).unwrap();
        repo.mark_failed(failed, NOW, "x").unwrap();

        assert_eq!(repo.purge_done_except_priority(-200).unwrap(), 1);
        for (id, kept) in [
            (done, false),
            (done_partial, true),
            (failed, true),
            (pending, true),
        ] {
            assert_eq!(repo.exists(id).unwrap(), kept, "task {id}");
        }
    }

    #[test]
    fn ready_dequeue_skips_blocked_tasks_without_changing_attempts() {
        let db = crate::open_in_memory().expect("DB 열기");
        let repo = TaskQueueRepo::new(db.conn());
        let blocked = pending_at(&repo, NOW);
        let ready = pending_at(&repo, NOW);
        let future = pending_at(&repo, NOW + 1);
        let claimed = repo
            .dequeue_next_ready("scan", NOW, None, &mut ReadyTaskCursor::default(), |task| {
                task.id != blocked
            })
            .expect("실행 가능한 작업 조회")
            .expect("작업 점유");
        assert_eq!(claimed.id, ready);
        assert_eq!(claimed.attempts, 1);
        for id in [blocked, future] {
            let task = repo.get(id).expect("조회").expect("작업 존재");
            assert_eq!(task.state, TaskState::Pending);
            assert_eq!(task.attempts, 0);
        }
        assert!(
            repo.dequeue_next_ready("scan", NOW, None, &mut ReadyTaskCursor::default(), |_| {
                false
            })
            .expect("전부 대기")
            .is_none()
        );
    }

    #[test]
    fn ready_dequeue_preserves_priority_filter_and_claim_races() {
        let db = crate::open_in_memory().expect("DB 열기");
        let repo = TaskQueueRepo::new(db.conn());
        let first = pending_at(&repo, NOW);
        let second = pending_at(&repo, NOW);
        assert!(
            repo.dequeue_next_ready(
                "scan",
                NOW,
                Some(0),
                &mut ReadyTaskCursor::default(),
                |_| true
            )
            .expect("배타적 우선순위 하한")
            .is_none()
        );
        let claimed = repo
            .dequeue_next_ready(
                "scan",
                NOW,
                Some(-1),
                &mut ReadyTaskCursor::default(),
                |task| {
                    if task.id == first {
                        // 후보 조회 직후 다른 워커가 먼저 점유한 경우를 재현한다.
                        assert_eq!(
                            repo.dequeue_next("scan", NOW)
                                .expect("다른 워커 점유")
                                .expect("작업 존재")
                                .id,
                            first,
                        );
                    }
                    true
                },
            )
            .expect("충돌 후 다음 후보 조회")
            .expect("작업 점유");
        assert_eq!(claimed.id, second);
        assert_eq!(repo.get(first).expect("조회").expect("존재").attempts, 1);
    }

    #[test]
    fn ready_dequeue_reaches_later_devices_and_revisits_blocked_tasks() {
        let db = crate::open_in_memory().expect("DB 열기");
        let repo = TaskQueueRepo::new(db.conn());
        let mut blocked = Vec::new();
        for index in 0..130 {
            blocked.push(
                repo.enqueue(&NewTask {
                    kind: "scan".into(),
                    priority: i32::from(index < 64),
                    payload: None,
                    enqueued_at: if index < 128 { NOW - 1 } else { NOW },
                    size_bytes: 0,
                })
                .expect("우선순위·등록 시각이 다른 대기 작업"),
            );
        }
        let ready = pending_at(&repo, NOW);
        let mut cursor = ReadyTaskCursor::default();
        for _ in 0..2 {
            assert!(
                repo.dequeue_next_ready("scan", NOW, None, &mut cursor, |task| task.id == ready)
                    .expect("다음 후보 구간 탐색")
                    .is_none()
            );
        }
        assert_eq!(
            repo.dequeue_next_ready("scan", NOW, None, &mut cursor, |task| task.id == ready)
                .expect("다른 장치 작업 조회")
                .expect("작업 점유")
                .id,
            ready,
        );
        for &id in &blocked {
            let task = repo.get(id).expect("대기 작업 조회").expect("작업 유지");
            assert_eq!(task.state, TaskState::Pending);
            assert_eq!(task.attempts, 0);
        }
        // 성공한 뒤에는 우선순위가 앞선 작업부터 다시 선택한다.
        assert_eq!(
            repo.dequeue_next_ready("scan", NOW, None, &mut cursor, |_| true)
                .expect("해제된 장치 조회")
                .expect("작업 점유")
                .id,
            blocked[0],
        );
        for _ in 0..4 {
            assert!(
                repo.dequeue_next_ready("scan", NOW, None, &mut cursor, |_| false)
                    .expect("끝까지 탐색")
                    .is_none()
            );
        }
        // 전부 막힌 채 끝에 도달한 경우도 시작 위치로 돌아온다.
        assert_eq!(
            repo.dequeue_next_ready("scan", NOW, None, &mut cursor, |_| true)
                .expect("처음부터 재탐색")
                .expect("작업 점유")
                .id,
            blocked[1],
        );
    }

    #[test]
    fn count_pending_by_kind_is_zero_for_empty_queue() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        assert_eq!(repo.count_pending_by_kind("scan").expect("count"), 0);
    }

    #[test]
    fn ready_foreground_excludes_future_and_backfill_without_changing_pending() {
        let db = crate::open_in_memory().unwrap();
        let repo = TaskQueueRepo::new(db.conn());
        for (kind, priority, at) in [
            ("scan", 0, NOW + 30),
            ("scan", -200, NOW),
            ("scan", -100, NOW),
            ("other", 0, NOW),
        ] {
            repo.enqueue(&NewTask {
                kind: kind.into(),
                priority,
                payload: None,
                enqueued_at: at,
                size_bytes: 0,
            })
            .unwrap();
        }
        assert_eq!(repo.count_pending_by_kind("scan").unwrap(), 3);
        assert_eq!(repo.count_ready_foreground_by_kind("scan", NOW).unwrap(), 0);
        assert_eq!(
            repo.count_ready_foreground_by_kind("scan", NOW + 30)
                .unwrap(),
            1
        );
    }

    #[test]
    fn count_pending_by_kind_counts_future_stamped_rows() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        pending_at(&repo, NOW + 3);
        pending_at(&repo, NOW - 5);
        assert_eq!(repo.count_pending_by_kind("scan").expect("count"), 2);
    }

    #[test]
    fn count_pending_by_kind_is_scoped_to_the_given_kind() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        pending_at(&repo, NOW);
        repo.enqueue(&NewTask {
            kind: "other".into(),
            priority: 0,
            payload: None,
            enqueued_at: NOW,
            size_bytes: 0,
        })
        .expect("enqueue other-kind task");
        assert_eq!(repo.count_pending_by_kind("scan").expect("count"), 1);
        assert_eq!(repo.count_pending_by_kind("other").expect("count"), 1);
        assert_eq!(repo.count_pending_by_kind("nonexistent").expect("count"), 0);
    }

    #[test]
    fn count_pending_by_kind_excludes_running_done_and_failed() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        let running_id = pending_at(&repo, NOW - 1);
        repo.dequeue_next("scan", NOW).expect("claim to RUNNING");
        let done_id = pending_at(&repo, NOW - 1);
        repo.dequeue_next("scan", NOW).expect("claim");
        repo.mark_done(done_id, NOW).expect("mark done");
        let failed_id = pending_at(&repo, NOW - 1);
        repo.dequeue_next("scan", NOW).expect("claim");
        repo.mark_failed(failed_id, NOW, "boom")
            .expect("mark failed");
        let _ = running_id;

        pending_at(&repo, NOW - 1);
        assert_eq!(repo.count_pending_by_kind("scan").expect("count"), 1);
    }

    fn pending_prio(repo: &TaskQueueRepo<'_>, priority: i32) -> i64 {
        repo.enqueue(&NewTask {
            kind: "scan".into(),
            priority,
            payload: None,
            enqueued_at: NOW,
            size_bytes: 0,
        })
        .expect("enqueue")
    }

    const PARTIAL_PRIORITY: i32 = -200;

    #[test]
    fn dequeue_above_priority_skips_the_partial_band_but_claims_the_rest() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        let partial = pending_prio(&repo, PARTIAL_PRIORITY);
        let fresh = pending_prio(&repo, 0);

        let claimed = repo
            .dequeue_next_above_priority("scan", PARTIAL_PRIORITY, NOW)
            .expect("dequeue above")
            .expect("a claimable non-partial task");
        assert_eq!(
            claimed.id, fresh,
            "must claim the priority-0 task, not the partial"
        );

        assert!(
            repo.dequeue_next_above_priority("scan", PARTIAL_PRIORITY, NOW)
                .expect("dequeue above")
                .is_none(),
            "the partial band must stay unclaimed by the fenced dequeue"
        );

        let plain = repo
            .dequeue_next("scan", NOW)
            .expect("dequeue")
            .expect("the partial is still claimable normally");
        assert_eq!(plain.id, partial);
        assert_eq!(
            plain.attempts, 1,
            "skipped partial never had attempts incremented before this claim"
        );
    }

    #[test]
    fn dequeue_above_priority_is_strict_and_returns_none_for_partial_only_queue() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        pending_prio(&repo, PARTIAL_PRIORITY);
        pending_prio(&repo, PARTIAL_PRIORITY - 1);
        assert!(
            repo.dequeue_next_above_priority("scan", PARTIAL_PRIORITY, NOW)
                .expect("dequeue above")
                .is_none(),
            "a partial-only queue yields None (worker then sleeps, reclaiming a freed slot next poll)"
        );
    }

    #[test]
    fn dequeue_above_priority_preserves_priority_order_within_admitted_bands() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        pending_prio(&repo, PARTIAL_PRIORITY);
        let densify = pending_prio(&repo, -100);
        let fresh = pending_prio(&repo, 0);

        let first = repo
            .dequeue_next_above_priority("scan", PARTIAL_PRIORITY, NOW)
            .expect("dequeue above")
            .expect("task");
        assert_eq!(first.id, fresh, "highest admitted priority first");
        let second = repo
            .dequeue_next_above_priority("scan", PARTIAL_PRIORITY, NOW)
            .expect("dequeue above")
            .expect("task");
        assert_eq!(second.id, densify, "then the densify band");
    }

    #[test]
    fn dequeue_above_priority_ignores_future_stamped_rows() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        repo.enqueue(&NewTask {
            kind: "scan".into(),
            priority: 0,
            payload: None,
            enqueued_at: NOW + 3,
            size_bytes: 0,
        })
        .expect("enqueue");
        assert!(
            repo.dequeue_next_above_priority("scan", PARTIAL_PRIORITY, NOW)
                .expect("dequeue above")
                .is_none(),
            "enqueued_at > now must not be claimed (same due-time filter as dequeue_next)"
        );
    }

    #[test]
    fn min_pending_enqueued_at_is_none_for_empty_queue() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        assert_eq!(repo.min_pending_enqueued_at("scan").expect("min"), None);
    }

    #[test]
    fn min_pending_enqueued_at_picks_the_earliest_including_future_stamped() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        pending_at(&repo, NOW + 30);
        pending_at(&repo, NOW + 1);
        pending_at(&repo, NOW - 5);
        assert_eq!(
            repo.min_pending_enqueued_at("scan").expect("min"),
            Some(NOW - 5)
        );
    }

    #[test]
    fn min_pending_enqueued_at_is_scoped_to_the_given_kind() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        pending_at(&repo, NOW + 10);
        repo.enqueue(&NewTask {
            kind: "other".into(),
            priority: 0,
            payload: None,
            enqueued_at: NOW - 100,
            size_bytes: 0,
        })
        .expect("enqueue other-kind task");
        assert_eq!(
            repo.min_pending_enqueued_at("scan").expect("min"),
            Some(NOW + 10),
            "must not be pulled down by a far-earlier row of a different kind"
        );
        assert_eq!(
            repo.min_pending_enqueued_at("nonexistent").expect("min"),
            None
        );
    }

    #[test]
    fn min_pending_enqueued_at_excludes_running_done_and_failed() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        let done_id = pending_at(&repo, NOW - 100);
        repo.dequeue_next("scan", NOW).expect("claim");
        repo.mark_done(done_id, NOW).expect("mark done");

        pending_at(&repo, NOW + 5);
        assert_eq!(
            repo.min_pending_enqueued_at("scan").expect("min"),
            Some(NOW + 5),
            "a DONE row's earlier enqueued_at must not leak into the PENDING minimum"
        );
    }

    #[test]
    fn visit_payload_by_priority_state_projects_only_matching_payloads() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        let matching = repo
            .enqueue(&NewTask {
                kind: "scan".into(),
                priority: -10,
                payload: Some(vec![1, 2, 3]),
                enqueued_at: NOW,
                size_bytes: 0,
            })
            .expect("enqueue matching");
        let null_payload = repo
            .enqueue(&NewTask {
                kind: "scan".into(),
                priority: -10,
                payload: None,
                enqueued_at: NOW + 1,
                size_bytes: 0,
            })
            .expect("enqueue null payload");
        repo.enqueue(&NewTask {
            kind: "scan".into(),
            priority: 0,
            payload: Some(vec![9]),
            enqueued_at: NOW + 2,
            size_bytes: 0,
        })
        .expect("enqueue other priority");
        db.conn()
            .execute(
                "UPDATE task_queue SET state = 'DONE' WHERE id IN (?1, ?2)",
                params![matching, null_payload],
            )
            .expect("mark matching rows done");

        let mut payloads = Vec::new();
        repo.visit_payload_by_priority_state(-10, TaskState::Done, |payload| {
            payloads.push(payload.map(<[u8]>::to_vec));
            Ok(())
        })
        .expect("visit payloads");

        assert_eq!(payloads, vec![Some(vec![1, 2, 3]), None]);

        let mut projected = Vec::new();
        repo.visit_priority_payload_by_state(TaskState::Done, |priority, payload| {
            projected.push((priority, payload.map(<[u8]>::to_vec)));
            Ok(())
        })
        .expect("visit priority and payload");
        assert_eq!(projected, vec![(-10, Some(vec![1, 2, 3])), (-10, None)]);
    }

    #[test]
    fn reset_future_enqueued_pending_makes_future_task_immediately_claimable() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        pending_at(&repo, NOW + 30);
        assert!(
            repo.dequeue_next("scan", NOW).expect("dq").is_none(),
            "future-enqueued task is not claimable before reset"
        );
        assert_eq!(repo.reset_future_enqueued_pending(NOW).expect("reset"), 1);
        let claimed = repo
            .dequeue_next("scan", NOW)
            .expect("dq")
            .expect("claimed after reset");
        assert_eq!(claimed.enqueued_at, NOW);
    }

    #[test]
    fn reset_future_enqueued_pending_respects_boundaries() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        let at_now = pending_at(&repo, NOW);
        let future = pending_at(&repo, NOW + 1);
        let past = pending_at(&repo, NOW - 1);

        assert_eq!(repo.reset_future_enqueued_pending(NOW).expect("reset"), 1);
        assert_eq!(repo.get(at_now).expect("get").unwrap().enqueued_at, NOW);
        assert_eq!(repo.get(future).expect("get").unwrap().enqueued_at, NOW);
        assert_eq!(repo.get(past).expect("get").unwrap().enqueued_at, NOW - 1);
    }

    #[test]
    fn future_enqueued_pending_reports_delta_inputs_only() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        let id = pending_at(&repo, NOW + 30);
        repo.requeue_busy_task(id, NOW + 30, 4).expect("requeue");
        pending_at(&repo, NOW - 5);

        assert_eq!(
            repo.future_enqueued_pending(NOW).expect("diag"),
            vec![(NOW + 30, 4)]
        );
    }

    #[test]
    fn recover_composition_requeues_running_and_resets_future_pending() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());
        let running_id = pending_at(&repo, NOW - 10);
        repo.dequeue_next("scan", NOW).expect("dq").expect("claim");
        let future_id = pending_at(&repo, NOW + 30);
        assert_eq!(repo.requeue_running().expect("requeue_running"), 1);
        assert_eq!(repo.reset_future_enqueued_pending(NOW).expect("reset"), 1);
        let mut claimed = vec![
            repo.dequeue_next("scan", NOW).expect("dq").expect("c1").id,
            repo.dequeue_next("scan", NOW).expect("dq").expect("c2").id,
        ];
        claimed.sort_unstable();
        let mut expected = vec![running_id, future_id];
        expected.sort_unstable();
        assert_eq!(claimed, expected);
    }

    #[test]
    fn delete_if_pending_only_removes_pending_rows() {
        let db = crate::open_in_memory().expect("open in-memory db");
        let repo = TaskQueueRepo::new(db.conn());

        let pending = pending_at(&repo, NOW);
        assert!(
            repo.delete_if_pending(pending)
                .expect("delete pending returns true"),
            "a PENDING row is removed and reported",
        );
        assert!(
            repo.get(pending).expect("get").is_none(),
            "the PENDING row was deleted"
        );

        let running = pending_at(&repo, NOW);
        repo.dequeue_next("scan", NOW)
            .expect("dq")
            .expect("claim → RUNNING");
        assert!(
            !repo
                .delete_if_pending(running)
                .expect("delete RUNNING is a no-op"),
            "delete_if_pending must not touch a RUNNING task",
        );
        let row = repo
            .get(running)
            .expect("get")
            .expect("RUNNING row still present");
        assert_eq!(
            row.state,
            TaskState::Running,
            "the RUNNING task is left intact"
        );

        assert!(
            !repo
                .delete_if_pending(999_999)
                .expect("delete missing id returns false"),
            "a non-existent id reports no deletion",
        );
    }

    #[test]
    fn bulk_enqueue_and_mark_done_leave_the_same_rows_as_individual_calls() {
        // 묶음 호출이 개별 호출과 같은 행·상태를 남겨야 한다. 속도는 재지 않는다.
        let mut db = crate::open_in_memory().expect("open in-memory db");
        let tasks: Vec<NewTask> = (0..50)
            .map(|i| NewTask {
                kind: "scan".to_string(),
                priority: i32::try_from(i % 3).expect("small priority"),
                payload: Some(format!("payload_{i}").into_bytes()),
                enqueued_at: NOW + i,
                size_bytes: 1024 + i,
            })
            .collect();

        let mut single_ids = Vec::new();
        let mut bulk_ids = Vec::new();
        db.transaction(|conn| {
            let repo = TaskQueueRepo::new(conn);
            for task in &tasks {
                single_ids.push(repo.enqueue(task)?);
            }
            bulk_ids = repo.enqueue_batch(&tasks)?;
            Ok(())
        })
        .expect("enqueue both ways");
        assert_eq!(bulk_ids.len(), tasks.len());

        db.transaction(|conn| {
            let repo = TaskQueueRepo::new(conn);
            for &id in &single_ids {
                repo.mark_done(id, NOW + 1000)?;
            }
            assert_eq!(repo.mark_done_batch(&bulk_ids, NOW + 1000)?, tasks.len());
            Ok(())
        })
        .expect("mark done both ways");

        let repo = TaskQueueRepo::new(db.conn());
        for (&single, &bulk) in single_ids.iter().zip(&bulk_ids) {
            let a = repo.get(single).expect("get single").expect("single row");
            let b = repo.get(bulk).expect("get bulk").expect("bulk row");
            assert_eq!(a.state, TaskState::Done);
            assert_eq!(
                Task { id: 0, ..a },
                Task { id: 0, ..b },
                "rows {single} vs {bulk}"
            );
        }
    }

    #[test]
    fn delete_batch_and_delete_if_pending_batch_span_chunks_and_guard_state() {
        let mut db = crate::open_in_memory().expect("open in-memory db");
        let tasks: Vec<NewTask> = (0..1_005)
            .map(|i| NewTask {
                kind: "scan".to_string(),
                priority: 0,
                payload: Some(format!("p_{i}").into_bytes()),
                enqueued_at: NOW,
                size_bytes: 0,
            })
            .collect();
        let ids = db
            .transaction(|conn| TaskQueueRepo::new(conn).enqueue_batch(&tasks))
            .expect("seed 1005 tasks");

        let repo = TaskQueueRepo::new(db.conn());
        // Claim the first task so it becomes RUNNING, and keep the last task outside the delete list.
        let running = repo
            .dequeue_next("scan", NOW)
            .expect("dq")
            .expect("claimed")
            .id;
        assert_eq!(running, ids[0]);
        let survivor = *ids.last().unwrap();

        assert_eq!(repo.delete_if_pending_batch(&[]).expect("empty"), 0);
        assert_eq!(repo.delete_batch(&[]).expect("empty"), 0);

        // Pass 1,004 IDs (1 RUNNING + 1,003 PENDING) spanning >900 SQLite chunk boundary.
        let removed_pending = repo
            .delete_if_pending_batch(&ids[..ids.len() - 1])
            .expect("delete_if_pending_batch");
        assert_eq!(removed_pending, 1_003);
        assert!(repo.exists(running).expect("running survives"));
        assert!(repo.exists(survivor).expect("untargeted row survives"));

        // Now delete the remaining RUNNING row via delete_batch.
        assert_eq!(
            repo.delete_batch(&[running, 999_999])
                .expect("delete_batch"),
            1
        );
        assert!(!repo.exists(running).expect("running deleted"));
        assert!(repo.exists(survivor).expect("survivor still present"));
    }

    #[test]
    fn delete_batch_rolls_back_all_chunks_on_mid_transaction_failure() {
        let mut db = crate::open_in_memory().expect("open in-memory db");
        let tasks: Vec<NewTask> = (0..1_005)
            .map(|i| NewTask {
                kind: "scan".to_string(),
                priority: 0,
                payload: Some(format!("rb_{i}").into_bytes()),
                enqueued_at: NOW,
                size_bytes: 0,
            })
            .collect();
        let ids = db
            .transaction(|conn| TaskQueueRepo::new(conn).enqueue_batch(&tasks))
            .expect("seed 1005 tasks");

        // Fail inside the second 900-row chunk so chunk 1 has already executed DELETE.
        let poison_id = ids[950];
        db.conn()
            .execute_batch(&format!(
                "CREATE TRIGGER fail_second_chunk BEFORE DELETE ON task_queue \
                 WHEN OLD.id = {poison_id} \
                 BEGIN SELECT RAISE(ABORT, 'injected chunk failure'); END;"
            ))
            .expect("install abort trigger");

        let err_pending = db
            .transaction(|conn| TaskQueueRepo::new(conn).delete_if_pending_batch(&ids))
            .expect_err("mid-batch trigger must fail transaction");
        assert!(
            err_pending.to_string().contains("injected chunk failure"),
            "{err_pending}"
        );
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_by_state(TaskState::Pending)
                .expect("count after pending rollback"),
            1_005,
            "chunk 1 deletes must roll back completely on chunk 2 failure"
        );

        let err_all = db
            .transaction(|conn| TaskQueueRepo::new(conn).delete_batch(&ids))
            .expect_err("mid-batch trigger must fail delete_batch transaction");
        assert!(
            err_all.to_string().contains("injected chunk failure"),
            "{err_all}"
        );
        assert_eq!(
            TaskQueueRepo::new(db.conn())
                .count_by_state(TaskState::Pending)
                .expect("count after delete_batch rollback"),
            1_005,
            "all rows must remain intact after delete_batch rollback"
        );
    }

    #[test]
    fn list_unfinished_under_root_uses_path_index_and_matches_subtree_only() {
        use dupesift_core::NormalizedPath;
        use dupesift_core::change::{ChangeKind, ChangeTask};

        let db = crate::open_in_memory().expect("open db");
        let repo = TaskQueueRepo::new(db.conn());
        let enqueue_path = |path: &str| {
            let payload = ChangeTask {
                path: NormalizedPath::new(path),
                change: ChangeKind::Upsert,
                size_bytes: 0,
            }
            .to_payload()
            .expect("encode payload");
            repo.enqueue(&NewTask {
                kind: "scan".to_owned(),
                priority: 0,
                payload: Some(payload),
                enqueued_at: NOW,
                size_bytes: 0,
            })
            .expect("enqueue")
        };

        let pending_hit = enqueue_path("/lib/a.mp4");
        let running_hit = enqueue_path("/lib/sub/b.mp4");
        let failed_hit = enqueue_path("/lib/c.mp4");
        let done_hit = enqueue_path("/lib/d.mp4");
        let sibling_miss = enqueue_path("/library/e.mp4");
        let other_miss = enqueue_path("/other/f.mp4");

        // Transition states: running_hit -> RUNNING, failed_hit -> FAILED, done_hit -> DONE.
        db.conn()
            .execute(
                "UPDATE task_queue SET state = 'RUNNING' WHERE id = ?1",
                [running_hit],
            )
            .unwrap();
        db.conn()
            .execute(
                "UPDATE task_queue SET state = 'FAILED' WHERE id = ?1",
                [failed_hit],
            )
            .unwrap();
        db.conn()
            .execute(
                "UPDATE task_queue SET state = 'DONE' WHERE id = ?1",
                [done_hit],
            )
            .unwrap();

        let hits = repo
            .list_unfinished_under_root(&NormalizedPath::new("/lib"))
            .expect("list unfinished under /lib");
        let hit_pairs: Vec<(i64, TaskState)> =
            hits.iter().map(|(id, state, _)| (*id, *state)).collect();
        assert_eq!(
            hit_pairs,
            vec![
                (pending_hit, TaskState::Pending),
                (running_hit, TaskState::Running),
                (failed_hit, TaskState::Failed),
            ]
        );
        assert!(
            !hit_pairs
                .iter()
                .any(|(id, _)| *id == done_hit || *id == sibling_miss || *id == other_miss)
        );

        let (trimmed, lower, upper) =
            super::super::files::subtree_bounds(&NormalizedPath::new("/lib"));
        let mut plan_stmt = db
            .conn()
            .prepare(
                "EXPLAIN QUERY PLAN SELECT id, state, payload FROM task_queue \
                 INDEXED BY idx_task_path_state \
                 WHERE (path = ?1 OR (path >= ?2 AND path < ?3)) \
                   AND state IN ('PENDING', 'RUNNING', 'FAILED') \
                 ORDER BY id ASC",
            )
            .unwrap();
        let plans: Vec<String> = plan_stmt
            .query_map(params![trimmed, lower, upper], |row| {
                row.get::<_, String>(3)
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plans
                .iter()
                .any(|detail| detail.contains("idx_task_path_state")),
            "expected idx_task_path_state in query plan, got {plans:?}"
        );
    }
}
