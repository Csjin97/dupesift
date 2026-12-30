use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use dupesift_daemon::ShutdownToken;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootstrapPhase {
    Inspecting,
    AwaitingUpdateDecision,
    ApplyingUpdate,
    Running,
    UpdateFailed,
    UpdateDecisionRecoveryRequired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootstrapStateResponse {
    pub phase: BootstrapPhase,
    pub plan_id: Option<String>,
    pub message: Option<String>,
    pub allowed_choices: Vec<String>,
    pub operation_id: Option<String>,
    pub retry_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub params: std::collections::BTreeMap<String, String>,
    /// The database this server was started with and where that path came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_location: Option<DbLocationView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbLocationView {
    pub path: String,
    pub source: dupesift_daemon::settings::DbPathSource,
}

#[derive(Debug, Deserialize)]
pub struct DbLocationRequest {
    pub path: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BootstrapDecideRequest {
    pub plan_id: String,
    pub choice: String, // "migrate" or "rebuild"
}

#[derive(Debug, Deserialize)]
pub struct BootstrapRetryRequest {
    pub plan_id: String,
    pub operation_id: String,
}

#[derive(Clone)]
struct BootstrapInner {
    phase: BootstrapPhase,
    plan_id: Option<String>,
    message: Option<String>,
    accepted_choice: Option<String>,
    db_path: Option<PathBuf>,
    operation_id: Option<String>,
    code: Option<String>,
    params: std::collections::BTreeMap<String, String>,
    retry_available: bool,
}

impl Default for BootstrapInner {
    fn default() -> Self {
        Self {
            phase: BootstrapPhase::Inspecting,
            plan_id: None,
            message: None,
            accepted_choice: None,
            db_path: None,
            operation_id: None,
            code: None,
            params: std::collections::BTreeMap::new(),
            retry_available: false,
        }
    }
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct BootstrapField<T> {
    inner: Arc<RwLock<BootstrapInner>>,
    read: fn(&BootstrapInner) -> &T,
}

#[cfg(test)]
impl<T> BootstrapField<T> {
    fn new(inner: Arc<RwLock<BootstrapInner>>, read: fn(&BootstrapInner) -> &T) -> Self {
        Self { inner, read }
    }

    pub async fn read(&self) -> impl std::ops::Deref<Target = T> + std::fmt::Debug + '_
    where
        T: std::fmt::Debug,
    {
        let guard = self.inner.read().await;
        tokio::sync::RwLockReadGuard::map(guard, self.read)
    }
}

#[derive(Clone)]
pub struct BootstrapState {
    decision_lock: Arc<tokio::sync::Mutex<()>>,
    update_complete: Arc<tokio::sync::Notify>,
    execution: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    inner: Arc<RwLock<BootstrapInner>>,
    #[cfg(test)]
    pub(crate) phase: BootstrapField<BootstrapPhase>,
    #[cfg(test)]
    pub(crate) plan_id: BootstrapField<Option<String>>,
    #[cfg(test)]
    pub(crate) message: BootstrapField<Option<String>>,
    pub shutdown: ShutdownToken,
    pub engine_status: Option<Arc<RwLock<crate::engine::EngineStatus>>>,
    /// 준비 확인이 `engine_status` RPC와 같은 실행기 실패 판정을 쓰게 한다.
    pub handler: Option<crate::engine::HandlerSlot>,
    pub auth: crate::auth::AuthState,
    /// 인스턴스 독점 잠금. 호환성 복구 때문에 비어 있으면 시작 게이트가 DB를 열기 직전에 채운다.
    pub update_lock: Arc<std::sync::Mutex<Option<dupesift_daemon::UpdateLock>>>,
    /// The database path this process was started with, and its source.
    db_location: Option<(PathBuf, dupesift_daemon::settings::DbPathSource)>,
    /// Folder holding the saved location file (the daemon data dir); tests point it elsewhere.
    data_dir: PathBuf,
}

impl BootstrapState {
    pub fn new(shutdown: ShutdownToken) -> Self {
        let auth = crate::auth::AuthState::new(None);
        let inner = Arc::new(RwLock::new(BootstrapInner::default()));
        Self {
            decision_lock: Arc::new(tokio::sync::Mutex::new(())),
            update_complete: Arc::new(tokio::sync::Notify::new()),
            execution: Arc::new(tokio::sync::Mutex::new(None)),
            #[cfg(test)]
            phase: BootstrapField::new(Arc::clone(&inner), |state| &state.phase),
            #[cfg(test)]
            plan_id: BootstrapField::new(Arc::clone(&inner), |state| &state.plan_id),
            #[cfg(test)]
            message: BootstrapField::new(Arc::clone(&inner), |state| &state.message),
            shutdown,
            engine_status: None,
            handler: None,
            auth,
            inner,
            update_lock: Arc::new(std::sync::Mutex::new(None)),
            db_location: None,
            data_dir: dupesift_daemon::settings::data_dir(),
        }
    }

    pub fn with_db_location(
        mut self,
        path: PathBuf,
        source: dupesift_daemon::settings::DbPathSource,
    ) -> Self {
        self.db_location = Some((path, source));
        self
    }

    #[cfg(test)]
    pub fn with_data_dir(mut self, data_dir: PathBuf) -> Self {
        self.data_dir = data_dir;
        self
    }

    pub fn with_update_lock(mut self, lock: Option<dupesift_daemon::UpdateLock>) -> Self {
        self.update_lock = Arc::new(std::sync::Mutex::new(lock));
        self
    }

    pub fn with_handler_slot(mut self, handler: crate::engine::HandlerSlot) -> Self {
        self.handler = Some(handler);
        self
    }

    pub fn with_auth(mut self, auth: crate::auth::AuthState) -> Self {
        self.auth = auth;
        self
    }

    pub fn with_engine_status(
        mut self,
        engine_status: Arc<RwLock<crate::engine::EngineStatus>>,
    ) -> Self {
        self.engine_status = Some(engine_status);
        self
    }

    #[cfg(test)]
    pub fn with_api_token(mut self, api_token: Option<String>) -> Self {
        self.auth = crate::auth::AuthState::new(api_token);
        self
    }

    pub async fn wait_for_update(&self) {
        self.update_complete.notified().await;
    }

    /// `spawn_blocking`은 연결 종료로 취소되지 않는다. DB 잠금을 놓기 전에 끝까지 기다린다.
    pub async fn drain_update(&self) {
        drop(self.settle_update().await);
    }

    /// Waits for an accepted update to finish and returns the decision guard, so no new decision
    /// is accepted while the holder reads the database and its sidecar. A startup gate run while
    /// an update executes would see its `ApplyingUpdate` sidecar half way and archive it or hold
    /// recovery, and the update would then never signal completion.
    pub async fn settle_update(&self) -> tokio::sync::MutexGuard<'_, ()> {
        let decision = self.decision_lock.lock().await;
        if let Some(task) = self.execution.lock().await.take()
            && let Err(error) = task.await
        {
            tracing::error!(%error, "update execution task failed while draining");
        }
        decision
    }

    pub async fn set_running(&self) {
        self.inner.write().await.phase = BootstrapPhase::Running;
    }

    #[cfg(test)]
    pub async fn set_awaiting_decision(&self, plan_id: String, message: String) {
        self.set_awaiting_decision_with_code(
            plan_id,
            message,
            None,
            std::collections::BTreeMap::new(),
        )
        .await;
    }

    pub async fn set_awaiting_decision_with_code(
        &self,
        plan_id: String,
        message: String,
        code: Option<String>,
        params: std::collections::BTreeMap<String, String>,
    ) {
        let mut state = self.inner.write().await;
        state.phase = BootstrapPhase::AwaitingUpdateDecision;
        state.plan_id = Some(plan_id);
        state.message = Some(message);
        state.code = code;
        state.params = params;
    }

    pub async fn set_db_path(&self, path: PathBuf) {
        self.inner.write().await.db_path = Some(path);
    }

    pub async fn set_applying_update(&self, plan_id: String, choice: String, op_id: String) {
        let mut state = self.inner.write().await;
        state.phase = BootstrapPhase::ApplyingUpdate;
        state.plan_id = Some(plan_id);
        state.accepted_choice = Some(choice);
        state.operation_id = Some(op_id);
    }

    pub async fn set_recovery_required(&self, message: String) {
        self.set_recovery_required_with_code(message, None, std::collections::BTreeMap::new())
            .await;
    }

    pub async fn set_recovery_required_with_code(
        &self,
        message: String,
        code: Option<String>,
        params: std::collections::BTreeMap<String, String>,
    ) {
        let mut state = self.inner.write().await;
        state.retry_available = false;
        state.phase = BootstrapPhase::UpdateDecisionRecoveryRequired;
        state.message = Some(message);
        state.code = code;
        state.params = params;
    }

    /// 무거운 원본·보존본 검증은 전이할 때만 수행하고 조회에는 캐시된 결과를 쓴다.
    pub async fn assess_recovery(&self, path: PathBuf) {
        let target = path.clone();
        let result = tokio::task::spawn_blocking(move || {
            dupesift_daemon::update_executor::verify_retry(&target)
        })
        .await;
        match result {
            Ok(Ok(sidecar)) => {
                let mut state = self.inner.write().await;
                state.plan_id = sidecar.plan_id;
                state.operation_id = sidecar.operation_id;
                state.accepted_choice = sidecar.choice;
                state.retry_available = true;
            }
            Ok(Err(err)) => {
                let reason = dupesift_daemon::update_executor::public_reason(&err, &path);
                tracing::warn!(%reason, "Update retry unavailable");
                let mut state = self.inner.write().await;
                let prefix = state.message.take().unwrap_or_default();
                state.message = Some(
                    format!("{prefix} 재시도 불가 원인: {reason}")
                        .trim()
                        .to_owned(),
                );
                // 앞선 실패 code의 params(예: bootstrap.update_execution_failed의 reason)는 남긴다.
                state.code = Some("bootstrap.update_retry_unavailable".to_owned());
                state.params.insert("retry_reason".to_owned(), reason);
            }
            Err(err) => tracing::warn!(error = %err, "Update retry assessment task failed"),
        }
    }

    async fn snapshot(&self) -> BootstrapInner {
        self.inner.read().await.clone()
    }

    /// The database the start gate works on, else the one this process was started with.
    pub(crate) async fn current_db_path(&self) -> Option<PathBuf> {
        let gate = self.inner.read().await.db_path.clone();
        gate.or_else(|| self.db_location.as_ref().map(|(path, _)| path.clone()))
    }

    pub(crate) async fn phase(&self) -> BootstrapPhase {
        self.inner.read().await.phase
    }
}

pub fn create_bootstrap_routes(state: BootstrapState) -> Router {
    Router::new()
        .route("/health", get(handle_health_liveness))
        .route("/health/ready", get(handle_health_readiness))
        .route("/api/bootstrap/state", get(handle_bootstrap_state))
        .route("/api/bootstrap/decide", post(handle_bootstrap_decide))
        .route("/api/bootstrap/retry", post(handle_bootstrap_retry))
        .route("/api/bootstrap/shutdown", post(handle_bootstrap_shutdown))
        .route(
            "/api/bootstrap/db-location/inspect",
            post(handle_db_location_inspect),
        )
        .route(
            "/api/bootstrap/db-location/select",
            post(handle_db_location_select),
        )
        .route("/api/bootstrap/backups", get(crate::backups::handle_list))
        .route(
            "/api/bootstrap/backups/preview",
            post(crate::backups::handle_preview),
        )
        .route(
            "/api/bootstrap/backups/restore",
            post(crate::backups::handle_restore),
        )
        .route(
            "/api/bootstrap/backups/cancel",
            post(crate::backups::handle_cancel),
        )
        .route("/api/login", post(crate::auth::handle_login))
        .route("/api/logout", post(crate::auth::handle_logout))
        .with_state(state)
}

async fn handle_health_liveness() -> impl IntoResponse {
    (StatusCode::OK, "ok")
}

async fn handle_health_readiness(State(state): State<BootstrapState>) -> Response {
    let snapshot = state.snapshot().await;

    if snapshot.phase == BootstrapPhase::Running {
        if let Some(engine) = &state.engine_status {
            let st = match &state.handler {
                Some(handler) => crate::engine::EngineStatus::effective(engine, handler).await,
                None => engine.read().await.clone(),
            };
            let is_ready = matches!(st.state, crate::engine::EngineState::Running);
            let status_code = if is_ready {
                StatusCode::OK
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            };
            (status_code, Json(st)).into_response()
        } else {
            StatusCode::OK.into_response()
        }
    } else {
        let mut resp = (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "phase": snapshot.phase,
                "message": snapshot.message,
            })),
        )
            .into_response();
        if snapshot.phase == BootstrapPhase::AwaitingUpdateDecision {
            resp.headers_mut().insert(
                "X-dupesift-Bootstrap-State",
                axum::http::HeaderValue::from_static("AwaitingUpdateDecision"),
            );
        }
        resp
    }
}

