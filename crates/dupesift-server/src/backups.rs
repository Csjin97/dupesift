//! Backup list and restore routes. They are bootstrap routes, like the database location, so a
//! library whose database cannot be opened can still be restored. A restore is only recorded
//! here; the next start applies it (`dupesift_daemon::restore`).

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::path::PathBuf;

use crate::bootstrap::{BootstrapPhase, BootstrapState};

#[derive(Debug, Deserialize)]
pub struct BackupNameRequest {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct RestoreRequest {
    pub name: String,
    #[serde(default)]
    pub accept_lost_undo: bool,
}

async fn authorized_db_path(
    state: &BootstrapState,
    headers: &HeaderMap,
    method: &Method,
) -> Result<PathBuf, Response> {
    state
        .auth
        .check(headers, method)
        .await
        .map_err(IntoResponse::into_response)?;
    state.current_db_path().await.ok_or_else(|| {
        crate::rpc::error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "restore.no_database",
            "the database location is not known yet",
        )
    })
}

async fn blocking<T: Send + 'static>(
    what: &'static str,
    f: impl FnOnce() -> dupesift_core::Result<T> + Send + 'static,
) -> Result<T, Response> {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => {
            tracing::warn!(error = %err, what, "backup route failed");
            let mut params = std::collections::BTreeMap::new();
            params.insert("error".to_owned(), err.to_string());
            Err(crate::rpc::error_response_with_params(
                StatusCode::INTERNAL_SERVER_ERROR,
                "restore.io_failed",
                format!("{what} failed: {err}"),
                &params,
            ))
        }
        Err(err) => Err(crate::rpc::error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal.dispatch",
            format!("{what} task failed: {err}"),
        )),
    }
}

fn refusal_response(refusal: &dupesift_daemon::restore::Refusal) -> Response {
    let status = if refusal.code == dupesift_daemon::restore::CODE_NOT_FOUND {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::CONFLICT
    };
    crate::rpc::error_response_with_params(
        status,
        &refusal.code,
        "this backup cannot be restored now",
        &refusal.params,
    )
}

/// Backups beside the database, the restore waiting for the next start, and the last result.
pub async fn handle_list(State(state): State<BootstrapState>, headers: HeaderMap) -> Response {
    let db_path = match authorized_db_path(&state, &headers, &Method::GET).await {
        Ok(path) => path,
        Err(response) => return response,
    };
    let listed = blocking("backup listing", move || {
        let dir = dupesift_daemon::backup::dir_for(&db_path);
        Ok(serde_json::json!({
            "backups": dupesift_daemon::restore::list_backups(&dir)?,
            "pending_restore": dupesift_daemon::restore::pending(&db_path)?,
            "last_restore": dupesift_daemon::restore::last_outcome(&db_path)?,
        }))
    })
    .await;
    match listed {
        Ok(body) => Json(body).into_response(),
        Err(response) => response,
    }
}

/// What restoring a backup would bring back. Changes nothing.
pub async fn handle_preview(
    State(state): State<BootstrapState>,
    headers: HeaderMap,
    Json(payload): Json<BackupNameRequest>,
) -> Response {
    let db_path = match authorized_db_path(&state, &headers, &Method::POST).await {
        Ok(path) => path,
        Err(response) => return response,
    };
    let previewed = blocking("restore preview", move || {
        let dir = dupesift_daemon::backup::dir_for(&db_path);
        dupesift_daemon::restore::preview(&db_path, &dir, &payload.name)
    })
    .await;
    match previewed {
        Ok(preview) => Json(preview).into_response(),
        Err(response) => response,
    }
}

/// Records a restore for the next start. Refused while an update is being applied.
pub async fn handle_restore(
    State(state): State<BootstrapState>,
    headers: HeaderMap,
    Json(payload): Json<RestoreRequest>,
) -> Response {
    let db_path = match authorized_db_path(&state, &headers, &Method::POST).await {
        Ok(path) => path,
        Err(response) => return response,
    };
    if state.phase().await == BootstrapPhase::ApplyingUpdate {
        return crate::rpc::error_response(
            StatusCode::CONFLICT,
            "restore.update_running",
            "an update is being applied; restore after it finishes",
        );
    }
    let requested = blocking("restore request", move || {
        let dir = dupesift_daemon::backup::dir_for(&db_path);
        dupesift_daemon::restore::request(&db_path, &dir, &payload.name, payload.accept_lost_undo)
    })
    .await;
    match requested {
        Ok(Ok(preview)) => {
            tracing::info!(backup = %preview.name, "restore recorded; it is applied at the next start");
            let mut body = serde_json::to_value(&preview).unwrap_or_default();
            body["restart_required"] = serde_json::Value::Bool(true);
            Json(body).into_response()
        }
        Ok(Err(refusal)) => refusal_response(&refusal),
        Err(response) => response,
    }
}

/// Cancels a restore the next start has not applied yet.
pub async fn handle_cancel(State(state): State<BootstrapState>, headers: HeaderMap) -> Response {
    let db_path = match authorized_db_path(&state, &headers, &Method::POST).await {
        Ok(path) => path,
        Err(response) => return response,
    };
    let cancelled = blocking("restore cancel", move || {
        dupesift_daemon::restore::cancel(&db_path)
    })
    .await;
    match cancelled {
        Ok(cancelled) => Json(serde_json::json!({ "cancelled": cancelled })).into_response(),
        Err(response) => response,
    }
}
