use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use dupesift_daemon::DaemonRequestHandler;
use dupesift_ipc::protocol::{ClusterSort, ReviewDecision, ReviewStatus};
use dupesift_ipc::{
    Action, DaemonSettings, DeleteRequest, DeleteResult, MissingHoldAction, ParamMap, Request,
    RequestHandler, Response as IpcResponse, TrustLevel,
};
use serde_json::Value;
use std::sync::Arc;

fn get_field<'a>(payload: &'a Value, snake: &str, camel: &str) -> Option<&'a Value> {
    payload.get(snake).or_else(|| payload.get(camel))
}

fn get_i64(payload: &Value, snake: &str, camel: &str) -> Option<i64> {
    get_field(payload, snake, camel).and_then(Value::as_i64)
}

fn get_bool(payload: &Value, snake: &str, camel: &str) -> Option<bool> {
    get_field(payload, snake, camel).and_then(Value::as_bool)
}

fn get_vec<T: serde::de::DeserializeOwned>(
    payload: &Value,
    snake: &str,
    camel: &str,
) -> Option<Vec<T>> {
    get_field(payload, snake, camel).and_then(|v| serde::Deserialize::deserialize(v).ok())
}

fn action_result_from_reply(response: IpcResponse) -> dupesift_ipc::protocol::ActionResult {
    match response {
        IpcResponse::Action(result) => result,
        IpcResponse::Error(err) => dupesift_ipc::protocol::ActionResult {
            accepted: false,
            detail: err.message,
            code: Some(err.code),
            params: err.params,
        },
        _ => dupesift_ipc::protocol::ActionResult {
            accepted: false,
            detail: "unexpected response".to_owned(),
            code: Some("UNEXPECTED_RESPONSE".to_owned()),
            params: ParamMap::new(),
        },
    }
}

fn undo_result_from_reply(response: IpcResponse) -> dupesift_ipc::protocol::UndoResult {
    let refused = |detail: String, code: Option<String>, params: ParamMap| {
        dupesift_ipc::protocol::UndoResult {
            ok: false,
            group_id: None,
            restored_file_ids: Vec::new(),
            missing_paths: Vec::new(),
            detail,
            code,
            params,
        }
    };
    match response {
        IpcResponse::Undo(result) => result,
        IpcResponse::Error(err) => refused(err.message, Some(err.code), err.params),
        IpcResponse::Action(action) => refused(action.detail, action.code, action.params),
        _ => refused(
            "unexpected response".to_owned(),
            Some("UNEXPECTED_RESPONSE".to_owned()),
            ParamMap::new(),
        ),
    }
}

fn delete_action_for_mode(mode: &str) -> Result<fn(DeleteRequest) -> Action, &'static str> {
    match mode {
        "trash" => Ok(Action::MoveToTrash),
        "permanent" => Ok(Action::DeletePermanent),
        "hard_link" => Ok(|request| Action::ReplaceWithLink {
            request,
            kind: dupesift_ipc::LinkKind::Hard,
        }),
        "symbolic_link" => Ok(|request| Action::ReplaceWithLink {
            request,
            kind: dupesift_ipc::LinkKind::Symbolic,
        }),
        _ => Err("unknown delete mode"),
    }
}

fn parse_delete_mode(payload: &Value) -> Result<&str, &'static str> {
    match payload.get("mode") {
        None => Ok("trash"),
        Some(Value::String(mode)) => Ok(mode),
        Some(_) => Err("mode must be a string"),
    }
}

/// `batchId` of `undo_last_delete`. A malformed id is an error, never "undo whatever is newest".
/// Both spellings are read (a null one must not hide the other), and a body that is not an object
/// is rejected instead of reading as "no id".
fn parse_expected_batch_id(payload: &Value) -> Result<Option<i64>, &'static str> {
    if !(payload.is_object() || payload.is_null()) {
        return Err("payload must be an object");
    }
    let mut expected = None;
    for key in ["batch_id", "batchId"] {
        match payload.get(key) {
            None | Some(Value::Null) => {}
            Some(value) => {
                let id = value.as_i64().ok_or("batchId must be an integer")?;
                if expected.is_some_and(|other| other != id) {
                    return Err("batch_id and batchId disagree");
                }
                expected = Some(id);
            }
        }
    }
    Ok(expected)
}

fn parse_optional_timestamp_ms_query(raw: Option<&str>) -> Result<Option<u64>, &'static str> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err("timestamp_ms must be a non-negative integer");
    }
    let ms = raw
        .parse::<u64>()
        .map_err(|_| "timestamp_ms must be a non-negative integer")?;
    if !dupesift_ipc::is_valid_timestamp_ms(ms) {
        return Err("timestamp_ms exceeds maximum safe integer");
    }
    Ok(Some(ms))
}

#[derive(serde::Serialize)]
struct HttpSettingsResponse {
    #[serde(flatten)]
    settings: DaemonSettings,
    log_filter: dupesift_ipc::LogFilterStatus,
}

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const QUERY_ACQUIRE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const MAX_WAITING_REQUESTS: usize = 32;
const DEFAULT_QUERY_CONCURRENCY: usize = 16;
const DEFAULT_THUMBNAIL_CONCURRENCY: usize = 8;
const MAX_WAITING_THUMBNAILS: usize = 64;
const THUMBNAIL_ACQUIRE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const MAX_QUERY_PAGE_SIZE: u64 = 10_000;
const MAX_EAGER_SUBDIR_CHECKS: usize = 100;
/// Wait for a comparison evidence permit. Well under the UI's 15 s comparison timeout.
const EVIDENCE_ACQUIRE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// 동시에 처리 중인 제어 요청 상한. 제어는 조회 큐 뒤에 세우지 않아 stop이 늦어지지 않게 하되,
/// 같은 명령이 반복 전송돼 blocking 작업이 끝없이 쌓이지 않게 막는다.
const MAX_CONTROL_IN_FLIGHT: usize = 8;

/// 제어 요청 슬롯. blocking 작업이 끝날 때 반환한다(클라이언트가 먼저 끊어도 작업 종료 시점에 반환).
struct ControlSlot(Arc<AtomicUsize>);
struct WaitGuard(Arc<AtomicUsize>);

/// 질의 permit 거절 사유. 일반 질의는 `(상태, 메시지)`, 대량 삭제는 코드가 붙은 JSON으로 응답한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueryPermitRejection {
    ShuttingDown,
    QueueFull,
    CapacityClosed,
    TimedOut,
    CancelledInQueue,
}

impl QueryPermitRejection {
    fn status(self) -> StatusCode {
        match self {
            Self::ShuttingDown | Self::CapacityClosed | Self::CancelledInQueue => {
                StatusCode::SERVICE_UNAVAILABLE
            }
            Self::QueueFull | Self::TimedOut => StatusCode::TOO_MANY_REQUESTS,
        }
    }

    fn failure(self) -> RpcFailure {
        let code = match self {
            Self::ShuttingDown | Self::CapacityClosed | Self::CancelledInQueue => {
                "SERVER_SHUTTING_DOWN"
            }
            Self::QueueFull => "SERVER_QUEUE_FULL",
            Self::TimedOut => "SERVER_QUEUE_TIMEOUT",
        };
        let message = match self {
            Self::ShuttingDown => "Server is shutting down. New requests are rejected.".to_owned(),
            Self::QueueFull => format!(
                "Server request queue is full ({MAX_WAITING_REQUESTS} requests waiting); please try again later"
            ),
            Self::CapacityClosed => "Server is shutting down (query capacity closed)".to_owned(),
            Self::TimedOut => {
                "Server query load capacity exceeded; request timed out waiting in queue".to_owned()
            }
            Self::CancelledInQueue => {
                "Server is shutting down. In-flight queued request cancelled.".to_owned()
            }
        };
        RpcFailure::new(self.status(), code, message)
    }

    fn bulk_delete_response(self) -> Response {
        let body = match self {
            Self::ShuttingDown => serde_json::json!({
                "error": "Server is shutting down. Bulk delete request rejected.",
                "code": "SERVER_SHUTTING_DOWN"
            }),
            Self::QueueFull => serde_json::json!({
                "error": format!("Server request queue is full ({MAX_WAITING_REQUESTS} requests waiting); bulk delete rejected"),
                "code": "SERVER_QUEUE_FULL",
                "params": { "limit": MAX_WAITING_REQUESTS.to_string() }
            }),
            Self::CapacityClosed => serde_json::json!({
                "error": "Server is shutting down (query capacity closed)",
                "code": "SERVER_SHUTTING_DOWN"
            }),
            Self::TimedOut => serde_json::json!({
                "error": "Server is overloaded; bulk delete request timed out waiting in queue",
                "code": "SERVER_QUEUE_TIMEOUT"
            }),
            Self::CancelledInQueue => serde_json::json!({
                "error": "Server is shutting down. Queued bulk delete cancelled.",
                "code": "SERVER_SHUTTING_DOWN"
            }),
        };
        (self.status(), Json(body)).into_response()
    }
}

/// A failure answered by the server itself (capacity, shutdown, dispatch). Every HTTP error body is
/// `{code, error, params?}`: `code` is stable for clients, `error` is the English fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcFailure {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl RpcFailure {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

impl IntoResponse for RpcFailure {
    fn into_response(self) -> Response {
        error_response(self.status, self.code, self.message)
    }
}

/// The one HTTP error body shape: `{code, error}`.
pub(crate) fn error_response(
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
) -> Response {
    (
        status,
        Json(serde_json::json!({ "code": code, "error": message.into() })),
    )
        .into_response()
}

/// `{code, error, params}`.
pub(crate) fn error_response_with_params(
    status: StatusCode,
    code: &str,
    message: impl Into<String>,
    params: &ParamMap,
) -> Response {
    (
        status,
        Json(serde_json::json!({ "code": code, "error": message.into(), "params": params })),
    )
        .into_response()
}

/// `Option` so command handlers (which return `Option<Response>`) can `return bad_request(..)`.
#[allow(clippy::unnecessary_wraps)]
fn bad_request(code: &str, message: impl Into<String>) -> Option<Response> {
    Some(error_response(StatusCode::BAD_REQUEST, code, message))
}

struct EvidenceCancelGuard(Arc<AtomicBool>);
impl Drop for EvidenceCancelGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct RequestCancelGuard {
    token: Arc<AtomicBool>,
    handler: Arc<DaemonRequestHandler>,
    completed: bool,
}

impl Drop for RequestCancelGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.token.store(true, Ordering::Release);
            self.handler.notify_thumbnail_waiter_cancelled();
        }
    }
}

impl ControlSlot {
    fn try_enter(counter: &Arc<AtomicUsize>) -> Option<Self> {
        let previous = counter.fetch_add(1, Ordering::SeqCst);
        if previous >= MAX_CONTROL_IN_FLIGHT {
            counter.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Self(Arc::clone(counter)))
    }
}

impl Drop for ControlSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 실행 상태만 바꾸는 가벼운 명령. 무거운 제어(재스캔·초기화 등)가 상한을 채워도 정지·일시정지가
/// 거절되지 않게 상한에서 뺀다.
fn is_run_state_action(req: &Request) -> bool {
    matches!(
        req,
        Request::Action(Action::StartAll | Action::PauseAll | Action::StopAll)
    )
}

/// Web RPC 요청 처리를 위한 공유 서버 상태
#[derive(Clone)]
pub struct ServerState {
    pub handler: crate::engine::HandlerSlot,
    pub shutdown: dupesift_daemon::ShutdownToken,
    pub engine_status: Arc<tokio::sync::RwLock<crate::engine::EngineStatus>>,
    pub auth: crate::auth::AuthState,
    query_semaphore: Arc<tokio::sync::Semaphore>,
    evidence_semaphore: Arc<tokio::sync::Semaphore>,
    waiting_requests: Arc<AtomicUsize>,
    thumbnail_semaphore: Arc<tokio::sync::Semaphore>,
    waiting_thumbnails: Arc<AtomicUsize>,
    pub base_media_dir: std::path::PathBuf,
    /// 처리 중인 제어 요청 수(`MAX_CONTROL_IN_FLIGHT` 상한).
    control_in_flight: Arc<AtomicUsize>,
}

impl ServerState {
    /// 엔진 핸들러가 이미 준비된 상태(테스트 전용).
    #[cfg(test)]
    #[must_use]
    pub fn new(
        handler: Arc<DaemonRequestHandler>,
        shutdown: dupesift_daemon::ShutdownToken,
        engine_status: Arc<tokio::sync::RwLock<crate::engine::EngineStatus>>,
        auth: impl Into<crate::auth::AuthState>,
        base_media_dir: std::path::PathBuf,
    ) -> Self {
        Self {
            handler: Arc::new(tokio::sync::RwLock::new(Some(handler))),
            ..Self::new_pending(shutdown, engine_status, auth, base_media_dir)
        }
    }