async fn handle_bootstrap_state(
    State(state): State<BootstrapState>,
    headers: axum::http::HeaderMap,
) -> Response {
    if let Err(err) = state.auth.check(&headers, &axum::http::Method::GET).await {
        return err.into_response();
    }

    let snapshot = state.snapshot().await;
    let phase = snapshot.phase;
    let plan_id = snapshot.plan_id;

    let allowed_choices = match phase {
        BootstrapPhase::AwaitingUpdateDecision
            if plan_id.as_deref().is_some_and(|p| {
                p.starts_with(dupesift_daemon::fingerprint_profile::PLAN_PREFIX)
                    || dupesift_daemon::path_profile::is_rebuild_plan(p)
            }) =>
        {
            vec!["rebuild".to_owned()]
        }
        BootstrapPhase::AwaitingUpdateDecision => vec!["migrate".to_owned(), "rebuild".to_owned()],
        _ => Vec::new(),
    };

    Json(BootstrapStateResponse {
        phase,
        plan_id,
        message: snapshot.message,
        allowed_choices,
        operation_id: snapshot.operation_id,
        retry_available: snapshot.retry_available,
        code: snapshot.code,
        params: snapshot.params,
        db_location: state
            .db_location
            .as_ref()
            .map(|(path, source)| DbLocationView {
                path: path.to_string_lossy().into_owned(),
                source: *source,
            }),
    })
    .into_response()
}

fn db_location_body(
    inspection: &dupesift_daemon::db_location::DbLocationInspection,
) -> serde_json::Value {
    serde_json::json!({
        "path": inspection.path.to_string_lossy(),
        "code": inspection.status.code(),
        "params": inspection.status.params(),
        "selectable": inspection.status.selectable(),
    })
}

async fn inspect_location(
    path: String,
) -> Result<dupesift_daemon::db_location::DbLocationInspection, Response> {
    tokio::task::spawn_blocking(move || {
        dupesift_daemon::db_location::inspect(std::path::Path::new(path.trim()))
    })
    .await
    .map_err(|err| {
        crate::rpc::error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal.dispatch",
            format!("database location inspection failed: {err}"),
        )
    })
}

/// Classifies a candidate database location without creating or changing any file.
async fn handle_db_location_inspect(
    State(state): State<BootstrapState>,
    headers: axum::http::HeaderMap,
    Json(payload): Json<DbLocationRequest>,
) -> Response {
    if let Err(err) = state.auth.check(&headers, &axum::http::Method::POST).await {
        return err.into_response();
    }
    match inspect_location(payload.path).await {
        Ok(inspection) => Json(db_location_body(&inspection)).into_response(),
        Err(response) => response,
    }
}

/// Saves a database location for the next start. `DUPESIFT_DB` keeps precedence, so it is refused
/// while that variable is set; locations dupesift could not open are refused too.
async fn handle_db_location_select(
    State(state): State<BootstrapState>,
    headers: axum::http::HeaderMap,
    Json(payload): Json<DbLocationRequest>,
) -> Response {
    if let Err(err) = state.auth.check(&headers, &axum::http::Method::POST).await {
        return err.into_response();
    }
    if state
        .db_location
        .as_ref()
        .is_some_and(|(_, source)| *source == dupesift_daemon::settings::DbPathSource::Env)
    {
        return crate::rpc::error_response(
            StatusCode::CONFLICT,
            "db_location.env_override",
            "DUPESIFT_DB is set; change the environment variable instead",
        );
    }
    let inspection = match inspect_location(payload.path).await {
        Ok(inspection) => inspection,
        Err(response) => return response,
    };
    if !inspection.status.selectable() {
        return crate::rpc::error_response_with_params(
            StatusCode::BAD_REQUEST,
            inspection.status.code(),
            "this location cannot be used",
            &inspection.status.params(),
        );
    }
    let data_dir = state.data_dir.clone();
    let target = inspection.path.clone();
    let saved = tokio::task::spawn_blocking(move || {
        dupesift_daemon::settings::save_db_location(&data_dir, &target)
    })
    .await;
    match saved {
        Ok(Ok(())) => {
            tracing::info!(
                db = %dupesift_daemon::redact::redact_fs_path(&inspection.path),
                "database location saved; it takes effect at the next start"
            );
            let mut body = db_location_body(&inspection);
            body["restart_required"] = serde_json::Value::Bool(true);
            Json(body).into_response()
        }
        Ok(Err(err)) => {
            let mut params = std::collections::BTreeMap::new();
            params.insert("error".to_owned(), err.to_string());
            crate::rpc::error_response_with_params(
                StatusCode::INTERNAL_SERVER_ERROR,
                "db_location.save_failed",
                format!("could not save the database location: {err}"),
                &params,
            )
        }
        Err(err) => crate::rpc::error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal.dispatch",
            format!("database location save failed: {err}"),
        ),
    }
}