    #[must_use]
    pub fn new_pending(
        shutdown: dupesift_daemon::ShutdownToken,
        engine_status: Arc<tokio::sync::RwLock<crate::engine::EngineStatus>>,
        auth: impl Into<crate::auth::AuthState>,
        base_media_dir: std::path::PathBuf,
    ) -> Self {
        let auth = auth.into();
        Self {
            handler: Arc::new(tokio::sync::RwLock::new(None)),
            shutdown,
            engine_status,
            auth,
            query_semaphore: Arc::new(tokio::sync::Semaphore::new(DEFAULT_QUERY_CONCURRENCY)),
            evidence_semaphore: Arc::new(tokio::sync::Semaphore::new(2)),
            waiting_requests: Arc::new(AtomicUsize::new(0)),
            thumbnail_semaphore: Arc::new(tokio::sync::Semaphore::new(
                DEFAULT_THUMBNAIL_CONCURRENCY,
            )),
            waiting_thumbnails: Arc::new(AtomicUsize::new(0)),
            base_media_dir,
            control_in_flight: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub async fn set_handler(&self, handler: Arc<DaemonRequestHandler>) {
        let mut lock = self.handler.write().await;
        *lock = Some(handler);
    }

    pub fn close_request_semaphores(&self) {
        self.query_semaphore.close();
        self.evidence_semaphore.close();
        self.thumbnail_semaphore.close();
    }

    pub async fn get_handler(&self) -> Result<Arc<DaemonRequestHandler>, RpcFailure> {
        let lock = self.handler.read().await;
        match lock.as_ref() {
            Some(h) => Ok(Arc::clone(h)),
            None => Err(RpcFailure::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "server.engine_not_initialized",
                "Server engine is not initialized yet",
            )),
        }
    }

    /// 서버 종료 시퀀스를 즉시 발동합니다.
    /// 세마포어를 닫아 대기 중인 쿼리를 취소하고, 엔진 상태를 `ShuttingDown`으로 변경한 뒤 셧다운 토큰을 트리거합니다.
    pub async fn trigger_shutdown(&self) {
        tracing::info!("triggering server graceful shutdown sequence");
        self.close_request_semaphores();
        {
            let mut st = self.engine_status.write().await;
            st.state = crate::engine::EngineState::ShuttingDown;
        }
        self.shutdown.trigger();
    }

    async fn acquire_query_permit(
        &self,
    ) -> std::result::Result<tokio::sync::OwnedSemaphorePermit, RpcFailure> {
        self.try_acquire_query_permit()
            .await
            .map_err(QueryPermitRejection::failure)
    }

    /// 질의 세마포어 permit을 얻는다(종료 확인 → 대기열 상한 → 시간 제한 대기 → 종료 재확인).
    /// 거절 사유는 호출자가 응답 형식(일반 질의·대량 삭제)에 맞춰 바꾼다.
    async fn try_acquire_query_permit(
        &self,
    ) -> std::result::Result<tokio::sync::OwnedSemaphorePermit, QueryPermitRejection> {
        if self.shutdown.is_triggered() {
            return Err(QueryPermitRejection::ShuttingDown);
        }

        let current_waiting = self.waiting_requests.fetch_add(1, Ordering::SeqCst);
        if current_waiting >= MAX_WAITING_REQUESTS {
            self.waiting_requests.fetch_sub(1, Ordering::SeqCst);
            return Err(QueryPermitRejection::QueueFull);
        }

        let wait_guard = WaitGuard(Arc::clone(&self.waiting_requests));

        let permit = match tokio::time::timeout(
            QUERY_ACQUIRE_TIMEOUT,
            Arc::clone(&self.query_semaphore).acquire_owned(),
        )
        .await
        {
            Ok(Ok(permit)) => permit,
            Ok(Err(_closed)) => return Err(QueryPermitRejection::CapacityClosed),
            Err(_timeout) => return Err(QueryPermitRejection::TimedOut),
        };

        drop(wait_guard);
        if self.shutdown.is_triggered() {
            return Err(QueryPermitRejection::CancelledInQueue);
        }
        Ok(permit)
    }

    fn enter_control_slot(&self) -> std::result::Result<ControlSlot, RpcFailure> {
        ControlSlot::try_enter(&self.control_in_flight).ok_or_else(|| {
            RpcFailure::new(
                StatusCode::TOO_MANY_REQUESTS,
                "server.control_busy",
                format!(
                    "Too many control requests in progress ({MAX_CONTROL_IN_FLIGHT}); please retry"
                ),
            )
        })
    }

    /// 긴급 상태 제어 명령(start, pause, stop, reset 등)을 세마포어 대기 없이 즉시 분기 실행합니다.
    /// 진단 내보내기 등 무거운 블로킹 작업은 세마포어 제어를 받도록 dispatch를 사용해야 합니다.
    pub async fn dispatch_control(
        &self,
        req: Request,
    ) -> std::result::Result<dupesift_ipc::Reply, RpcFailure> {
        if self.shutdown.is_triggered() {
            return Err(shutting_down(
                "Server is shutting down. Control request rejected.",
            ));
        }
        let slot = if is_run_state_action(&req) {
            None
        } else {
            Some(self.enter_control_slot()?)
        };
        let handler = self.get_handler().await?;
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            handler.handle(req)
        })
        .await
        .map_err(dispatch_join_error)
    }

    /// 동시 실행량 제한(세마포어) 및 대기열 상한/타임아웃을 적용하여 쿼리/작업 요청을 분기 실행합니다.
    /// 대기 큐 초과 시 즉시 429 반환, permit 획득 후에도 종료 상태를 재확인합니다.
    pub async fn dispatch(
        &self,
        req: Request,
    ) -> std::result::Result<dupesift_ipc::Reply, RpcFailure> {
        if let Request::Action(Action::SetSettings(settings)) = &req {
            if self.shutdown.is_triggered() {
                return Err(shutting_down(
                    "Server is shutting down. New requests are rejected.",
                ));
            }
            let _slot = ControlSlot::try_enter(&self.control_in_flight).ok_or_else(|| {
                RpcFailure::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "server.control_busy",
                    "Too many settings/control requests in progress",
                )
            })?;
            return Ok(self
                .get_handler()
                .await?
                .set_settings_serialized(settings.clone())
                .await);
        }
        let permit = self.acquire_query_permit().await?;

        let handler = self.get_handler().await?;
        tokio::task::spawn_blocking(move || {
            let _guard = permit;
            handler.handle(req)
        })
        .await
        .map_err(dispatch_join_error)
    }

    /// Comparison evidence runs in its own small permit pool, isolated from `query_semaphore`.
    /// A busy pool queues the request for up to `EVIDENCE_ACQUIRE_TIMEOUT` (superseded computes
    /// release their permit at the next view combination); dropping the HTTP request abandons the
    /// wait, and only a wait that runs out answers 429.
    pub async fn dispatch_evidence(
        &self,
        left: i64,
        right: i64,
    ) -> Result<dupesift_ipc::Reply, RpcFailure> {
        self.dispatch_evidence_within(left, right, EVIDENCE_ACQUIRE_TIMEOUT)
            .await
    }

    async fn dispatch_evidence_within(
        &self,
        left: i64,
        right: i64,
        wait: std::time::Duration,
    ) -> Result<dupesift_ipc::Reply, RpcFailure> {
        if self.shutdown.is_triggered() {
            return Err(shutting_down("Server is shutting down"));
        }
        let permit =
            match tokio::time::timeout(wait, Arc::clone(&self.evidence_semaphore).acquire_owned())
                .await
            {
                Ok(Ok(permit)) => permit,
                Ok(Err(_closed)) => {
                    return Err(shutting_down(
                        "Server is shutting down (evidence capacity closed)",
                    ));
                }
                Err(_timeout) => {
                    return Err(RpcFailure::new(
                        StatusCode::TOO_MANY_REQUESTS,
                        "server.evidence_busy",
                        "Comparison evidence capacity is busy; retry shortly",
                    ));
                }
            };
        if self.shutdown.is_triggered() {
            return Err(shutting_down(
                "Server is shutting down. In-flight queued request cancelled.",
            ));
        }
        let handler = self.get_handler().await?;
        let cancel = Arc::new(AtomicBool::new(false));
        let _cancel = EvidenceCancelGuard(Arc::clone(&cancel));
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            handler.comparison_evidence_cancellable(left, right, &cancel)
        })
        .await
        .map_err(dispatch_join_error)
    }

    pub async fn dispatch_thumbnail_binary(
        &self,
        file_id: i64,
        timestamp_ms: Option<u64>,
        expected_revision: Option<&str>,
        if_none_match: Option<&str>,
    ) -> std::result::Result<dupesift_daemon::ThumbnailBinaryOutcome, RpcFailure> {
        if self.shutdown.is_triggered() {
            return Err(shutting_down(
                "Server is shutting down. New requests are rejected.",
            ));
        }

        let current_waiting = self.waiting_thumbnails.fetch_add(1, Ordering::SeqCst);
        if current_waiting >= MAX_WAITING_THUMBNAILS {
            self.waiting_thumbnails.fetch_sub(1, Ordering::SeqCst);
            return Ok(dupesift_daemon::ThumbnailBinaryOutcome::NotFound);
        }

        let wait_guard = WaitGuard(Arc::clone(&self.waiting_thumbnails));

        let permit = match tokio::time::timeout(
            THUMBNAIL_ACQUIRE_TIMEOUT,
            self.thumbnail_semaphore.clone().acquire_owned(),
        )
        .await
        {
            Ok(Ok(p)) => p,
            Ok(Err(_closed)) => {
                return Err(shutting_down(
                    "Server is shutting down (thumbnail capacity closed)",
                ));
            }
            Err(_timeout) => {
                return Ok(dupesift_daemon::ThumbnailBinaryOutcome::NotFound);
            }
        };

        drop(wait_guard);

        if self.shutdown.is_triggered() {
            drop(permit);
            return Err(shutting_down(
                "Server is shutting down. In-flight queued request cancelled.",
            ));
        }

        let handler = self.get_handler().await?;

        let waiter_cancel = Arc::new(AtomicBool::new(false));
        let mut cancel_guard = RequestCancelGuard {
            token: Arc::clone(&waiter_cancel),
            handler: Arc::clone(&handler),
            completed: false,
        };

        let handler_for_task = Arc::clone(&handler);
        let if_none_match_owned = if_none_match.map(str::to_owned);
        let expected_revision_owned = expected_revision.map(str::to_owned);
        let res = tokio::task::spawn_blocking(move || {
            let _guard = permit;
            handler_for_task.thumbnail_binary_cancellable(
                file_id,
                timestamp_ms,
                expected_revision_owned.as_deref(),
                if_none_match_owned.as_deref(),
                Some(waiter_cancel),
            )
        })
        .await
        .map_err(dispatch_join_error)?
        .map_err(|err| RpcFailure::new(StatusCode::INTERNAL_SERVER_ERROR, "thumbnail.failed", err));
        cancel_guard.completed = true;
        res
    }

    /// 시스템 제어, 탐색기 연동, 로깅 진단 명령을 처리합니다.
    #[allow(clippy::too_many_lines)]
    pub async fn handle_system(&self, cmd: &str, payload: &Value) -> Option<Response> {
        match cmd {
            "shutdown_server" => {
                let this = self.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
                    this.trigger_shutdown().await;
                });
                Some(Json(serde_json::json!({ "status": "shutting_down" })).into_response())
            }
            "ping_daemon" => Some(
                Json(serde_json::json!({
                    "product": dupesift_ipc::protocol::PRODUCT_ID,
                    "protocol_version": dupesift_ipc::protocol::PROTOCOL_VERSION,
                }))
                .into_response(),
            ),
            "engine_status" => {
                // A broken executor keeps the engine "running" but stops that part of the work;
                // show it instead of an ordinary progress state.
                let st = crate::engine::EngineStatus::effective(&self.engine_status, &self.handler)
                    .await;
                let matching = self
                    .handler
                    .read()
                    .await
                    .as_ref()
                    .is_some_and(|h| h.matching_active());
                Some(
                    Json(serde_json::json!({
                        "state": st.state, "message": st.message,
                        "ffmpeg_available": st.ffmpeg_available, "db_accessible": st.db_accessible,
                        "matching": matching,
                    }))
                    .into_response(),
                )
            }
            "export_diagnostics" => {
                let dest = payload
                    .get("dest")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                Some(handle_action_reply(
                    self.dispatch(Request::Action(Action::ExportDiagnostics { dest }))
                        .await,
                ))
            }
            "reveal_in_folder" | "open_folder" => {
                let Some(path) = payload.get("path").and_then(Value::as_str) else {
                    return bad_request("INVALID_PATH", "path must be a string");
                };
                // Stored paths are exact; a trailing space can be part of a Linux name.
                let native_path =
                    dupesift_core::NormalizedPath::from_storage(path.to_owned()).to_native_path();
                let roots = if is_network_path(path) {
                    match self.dispatch(Request::GetSettings).await {
                        Ok(dupesift_ipc::Reply(IpcResponse::Settings { settings, .. })) => {
                            settings.scan_folders
                        }
                        _ => Vec::new(),
                    }
                } else {
                    Vec::new()
                };
                if !may_reveal(path, &roots) {
                    tracing::warn!("refused to open a path that is not a local folder or file");
                    return bad_request("INVALID_PATH", "path must be an existing absolute path");
                }
                #[cfg(windows)]
                let opener = {
                    use std::os::windows::process::CommandExt;
                    let normalized = native_path.to_string_lossy().into_owned();
                    let p = &native_path;
                    let mut cmd = std::process::Command::new("explorer.exe");
                    if p.is_file() {
                        cmd.raw_arg(format!("/select,\"{normalized}\""));
                    } else if p.is_dir() {
                        cmd.arg(&normalized);
                    } else if let Some(parent) = p.parent().filter(|parent| parent.is_dir()) {
                        cmd.arg(parent.as_os_str());
                    }
                    cmd.spawn()
                };
                #[cfg(target_os = "macos")]
                let opener = {
                    let mut cmd = std::process::Command::new("open");
                    if native_path.is_file() {
                        cmd.arg("-R").arg(&native_path);
                    } else {
                        cmd.arg(&native_path);
                    }
                    cmd.spawn()
                };
                #[cfg(all(unix, not(target_os = "macos")))]
                let opener = {
                    let target = if native_path.is_dir() {
                        &native_path
                    } else {
                        native_path.parent().unwrap_or(&native_path)
                    };
                    std::process::Command::new("xdg-open").arg(target).spawn()
                };
                match opener {
                    Err(error) => {
                        tracing::warn!(kind = ?error.kind(), "could not start folder opener");
                        return Some(error_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "OPEN_FOLDER_FAILED",
                            "could not start folder opener",
                        ));
                    }
                    #[cfg(unix)]
                    Ok(mut child) => {
                        // Reap macOS open and xdg-open without blocking the RPC.
                        std::thread::spawn(move || child.wait());
                    }
                    #[cfg(windows)]
                    Ok(_) => {}
                }
                Some(Json(()).into_response())
            }
            _ => None,
        }
    }

    /// 데이터 조회 및 분석 통계 쿼리 명령을 처리합니다.
    #[allow(clippy::too_many_lines)]
    pub async fn handle_query(&self, cmd: &str, payload: &Value) -> Option<Response> {
        match cmd {
            "daemon_progress" => Some(
                handle_single!(self.dispatch(Request::Progress).await, IpcResponse::Progress(snap) => snap),
            ),
            "cluster_stats" => {
                let trust: Option<TrustLevel> = payload
                    .get("trust")
                    .and_then(|v| serde::Deserialize::deserialize(v).ok());
                let review = review_status(payload);
                let request = match search_field(payload) {
                    Some(search) => Request::ClusterSearchStats {
                        trust,
                        review,
                        search: Some(search),
                    },
                    None => Request::ClusterStats { trust, review },
                };
                Some(
                    handle_single!(self.dispatch(request).await, IpcResponse::ClusterStats(stats) => stats),
                )
            }
            "cluster_tab_counts" => {
                let trust: Option<TrustLevel> = payload
                    .get("trust")
                    .and_then(|v| serde::Deserialize::deserialize(v).ok());
                let Some(review) = review_status(payload) else {
                    return bad_request("request.invalid", "review status is required");
                };
                Some(
                    handle_single!(self.dispatch(Request::ClusterTabCounts { trust, review }).await, IpcResponse::ClusterTabCounts(counts) => counts),
                )
            }
            "list_clusters" | "cluster_changes" => {
                let trust: Option<TrustLevel> = payload
                    .get("trust")
                    .and_then(|v| serde::Deserialize::deserialize(v).ok());
                let limit = match parse_u32_field(payload, "limit", 50, 1, MAX_QUERY_PAGE_SIZE) {
                    Ok(value) => value,
                    Err(error) => return bad_request("request.invalid", error),
                };
                let offset = match parse_u32_field(payload, "offset", 0, 0, u64::from(u32::MAX)) {
                    Ok(value) => value,
                    Err(error) => return bad_request("request.invalid", error),
                };
                let review = review_status(payload);
                let search = search_field(payload);
                let sort = match payload.get("sort") {
                    None | Some(Value::Null) => None,
                    Some(value) => match <ClusterSort as serde::Deserialize>::deserialize(value) {
                        Ok(sort) => Some(sort),
                        Err(_) => {
                            return bad_request(
                                "request.invalid",
                                "sort must be members, max_size, reclaimable, match_rate_desc or match_rate_asc",
                            );
                        }
                    },
                };
                if cmd == "cluster_changes" || payload.get("with_view") == Some(&Value::Bool(true))
                {
                    let Some(review) = review else {
                        return bad_request("request.invalid", "review status is required");
                    };
                    if (trust.is_none() && !payload["trust"].is_null())
                        || !(payload["search"].is_null() || payload["search"].is_string())
                    {
                        return bad_request("request.invalid", "invalid cluster filter");
                    }
                    let query = dupesift_ipc::protocol::ClusterQuery {
                        trust,
                        review,
                        search,
                        sort,
                    };
                    if cmd == "cluster_changes" {
                        let Some(token) = payload["base_token"]
                            .as_str()
                            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                        else {
                            return bad_request("request.invalid", "invalid base_token");
                        };
                        return Some(handle_single!(
                            self.dispatch(Request::ClusterChanges {
                                query,
                                base_token: token.to_owned(),
                                // Only a client that names its held rows gets a prefix delta.
                                limit: payload.get("limit").is_some().then_some(limit),
                            }).await,
                            IpcResponse::ClusterChanges(changes) => changes_json(changes)
                        ));
                    }
                    return Some(handle_single!(
                        self.dispatch(Request::ClusterPage { query, offset, limit }).await,
                        IpcResponse::ClusterPage(page) => page
                    ));
                }
                let request = if search.is_some() || sort.is_some() {
                    Request::ClusterSearch {
                        trust,
                        review,
                        search,
                        sort,
                        limit,
                        offset,
                    }
                } else {
                    Request::ClusterSummaries {
                        trust,
                        limit,
                        offset,
                        review,
                    }
                };
                Some(handle_single!(
                    self.dispatch(request).await,
                    IpcResponse::ClusterSummaries(clusters) => clusters
                ))
            }

            "folder_stats" => Some(handle_single!(
                self.dispatch(Request::FolderStats).await,
                IpcResponse::FolderStats(stats) => stats
            )),
            "comparison_evidence" => {
                let Some(left_file_id) = get_i64(payload, "left_file_id", "leftFileId") else {
                    return bad_request("request.invalid", "left_file_id integer is required");
                };
                let Some(right_file_id) = get_i64(payload, "right_file_id", "rightFileId") else {
                    return bad_request("request.invalid", "right_file_id integer is required");
                };
                Some(handle_single!(
                    self.dispatch_evidence(left_file_id, right_file_id).await,
                    IpcResponse::ComparisonEvidence(pair) => pair
                ))
            }
            "partial_overlaps" => {
                let group_ids: Vec<i64> =
                    get_vec(payload, "group_ids", "groupIds").unwrap_or_default();
                Some(handle_single!(
                    self.dispatch(Request::PartialOverlaps { group_ids }).await,
                    IpcResponse::PartialOverlaps(overlaps) => overlaps
                ))
            }
            "failed_tasks" => {
                let limit = match parse_u32_field(payload, "limit", 50, 1, MAX_QUERY_PAGE_SIZE) {
                    Ok(value) => value,
                    Err(error) => return bad_request("request.invalid", error),
                };
                Some(
                    handle_single!(self.dispatch(Request::FailedTasks { limit }).await, IpcResponse::FailedTasks(tasks) => tasks),
                )
            }
            "cross_group_conflicts" => {
                let group_ids: Vec<i64> =
                    if let Some(arr) = get_vec(payload, "group_ids", "groupIds") {
                        arr
                    } else if let Some(single) = get_i64(payload, "group_id", "groupId") {
                        vec![single]
                    } else {
                        Vec::new()
                    };
                Some(handle_single!(
                    self.dispatch(Request::CrossGroupConflicts { group_ids }).await,
                    IpcResponse::CrossGroupConflicts(conflicts) => conflicts
                ))
            }
            "review_pair_decisions" | "restore_review_decisions" => {
                let Some(groups) = payload
                    .get("groups")
                    .and_then(|v| <Vec<Vec<i64>> as serde::Deserialize>::deserialize(v).ok())
                else {
                    return bad_request(
                        "request.invalid",
                        "groups array of file_id arrays is required",
                    );
                };
                if cmd == "review_pair_decisions" {
                    return Some(handle_single!(
                        self.dispatch(Request::ReviewPairDecisions { groups }).await,
                        IpcResponse::ReviewPairDecisions(pairs) => pairs
                    ));
                }
                let Some(decisions) = payload.get("decisions").and_then(|v| {
                    <Vec<dupesift_ipc::protocol::ReviewPairDecision> as serde::Deserialize>::deserialize(v)
                        .ok()
                }) else {
                    return bad_request("request.invalid", "decisions array is required");
                };
                Some(handle_action_reply(
                    self.dispatch(Request::Action(Action::RestoreReviewDecisions {
                        groups,
                        decisions,
                    }))
                    .await,
                ))
            }
            "list_missing_holds" => Some(handle_single!(
                self.dispatch(Request::ListMissingHolds).await,
                IpcResponse::MissingHolds(items) => items
            )),
            "resolve_missing_hold" => {
                let dir_key = get_field(payload, "dir_key", "dirKey")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let revision = get_i64(payload, "revision", "revision");
                let action = match payload.get("action").and_then(Value::as_str) {
                    Some("confirm_removed") => Some(MissingHoldAction::ConfirmRemoved),
                    Some("keep") => Some(MissingHoldAction::Keep),
                    _ => None,
                };
                let (Some(dir_key), Some(revision), Some(action)) = (dir_key, revision, action)
                else {
                    return bad_request("request.invalid", "invalid missing hold payload");
                };
                Some(handle_action_reply(
                    self.dispatch(Request::Action(Action::ResolveMissingHold {
                        dir_key,
                        revision,
                        action,
                    }))
                    .await,
                ))
            }
            "list_hwaccel_devices" => Some(
                handle_single!(self.dispatch(Request::ListHwaccelDevices).await, IpcResponse::HwaccelDevices(devices) => devices),
            ),
            "get_settings" => Some(handle_single!(
                self.dispatch(Request::GetSettings).await,
                IpcResponse::Settings { settings, log_filter } => HttpSettingsResponse { settings, log_filter }
            )),
            "operation_artifact_list" => Some(handle_single!(
                self.dispatch(Request::OperationArtifactList).await,
                IpcResponse::OperationArtifactList(items) => items
            )),
            "operation_artifact_preview" => {
                let artifact_ids: Vec<String> =
                    get_vec(payload, "artifact_ids", "artifactIds").unwrap_or_default();
                Some(handle_single!(
                    self.dispatch(Request::OperationArtifactPreview { artifact_ids }).await,
                    IpcResponse::OperationArtifactPreview(preview) => preview
                ))
            }
            "count_redownloads" => Some(handle_single!(
                self.dispatch(Request::CountRedownloads).await,
                IpcResponse::RedownloadCount(count) => count
            )),
            "cluster_locate" => {
                let Some(group_id) =
                    get_field(payload, "group_id", "groupId").and_then(Value::as_i64)
                else {
                    return bad_request("request.invalid", "groupId must be an integer");
                };
                let Some(names) = get_vec::<String>(payload, "reviews", "reviews") else {
                    return bad_request("request.invalid", "reviews must be a string array");
                };
                let mut reviews = Vec::with_capacity(names.len());
                for name in names {
                    match review_status(&serde_json::json!({ "review": name })) {
                        Some(review) => reviews.push(review),
                        None => {
                            return bad_request(
                                "request.invalid",
                                "reviews must be unreviewed, hold or done",
                            );
                        }
                    }
                }
                Some(handle_single!(
                    self.dispatch(Request::ClusterLocate { group_id, reviews }).await,
                    IpcResponse::ClusterLocation(location) => location.map(|found| serde_json::json!({
                        // Same spelling as the request's `reviews`.
                        "review": match found.review {
                            ReviewStatus::Unreviewed => "unreviewed",
                            ReviewStatus::Hold => "hold",
                            ReviewStatus::Done => "done",
                        },
                        "index": found.index,
                        "total": found.total,
                        "view_token": found.view_token,
                        "revision": found.revision,
                    }))
                ))
            }
            "list_redownloads" => Some(handle_single!(
                self.dispatch(Request::ListRedownloads).await,
                IpcResponse::Redownloads(items) => items
            )),
            "list_directories" => {
                let permit = match self.acquire_query_permit().await {
                    Ok(permit) => permit,
                    Err(failure) => return Some(failure.into_response()),
                };
                let req_path = payload
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let base_dir = self.base_media_dir.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    browse_directories_impl(req_path.as_deref(), &base_dir)
                })
                .await;
                match result {
                    Ok(res) => Some(Json(res).into_response()),
                    Err(error) => Some(error_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal.dispatch",
                        format!("directory listing task failed: {error}"),
                    )),
                }
            }
            _ => None,
        }
    }

    /// 파일 삭제, 재스캔, 설정 저장 등 상태를 변경하는 액션 명령을 처리합니다.
    #[allow(clippy::too_many_lines)]
    pub async fn handle_action(&self, cmd: &str, payload: &Value) -> Option<Response> {
        match cmd {
            "clear_learned_embeddings" => Some(handle_single!(
                self.dispatch(Request::Action(Action::ClearLearnedEmbeddings)).await,
                IpcResponse::LearnedEmbeddingsCleared(count) => count
            )),
            "set_precise_paused" => {
                let Some(paused) = get_bool(payload, "paused", "paused") else {
                    return bad_request("request.invalid", "paused boolean is required");
                };
                Some(handle_single!(
                    self.dispatch(Request::Action(Action::SetPrecisePaused { paused })).await,
                    IpcResponse::PrecisePaused(state) => state
                ))
            }
            "operation_artifact_cleanup" => {
                let preview_token = get_field(payload, "preview_token", "previewToken")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                // 명시 확인이 없으면 거부한다(기본값 false).
                let confirmed = get_bool(payload, "confirmed", "confirmed").unwrap_or(false);
                Some(handle_single!(
                    self.dispatch(Request::Action(Action::OperationArtifactCleanup {
                        preview_token,
                        confirmed,
                    }))
                    .await,
                    IpcResponse::OperationArtifactCleanup(result) => result
                ))
            }
            "delete_redownloaded" => {
                let file_ids: Vec<i64> =
                    get_vec(payload, "file_ids", "fileIds").unwrap_or_default();
                let permanent = get_bool(payload, "permanent", "permanent").unwrap_or(false);
                Some(handle_single!(
                    self.dispatch(Request::Action(Action::DeleteRedownloaded { file_ids, permanent })).await,
                    IpcResponse::Delete(result) => result
                ))
            }
            "keep_redownloads" => {
                let file_ids: Vec<i64> =
                    get_vec(payload, "file_ids", "fileIds").unwrap_or_default();
                Some(handle_single!(
                    self.dispatch(Request::Action(Action::KeepRedownloads { file_ids })).await,
                    IpcResponse::RedownloadsKept { files, undo_token } =>
                        serde_json::json!({ "files": files, "undo_token": undo_token })
                ))
            }
            "undo_keep_redownloads" => {
                let undo_token = payload
                    .get("undo_token")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                Some(handle_action_reply(
                    self.dispatch(Request::Action(Action::UndoKeepRedownloads { undo_token }))
                        .await,
                ))
            }
            "set_settings" => {
                let settings: Vec<dupesift_ipc::protocol::SettingChange> = match payload
                    .get("settings")
                    .and_then(Value::as_object)
                    .and_then(|fields| {
                        fields
                            .iter()
                            .map(|(name, value)| {
                                serde_json::from_value(serde_json::json!({ (name): value })).ok()
                            })
                            .collect()
                    }) {
                    Some(s) => s,
                    None => return bad_request("request.invalid", "invalid settings payload"),
                };
                Some(handle_single!(
                    self.dispatch(Request::Action(Action::SetSettings(settings))).await,
                    IpcResponse::Settings { settings, log_filter } => HttpSettingsResponse { settings, log_filter }
                ))
            }
            "set_review_decision" | "clear_review_decision" => {
                let file_ids: Vec<i64> =
                    get_vec(payload, "file_ids", "fileIds").unwrap_or_default();
                let action = if cmd == "clear_review_decision" {
                    Action::ClearReviewDecision { file_ids }
                } else {
                    let decision = match payload.get("decision").and_then(Value::as_str) {
                        Some("not_duplicate") => ReviewDecision::NotDuplicate,
                        Some("keep_both") => ReviewDecision::KeepBoth,
                        Some("hold") => ReviewDecision::Hold,
                        other => {
                            return bad_request(
                                "request.invalid",
                                format!("unknown review decision: {other:?}"),
                            );
                        }
                    };
                    Action::SetReviewDecision { file_ids, decision }
                };
                Some(handle_action_reply(
                    self.dispatch(Request::Action(action)).await,
                ))
            }
            "bulk_set_review_decision" | "bulk_clear_review_decision" => {
                let Some(groups) = payload
                    .get("groups")
                    .and_then(|v| <Vec<Vec<i64>> as serde::Deserialize>::deserialize(v).ok())
                else {
                    return bad_request(
                        "request.invalid",
                        "groups array of file_id arrays is required",
                    );
                };
                let action = if cmd == "bulk_clear_review_decision" {
                    Action::BulkClearReviewDecision { groups }
                } else {
                    let decision = match payload.get("decision").and_then(Value::as_str) {
                        Some("not_duplicate") => ReviewDecision::NotDuplicate,
                        Some("keep_both") => ReviewDecision::KeepBoth,
                        Some("hold") => ReviewDecision::Hold,
                        other => {
                            return bad_request(
                                "request.invalid",
                                format!("unknown review decision: {other:?}"),
                            );
                        }
                    };
                    Action::BulkSetReviewDecision { groups, decision }
                };
                Some(handle_action_reply(
                    self.dispatch(Request::Action(action)).await,
                ))
            }
            "bulk_delete_files" => {
                let group_requests: Vec<DeleteRequest> =
                    get_vec(payload, "group_requests", "groupRequests").unwrap_or_default();
                let mode = match parse_delete_mode(payload) {
                    Ok(mode) => mode,
                    Err(error) => return bad_request("INVALID_DELETE_MODE", error),
                };
                let make_action = match delete_action_for_mode(mode) {
                    Ok(make_action) => make_action,
                    Err(error) => return bad_request("INVALID_DELETE_MODE", error),
                };

                let permit = match self.try_acquire_query_permit().await {
                    Ok(permit) => permit,
                    Err(rejection) => return Some(rejection.bulk_delete_response()),
                };

                let handler = match self.get_handler().await {
                    Ok(h) => h,
                    Err(failure) => return Some(failure.into_response()),
                };
                let task_res = tokio::task::spawn_blocking(move || {
                    let _guard = permit;
                    let mut results = Vec::new();
                    let actions = group_requests.into_iter().map(make_action).collect();
                    for reply in handler.handle_actions(actions) {
                        match reply {
                            dupesift_ipc::Reply(IpcResponse::Delete(res)) => results.push(res),
                            dupesift_ipc::Reply(IpcResponse::Error(err)) => {
                                results.push(DeleteResult {
                                    ok: false,
                                    removed_file_ids: Vec::new(),
                                    reclaimed_bytes: 0,
                                    detail: err.message,
                                    batch_id: None,
                                    reject_code: None,
                                    code: Some(err.code),
                                    params: err.params,
                                });
                            }
                            _ => results.push(DeleteResult {
                                ok: false,
                                removed_file_ids: Vec::new(),
                                reclaimed_bytes: 0,
                                detail: "unexpected response".to_owned(),
                                batch_id: None,
                                reject_code: None,
                                code: Some("UNEXPECTED_RESPONSE".to_owned()),
                                params: ParamMap::new(),
                            }),
                        }
                    }
                    results
                })
                .await;

                match task_res {
                    Ok(results) => Some(Json(results).into_response()),
                    Err(join_err) => {
                        tracing::error!(error = %join_err, "bulk_delete_files worker panicked or failed");
                        Some(error_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "BULK_DELETE_PANIC",
                            "Batch delete operation failed unexpectedly. Some items may have already been deleted. Please refresh the library view to check current status.",
                        ))
                    }
                }
            }
            "undo_delete_batches" => {
                let Some(batch_ids) = get_vec::<i64>(payload, "batch_ids", "batchIds") else {
                    return bad_request("INVALID_BATCH_ID", "batchIds must be an integer array");
                };
                let permit = match self.try_acquire_query_permit().await {
                    Ok(permit) => permit,
                    Err(rejection) => return Some(rejection.bulk_delete_response()),
                };
                let handler = match self.get_handler().await {
                    Ok(h) => h,
                    Err(failure) => return Some(failure.into_response()),
                };
                let task_res = tokio::task::spawn_blocking(move || {
                    let _guard = permit;
                    handler
                        .undo_delete_batches(&batch_ids)
                        .into_iter()
                        .map(|reply| undo_result_from_reply(reply.0))
                        .collect::<Vec<_>>()
                })
                .await;
                match task_res {
                    Ok(results) => Some(Json(results).into_response()),
                    Err(join_err) => {
                        tracing::error!(error = %join_err, "undo_delete_batches worker panicked or failed");
                        Some(error_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "BULK_UNDO_PANIC",
                            "Undo failed unexpectedly. Some files may already be restored. Please refresh the library view to check current status.",
                        ))
                    }
                }
            }
            "undo_last_delete" => {
                let expected_batch_id = match parse_expected_batch_id(payload) {
                    Ok(id) => id,
                    Err(error) => return bad_request("INVALID_BATCH_ID", error),
                };
                Some(
                    handle_single!(self.dispatch(Request::Action(Action::UndoLastDelete { expected_batch_id })).await, IpcResponse::Undo(res) => res),
                )
            }
            "rescan_directory" => {
                let path = payload
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                Some(handle_action_reply(
                    self.dispatch_control(Request::Action(Action::Rescan { path }))
                        .await,
                ))
            }
            "relocate_folder" => {
                let field =
                    |name: &str| payload.get(name).and_then(Value::as_str).map(str::to_owned);
                let (Some(old), Some(new)) = (field("old"), field("new")) else {
                    return bad_request("request.invalid", "old and new folder paths are required");
                };
                let apply = payload
                    .get("apply")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                // The whole ActionResult goes back, refusals included: the dialog needs the
                // preview counts in `params` and shows its own text per refusal `code`.
                Some(handle_single!(
                    self.dispatch(Request::Action(Action::RelocateFolder { old, new, apply }))
                        .await,
                    IpcResponse::Action(result) => result
                ))
            }
            "suggest_relocation" => {
                let Some(new) = payload
                    .get("new")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                else {
                    return bad_request("request.invalid", "the new folder path is required");
                };
                Some(handle_single!(
                    self.dispatch(Request::Action(Action::SuggestRelocation { new }))
                        .await,
                    IpcResponse::Action(result) => result
                ))
            }
            "force_rescan_paths" => {
                // The dashboard retries up to 100 failed paths; one call takes one control slot and
                // one library view wait instead of one per path.
                let Some(paths) = get_vec::<String>(payload, "paths", "paths") else {
                    return bad_request("INVALID_PATHS", "paths must be a string array");
                };
                if self.shutdown.is_triggered() {
                    return Some(
                        shutting_down("Server is shutting down. Control request rejected.")
                            .into_response(),
                    );
                }
                let slot = match self.enter_control_slot() {
                    Ok(slot) => slot,
                    Err(failure) => return Some(failure.into_response()),
                };
                let handler = match self.get_handler().await {
                    Ok(h) => h,
                    Err(failure) => return Some(failure.into_response()),
                };
                let results = tokio::task::spawn_blocking(move || {
                    let _slot = slot;
                    let actions = paths
                        .into_iter()
                        .map(|path| Action::ForceRescan { path })
                        .collect();
                    handler
                        .handle_actions(actions)
                        .into_iter()
                        .map(|reply| action_result_from_reply(reply.0))
                        .collect::<Vec<_>>()
                })
                .await;
                Some(match results {
                    Ok(results) => Json(results).into_response(),
                    Err(error) => dispatch_join_error(error).into_response(),
                })
            }
            "force_rescan_directory" => {
                let path = payload
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                Some(handle_action_reply(
                    self.dispatch_control(Request::Action(Action::ForceRescan { path }))
                        .await,
                ))
            }
            "run_command" => {
                let cmd_str = payload.get("command").and_then(Value::as_str).unwrap_or("");
                if cmd_str == "start"
                    && crate::engine::EngineStatus::effective(&self.engine_status, &self.handler)
                        .await
                        .state
                        != crate::engine::EngineState::Running
                {
                    return Some((StatusCode::SERVICE_UNAVAILABLE,
                        Json(serde_json::json!({
                            "error": "인덱싱 엔진을 시작할 수 없습니다. 엔진 상태를 확인해 주세요.",
                            "code": "ENGINE_CANNOT_START",
                        }))).into_response());
                }
                let action = match cmd_str {
                    "start" => Action::StartAll,
                    "pause" => Action::PauseAll,
                    "stop" => Action::StopAll,
                    "reset" => Action::ResetAll,
                    other => {
                        return Some(
                            (
                                StatusCode::BAD_REQUEST,
                                Json(serde_json::json!({
                                    "error": format!("unknown run command: {other}"),
                                    "code": "UNKNOWN_RUN_COMMAND",
                                    "params": { "command": other },
                                })),
                            )
                                .into_response(),
                        );
                    }
                };
                Some(handle_action_reply(
                    self.dispatch_control(Request::Action(action)).await,
                ))
            }
            _ => None,
        }
    }
}