#[allow(clippy::too_many_lines)]
async fn handle_bootstrap_decide(
    State(state): State<BootstrapState>,
    headers: axum::http::HeaderMap,
    Json(payload): Json<BootstrapDecideRequest>,
) -> Response {
    if let Err(err) = state.auth.check(&headers, &axum::http::Method::POST).await {
        return err.into_response();
    }

    // 결정 확인·영속 기록·실행기 접수는 한 operation만 소유한다. 기록부터 접수까지는 아래에서
    // 별도 작업으로 넘기므로, 요청이 끊겨도 잠금을 쥔 채 끝까지 간다.
    let decision = Arc::clone(&state.decision_lock).lock_owned().await;
    if state.shutdown.is_triggered() {
        return crate::rpc::error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVER_SHUTTING_DOWN",
            "Server is shutting down",
        );
    }

    // 1. plan_id 유효성 검증 (phase 분기보다 먼저 검증하여 stale plan 재전송 차단)
    let snapshot = state.snapshot().await;
    let Some(expected_plan) = snapshot.plan_id.clone() else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "No active update plan awaiting decision",
                "code": "bootstrap.no_active_plan",
            })),
        )
            .into_response();
    };

    if payload.plan_id != expected_plan {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "Mismatched plan_id",
                "code": "bootstrap.mismatched_plan",
                "expected": expected_plan,
                "provided": payload.plan_id,
            })),
        )
            .into_response();
    }

    // 2. choice 유효성 검증
    if payload.choice != "migrate" && payload.choice != "rebuild" {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "Invalid choice; expected 'migrate' or 'rebuild'",
                "code": "bootstrap.invalid_choice",
                "params": { "choice": payload.choice },
            })),
        )
            .into_response();
    }
    if (payload
        .plan_id
        .starts_with(dupesift_daemon::fingerprint_profile::PLAN_PREFIX)
        || dupesift_daemon::path_profile::is_rebuild_plan(&payload.plan_id))
        && payload.choice != "rebuild"
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "This library profile update requires rebuild",
                "code": "bootstrap.rebuild_required",
                "params": { "choice": payload.choice },
            })),
        )
            .into_response();
    }

    // 3. phase 검사 및 상태 전이 방어
    let current_phase = snapshot.phase;
    if current_phase == BootstrapPhase::ApplyingUpdate {
        let current_choice = snapshot.accepted_choice.clone();
        if current_choice.as_deref() == Some(&payload.choice) {
            return (
                StatusCode::ACCEPTED,
                Json(serde_json::json!({
                    "status": "accepted",
                    "choice": payload.choice,
                })),
            )
                .into_response();
        }
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "Another update decision is already in progress",
                "code": "bootstrap.decision_in_progress",
                "phase": current_phase,
            })),
        )
            .into_response();
    }

    if current_phase != BootstrapPhase::AwaitingUpdateDecision {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "Server is not currently awaiting an update decision",
                "code": "bootstrap.execution_in_progress",
                "phase": current_phase,
            })),
        )
            .into_response();
    }

    let Some(path) = snapshot.db_path else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "error": "Database target context not set in bootstrap state",
                "code": "bootstrap.spawn_failed",
            })),
        )
            .into_response();
    };

    // 결정 직전 원본 교체/변동 재검증
    let p_check = path.clone();
    let check_res = tokio::task::spawn_blocking(move || {
        dupesift_daemon::update_sidecar::SourceIdentity::compute_stable(&p_check)
    })
    .await;

    let current_id = match check_res {
        Ok(Ok(id)) => id,
        Ok(Err(err)) => {
            state
                .set_recovery_required(format!(
                    "Failed to verify database identity before decision: {err}"
                ))
                .await;
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "Failed to verify database identity before decision",
                    "code": "bootstrap.identity_check_failed",
                    "details": err.to_string(),
                })),
            )
                .into_response();
        }
        Err(join_err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({
                    "error": "Identity check join error",
                    "code": "internal.dispatch",
                    "details": join_err.to_string(),
                })),
            )
                .into_response();
        }
    };

    let p_sidecar = path.clone();
    let sidecar_load = tokio::task::spawn_blocking(move || {
        dupesift_daemon::update_sidecar::load_sidecar(&p_sidecar)
    })
    .await;

    let Ok(Ok(dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(sidecar))) = sidecar_load
    else {
        state
            .set_recovery_required("Missing or invalid update sidecar at decision time".to_owned())
            .await;
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "Missing or invalid update sidecar at decision time",
                "code": "bootstrap.sidecar_invalid",
            })),
        )
            .into_response();
    };
    let mut sidecar = *sidecar;

    if sidecar.source_identity != current_id
        || sidecar.plan_id.as_deref() != Some(payload.plan_id.as_str())
        || sidecar.phase != dupesift_daemon::update_sidecar::PHASE_AWAITING_UPDATE_DECISION
    {
        state
            .set_recovery_required(
                "Database changed externally before decision; recovery required".to_owned(),
            )
            .await;
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "Database changed externally before decision; recovery required",
                "code": "bootstrap.database_changed",
            })),
        )
            .into_response();
    }

    if state.shutdown.is_triggered() {
        return crate::rpc::error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "SERVER_SHUTTING_DOWN",
            "Server is shutting down",
        );
    }

    let operation_id = format!(
        "op-{}",
        dupesift_daemon::update_sidecar::generate_library_uuid()
    );

    sidecar.choice = Some(payload.choice.clone());
    dupesift_daemon::update_sidecar::PHASE_APPLYING_UPDATE.clone_into(&mut sidecar.phase);
    sidecar.operation_id = Some(operation_id.clone());
    sidecar.apply_step = Some("Decided".to_owned());
    sidecar.target_contract = Some(if payload.choice == "rebuild" {
        dupesift_daemon::update_sidecar::TargetContract::for_rebuild(dupesift_db::LATEST_VERSION)
    } else {
        dupesift_daemon::update_sidecar::TargetContract::for_migrate(dupesift_db::LATEST_VERSION)
    });

    // A dropped request future would otherwise stop between the durable `ApplyingUpdate` record
    // and the executor's registration: disk says applying, memory still awaits a decision, and a
    // resend fails into recovery. The spawned task is not cancelled with the request and keeps the
    // decision lock until the executor is registered, so `settle_update` sees it.
    let task_state = state.clone();
    let plan_id = payload.plan_id.clone();
    let choice = payload.choice.clone();
    let task_operation_id = operation_id.clone();
    let accepted = tokio::spawn(async move {
        let _decision = decision;
        let p_write = path.clone();
        let write_res = tokio::task::spawn_blocking(move || {
            dupesift_daemon::update_sidecar::write_sidecar_atomic(&p_write, &sidecar)
        })
        .await
        .map_err(|err| err.to_string())
        .and_then(|result| result.map_err(|err| err.to_string()));
        write_res?;
        task_state
            .set_applying_update(plan_id.clone(), choice.clone(), task_operation_id.clone())
            .await;
        start_update(&task_state, path, plan_id, choice, task_operation_id).await;
        Ok::<(), String>(())
    })
    .await
    .unwrap_or_else(|err| Err(err.to_string()));

    if let Err(write_err) = accepted {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "error": "Failed to persist update sidecar",
                "code": "bootstrap.persistence_failed",
                "details": write_err.clone(),
                "params": { "error": write_err },
            })),
        )
            .into_response();
    }

    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({
            "status": "accepted",
            "choice": payload.choice,
            "operation_id": operation_id,
        })),
    )
        .into_response()
}