/// HTTP uses a lowercase discriminator while the binary IPC enum stays externally tagged.
fn changes_json(changes: dupesift_ipc::protocol::ClusterChanges) -> Value {
    use dupesift_ipc::protocol::ClusterChanges;
    match changes {
        ClusterChanges::Reset => {
            serde_json::json!({ "kind": "reset", "reason": "no_compatible_delta" })
        }
        ClusterChanges::Unchanged { base_token } => serde_json::json!({
            "kind": "unchanged", "base_token": base_token
        }),
        ClusterChanges::Delta {
            base_token,
            next_token,
            revision,
            total,
            tab_counts,
            removed_ids,
            upserts,
        } => serde_json::json!({
            "kind": "delta", "base_token": base_token, "next_token": next_token,
            "revision": revision, "total": total, "tab_counts": tab_counts,
            "removed_ids": removed_ids, "upserts": upserts
        }),
    }
}

/// 묶음 목록·통계의 검토 상태 필터(`"unreviewed" | "hold" | "done"`). 없거나 모르는 값이면 거르지 않는다.
fn review_status(payload: &Value) -> Option<ReviewStatus> {
    match payload.get("review").and_then(Value::as_str)? {
        "unreviewed" => Some(ReviewStatus::Unreviewed),
        "hold" => Some(ReviewStatus::Hold),
        "done" => Some(ReviewStatus::Done),
        _ => None,
    }
}

/// Non-blank `search` text, or `None` when absent or blank (then the plain list is served).
fn search_field(payload: &Value) -> Option<String> {
    payload
        .get("search")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

/// 데몬 오류 종류를 HTTP 상태로 옮긴다. 요청 잘못·없는 대상은 4xx로 구분한다.
fn ipc_error_status(kind: dupesift_ipc::protocol::IpcErrorKind) -> StatusCode {
    use dupesift_ipc::protocol::IpcErrorKind;
    match kind {
        IpcErrorKind::BadRequest => StatusCode::BAD_REQUEST,
        IpcErrorKind::NotFound => StatusCode::NOT_FOUND,
        IpcErrorKind::Unsupported => StatusCode::NOT_IMPLEMENTED,
        IpcErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn ipc_error_response(err: &dupesift_ipc::protocol::IpcError) -> Response {
    error_response_with_params(
        ipc_error_status(err.kind),
        &err.code,
        err.message.clone(),
        &err.params,
    )
}

fn unexpected_daemon_reply() -> Response {
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "UNEXPECTED_DAEMON_REPLY",
        "unexpected daemon reply",
    )
}

fn handle_action_reply(reply: std::result::Result<dupesift_ipc::Reply, RpcFailure>) -> Response {
    match reply {
        Ok(dupesift_ipc::Reply(IpcResponse::Action(res))) => {
            if res.accepted {
                Json(res.detail).into_response()
            } else {
                // A rejected action without its own code still carries a stable one.
                error_response_with_params(
                    StatusCode::BAD_REQUEST,
                    res.code.as_deref().unwrap_or("action.rejected"),
                    res.detail,
                    &res.params,
                )
            }
        }
        Ok(dupesift_ipc::Reply(IpcResponse::Error(err))) => ipc_error_response(&err),
        Err(failure) => failure.into_response(),
        _ => unexpected_daemon_reply(),
    }
}

macro_rules! handle_single {
    ($dispatch_expr:expr, $pat:pat => $res:expr) => {
        match $dispatch_expr {
            Ok(dupesift_ipc::Reply($pat)) => Json($res).into_response(),
            Ok(dupesift_ipc::Reply(IpcResponse::Error(err))) => ipc_error_response(&err),
            Err(failure) => failure.into_response(),
            _ => unexpected_daemon_reply(),
        }
    };
}

use handle_single;

/// 메인 HTTP RPC 라우터 엔트리포인트
pub async fn handle_thumbnail_binary(
    axum::extract::State(state): axum::extract::State<ServerState>,
    axum::extract::Path(file_id): axum::extract::Path<i64>,
    Query(query): Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    if state.shutdown.is_triggered() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Server is shutting down. New requests are rejected.",
        )
            .into_response();
    }

    if let Err(err) = state.auth.check(&headers, &axum::http::Method::GET).await {
        return err.into_response();
    }

    let timestamp_ms =
        match parse_optional_timestamp_ms_query(query.get("timestamp_ms").map(String::as_str)) {
            Ok(ts) => ts,
            Err(error) => return (StatusCode::BAD_REQUEST, error).into_response(),
        };

    let if_none_match = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|h| h.to_str().ok());

    match state
        .dispatch_thumbnail_binary(
            file_id,
            timestamp_ms,
            query.get("rev").map(String::as_str),
            if_none_match,
        )
        .await
    {
        Ok(dupesift_daemon::ThumbnailBinaryOutcome::NotModified) => {
            StatusCode::NOT_MODIFIED.into_response()
        }
        Ok(dupesift_daemon::ThumbnailBinaryOutcome::Ok { bytes, etag }) => {
            let has_rev = query.get("rev").is_some_and(|v| !v.is_empty());
            let cache_control = if timestamp_ms.is_some() && !has_rev {
                HeaderValue::from_static("private, no-cache")
            } else {
                HeaderValue::from_static("private, max-age=86400")
            };
            let mut builder = Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"))
                .header(header::CACHE_CONTROL, cache_control);
            if let Ok(etag_val) = HeaderValue::from_str(&format!("\"{etag}\"")) {
                builder = builder.header(header::ETAG, etag_val);
            }
            builder
                .body(Body::from(bytes))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Ok(dupesift_daemon::ThumbnailBinaryOutcome::NotFound) => {
            (StatusCode::NOT_FOUND, "Thumbnail not found").into_response()
        }
        Err(failure) => failure.into_response(),
    }
}