async fn start_update(
    state: &BootstrapState,
    path: PathBuf,
    plan_id: String,
    choice: String,
    operation_id: String,
) {
    let background = state.clone();
    let execution = tokio::task::spawn_blocking(move || {
        let options = dupesift_daemon::update_executor::UpdateExecutionOptions {
            choice,
            plan_id,
            operation_id,
        };
        match dupesift_daemon::update_executor::execute_update(&path, &options) {
            Ok(()) => background.update_complete.notify_one(),
            Err(err) => tokio::runtime::Handle::current().block_on(async move {
                let reason = dupesift_daemon::update_executor::public_reason(&err, &path);
                tracing::error!(%reason, "Update execution failed; recovery verification required");
                background
                    .set_recovery_required_with_code(
                        format!(
                            "업데이트를 완료하지 못했습니다. 원본과 보존본을 확인해 주세요. 원인: {reason}"
                        ),
                        Some("bootstrap.update_execution_failed".to_owned()),
                        std::collections::BTreeMap::from([("reason".to_owned(), reason)]),
                    )
                    .await;
                background.assess_recovery(path).await;
            }),
        }
    });
    *state.execution.lock().await = Some(execution);
}

async fn handle_bootstrap_retry(
    State(state): State<BootstrapState>,
    headers: axum::http::HeaderMap,
    Json(payload): Json<BootstrapRetryRequest>,
) -> Response {
    if let Err(err) = state.auth.check(&headers, &axum::http::Method::POST).await {
        return err.into_response();
    }
    let _decision = state.decision_lock.lock().await;
    if state.shutdown.is_triggered() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let snapshot = state.snapshot().await;
    if snapshot.plan_id.as_deref() != Some(payload.plan_id.as_str())
        || snapshot.operation_id.as_deref() != Some(payload.operation_id.as_str())
    {
        return StatusCode::CONFLICT.into_response();
    }
    let phase = snapshot.phase;
    if phase == BootstrapPhase::ApplyingUpdate {
        return StatusCode::ACCEPTED.into_response();
    }
    if !matches!(
        phase,
        BootstrapPhase::UpdateDecisionRecoveryRequired | BootstrapPhase::UpdateFailed
    ) {
        return StatusCode::CONFLICT.into_response();
    }
    // 실패 상태 공개와 blocking task 종료 사이에도 이전 실행기를 덮어쓰지 않는다.
    if let Some(task) = state.execution.lock().await.take() {
        let _ = task.await;
    }
    let Some(path) = snapshot.db_path else {
        return StatusCode::CONFLICT.into_response();
    };
    let target = path.clone();
    let plan = payload.plan_id.clone();
    let operation = payload.operation_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut sidecar = dupesift_daemon::update_executor::verify_retry(&target)?;
        if sidecar.plan_id.as_deref() != Some(plan.as_str())
            || sidecar.operation_id.as_deref() != Some(operation.as_str())
        {
            return Err(dupesift_core::Error::Database(
                "Stale retry request".to_owned(),
            ));
        }
        dupesift_daemon::update_sidecar::PHASE_APPLYING_UPDATE.clone_into(&mut sidecar.phase);
        dupesift_daemon::update_sidecar::write_sidecar_atomic(&target, &sidecar)?;
        Ok(sidecar)
    })
    .await;
    let sidecar = match result {
        Ok(Ok(sidecar)) => sidecar,
        rejected => {
            if let Ok(Err(err)) = &rejected {
                let reason = dupesift_daemon::update_executor::public_reason(err, &path);
                tracing::warn!(%reason, "Update retry rejected");
            }
            state.inner.write().await.retry_available = false;
            return StatusCode::CONFLICT.into_response();
        }
    };
    if state.shutdown.is_triggered() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let choice = sidecar.choice.expect("verify_retry validates choice");
    state.inner.write().await.retry_available = false;
    state
        .set_applying_update(
            payload.plan_id.clone(),
            choice.clone(),
            payload.operation_id.clone(),
        )
        .await;
    start_update(&state, path, payload.plan_id, choice, payload.operation_id).await;
    StatusCode::ACCEPTED.into_response()
}

async fn handle_bootstrap_shutdown(
    State(state): State<BootstrapState>,
    headers: axum::http::HeaderMap,
) -> Response {
    if let Err(err) = state.auth.check(&headers, &axum::http::Method::POST).await {
        return err.into_response();
    }

    state.shutdown.trigger();
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "status": "shutting_down",
        })),
    )
        .into_response()
}

/// 일반 RPC 요청에 대해 부트스트랩 미완료 상태인 경우 503 Service Unavailable을 반환하는 미들웨어
pub async fn block_rpc_during_bootstrap(
    State(state): State<BootstrapState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let phase = state.snapshot().await.phase;
    if phase != BootstrapPhase::Running {
        let mut resp = (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "Server is currently initializing or awaiting update decision",
                "code": "bootstrap.not_running",
                "phase": phase,
            })),
        )
            .into_response();
        if phase == BootstrapPhase::AwaitingUpdateDecision {
            resp.headers_mut().insert(
                "X-dupesift-Bootstrap-State",
                axum::http::HeaderValue::from_static("AwaitingUpdateDecision"),
            );
        }
        return resp;
    }
    next.run(req).await
}