pub async fn handle_rpc(
    State(state): State<ServerState>,
    Path(cmd): Path<String>,
    headers: axum::http::HeaderMap,
    payload: Option<Json<Value>>,
) -> Response {
    if state.shutdown.is_triggered() {
        return shutting_down("Server is shutting down. New RPC requests are rejected.")
            .into_response();
    }

    if let Err(err) = state.auth.check(&headers, &axum::http::Method::POST).await {
        return err.into_response();
    }

    let payload = payload.map_or(Value::Null, |Json(v)| v);

    if let Some(resp) = state.handle_system(&cmd, &payload).await {
        return resp;
    }
    if let Some(resp) = state.handle_query(&cmd, &payload).await {
        return resp;
    }
    if let Some(resp) = state.handle_action(&cmd, &payload).await {
        return resp;
    }

    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({
            "error": format!("Unknown RPC command: {cmd}"),
            "code": "UNKNOWN_RPC_COMMAND",
            "params": { "cmd": cmd },
        })),
    )
        .into_response()
}

/// 디렉터리 탐색 결과 내 개별 하위 디렉터리 정보
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub name: String,
    pub path: String,
    pub has_subdirs: bool,
}

/// 디렉터리 브라우징 응답 구조체
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct BrowseDirectoryResult {
    pub current_path: String,
    pub parent_path: Option<String>,
    pub base_path: String,
    pub entries: Vec<DirectoryEntry>,
    pub exists: bool,
    pub readable: bool,
    /// Fallback text for clients that do not translate `code`.
    pub error: Option<String>,
    /// Machine-readable error code (`BROWSE_*`) for UI translation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "ParamMap::is_empty")]
    pub params: ParamMap,
}

/// 지정된 디렉터리의 하위 폴더 목록 및 상위 경로를 조회합니다.
/// 요청 경로가 없거나 비어있는 경우 `base_dir`를 시작 위치로 사용합니다.
#[allow(clippy::too_many_lines)]
pub fn browse_directories_impl(
    requested: Option<&str>,
    base_dir: &std::path::Path,
) -> BrowseDirectoryResult {
    let storage_path =
        |path: &std::path::Path| dupesift_core::NormalizedPath::new(path).as_str().to_owned();
    let base_str = storage_path(base_dir);
    let target = match requested {
        // Keep the requested path as sent: on Linux a trailing space is part of a folder name.
        // The folder picker trims only what the user typed.
        Some(p) if !p.trim().is_empty() => {
            dupesift_core::NormalizedPath::from_storage(p.to_owned()).to_native_path()
        }
        _ => base_dir.to_path_buf(),
    };

    let target_str = storage_path(&target);
    let path_params = |path: &str| ParamMap::from([("path".to_owned(), path.to_owned())]);
    let exists = target.exists();
    if !exists {
        return BrowseDirectoryResult {
            params: path_params(&target_str),
            current_path: target_str,
            parent_path: target.parent().map(storage_path),
            base_path: base_str,
            entries: Vec::new(),
            exists: false,
            readable: false,
            error: Some("경로가 존재하지 않습니다".to_string()),
            code: Some("BROWSE_PATH_NOT_FOUND".to_owned()),
        };
    }

    if !target.is_dir() {
        return BrowseDirectoryResult {
            params: path_params(&target_str),
            current_path: target_str,
            parent_path: target.parent().map(storage_path),
            base_path: base_str,
            entries: Vec::new(),
            exists: true,
            readable: false,
            error: Some("디렉터리가 아닙니다".to_string()),
            code: Some("BROWSE_NOT_DIRECTORY".to_owned()),
        };
    }

    let entries_res = std::fs::read_dir(&target);
    match entries_res {
        Ok(read_dir) => {
            let mut entries = Vec::new();
            for item in read_dir.flatten() {
                let Ok(file_type) = item.file_type() else {
                    continue;
                };
                if file_type.is_dir() {
                    let file_name = dupesift_core::NormalizedPath::new(item.file_name())
                        .as_str()
                        .to_owned();
                    if file_name.starts_with('.')
                        || dupesift_daemon::settings::SYSTEM_EXCLUDE_DIRS
                            .iter()
                            .any(|sys| file_name.eq_ignore_ascii_case(sys))
                        || file_name == "@eaDir"
                    {
                        continue;
                    }
                    let p = item.path();
                    entries.push(DirectoryEntry {
                        name: file_name,
                        path: storage_path(&p),
                        has_subdirs: true,
                    });
                }
            }
            entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            for entry in entries.iter_mut().take(MAX_EAGER_SUBDIR_CHECKS) {
                let path = dupesift_core::NormalizedPath::from_storage(entry.path.clone())
                    .to_native_path();
                entry.has_subdirs = std::fs::read_dir(path).ok().is_some_and(|mut children| {
                    children.any(|child| {
                        child
                            .ok()
                            .is_some_and(|child| child.file_type().is_ok_and(|kind| kind.is_dir()))
                    })
                });
            }

            let parent_path = target
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(storage_path);

            BrowseDirectoryResult {
                current_path: target_str,
                parent_path,
                base_path: base_str,
                entries,
                exists: true,
                readable: true,
                error: None,
                code: None,
                params: ParamMap::new(),
            }
        }
        Err(err) => {
            let mut params = path_params(&target_str);
            params.insert("error".to_owned(), err.to_string());
            BrowseDirectoryResult {
                current_path: target_str,
                parent_path: target.parent().map(storage_path),
                base_path: base_str,
                entries: Vec::new(),
                exists: true,
                readable: false,
                error: Some(format!("디렉터리를 읽을 수 없습니다: {err}")),
                code: Some("BROWSE_READ_FAILED".to_owned()),
                params,
            }
        }
    }
}

/// A UNC or device path (`\\host\share`, `//host/share`, `\\?\…`).
fn is_network_path(path: &str) -> bool {
    path.starts_with("\\\\") || path.starts_with("//")
}

/// Whether `path` may be handed to the platform file opener: an absolute path naming an existing
/// file or folder, or a missing file in an existing folder. Anything else (a URL, a program name,
/// a relative path) would be launched by the opener. A network path is not even checked on disk
/// unless it lies under a registered folder, so a request cannot make the server connect to an
/// arbitrary SMB host and offer it the user's credentials.
fn may_reveal(path: &str, roots: &[String]) -> bool {
    if path.is_empty() || path.contains("://") {
        return false;
    }
    if is_network_path(path) {
        let key = dupesift_core::NormalizedPath::from_storage(path.to_owned()).compare_key();
        let under_root = roots.iter().any(|root| {
            let root = dupesift_core::NormalizedPath::from_storage(root.clone()).compare_key();
            let root = root.trim_end_matches('/');
            key == root
                || key
                    .strip_prefix(root)
                    .is_some_and(|rest| rest.starts_with('/'))
        });
        if !under_root {
            return false;
        }
    }
    let p = dupesift_core::NormalizedPath::from_storage(path.to_owned()).to_native_path();
    p.is_absolute() && (p.exists() || p.parent().is_some_and(std::path::Path::is_dir))
}

#[allow(clippy::needless_pass_by_value)]
fn dispatch_join_error(err: tokio::task::JoinError) -> RpcFailure {
    RpcFailure::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal.dispatch",
        format!("internal server dispatch error: {err}"),
    )
}

fn shutting_down(message: &'static str) -> RpcFailure {
    RpcFailure::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "SERVER_SHUTTING_DOWN",
        message,
    )
}

fn parse_u32_field(
    payload: &Value,
    name: &str,
    default: u32,
    minimum: u64,
    maximum: u64,
) -> std::result::Result<u32, String> {
    let Some(value) = payload.get(name) else {
        return Ok(default);
    };
    let value = value
        .as_u64()
        .ok_or_else(|| format!("{name} must be an unsigned integer"))?;
    if !(minimum..=maximum).contains(&value) {
        return Err(format!("{name} must be between {minimum} and {maximum}"));
    }
    u32::try_from(value).map_err(|_| format!("{name} is too large"))
}

#[cfg(test)]
mod tests {
    /// 일반 질의와 대량 삭제가 같은 permit 경로를 쓰되 응답은 이전과 같은 상태·메시지·코드를 낸다.
    #[tokio::test]
    async fn query_permit_rejections_keep_query_and_bulk_delete_responses() {
        use super::QueryPermitRejection as R;
        use axum::http::StatusCode;

        let queue_full_query =
            "Server request queue is full (32 requests waiting); please try again later";
        let queue_full_bulk =
            "Server request queue is full (32 requests waiting); bulk delete rejected";
        let cases = [
            (
                R::ShuttingDown,
                StatusCode::SERVICE_UNAVAILABLE,
                "Server is shutting down. New requests are rejected.",
                "Server is shutting down. Bulk delete request rejected.",
                "SERVER_SHUTTING_DOWN",
            ),
            (
                R::QueueFull,
                StatusCode::TOO_MANY_REQUESTS,
                queue_full_query,
                queue_full_bulk,
                "SERVER_QUEUE_FULL",
            ),
            (
                R::CapacityClosed,
                StatusCode::SERVICE_UNAVAILABLE,
                "Server is shutting down (query capacity closed)",
                "Server is shutting down (query capacity closed)",
                "SERVER_SHUTTING_DOWN",
            ),
            (
                R::TimedOut,
                StatusCode::TOO_MANY_REQUESTS,
                "Server query load capacity exceeded; request timed out waiting in queue",
                "Server is overloaded; bulk delete request timed out waiting in queue",
                "SERVER_QUEUE_TIMEOUT",
            ),
            (
                R::CancelledInQueue,
                StatusCode::SERVICE_UNAVAILABLE,
                "Server is shutting down. In-flight queued request cancelled.",
                "Server is shutting down. Queued bulk delete cancelled.",
                "SERVER_SHUTTING_DOWN",
            ),
        ];
        for (rejection, status, query_message, bulk_message, code) in cases {
            let failure = rejection.failure();
            assert_eq!(
                (failure.status, failure.message.as_str(), failure.code),
                (status, query_message, code),
                "{rejection:?}"
            );
            let response = rejection.bulk_delete_response();
            assert_eq!(response.status(), status, "{rejection:?}");
            let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
                .await
                .expect("body");
            let body: serde_json::Value = serde_json::from_slice(&body).expect("json");
            assert_eq!(body["error"], bulk_message, "{rejection:?}");
            assert_eq!(body["code"], code, "{rejection:?}");
            let expected_params = if rejection == R::QueueFull {
                serde_json::json!({ "limit": "32" })
            } else {
                serde_json::Value::Null
            };
            assert_eq!(body["params"], expected_params, "{rejection:?}");
        }
    }

    #[tokio::test]
    async fn pagination_fields_reject_truncation_and_oversized_limits() {
        let temp = tempfile::tempdir().expect("tempdir");
        let state = super::ServerState::new_pending(
            dupesift_daemon::ShutdownToken::new(),
            std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            crate::auth::AuthState::default(),
            temp.path().to_path_buf(),
        );

        for (command, payload) in [
            (
                "list_clusters",
                serde_json::json!({ "limit": 10_001, "offset": 0 }),
            ),
            (
                "list_clusters",
                serde_json::json!({
                    "limit": 50,
                    "offset": u64::from(u32::MAX) + 1
                }),
            ),
            (
                "list_clusters",
                serde_json::json!({ "limit": 50, "offset": 0, "sort": "duration" }),
            ),
            ("failed_tasks", serde_json::json!({ "limit": u64::MAX })),
        ] {
            let response = state
                .handle_query(command, &payload)
                .await
                .expect("query response");
            assert_eq!(
                response.status(),
                axum::http::StatusCode::BAD_REQUEST,
                "{command}: {payload}"
            );
        }
    }

    #[test]
    fn reveal_accepts_only_existing_absolute_paths_and_registered_network_folders() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("clip.mp4");
        std::fs::write(&file, b"x").expect("write");
        let dir_str = dir.path().to_string_lossy().into_owned();
        let file_str = file.to_string_lossy().into_owned();
        let missing_in_dir = dir.path().join("gone.mp4").to_string_lossy().into_owned();

        assert!(super::may_reveal(&dir_str, &[]));
        assert!(super::may_reveal(&file_str, &[]));
        assert!(super::may_reveal(&missing_in_dir, &[]));
        for bad in [
            "",
            "calc",
            "relative/folder",
            "https://example.invalid/x",
            "file:///synthetic/x",
        ] {
            assert!(!super::may_reveal(bad, &[]), "{bad}");
        }
        // Network paths are refused before touching the network unless under a registered folder.
        assert!(!super::may_reveal(r"\\203.0.113.9\share\x", &[]));
        assert!(!super::may_reveal("//203.0.113.9/share/x", &[]));
        assert!(!super::may_reveal(
            r"\\203.0.113.9\share\x",
            &["//203.0.113.9/other".to_owned()]
        ));
    }

    #[test]
    fn directory_browser_caps_eager_subdirectory_scans() {
        let temp = tempfile::tempdir().expect("tempdir");
        for index in 0..=super::MAX_EAGER_SUBDIR_CHECKS {
            std::fs::create_dir(temp.path().join(format!("child-{index:03}")))
                .expect("create child");
        }

        let result = super::browse_directories_impl(None, temp.path());
        assert_eq!(result.entries.len(), super::MAX_EAGER_SUBDIR_CHECKS + 1);
        assert!(
            result.entries[..super::MAX_EAGER_SUBDIR_CHECKS]
                .iter()
                .all(|entry| !entry.has_subdirs)
        );
        assert!(result.entries[super::MAX_EAGER_SUBDIR_CHECKS].has_subdirs);
    }

    #[tokio::test]
    async fn folder_actions_reject_missing_or_non_string_paths() {
        let temp = tempfile::tempdir().unwrap();
        let state = super::ServerState::new_pending(
            dupesift_daemon::ShutdownToken::new(),
            std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            crate::auth::AuthState::default(),
            temp.path().to_path_buf(),
        );
        for cmd in ["open_folder", "reveal_in_folder"] {
            for payload in [serde_json::json!({}), serde_json::json!({"path": 9})] {
                let response = state.handle_system(cmd, &payload).await.unwrap();
                assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            }
        }
    }

    #[tokio::test]
    async fn pagination_accepts_ui_refresh_and_dashboard_page_sizes() {
        let temp = tempfile::tempdir().expect("tempdir");
        let state = super::ServerState::new_pending(
            dupesift_daemon::ShutdownToken::new(),
            std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            crate::auth::AuthState::default(),
            temp.path().to_path_buf(),
        );

        for (command, limit) in [("list_clusters", 1_200), ("failed_tasks", 1_000)] {
            let response = state
                .handle_query(command, &serde_json::json!({ "limit": limit, "offset": 0 }))
                .await
                .expect("query response");
            assert_ne!(
                response.status(),
                axum::http::StatusCode::BAD_REQUEST,
                "{command} must accept the UI's accumulated page size {limit}"
            );
        }
    }

    #[tokio::test]
    async fn list_directories_honors_closed_query_capacity() {
        let temp = tempfile::tempdir().expect("tempdir");
        let state = super::ServerState::new_pending(
            dupesift_daemon::ShutdownToken::new(),
            std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            crate::auth::AuthState::default(),
            temp.path().to_path_buf(),
        );
        state.query_semaphore.close();

        let response = state
            .handle_query("list_directories", &serde_json::json!({}))
            .await
            .expect("list_directories response");

        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[cfg(unix)]
    #[test]
    fn directory_browser_round_trips_backslash_and_non_utf8_names() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let backslash = dir.path().join(r"folder\name");
        let non_utf8 = dir.path().join(OsString::from_vec(b"folder-\xff".to_vec()));
        std::fs::create_dir(&backslash).unwrap();
        std::fs::create_dir(&non_utf8).unwrap();

        let listed = super::browse_directories_impl(None, dir.path());
        assert_eq!(listed.entries.len(), 2);
        assert!(listed.entries.iter().any(|entry| entry.name.contains('\\')));
        assert!(
            listed
                .entries
                .iter()
                .all(|entry| !entry.name.contains('\u{fffd}'))
        );
        for expected in [&backslash, &non_utf8] {
            let entry = listed
                .entries
                .iter()
                .find(|entry| {
                    dupesift_core::NormalizedPath::from_storage(entry.path.clone()).to_native_path()
                        == *expected
                })
                .expect("round-trippable browser entry");
            assert!(super::browse_directories_impl(Some(entry.path.as_str()), dir.path()).exists);
        }
    }

    #[test]
    fn graceful_shutdown_closes_every_request_capacity() {
        let temp = tempfile::tempdir().expect("tempdir");
        let state = super::ServerState::new_pending(
            dupesift_daemon::ShutdownToken::new(),
            std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            crate::auth::AuthState::default(),
            temp.path().to_path_buf(),
        );

        state.close_request_semaphores();

        assert!(state.query_semaphore.is_closed());
        assert!(state.evidence_semaphore.is_closed());
        assert!(state.thumbnail_semaphore.is_closed());
    }

    #[test]
    fn delete_modes_preserve_action_and_request() {
        for mode in ["trash", "permanent", "hard_link", "symbolic_link"] {
            let action = delete_action_for_mode(mode).unwrap()(DeleteRequest {
                group_id: 42,
                file_ids: vec![7, 8],
                confirm_best: true,
            });
            let (("trash", Action::MoveToTrash(request))
            | ("permanent", Action::DeletePermanent(request))
            | (
                "hard_link",
                Action::ReplaceWithLink {
                    request,
                    kind: dupesift_ipc::LinkKind::Hard,
                },
            )
            | (
                "symbolic_link",
                Action::ReplaceWithLink {
                    request,
                    kind: dupesift_ipc::LinkKind::Symbolic,
                },
            )) = (mode, action)
            else {
                panic!("incorrect delete action for {mode}")
            };
            assert_eq!(request.group_id, 42);
            assert_eq!(request.file_ids, vec![7, 8]);
            assert!(request.confirm_best);
        }
    }

    #[test]
    fn delete_mode_defaults_only_when_missing_and_rejects_non_strings() {
        assert_eq!(parse_delete_mode(&serde_json::json!({})), Ok("trash"));
        assert_eq!(
            parse_delete_mode(&serde_json::json!({"mode":"hard_link"})),
            Ok("hard_link")
        );
        assert_eq!(
            parse_delete_mode(&serde_json::json!({"mode":7})),
            Err("mode must be a string")
        );
        assert!(delete_action_for_mode("unknown").is_err());
    }

    #[test]
    fn undo_batch_id_is_optional_but_never_silently_dropped() {
        assert_eq!(parse_expected_batch_id(&serde_json::json!({})), Ok(None));
        assert_eq!(
            parse_expected_batch_id(&serde_json::json!({"batchId": null})),
            Ok(None)
        );
        assert_eq!(
            parse_expected_batch_id(&serde_json::json!({"batchId": 41})),
            Ok(Some(41))
        );
        assert_eq!(
            parse_expected_batch_id(&serde_json::json!({"batch_id": 7})),
            Ok(Some(7))
        );
        assert_eq!(parse_expected_batch_id(&Value::Null), Ok(None));
        assert_eq!(
            parse_expected_batch_id(&serde_json::json!({"batch_id": null, "batchId": 41})),
            Ok(Some(41)),
            "a null alias must not hide the other spelling"
        );
        for bad in [
            serde_json::json!({"batchId": "41"}),
            serde_json::json!({"batchId": 4.5}),
            serde_json::json!({"batch_id": 1, "batchId": 2}),
            serde_json::json!([41]),
            serde_json::json!(41),
        ] {
            assert!(parse_expected_batch_id(&bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn delete_endpoints_reject_unknown_modes_before_dispatch() {
        let state = ServerState::new_pending(
            dupesift_daemon::ShutdownToken::new(),
            Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            None,
            std::path::PathBuf::from("/synthetic"),
        );
        for mode in ["typo", ""] {
            let response = state.handle_action("bulk_delete_files", &serde_json::json!({
                "mode": mode,
                "groupRequests": [{ "group_id": 42, "file_ids": [7], "confirm_best": false }]
            })).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{mode}");
        }
    }

    #[tokio::test]
    async fn batch_endpoints_reject_malformed_id_lists_before_dispatch() {
        let state = ServerState::new_pending(
            dupesift_daemon::ShutdownToken::new(),
            Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            None,
            std::path::PathBuf::from("/synthetic"),
        );
        for (command, payload) in [
            (
                "force_rescan_paths",
                serde_json::json!({ "paths": "/v/a.mp4" }),
            ),
            ("force_rescan_paths", serde_json::json!({ "paths": [1, 2] })),
            (
                "undo_delete_batches",
                serde_json::json!({ "batchIds": ["x"] }),
            ),
            ("undo_delete_batches", serde_json::json!({})),
            (
                "relocate_folder",
                serde_json::json!({ "old": "/synthetic/a" }),
            ),
            (
                "relocate_folder",
                serde_json::json!({ "old": 1, "new": "/synthetic/b" }),
            ),
            ("suggest_relocation", serde_json::json!({})),
            ("suggest_relocation", serde_json::json!({ "new": 2 })),
        ] {
            let response = state.handle_action(command, &payload).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "{command}: {payload}"
            );
        }
    }

    #[test]
    fn control_slots_are_bounded_and_returned_on_drop() {
        use super::{ControlSlot, MAX_CONTROL_IN_FLIGHT};
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let slots: Vec<ControlSlot> = (0..MAX_CONTROL_IN_FLIGHT)
            .map_while(|_| ControlSlot::try_enter(&counter))
            .collect();
        assert_eq!(slots.len(), MAX_CONTROL_IN_FLIGHT, "상한까지는 받는다");
        assert!(
            ControlSlot::try_enter(&counter).is_none(),
            "상한을 넘으면 거절한다"
        );
        drop(slots);
        assert!(
            ControlSlot::try_enter(&counter).is_some(),
            "끝난 슬롯은 반환된다"
        );
    }

    #[test]
    fn run_state_actions_bypass_the_control_cap() {
        use super::is_run_state_action;
        use dupesift_ipc::protocol::{Action, Request};
        for action in [Action::StartAll, Action::PauseAll, Action::StopAll] {
            assert!(is_run_state_action(&Request::Action(action)));
        }
        assert!(!is_run_state_action(&Request::Action(Action::ResetAll)));
        assert!(!is_run_state_action(&Request::Action(Action::Rescan {
            path: "/v".into()
        })));
    }

    use super::*;

    #[test]
    fn test_browse_directories_fallback_to_base_dir() {
        let temp = tempfile::tempdir().expect("tempdir");
        let sub1 = temp.path().join("movies");
        let sub2 = temp.path().join("series");
        let hidden = temp.path().join(".hidden");
        let file = temp.path().join("test.txt");

        std::fs::create_dir(&sub1).expect("create sub1");
        std::fs::create_dir(&sub2).expect("create sub2");
        std::fs::create_dir(&hidden).expect("create hidden");
        std::fs::write(&file, b"content").expect("create file");

        // 하위 폴더에 다시 하위 폴더 생성
        let subsub = sub1.join("action");
        std::fs::create_dir(&subsub).expect("create subsub");

        let result = browse_directories_impl(None, temp.path());
        assert!(result.exists);
        assert!(result.readable);
        assert_eq!(result.entries.len(), 2);
        assert_eq!(result.entries[0].name, "movies");
        assert!(result.entries[0].has_subdirs);
        assert_eq!(result.entries[1].name, "series");
        assert!(!result.entries[1].has_subdirs);
    }

    #[test]
    fn test_browse_directories_nonexistent_path() {
        let temp = tempfile::tempdir().expect("tempdir");
        let non_existent = temp.path().join("does_not_exist");
        let requested = non_existent.to_string_lossy().to_string();
        let result = browse_directories_impl(Some(&requested), temp.path());
        assert!(!result.exists);
        assert!(!result.readable);
        assert!(result.entries.is_empty());
        assert_eq!(result.code.as_deref(), Some("BROWSE_PATH_NOT_FOUND"));
        assert_eq!(
            result.params.get("path").map(String::as_str),
            Some(result.current_path.as_str())
        );

        let file = temp.path().join("plain.txt");
        std::fs::write(&file, b"content").expect("create file");
        let requested = file.to_string_lossy().to_string();
        let result = browse_directories_impl(Some(&requested), temp.path());
        assert!(result.exists);
        assert!(!result.readable);
        assert_eq!(result.code.as_deref(), Some("BROWSE_NOT_DIRECTORY"));
        assert!(result.params.contains_key("path"));

        let listed = browse_directories_impl(None, temp.path());
        assert!(listed.code.is_none() && listed.params.is_empty());
    }

    /// On Linux `videos` and `videos ` are different folders; browsing must not trim the name.
    #[cfg(unix)]
    #[test]
    fn browse_keeps_a_trailing_space_in_the_folder_name() {
        let temp = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(temp.path().join("videos").join("plain")).expect("plain");
        std::fs::create_dir_all(temp.path().join("videos ").join("spaced")).expect("spaced");
        let requested = temp.path().join("videos ").to_string_lossy().into_owned();
        let result = browse_directories_impl(Some(&requested), temp.path());
        assert!(result.readable);
        let names: Vec<_> = result.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["spaced"]);
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn thumbnail_queue_does_not_block_progress() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = dupesift_db::open_in_memory().expect("open db");
        let file_ids: Vec<i64> = (0..24)
            .map(|i| {
                dupesift_db::repo::FilesRepo::new(db.conn())
                    .insert(&dupesift_db::repo::NewFile {
                        path: dupesift_core::NormalizedPath::new(format!(
                            "/synthetic/clip-{i}.mp4"
                        )),
                        size_bytes: 100 + i,
                        ..Default::default()
                    })
                    .expect("insert file")
                    .0
            })
            .collect();

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let throttle = Arc::new(dupesift_daemon::ThrottleControl::default());
        throttle.set_level(dupesift_ipc::CpuThrottle::Full);

        let thumbnails = Arc::new(
            dupesift_daemon::ThumbnailProvider::new(temp.path().join("thumbs"), None)
                .with_throttle_control(Arc::clone(&throttle))
                .with_test_decode_hook(move || {
                    let _ = entered_tx.send(());
                    let _ = release_rx.lock().unwrap().recv();
                    Ok(vec![0xFF, 0xD8, 0xFF, 0xD9])
                }),
        );

        let shutdown = dupesift_daemon::ShutdownToken::new();
        let run_controller = Arc::new(dupesift_daemon::RunController::new_idle(Arc::clone(
            &throttle,
        )));
        let handler = Arc::new(
            dupesift_daemon::DaemonRequestHandler::new(
                Arc::new(std::sync::Mutex::new(db)),
                shutdown.clone(),
                "scan".to_owned(),
                Arc::new(dupesift_daemon::OsFileRemover),
            )
            .with_thumbnails(Arc::clone(&thumbnails))
            .with_throttle_control(Arc::clone(&throttle))
            .with_run_controller(run_controller),
        );

        let engine_status = Arc::new(tokio::sync::RwLock::new(crate::engine::EngineStatus {
            state: crate::engine::EngineState::Running,
            message: None,
            ffmpeg_available: true,
            db_accessible: true,
        }));
        let state = ServerState::new(
            handler,
            shutdown.clone(),
            engine_status,
            None,
            temp.path().to_path_buf(),
        );

        // 썸네일 요청 24개를 동시에 던져 썸네일 실행·대기 용량을 가득 채운다.
        let mut thumb_tasks = Vec::new();
        for id in file_ids {
            let st = state.clone();
            thumb_tasks.push(tokio::spawn(async move {
                st.dispatch_thumbnail_binary(id, None, None, None).await
            }));
        }

        // 최소 1개의 느린 디코더가 진입할 때까지 기다린다.
        let wait_start = std::time::Instant::now();
        while entered_rx.try_recv().is_err() {
            assert!(
                wait_start.elapsed() < std::time::Duration::from_secs(10),
                "slow thumbnail decode started"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;

        // 썸네일 용량이 꽉 찬 상태에서도 daemon_progress, engine_status, stop이 즉시 응답해야 한다.
        let progress_resp = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            state.handle_query("daemon_progress", &Value::Null),
        )
        .await
        .expect("daemon_progress must not be blocked by thumbnail queue")
        .expect("daemon_progress response");
        assert_eq!(progress_resp.status(), StatusCode::OK);

        let status_resp = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            state.handle_system("engine_status", &Value::Null),
        )
        .await
        .expect("engine_status must not be blocked by thumbnail queue")
        .expect("engine_status response");
        assert_eq!(status_resp.status(), StatusCode::OK);

        let stop_resp = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            state.handle_action("run_command", &serde_json::json!({ "command": "stop" })),
        )
        .await
        .expect("stop command must not be blocked by thumbnail queue")
        .expect("stop response");
        assert_eq!(stop_resp.status(), StatusCode::OK);

        // 대기 중인 가짜 디코더를 모두 풀어준다.
        for _ in 0..24 {
            let _ = release_tx.send(());
        }
        // 대기열 초과·대기 시간 초과는 NotFound로 끝나고, 오류(5xx)로 새지 않아야 한다.
        for t in thumb_tasks {
            let outcome = t.await.unwrap();
            assert!(
                outcome.is_ok(),
                "thumbnail dispatch must not fail: {:?}",
                outcome.err()
            );
        }
    }

    #[tokio::test]
    async fn client_abort_cancels_server_thumbnail_waiter() {
        let temp = tempfile::tempdir().expect("tempdir");
        let db = dupesift_db::open_in_memory().expect("open db");
        let file_id = dupesift_db::repo::FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: dupesift_core::NormalizedPath::new("/synthetic/abort-me.mp4"),
                size_bytes: 555,
                ..Default::default()
            })
            .expect("insert file")
            .0;

        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let observed_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed_for_hook = Arc::clone(&observed_cancel);

        let thumbnails = Arc::new(
            dupesift_daemon::ThumbnailProvider::new(temp.path().join("thumbs"), None)
                .with_test_cancellable_decode_hook(move |cancel| {
                    let _ = entered_tx.send(());
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    while std::time::Instant::now() < deadline {
                        if cancel.load(Ordering::Acquire) {
                            observed_for_hook.store(true, Ordering::Release);
                            return Err(dupesift_core::Error::Cancelled);
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Ok(vec![0xFF, 0xD8, 0xFF, 0xD9])
                }),
        );

        let shutdown = dupesift_daemon::ShutdownToken::new();
        let handler = Arc::new(
            dupesift_daemon::DaemonRequestHandler::new(
                Arc::new(std::sync::Mutex::new(db)),
                shutdown.clone(),
                "scan".to_owned(),
                Arc::new(dupesift_daemon::OsFileRemover),
            )
            .with_thumbnails(thumbnails),
        );
        let engine_status = Arc::new(tokio::sync::RwLock::new(
            crate::engine::EngineStatus::default(),
        ));
        let state = ServerState::new(
            handler,
            shutdown,
            engine_status,
            None,
            temp.path().to_path_buf(),
        );

        let st = state.clone();
        let req_task = tokio::spawn(async move {
            st.dispatch_thumbnail_binary(file_id, None, None, None)
                .await
                .is_ok()
        });

        let wait_start = std::time::Instant::now();
        while entered_rx.try_recv().is_err() {
            assert!(
                wait_start.elapsed() < std::time::Duration::from_secs(10),
                "decode started"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        // 클라이언트 요청 중단(HTTP 연결 끊김으로 응답 future drop) 시 서버 디코드 취소 토큰까지 전달되어야 한다.
        req_task.abort();
        let _ = req_task.await;

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !observed_cancel.load(Ordering::Acquire) {
            assert!(
                std::time::Instant::now() < deadline,
                "클라이언트 요청 중단이 서버 썸네일 취소 토큰까지 전달되어야 한다"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn thumbnail_and_comparison_evidence_reject_invalid_payloads() {
        let state = ServerState::new_pending(
            dupesift_daemon::ShutdownToken::new(),
            Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            None,
            std::path::PathBuf::from("/synthetic"),
        );
        let bad_ev = state
            .handle_query(
                "comparison_evidence",
                &serde_json::json!({ "left_file_id": 1 }),
            )
            .await
            .expect("comparison_evidence response");
        assert_eq!(bad_ev.status(), StatusCode::BAD_REQUEST);

        assert_eq!(parse_optional_timestamp_ms_query(None), Ok(None));
        assert_eq!(parse_optional_timestamp_ms_query(Some("0")), Ok(Some(0)));
        assert_eq!(
            parse_optional_timestamp_ms_query(Some("9007199254740991")),
            Ok(Some(dupesift_ipc::protocol::MAX_SAFE_TIMESTAMP_MS))
        );
        for bad in ["", "-1", "+1", "1.5", "abc", "9007199254740992", " 10 "] {
            assert!(
                parse_optional_timestamp_ms_query(Some(bad)).is_err(),
                "expected error for query timestamp {bad:?}"
            );
        }
    }

    #[tokio::test]
    async fn thumbnail_http_query_invalid_timestamp_returns_400_before_dispatch() {
        use tower::ServiceExt;
        let state = ServerState::new_pending(
            dupesift_daemon::ShutdownToken::new(),
            Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            None,
            std::path::PathBuf::from("/synthetic"),
        );
        let app = axum::Router::new()
            .route(
                "/api/thumbnail/{file_id}",
                axum::routing::get(handle_thumbnail_binary),
            )
            .with_state(state);
        for timestamp in ["-1", "1.5", "abc", "9007199254740992", ""] {
            let request = axum::http::Request::builder()
                .uri(format!("/api/thumbnail/1?timestamp_ms={timestamp}"))
                .body(axum::body::Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "timestamp={timestamp}"
            );
        }
    }

    #[test]
    fn aborting_evidence_request_sets_the_compute_cancel_flag() {
        let cancel = Arc::new(AtomicBool::new(false));
        let guard = EvidenceCancelGuard(Arc::clone(&cancel));
        assert!(!cancel.load(Ordering::Acquire));
        drop(guard);
        assert!(cancel.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn busy_evidence_pool_queues_the_request_until_a_permit_frees() {
        let shutdown = dupesift_daemon::ShutdownToken::new();
        let handler = Arc::new(DaemonRequestHandler::new(
            Arc::new(std::sync::Mutex::new(
                dupesift_db::open_in_memory().unwrap(),
            )),
            shutdown.clone(),
            "scan".into(),
            Arc::new(dupesift_daemon::delete::OsFileRemover),
        ));
        let state = ServerState::new(
            handler,
            shutdown,
            Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            None,
            std::path::PathBuf::from("/synthetic"),
        );
        let held = Arc::clone(&state.evidence_semaphore)
            .acquire_many_owned(2)
            .await
            .unwrap();
        // Arrowing quickly through members leaves aborted computes holding permits briefly; the
        // next request waits for one instead of failing. Dropping the request abandons the wait.
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(100),
                state.dispatch_evidence(1, 2)
            )
            .await
            .is_err(),
            "a busy evidence pool must queue the request instead of answering 429"
        );
        let waiting = tokio::spawn({
            let state = state.clone();
            async move { state.dispatch_evidence(1, 2).await.map(|reply| reply.0) }
        });
        tokio::task::yield_now().await;
        drop(held);
        let reply = tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await
            .expect("the queued request must take the freed permit")
            .unwrap();
        assert!(
            matches!(reply, Ok(dupesift_ipc::Response::ComparisonEvidence(None))),
            "{reply:?}"
        );
        let _held = Arc::clone(&state.evidence_semaphore)
            .acquire_many_owned(2)
            .await
            .unwrap();
        let timed_out = state
            .dispatch_evidence_within(1, 2, std::time::Duration::from_millis(20))
            .await
            .map(|reply| reply.0)
            .map_err(|failure| (failure.status, failure.code));
        assert_eq!(
            timed_out,
            Err((StatusCode::TOO_MANY_REQUESTS, "server.evidence_busy")),
            "only a wait that runs out answers 429"
        );
    }

    #[tokio::test]
    async fn evidence_and_progress_use_separate_capacity_and_stop_stays_responsive() {
        let shutdown = dupesift_daemon::ShutdownToken::new();
        let handler = Arc::new(DaemonRequestHandler::new(
            Arc::new(std::sync::Mutex::new(
                dupesift_db::open_in_memory().unwrap(),
            )),
            shutdown.clone(),
            "scan".into(),
            Arc::new(dupesift_daemon::delete::OsFileRemover),
        ));
        let state = ServerState::new(
            handler,
            shutdown,
            Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            None,
            std::path::PathBuf::from("/synthetic"),
        );
        let query_permits = Arc::clone(&state.query_semaphore)
            .acquire_many_owned(u32::try_from(DEFAULT_QUERY_CONCURRENCY).unwrap())
            .await
            .unwrap();
        let evidence = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            state.handle_query(
                "comparison_evidence",
                &serde_json::json!({ "left_file_id": 1, "right_file_id": 2 }),
            ),
        )
        .await
        .expect("evidence must not use query capacity")
        .unwrap();
        assert_eq!(evidence.status(), StatusCode::OK);
        drop(query_permits);
        let _evidence_permits = Arc::clone(&state.evidence_semaphore)
            .acquire_many_owned(2)
            .await
            .unwrap();
        let progress = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            state.handle_query("daemon_progress", &serde_json::json!({})),
        )
        .await
        .expect("progress must not wait for evidence")
        .unwrap();
        assert_eq!(progress.status(), StatusCode::OK);
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_secs(1),
                state.dispatch_control(Request::Action(Action::StopAll))
            )
            .await
            .expect("stop must stay responsive")
            .is_ok()
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn settings_rpc_json_shape_flattens_log_filter_and_validates_lowercase_log_level() {
        use axum::body::to_bytes;
        use dupesift_daemon::logctl::{LogControl, ParsedEnvFilter};
        use tracing_subscriber::prelude::*;

        let temp = tempfile::tempdir().expect("tempdir");
        let db = dupesift_db::open_in_memory().expect("open db");
        let (layer, control) =
            LogControl::new(ParsedEnvFilter::parse(Some("info,dupesift_matcher=warn")));
        let _subscriber = tracing_subscriber::registry().with(layer);
        let control = Arc::new(control);

        let shutdown = dupesift_daemon::ShutdownToken::new();
        let handler = Arc::new(
            dupesift_daemon::DaemonRequestHandler::new(
                Arc::new(std::sync::Mutex::new(db)),
                shutdown.clone(),
                "scan".to_owned(),
                Arc::new(dupesift_daemon::OsFileRemover),
            )
            .with_log_control(Arc::clone(&control)),
        );
        let state = ServerState::new(
            handler,
            shutdown,
            Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            None,
            temp.path().to_path_buf(),
        );

        let get_resp = state
            .handle_query("get_settings", &Value::Null)
            .await
            .expect("get_settings response");
        assert_eq!(get_resp.status(), StatusCode::OK);
        let get_json: Value = serde_json::from_slice(
            &to_bytes(get_resp.into_body(), 1024 * 1024)
                .await
                .expect("read body"),
        )
        .expect("parse json");
        assert_eq!(get_json.get("log_level"), Some(&Value::Null));
        assert_eq!(
            get_json.get("log_filter"),
            Some(&serde_json::json!({
                "default_level": "info",
                "env_default_level": "info",
                "has_operator_directives": true,
            }))
        );

        let second_read = state
            .handle_query("get_settings", &Value::Null)
            .await
            .unwrap();
        assert_eq!(second_read.status(), StatusCode::OK);
        let folder = temp.path().join("library").to_string_lossy().into_owned();
        let first_write = state
            .handle_action(
                "set_settings",
                &serde_json::json!({
                    "settings": {"add_folders": [&folder]}
                }),
            )
            .await
            .unwrap();
        assert_eq!(first_write.status(), StatusCode::OK);
        let valid_settings = serde_json::json!({"log_level": "debug", "cpu_throttle": "eco"});
        let set_resp = state
            .handle_action(
                "set_settings",
                &serde_json::json!({ "settings": valid_settings }),
            )
            .await
            .expect("set_settings response");
        assert_eq!(set_resp.status(), StatusCode::OK);
        let set_json: Value = serde_json::from_slice(
            &to_bytes(set_resp.into_body(), 1024 * 1024)
                .await
                .expect("read body"),
        )
        .expect("parse json");
        assert_eq!(set_json.get("log_level"), Some(&serde_json::json!("debug")));
        assert_eq!(set_json["scan_folders"], serde_json::json!([folder]));
        assert_eq!(set_json["cpu_throttle"], "eco");
        assert_eq!(
            set_json.get("log_filter"),
            Some(&serde_json::json!({
                "default_level": "debug",
                "env_default_level": "info",
                "has_operator_directives": true,
            }))
        );

        // Wrong-case ("Debug") and unknown ("verbose") values must be rejected with 400.
        for bad_level in ["Debug", "verbose"] {
            let mut bad_settings = valid_settings.clone();
            bad_settings["log_level"] = serde_json::json!(bad_level);
            let bad_resp = state
                .handle_action(
                    "set_settings",
                    &serde_json::json!({ "settings": bad_settings }),
                )
                .await
                .expect("set_settings bad response");
            assert_eq!(
                bad_resp.status(),
                StatusCode::BAD_REQUEST,
                "expected 400 for log_level={bad_level:?}"
            );
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn cluster_tab_counts_and_bulk_review_decision_rpc_validation_and_roundtrip() {
        use axum::body::to_bytes;
        use dupesift_core::types::NormalizedPath;
        use dupesift_db::repo::{DuplicateGroupsRepo, FilesRepo, NewFile, TrustLevel as DbTrust};

        let db = dupesift_db::open_in_memory().expect("open db");
        let files = FilesRepo::new(db.conn());
        let groups = DuplicateGroupsRepo::new(db.conn());
        let f1 = files
            .insert(&NewFile {
                path: NormalizedPath::new("/synthetic/r1.mp4"),
                size_bytes: 100,
                ..Default::default()
            })
            .unwrap();
        let f2 = files
            .insert(&NewFile {
                path: NormalizedPath::new("/synthetic/r2.mp4"),
                size_bytes: 100,
                ..Default::default()
            })
            .unwrap();
        let g1 = groups.create(DbTrust::Exact, 1).unwrap();
        groups.add_member(g1, f1).unwrap();
        groups.add_member(g1, f2).unwrap();
        db.conn().execute("INSERT INTO learned_relations(file_a,file_b,version,matched,grade,created_at) VALUES (?1,?2,'test',1,'CONFIRMED',1)", [f1.0, f2.0]).unwrap();

        let shutdown = dupesift_daemon::ShutdownToken::new();
        let handler = Arc::new(DaemonRequestHandler::new(
            Arc::new(std::sync::Mutex::new(db)),
            shutdown.clone(),
            "scan".to_owned(),
            Arc::new(dupesift_daemon::OsFileRemover),
        ));
        let state = ServerState::new(
            handler,
            shutdown,
            Arc::new(tokio::sync::RwLock::new(
                crate::engine::EngineStatus::default(),
            )),
            None,
            std::path::PathBuf::from("/synthetic"),
        );

        let list = state
            .handle_query("list_clusters", &serde_json::json!({}))
            .await
            .unwrap();
        let summaries: Value =
            serde_json::from_slice(&to_bytes(list.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(
            summaries[0]["learned_grades"],
            serde_json::json!([{"file_a":f1.0,"file_b":f2.0,"grade":"CONFIRMED"}])
        );

        let page = state
            .handle_query(
                "list_clusters",
                &serde_json::json!({"review":"unreviewed","with_view":true}),
            )
            .await
            .unwrap();
        let page: Value =
            serde_json::from_slice(&to_bytes(page.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(page["items"], summaries);
        let token = &page["view_token"];
        assert_eq!(token.as_str().unwrap().len(), 64);
        for (search, expected) in [("", "unchanged"), ("other", "reset")] {
            let response = state
                .handle_query(
                    "cluster_changes",
                    &serde_json::json!({
                        "review":"unreviewed","search":search,"base_token":token
                    }),
                )
                .await
                .unwrap();
            let changes: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap())
                    .unwrap();
            assert_eq!(changes["kind"], expected);
        }
        let missing = state
            .handle_query(
                "cluster_changes",
                &serde_json::json!({"review":"unreviewed"}),
            )
            .await
            .unwrap();
        assert_eq!(missing.status(), StatusCode::BAD_REQUEST);

        // cluster_tab_counts requires review status
        let missing_review = state
            .handle_query("cluster_tab_counts", &serde_json::json!({ "trust": null }))
            .await
            .unwrap();
        assert_eq!(missing_review.status(), StatusCode::BAD_REQUEST);

        let initial_resp = state
            .handle_query(
                "cluster_tab_counts",
                &serde_json::json!({ "trust": null, "review": "unreviewed" }),
            )
            .await
            .unwrap();
        assert_eq!(initial_resp.status(), StatusCode::OK);
        let initial: Value =
            serde_json::from_slice(&to_bytes(initial_resp.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(initial["all"], 1);
        assert_eq!(initial["exact"], 1);
        assert_eq!(initial["unreviewed"], 1);
        assert_eq!(initial["done"], 0);

        // bulk_set_review_decision rejects missing groups or unknown decision
        let bad_groups = state
            .handle_action(
                "bulk_set_review_decision",
                &serde_json::json!({ "decision": "keep_both" }),
            )
            .await
            .unwrap();
        assert_eq!(bad_groups.status(), StatusCode::BAD_REQUEST);

        let bad_decision = state
            .handle_action(
                "bulk_set_review_decision",
                &serde_json::json!({ "groups": [[f1.0, f2.0]], "decision": "bogus" }),
            )
            .await
            .unwrap();
        assert_eq!(bad_decision.status(), StatusCode::BAD_REQUEST);

        // Valid bulk_set_review_decision transitions to done; bulk_clear_review_decision reverts
        let ok_set = state
            .handle_action(
                "bulk_set_review_decision",
                &serde_json::json!({ "groups": [[f1.0, f2.0]], "decision": "keep_both" }),
            )
            .await
            .unwrap();
        assert_eq!(ok_set.status(), StatusCode::OK);

        let after_set_resp = state
            .handle_query(
                "cluster_tab_counts",
                &serde_json::json!({ "trust": null, "review": "done" }),
            )
            .await
            .unwrap();
        let after_set: Value = serde_json::from_slice(
            &to_bytes(after_set_resp.into_body(), 1024 * 64)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(after_set["done"], 1);
        assert_eq!(after_set["unreviewed"], 0);

        let ok_clear = state
            .handle_action(
                "bulk_clear_review_decision",
                &serde_json::json!({ "groups": [[f1.0, f2.0]] }),
            )
            .await
            .unwrap();
        assert_eq!(ok_clear.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn ipc_error_kinds_map_to_distinct_http_statuses_with_code_body() {
        use dupesift_ipc::protocol::{IpcError, IpcErrorKind};
        for (kind, status) in [
            (IpcErrorKind::BadRequest, StatusCode::BAD_REQUEST),
            (IpcErrorKind::NotFound, StatusCode::NOT_FOUND),
            (IpcErrorKind::Unsupported, StatusCode::NOT_IMPLEMENTED),
            (IpcErrorKind::Internal, StatusCode::INTERNAL_SERVER_ERROR),
        ] {
            let mut err = IpcError::new(kind, "busy.file_locked", "x");
            err.params.insert("path".into(), "/library/a.mp4".into());
            let resp = handle_action_reply(Ok(dupesift_ipc::Reply(IpcResponse::Error(err))));
            assert_eq!(resp.status(), status, "{kind:?}");
            let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .expect("body");
            let body: serde_json::Value = serde_json::from_slice(&body).expect("json");
            assert_eq!(
                body,
                serde_json::json!({
                    "code": "busy.file_locked",
                    "error": "x",
                    "params": { "path": "/library/a.mp4" },
                }),
                "{kind:?}"
            );
        }
    }

    #[tokio::test]
    async fn server_failures_and_rejected_actions_carry_a_code() {
        let failure = shutting_down("Server is shutting down").into_response();
        assert_eq!(failure.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(failure.into_body(), 64 * 1024)
            .await
            .expect("body");
        let body: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(body["code"], "SERVER_SHUTTING_DOWN");

        let rejected = handle_action_reply(Ok(dupesift_ipc::Reply(IpcResponse::Action(
            dupesift_ipc::protocol::ActionResult {
                accepted: false,
                detail: "no".into(),
                code: None,
                params: ParamMap::new(),
            },
        ))));
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(rejected.into_body(), 64 * 1024)
            .await
            .expect("body");
        let body: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(body["code"], "action.rejected");
        assert_eq!(body["error"], "no");
    }

    #[tokio::test]
    async fn start_is_rejected_when_the_scan_executor_has_failed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shutdown = dupesift_daemon::ShutdownToken::new();
        // A directory cannot be opened as the scan executor's SQLite file.
        let scanner = dupesift_daemon::ScanExecutor::spawn(
            dir.path().to_path_buf(),
            "scan".into(),
            shutdown.clone(),
            Arc::default(),
        );
        let handler = Arc::new(
            dupesift_daemon::DaemonRequestHandler::new(
                Arc::new(std::sync::Mutex::new(
                    dupesift_db::open_in_memory().expect("open db"),
                )),
                shutdown.clone(),
                "scan".into(),
                Arc::new(dupesift_daemon::OsFileRemover),
            )
            .with_scan_executor(scanner),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while handler.executor_failure().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "scan failure must be reported"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let engine_status = Arc::new(tokio::sync::RwLock::new(crate::engine::EngineStatus {
            state: crate::engine::EngineState::Running,
            message: None,
            ffmpeg_available: true,
            db_accessible: true,
        }));
        let state = ServerState::new(
            handler,
            shutdown.clone(),
            engine_status,
            None,
            dir.path().to_path_buf(),
        );
        let resp = state
            .handle_action("run_command", &serde_json::json!({ "command": "start" }))
            .await
            .expect("start response");
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        shutdown.trigger();
    }

    #[test]
    fn v69_match_rate_sort_and_extra_similar_count_json_wire_format() {
        for (sort, expected) in [
            (ClusterSort::MatchRateDesc, "\"match_rate_desc\""),
            (ClusterSort::MatchRateAsc, "\"match_rate_asc\""),
        ] {
            assert_eq!(serde_json::to_string(&sort).unwrap(), expected);
            assert_eq!(serde_json::from_str::<ClusterSort>(expected).unwrap(), sort);
        }
        let member = dupesift_ipc::protocol::ClusterMemberDetail {
            file: dupesift_ipc::protocol::FileDetail {
                file_id: 1,
                path: "/synthetic/a.mp4".into(),
                size_bytes: 1000,
                width: Some(1920),
                height: Some(1080),
                duration_ms: Some(60_000),
                bitrate_bps: Some(100_000),
                codec: Some("h264".into()),
                container: Some("mp4".into()),
                is_best: true,
                thumbnail: None,
                thumbnail_revision: "r1".into(),
            },
            trust: TrustLevel::VeryLikely,
            group_id: 10,
            extra_similar_count: 2,
        };
        let value = serde_json::to_value(&member).unwrap();
        assert_eq!(value["extra_similar_count"], serde_json::json!(2));
    }

    #[tokio::test]
    async fn timestamped_thumbnail_cache_control_requires_revalidation_without_rev() {
        let temp = tempfile::tempdir().expect("tempdir");
        let file_path = temp.path().join("scrub.mp4");
        std::fs::write(&file_path, b"synthetic-video").expect("write video");
        let meta = std::fs::metadata(&file_path).expect("meta");
        let mtime_ns = dupesift_core::metadata_mtime_nanos(&meta).expect("mtime");
        let size_bytes = i64::try_from(meta.len()).expect("size");
        let norm_path = dupesift_core::NormalizedPath::new(&file_path);

        let db = dupesift_db::open_in_memory().expect("open db");
        let file_id = dupesift_db::repo::FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: norm_path.clone(),
                size_bytes,
                mtime_ns,
                duration: Some(dupesift_core::types::VideoDuration::from_millis(60_000)),
                ..Default::default()
            })
            .expect("insert file")
            .0;

        let thumbnails = Arc::new(
            dupesift_daemon::ThumbnailProvider::new(temp.path().join("thumbs"), None)
                .with_test_decode_hook(|| Ok(vec![0xFF, 0xD8, 0xFF, 0xD9])),
        );
        let shutdown = dupesift_daemon::ShutdownToken::new();
        let handler = Arc::new(
            dupesift_daemon::DaemonRequestHandler::new(
                Arc::new(std::sync::Mutex::new(db)),
                shutdown.clone(),
                "scan".to_owned(),
                Arc::new(dupesift_daemon::OsFileRemover),
            )
            .with_thumbnails(thumbnails),
        );
        let engine_status = Arc::new(tokio::sync::RwLock::new(crate::engine::EngineStatus {
            state: crate::engine::EngineState::Running,
            message: None,
            ffmpeg_available: true,
            db_accessible: true,
        }));
        let state = ServerState::new(
            handler,
            shutdown,
            engine_status,
            None,
            temp.path().to_path_buf(),
        );

        // 1) Timestamped scrub thumbnail without `rev` must force revalidation (`no-cache`).
        let mut query_no_rev = std::collections::HashMap::new();
        query_no_rev.insert("timestamp_ms".to_owned(), "2000".to_owned());
        let resp_no_rev = handle_thumbnail_binary(
            axum::extract::State(state.clone()),
            axum::extract::Path(file_id),
            Query(query_no_rev),
            HeaderMap::new(),
        )
        .await;
        assert_eq!(resp_no_rev.status(), StatusCode::OK);
        assert_eq!(
            resp_no_rev.headers().get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("private, no-cache"))
        );
        assert!(resp_no_rev.headers().get(header::ETAG).is_some());

        // 2) Timestamped thumbnail with valid `rev` remains cacheable for 24h.
        let key = dupesift_daemon::thumbnails::thumbnail_key(
            norm_path.as_str(),
            size_bytes,
            mtime_ns,
            None,
            None,
        );
        let frame = dupesift_daemon::thumbnails::ThumbnailFrame::for_request(Some(2000), 60_000)
            .with_source_revision(size_bytes, mtime_ns);
        let rev = dupesift_daemon::thumbnails::thumbnail_revision(&key, frame);
        let mut query_with_rev = std::collections::HashMap::new();
        query_with_rev.insert("timestamp_ms".to_owned(), "2000".to_owned());
        query_with_rev.insert("rev".to_owned(), rev);
        let resp_with_rev = handle_thumbnail_binary(
            axum::extract::State(state.clone()),
            axum::extract::Path(file_id),
            Query(query_with_rev),
            HeaderMap::new(),
        )
        .await;
        assert_eq!(resp_with_rev.status(), StatusCode::OK);
        assert_eq!(
            resp_with_rev.headers().get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("private, max-age=86400"))
        );
        assert!(resp_with_rev.headers().get(header::ETAG).is_some());

        // 3) Representative thumbnail (no timestamp_ms) retains max-age=86400.
        let resp_rep = handle_thumbnail_binary(
            axum::extract::State(state),
            axum::extract::Path(file_id),
            Query(std::collections::HashMap::new()),
            HeaderMap::new(),
        )
        .await;
        assert_eq!(resp_rep.status(), StatusCode::OK);
        assert_eq!(
            resp_rep.headers().get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("private, max-age=86400"))
        );
    }
}
